//! Inspect recorded flight, fielding and running events from the same scheduled replay.

use super::bip_audit::{band, is_bip};
use saberbb::domain::{
    resolver::{fielding_physics::CatchType, running_resolver::RunningEvent},
    shared::{
        ball::OutboundResult,
        game::{BattingResult, GameResult, GameSchedule},
        game_state::{UPPER_ANGLE_MAX_DEG, UPPER_ANGLE_MIN_DEG},
        game_stats::{PlayerGameBatting, PlayerGameFielding, PlayerGameRunning},
    },
};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use strum::{EnumCount, EnumIter, IntoEnumIterator};

const EV_EDGES: &[f64] = &[32.5, 35.0, 37.5, 40.0, 42.5, 45.0, 47.5, 50.0, 52.5];
const VLA_EDGES: &[f64] = &[22.5, 25.0, 27.5, 30.0, 32.5];
const HLA_EDGES: &[f64] = &[-30.0, -15.0, 15.0, 30.0];
const BACKSPIN_EDGES: &[f64] = &[-500.0, 1000.0, 2500.0, 4000.0];
const SIDESPIN_EDGES: &[f64] = &[-1000.0, 1000.0];
const LANDING_DISTANCE_EDGES: &[f64] = &[60.0, 75.0, 90.0, 100.0, 110.0, 120.0];
const MIN_REFERENCE_PLAYS: u64 = 5;

#[derive(Clone, Copy, Debug, EnumCount, EnumIter, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
enum Stage {
    BallInPlay,
    InPlayHit,
    BattedBallOut,
    Single,
    Double,
    Triple,
    HomeRun,
    UnfieldedFenceClearAfterBounce,
    AwardedDouble,
    WallImpactBeforeInterception,
    CleanAirCatch,
    CleanOutfieldAirCatch,
    FirstBounceBeforeInterception,
    LandedOutfieldHit,
    LandedOutfieldHitWithBatterBase,
    LandedOutfieldHitBatterAtSecond,
    RecordedFieldingMisplay,
    MissingInterception,
}

#[derive(Default)]
struct Counts {
    launches: u64,
    events: BTreeMap<Stage, u64>,
}

impl Counts {
    fn observe(&mut self, events: &[(Stage, bool)]) {
        self.launches += 1;
        for &(event, occurred) in events {
            if occurred {
                *self.events.entry(event).or_default() += 1;
            }
        }
    }

    fn event(&self, stage: Stage) -> u64 {
        self.events.get(&stage).copied().unwrap_or_default()
    }

    fn merge(&mut self, other: Self) {
        self.launches += other.launches;
        for (stage, n) in other.events {
            *self.events.entry(stage).or_default() += n;
        }
    }

    fn report(&self) -> Value {
        json!({
            "fair_launches": self.launches,
            "events": Stage::iter().map(|stage| (stage, self.event(stage))).collect::<BTreeMap<_, _>>(),
            "bip_hit_rate": rate(self.event(Stage::InPlayHit) as f64, self.event(Stage::BallInPlay) as f64),
            "landed_outfield_hit_batter_at_second_rate": rate(
                self.event(Stage::LandedOutfieldHitBatterAtSecond) as f64,
                self.event(Stage::LandedOutfieldHitWithBatterBase) as f64,
            ),
        })
    }
}

fn rate(numerator: f64, denominator: f64) -> Option<f64> {
    (denominator > 0.0).then(|| numerator / denominator)
}

#[derive(Default)]
struct Profile {
    total: Counts,
    by_launch: BTreeMap<String, Counts>,
    by_launch_spin: BTreeMap<String, Counts>,
    by_launch_spin_stadium: BTreeMap<String, Counts>,
    by_stadium: BTreeMap<u16, Counts>,
    by_first_bounce: BTreeMap<String, Counts>,
    outfield_hits_by_landing_and_stadium: BTreeMap<String, Counts>,
}

impl Profile {
    fn observe(&mut self, play: &Observation) {
        self.total.observe(&play.events);
        self.by_stadium
            .entry(play.stadium)
            .or_default()
            .observe(&play.events);
        if let Some(landing) = &play.landing {
            self.by_first_bounce
                .entry(landing.clone())
                .or_default()
                .observe(&play.events);
            if play
                .events
                .contains(&(Stage::LandedOutfieldHitWithBatterBase, true))
            {
                self.outfield_hits_by_landing_and_stadium
                    .entry(format!("{landing}|stadium:{}", play.stadium))
                    .or_default()
                    .observe(&play.events);
            }
        }
        if let Some(launch) = &play.launch {
            self.by_launch
                .entry(launch.clone())
                .or_default()
                .observe(&play.events);
            if let Some(spin) = &play.spin {
                let key = format!("{launch}|{spin}");
                self.by_launch_spin
                    .entry(key.clone())
                    .or_default()
                    .observe(&play.events);
                self.by_launch_spin_stadium
                    .entry(format!("{key}|stadium:{}", play.stadium))
                    .or_default()
                    .observe(&play.events);
            }
        }
    }

    fn report(&self, include_detail: bool) -> Value {
        let mut report = json!({"total": self.total.report()});
        if include_detail {
            let stadiums = self
                .by_stadium
                .iter()
                .map(|(key, counts)| (key, counts.report()))
                .collect::<BTreeMap<_, _>>();
            let launch = self
                .by_launch
                .iter()
                .map(|(key, counts)| (key, counts.report()))
                .collect::<BTreeMap<_, _>>();
            let first_bounce = self
                .by_first_bounce
                .iter()
                .map(|(key, counts)| (key, counts.report()))
                .collect::<BTreeMap<_, _>>();
            report["by_stadium"] = json!(stadiums);
            report["by_launch"] = json!(launch);
            report["by_first_bounce"] = json!(first_bounce);
        }
        report
    }

    fn merge(&mut self, other: Self) {
        self.total.merge(other.total);
        merge_bands(&mut self.by_launch, other.by_launch);
        merge_bands(&mut self.by_launch_spin, other.by_launch_spin);
        merge_bands(
            &mut self.by_launch_spin_stadium,
            other.by_launch_spin_stadium,
        );
        merge_bands(&mut self.by_stadium, other.by_stadium);
        merge_bands(&mut self.by_first_bounce, other.by_first_bounce);
        merge_bands(
            &mut self.outfield_hits_by_landing_and_stadium,
            other.outfield_hits_by_landing_and_stadium,
        );
    }
}

fn merge_bands<K: Ord>(into: &mut BTreeMap<K, Counts>, from: BTreeMap<K, Counts>) {
    for (key, counts) in from {
        into.entry(key).or_default().merge(counts);
    }
}

fn launch_band(batting: &PlayerGameBatting) -> Option<String> {
    let ball = &batting.ball;
    (batting.hla_model_version == Some(2) && batting.final_hla_deg.is_finite()).then(|| {
        let ev = band(ball.launch_speed, EV_EDGES);
        let vla = band(ball.launch_angle, VLA_EDGES);
        let hla = band(batting.final_hla_deg, HLA_EDGES);
        format!("EV_ms:{ev}|VLA_deg:{vla}|HLA_deg:{hla}")
    })
}

fn spin_band(batting: &PlayerGameBatting) -> Option<String> {
    let ball = &batting.ball;
    (ball.spin_rate.is_finite() && ball.spin_angle.is_finite()).then(|| {
        let angle = ball.spin_angle.to_radians();
        let backspin = band(ball.spin_rate * angle.cos(), BACKSPIN_EDGES);
        let sidespin = band(ball.spin_rate * angle.sin(), SIDESPIN_EDGES);
        format!("backspin_rpm:{backspin}|sidespin_rpm:{sidespin}")
    })
}

pub(super) fn launch_spin_stadium_band(stadium: u16, batting: &PlayerGameBatting) -> Option<String> {
    let launch = launch_band(batting)?;
    let spin = spin_band(batting)?;
    Some(format!("{launch}|{spin}|stadium:{stadium}"))
}

struct Observation {
    stadium: u16,
    launch: Option<String>,
    spin: Option<String>,
    landing: Option<String>,
    events: [(Stage, bool); Stage::COUNT],
}

impl Observation {
    fn new(
        stadium: u16,
        batting: &PlayerGameBatting,
        fielding: Option<&PlayerGameFielding>,
        running: Option<&PlayerGameRunning>,
    ) -> Self {
        use Stage::*;
        let ball = &batting.ball;
        let catch = fielding.and_then(|fielding| fielding.catch_diagnostics);
        let interception = catch.map(|catch| {
            catch
                .pickup
                .map_or(catch.catch_time_sec, |pickup| pickup.pickup_time_sec)
        });
        let home_run = batting.result == BattingResult::HomeRun;
        let double = batting.result == BattingResult::Double;
        let awarded_double = double && ball.outbound_result == OutboundResult::GroundRuleDouble;
        let in_play_hit = matches!(
            batting.result,
            BattingResult::Single | BattingResult::Double | BattingResult::Triple
        );
        let clean_air_catch = batting.result == BattingResult::Out
            && catch.is_some_and(|catch| {
                catch.catch_type == CatchType::DirectFly && catch.error_type.is_none()
            });
        let outfielder = catch.is_some_and(|catch| catch.fielder_position.is_outfielder());
        // The flight's later bounce is hypothetical if the fielder got to the ball first.
        let bounce_before_interception = !clean_air_catch
            && ball
                .first_bounce_time
                .zip(interception)
                .is_some_and(|(bounce, field)| bounce <= field);
        let landed = bounce_before_interception || awarded_double;
        let landed_outfield_hit = landed && in_play_hit && outfielder && !awarded_double;
        let batter_at_second =
            running.is_some_and(|row| row.runner_2nd_id == Some(batting.batter_id));
        let batter_base_recorded = running.is_some_and(|row| {
            [row.runner_1st_id, row.runner_2nd_id, row.runner_3rd_id]
                .contains(&Some(batting.batter_id))
        });
        let launch = launch_band(batting);
        let spin = spin_band(batting);
        let landing = ball.first_bounce_position.filter(|_| landed).map(|p| {
            let distance = band(p.distance, LANDING_DISTANCE_EDGES);
            let angle = band(p.angle, HLA_EDGES);
            format!("distance_m:{distance}|angle_deg:{angle}")
        });
        Self {
            stadium,
            launch,
            spin,
            landing,
            events: [
                (BallInPlay, is_bip(batting.result)),
                (InPlayHit, in_play_hit),
                (
                    BattedBallOut,
                    matches!(
                        batting.result,
                        BattingResult::Out | BattingResult::DoublePlay
                    ),
                ),
                (Single, batting.result == BattingResult::Single),
                (Double, double),
                (Triple, batting.result == BattingResult::Triple),
                (HomeRun, home_run),
                (
                    UnfieldedFenceClearAfterBounce,
                    ball.outbound_result == OutboundResult::GroundRuleDouble,
                ),
                (AwardedDouble, awarded_double),
                (
                    WallImpactBeforeInterception,
                    ball.fence_impact_time
                        .zip(interception)
                        .is_some_and(|(wall, field)| wall <= field),
                ),
                (CleanAirCatch, clean_air_catch),
                (CleanOutfieldAirCatch, clean_air_catch && outfielder),
                (FirstBounceBeforeInterception, bounce_before_interception),
                (LandedOutfieldHit, landed_outfield_hit),
                (
                    LandedOutfieldHitWithBatterBase,
                    landed_outfield_hit && batter_base_recorded,
                ),
                (
                    LandedOutfieldHitBatterAtSecond,
                    landed_outfield_hit && batter_at_second,
                ),
                (
                    RecordedFieldingMisplay,
                    batting
                        .fielding_misplays
                        .as_ref()
                        .is_some_and(|errors| !errors.is_empty()),
                ),
                (
                    MissingInterception,
                    catch.is_none() && !home_run && !awarded_double,
                ),
            ],
        }
    }
}

fn matched(
    batter_total: u64,
    batter: &BTreeMap<String, Counts>,
    league: &BTreeMap<String, Counts>,
) -> Value {
    let mut actual = Counts::default();
    let mut expected = BTreeMap::<Stage, f64>::new();
    let mut reference_launches = 0;
    for (key, counts) in batter {
        let reference = &league[key];
        let n = reference.launches - counts.launches;
        if n < MIN_REFERENCE_PLAYS {
            continue;
        }
        actual.launches += counts.launches;
        reference_launches += n;
        for stage in Stage::iter() {
            let observed = counts.event(stage);
            *actual.events.entry(stage).or_default() += observed;
            let reference_events = reference.event(stage) - observed;
            *expected.entry(stage).or_default() +=
                reference_events as f64 * counts.launches as f64 / n as f64;
        }
    }
    let estimates = (actual.launches > 0).then(|| {
        json!({
            "events": expected,
            "bip_hit_rate": rate(expected[&Stage::InPlayHit], expected[&Stage::BallInPlay]),
            "landed_outfield_hit_batter_at_second_rate": rate(
                expected[&Stage::LandedOutfieldHitBatterAtSecond],
                expected[&Stage::LandedOutfieldHitWithBatterBase],
            ),
        })
    });
    json!({
        "batter_launch_coverage": rate(actual.launches as f64, batter_total as f64),
        "reference_launches": reference_launches,
        "actual": actual.report(),
        "expected_at_reference_rates": estimates,
    })
}

fn matched_second_base(batter: &Profile, league: &Profile) -> Value {
    let mut supported = 0;
    let mut reference_hits = 0;
    let mut actual_at_second = 0;
    let mut expected_at_second = 0.0;
    for (key, hits) in &batter.outfield_hits_by_landing_and_stadium {
        let reference = &league.outfield_hits_by_landing_and_stadium[key];
        let n = reference.launches - hits.launches;
        if n < MIN_REFERENCE_PLAYS {
            continue;
        }
        let at_second = hits.event(Stage::LandedOutfieldHitBatterAtSecond);
        let reference_at_second =
            reference.event(Stage::LandedOutfieldHitBatterAtSecond) - at_second;
        supported += hits.launches;
        reference_hits += n;
        actual_at_second += at_second;
        expected_at_second += reference_at_second as f64 * hits.launches as f64 / n as f64;
    }
    json!({
        "batter_hits_in_common_bands": supported,
        "reference_hits_in_common_bands": reference_hits,
        "batter_hit_coverage": rate(
            supported as f64,
            batter.total.event(Stage::LandedOutfieldHitWithBatterBase) as f64,
        ),
        "actual_at_second_rate": rate(actual_at_second as f64, supported as f64),
        "expected_at_second_rate": rate(expected_at_second, supported as f64),
    })
}

pub(super) struct Audit {
    league: Profile,
    batters: BTreeMap<i64, Profile>,
}

impl Audit {
    pub(super) fn new(ids: &BTreeSet<i64>) -> Self {
        Self {
            league: Profile::default(),
            batters: ids.iter().map(|&id| (id, Profile::default())).collect(),
        }
    }

    pub(super) fn observe(&mut self, game: &GameSchedule, result: &GameResult) {
        let fieldings: BTreeMap<_, _> = result
            .player_fieldings
            .iter()
            .filter(|row| row.seq == 1)
            .map(|row| (row.count_seq, row))
            .collect();
        let runnings: BTreeMap<_, _> = result
            .player_runnings
            .iter()
            .filter(|row| row.seq == 1 && row.event == RunningEvent::GrounderPlay)
            .map(|row| (row.count_seq, row))
            .collect();
        for batting in &result.player_battings {
            let ball = &batting.ball;
            if !(is_bip(batting.result) || batting.result == BattingResult::HomeRun)
                || !(UPPER_ANGLE_MIN_DEG..UPPER_ANGLE_MAX_DEG).contains(&ball.launch_angle)
                || !ball.launch_speed.is_finite()
                || ball.launch_speed <= 0.0
            {
                continue;
            }
            let play = Observation::new(
                game.stadium.id,
                batting,
                fieldings.get(&batting.count_seq).copied(),
                runnings.get(&batting.count_seq).copied(),
            );
            self.league.observe(&play);
            if let Some(batter) = self.batters.get_mut(&batting.batter_id) {
                batter.observe(&play);
            }
        }
    }

    pub(super) fn merge(&mut self, other: Self) {
        self.league.merge(other.league);
        for (id, batter) in other.batters {
            self.batters.entry(id).or_default().merge(batter);
        }
    }

    pub(super) fn report(&self, include_detail: bool) -> Value {
        let batters = self.batters.iter().map(|(&id, p)| {
            let mut row = p.report(include_detail);
            row["batter_id"] = json!(id);
            row["second_base_by_matched_landing_and_stadium"] = matched_second_base(p, &self.league);
            row["matched"] = json!({
                "launch": matched(p.total.launches, &p.by_launch, &self.league.by_launch),
                "launch_and_spin": matched(p.total.launches, &p.by_launch_spin, &self.league.by_launch_spin),
                "launch_spin_and_stadium": matched(
                    p.total.launches, &p.by_launch_spin_stadium, &self.league.by_launch_spin_stadium,
                ),
            });
            row
        }).collect::<Vec<_>>();
        json!({
            "launch_angle_deg": {"min_inclusive": UPPER_ANGLE_MIN_DEG, "max_exclusive": UPPER_ANGLE_MAX_DEG},
            "min_reference_plays_per_matched_band": MIN_REFERENCE_PLAYS,
            "band_edges": {
                "exit_speed_ms": EV_EDGES, "vertical_angle_deg": VLA_EDGES, "horizontal_angle_deg": HLA_EDGES,
                "backspin_rpm": BACKSPIN_EDGES, "sidespin_rpm": SIDESPIN_EDGES,
                "first_bounce_distance_m": LANDING_DISTANCE_EDGES,
            },
            "league": self.league.report(include_detail),
            "batters": batters,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intercepted_fence_bound_flight_does_not_land_or_award_a_double() {
        use saberbb::domain::{
            resolver::{
                fielding_physics::{FieldingCatchDiagnostics, FieldingSelectionPath},
                fielding_resolver::PlayType,
            },
            shared::{ball::BattedBall, game_stats::PlayerGameBattingMetrics, player::Position},
            util::PolarPosition,
        };

        let mut game = GameResult::new(1, chrono::NaiveDate::MIN, &[], &[]);
        game.add_player_batting(
            1,
            2,
            627,
            PlayerGameBattingMetrics::default(),
            BattedBall {
                launch_speed: 45.0,
                launch_angle: 25.0,
                first_bounce_position: Some(PolarPosition::new(95.0, 0.0)),
                first_bounce_time: Some(3.0),
                outbound_result: OutboundResult::GroundRuleDouble,
                ..BattedBall::default()
            },
            Some(Position::CF),
            BattingResult::Out,
        );
        let fielding = PlayerGameFielding {
            catch_diagnostics: Some(FieldingCatchDiagnostics {
                selection_path: FieldingSelectionPath::Interception,
                fielder_position: Position::CF,
                catch_type: CatchType::DirectFly,
                error_type: None,
                catch_time_sec: 2.99,
                catch_z_m: 0.4,
                catch_position: None,
                waiting_time_sec: 0.0,
                first_bounce_time: Some(3.0),
                pickup: None,
                right_field_first_base: None,
            }),
            count_seq: 1,
            seq: 1,
            catch_fielder_id: 3,
            catch_fielder_position: Position::CF,
            cutoff_fielder_id: None,
            cutoff_fielder_position: None,
            final_fielder_id: None,
            final_fielder_position: None,
            time_to_field: 2.99,
            play_type: PlayType::CatchPlay,
        };

        let mut counts = Counts::default();
        let caught = Observation::new(1, &game.player_battings[0], Some(&fielding), None);
        counts.observe(&caught.events);
        assert!(caught.landing.is_none());
        assert_eq!(counts.event(Stage::CleanOutfieldAirCatch), 1);
        assert_eq!(counts.event(Stage::UnfieldedFenceClearAfterBounce), 1);
        assert_eq!(counts.event(Stage::AwardedDouble), 0);
        assert_eq!(counts.event(Stage::FirstBounceBeforeInterception), 0);

        game.player_battings[0].result = BattingResult::Double;
        let awarded = Observation::new(1, &game.player_battings[0], None, None);
        counts.observe(&awarded.events);
        assert!(awarded.landing.is_some());
        assert_eq!(counts.event(Stage::AwardedDouble), 1);
        assert_eq!(counts.event(Stage::LandedOutfieldHitBatterAtSecond), 0);
        assert_eq!(counts.event(Stage::MissingInterception), 0);
    }

    #[test]
    fn stage_estimates_use_only_supported_launches_and_exclude_the_batter() {
        let mut batter = Counts::default();
        batter.observe(&[(Stage::HomeRun, true)]);
        batter.observe(&[(Stage::BallInPlay, true), (Stage::InPlayHit, true)]);
        let mut reference = Counts::default();
        reference.launches = 7;
        reference.events = BTreeMap::from([
            (Stage::HomeRun, 2),
            (Stage::BallInPlay, 5),
            (Stage::InPlayHit, 3),
        ]);
        let absent_reference = Counts {
            launches: 1,
            ..Counts::default()
        };
        let report = matched(
            3,
            &BTreeMap::from([
                ("common".into(), batter),
                (
                    "only_batter".into(),
                    Counts {
                        launches: 1,
                        ..Counts::default()
                    },
                ),
            ]),
            &BTreeMap::from([
                ("common".into(), reference),
                ("only_batter".into(), absent_reference),
            ]),
        );
        assert_eq!(report["actual"]["fair_launches"], 2);
        assert_eq!(report["reference_launches"], 5);
        assert_eq!(
            report["expected_at_reference_rates"]["events"]["home_run"],
            0.4
        );
        assert_eq!(
            report["expected_at_reference_rates"]["events"]["ball_in_play"],
            1.6
        );
        assert_eq!(report["expected_at_reference_rates"]["bip_hit_rate"], 0.5);
    }
}
