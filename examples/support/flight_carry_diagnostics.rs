//! Fixed-launch comparison of first-ground carry and hang time in the scheduled replay.

use super::bip_audit::{band, is_bip};
use saberbb::domain::{
    resolver::batting_resolver::{
        LIVE_FLIGHT_DT_SEC, TrajectoryEnvironment, calculate_trajectory_with_environment,
    },
    shared::{
        flight_reference::{self, ForceModel, Launch, Settings},
        game::{BattingResult, GameResult, GameSchedule},
        game_stats::PlayerGameBatting,
        stadium::Stadium,
    },
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const EV_EDGES_MS: &[f64] = &[20.0, 30.0, 40.2336, 45.0, 49.1744];
const VLA_EDGES_DEG: &[f64] = &[0.0, 10.0, 20.0, 25.0, 30.0, 35.0, 45.0, 60.0];
const BACKSPIN_EDGES_RPM: &[f64] = &[-1500.0, -500.0, -100.0, 0.0, 100.0, 500.0, 1500.0];

#[derive(Clone, Copy)]
struct Pair {
    live_carry: f64,
    live_time: f64,
    control_carry: f64,
    control_time: f64,
    reference_carry: f64,
    reference_time: f64,
}

impl Pair {
    fn carry_difference(self) -> f64 {
        self.live_carry - self.reference_carry
    }
}

fn compare(
    launch: Launch,
    env: TrajectoryEnvironment,
    wide: &Stadium,
) -> Result<Pair, &'static str> {
    let live = calculate_trajectory_with_environment(
        launch.speed_ms,
        launch.vla_deg,
        launch.hla_deg,
        launch.spin_rpm,
        launch.spin_angle_deg,
        wide,
        env,
    )
    .map_err(|_| "live_trajectory_error")?;
    let (Some(landing), Some(landing_time)) = (live.first_bounce_position, live.first_bounce_time)
    else {
        return Err("live_no_ground_crossing");
    };
    let settings = Settings::default();
    let control = flight_reference::integrate(launch, settings, ForceModel::PublishedDragLiveLift)
        .map_err(|_| "current_forces_rk4_error")?;
    let reference = flight_reference::integrate(launch, settings, ForceModel::Published2017)
        .map_err(|_| "reference_trajectory_error")?;

    Ok(Pair {
        live_carry: landing.distance,
        live_time: landing_time,
        control_carry: control.carry_m,
        control_time: control.landing_time_sec,
        reference_carry: reference.carry_m,
        reference_time: reference.landing_time_sec,
    })
}

fn launch(batting: &PlayerGameBatting, env: TrajectoryEnvironment) -> Result<Launch, &'static str> {
    let ball = &batting.ball;
    if !ball.launch_speed.is_finite()
        || ball.launch_speed <= 0.0
        || !ball.launch_angle.is_finite()
        || ball.launch_angle.abs() > 90.0
        || !ball.spin_rate.is_finite()
        || ball.spin_rate < 0.0
        || !ball.spin_angle.is_finite()
    {
        return Err("invalid_launch");
    }
    if batting.hla_model_version != Some(2) || !batting.final_hla_deg.is_finite() {
        return Err("missing_launch_direction");
    }
    Ok(Launch {
        speed_ms: ball.launch_speed,
        vla_deg: ball.launch_angle,
        hla_deg: batting.final_hla_deg,
        spin_rpm: ball.spin_rate,
        spin_angle_deg: ball.spin_angle,
        height_m: env.impact_height_m,
        wind_speed_ms: env.wind_speed_ms,
        wind_direction_deg: env.wind_direction_deg,
    })
}

fn published_comparison_window(launch: Launch) -> bool {
    (40.2336..=49.1744).contains(&launch.speed_ms) && (20.0..=35.0).contains(&launch.vla_deg)
}

fn quantile(values: &[f64], probability: f64) -> f64 {
    let index = probability * (values.len() - 1) as f64;
    let lower = index.floor() as usize;
    let upper = index.ceil() as usize;
    values[lower] + (values[upper] - values[lower]) * index.fract()
}

fn distribution(pairs: &[Pair], measure: impl Fn(Pair) -> f64) -> Value {
    if pairs.is_empty() {
        return Value::Null;
    }
    let mut values: Vec<_> = pairs.iter().copied().map(measure).collect();
    values.sort_unstable_by(f64::total_cmp);
    json!({
        "mean": values.iter().sum::<f64>() / values.len() as f64,
        "p10": quantile(&values, 0.1),
        "median": quantile(&values, 0.5),
        "p90": quantile(&values, 0.9),
    })
}

fn summarize(pairs: &[Pair]) -> Value {
    let count_longer = |m| pairs.iter().filter(|p| p.carry_difference() > m).count();
    json!({
        "paired": pairs.len(),
        "current": {
            "carry_m": distribution(pairs, |p| p.live_carry),
            "air_time_sec": distribution(pairs, |p| p.live_time),
        },
        "published_2017": {
            "carry_m": distribution(pairs, |p| p.reference_carry),
            "air_time_sec": distribution(pairs, |p| p.reference_time),
        },
        "current_minus_published_2017": {
            "carry_m": distribution(pairs, Pair::carry_difference),
            "air_time_sec": distribution(pairs, |p| p.live_time - p.reference_time),
            "current_longer": count_longer(0.0),
            "current_longer_by_more_than_2m": count_longer(2.0),
            "current_longer_by_more_than_5m": count_longer(5.0),
        },
        "current_minus_current_forces_rk4": {
            "carry_m": distribution(pairs, |p| p.live_carry - p.control_carry),
            "air_time_sec": distribution(pairs, |p| p.live_time - p.control_time),
        },
        "current_forces_rk4_minus_published_2017": {
            "carry_m": distribution(pairs, |p| p.control_carry - p.reference_carry),
            "air_time_sec": distribution(pairs, |p| p.control_time - p.reference_time),
        },
    })
}

type Groups = BTreeMap<String, Vec<Pair>>;

#[derive(Default)]
struct Profile {
    statuses: BTreeMap<&'static str, u64>,
    pairs: Vec<Pair>,
    by_spin_direction: Groups,
    in_reference_window_by_spin_direction: Groups,
    outside_reference_window: Vec<Pair>,
    by_launch: Groups,
    by_game_result: Groups,
}

impl Profile {
    fn observe(
        &mut self,
        result: BattingResult,
        observation: &Result<(Launch, Pair), &'static str>,
    ) {
        let (launch, pair) = match observation {
            Ok(pair) => *pair,
            Err(reason) => {
                *self.statuses.entry(reason).or_default() += 1;
                return;
            }
        };
        *self.statuses.entry("paired").or_default() += 1;
        let backspin = launch.spin_rpm * launch.spin_angle_deg.to_radians().cos();
        let direction = if backspin < 0.0 {
            "topspin_component"
        } else {
            "nonnegative_backspin"
        };
        self.by_spin_direction
            .entry(direction.into())
            .or_default()
            .push(pair);
        if published_comparison_window(launch) {
            self.in_reference_window_by_spin_direction
                .entry(direction.into())
                .or_default()
                .push(pair);
        } else {
            self.outside_reference_window.push(pair);
        }
        let ev = band(launch.speed_ms, EV_EDGES_MS);
        let angle = band(launch.vla_deg, VLA_EDGES_DEG);
        let spin = band(backspin, BACKSPIN_EDGES_RPM);
        self.by_launch
            .entry(format!("ev_ms:{ev}|vla_deg:{angle}|backspin_rpm:{spin}"))
            .or_default()
            .push(pair);
        self.by_game_result
            .entry(result.as_ref().into())
            .or_default()
            .push(pair);
        self.pairs.push(pair);
    }

    fn merge(&mut self, other: Self) {
        for (status, n) in other.statuses {
            *self.statuses.entry(status).or_default() += n;
        }
        self.pairs.extend(other.pairs);
        self.outside_reference_window
            .extend(other.outside_reference_window);
        for (into, from) in [
            (&mut self.by_spin_direction, other.by_spin_direction),
            (
                &mut self.in_reference_window_by_spin_direction,
                other.in_reference_window_by_spin_direction,
            ),
            (&mut self.by_launch, other.by_launch),
            (&mut self.by_game_result, other.by_game_result),
        ] {
            for (key, group) in from {
                into.entry(key).or_default().extend(group);
            }
        }
    }

    fn report(&self, detailed: bool) -> Value {
        let summarize_groups = |groups: &Groups| {
            groups
                .iter()
                .map(|(key, group)| (key.clone(), summarize(group)))
                .collect::<BTreeMap<_, _>>()
        };
        let mut out = json!({
            "recorded_fair_plays": self.statuses.values().sum::<u64>(),
            "statuses": self.statuses,
            "summary": summarize(&self.pairs),
            "by_spin_direction": summarize_groups(&self.by_spin_direction),
            "in_reference_window_by_spin_direction": summarize_groups(&self.in_reference_window_by_spin_direction),
            "outside_reference_window": summarize(&self.outside_reference_window),
        });
        if detailed {
            out["by_launch_band"] = json!(summarize_groups(&self.by_launch));
            out["by_recorded_batting_result"] = json!(summarize_groups(&self.by_game_result));
        }
        out
    }
}

pub(super) struct Audit {
    wide: Stadium,
    league: Profile,
    batters: BTreeMap<i64, Profile>,
}

impl Audit {
    pub(super) fn new(ids: &BTreeSet<i64>) -> Self {
        Self {
            wide: Stadium::new(
                1,
                "wide field for first-ground comparison".into(),
                500.0,
                500.0,
                2.0,
            ),
            league: Profile::default(),
            batters: ids.iter().map(|&id| (id, Profile::default())).collect(),
        }
    }

    pub(super) fn observe(&mut self, game: &GameSchedule, result: &GameResult) {
        let env = TrajectoryEnvironment {
            stop_at_first_ground: true,
            ..TrajectoryEnvironment::for_stadium(&game.stadium)
        };
        for batting in &result.player_battings {
            if !(is_bip(batting.result) || batting.result == BattingResult::HomeRun) {
                continue;
            }
            let observation = launch(batting, env)
                .and_then(|l| compare(l, env, &self.wide).map(|pair| (l, pair)));
            self.league.observe(batting.result, &observation);
            if let Some(batter) = self.batters.get_mut(&batting.batter_id) {
                batter.observe(batting.result, &observation);
            }
        }
    }

    pub(super) fn merge(&mut self, other: Self) {
        self.league.merge(other.league);
        for (id, profile) in other.batters {
            self.batters.entry(id).or_default().merge(profile);
        }
    }

    pub(super) fn report(&self, detailed: bool) -> Value {
        let batters = self
            .batters
            .iter()
            .map(|(&id, profile)| {
                let mut report = profile.report(detailed);
                report["batter_id"] = json!(id);
                report
            })
            .collect::<Vec<_>>();
        json!({
            "reference_source": flight_reference::SOURCE_URL,
            "current_time_step_sec": LIVE_FLIGHT_DT_SEC,
            "rk4_settings": Settings::default(),
            "reference_comparison_window": {"exit_speed_ms_inclusive": [40.2336, 49.1744], "vertical_angle_deg_inclusive": [20.0, 35.0]},
            "band_edges": {"exit_speed_ms": EV_EDGES_MS, "vertical_angle_deg": VLA_EDGES_DEG, "backspin_rpm": BACKSPIN_EDGES_RPM},
            "league": self.league.report(detailed),
            "batters": batters,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_spin_reverses_the_carry_difference_at_fixed_launch() {
        let wide = Stadium::new(1, "wide".into(), 500.0, 500.0, 2.0);
        let env = TrajectoryEnvironment {
            wind_speed_ms: 0.0,
            stop_at_first_ground: true,
            ..TrajectoryEnvironment::for_stadium(&wide)
        };
        let backspin = Launch {
            speed_ms: 46.0,
            vla_deg: 25.0,
            hla_deg: 0.0,
            spin_rpm: 700.0,
            spin_angle_deg: 0.0,
            height_m: env.impact_height_m,
            wind_speed_ms: env.wind_speed_ms,
            wind_direction_deg: env.wind_direction_deg,
        };
        let topspin = Launch {
            spin_angle_deg: 180.0,
            ..backspin
        };
        let a = compare(backspin, env, &wide).unwrap();
        let b = compare(topspin, env, &wide).unwrap();
        assert!(a.carry_difference() < -2.0);
        assert!(b.carry_difference() > 2.0);
        assert!((a.live_carry - a.control_carry).abs() < 1.0);
        assert!((b.live_carry - b.control_carry).abs() < 1.0);

        let mut profile = Profile::default();
        profile.observe(BattingResult::Out, &Ok((backspin, a)));
        profile.observe(BattingResult::Single, &Ok((topspin, b)));
        profile.observe(BattingResult::Single, &Err("missing_launch_direction"));
        let report = profile.report(true);
        assert_eq!(report["recorded_fair_plays"], 3);
        assert_eq!(report["summary"]["paired"], 2);
        assert_eq!(report["statuses"]["missing_launch_direction"], 1);
        assert_eq!(
            report["summary"]["current_minus_published_2017"]["current_longer"],
            1
        );
        assert_eq!(
            report["in_reference_window_by_spin_direction"]["topspin_component"]["paired"],
            1
        );
    }
}
