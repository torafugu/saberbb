//! Scout batters on a separate seed and evaluate alignment changes on shared contacts.

use super::{
    Args, GameSchedule,
    bip_audit::{band, is_bip},
    derived_seed,
    outfield_depth_sweep::first_impact_depth,
    paired_airborne_lift::{Group, merge_counts, merge_groups},
};
use anyhow::{Context, Result};
use saberbb::{
    domain::{
        game_service::ScheduledGameSimulation,
        random_provider::RealRng,
        shared::{
            ball::OutboundResult,
            game_state::{
                ALIGNMENT_BASE_DEPTH_M, ALIGNMENT_DEEP_DEPTH_M, ALIGNMENT_PULL_SHADE_DEG,
                LiftOutcome, OUTFIELD_ALIGNMENT_ARMS, OutfieldAlignmentPlay,
                OutfieldBatterAlignment, with_outfield_depth_trial,
            },
            game_stats::PlayerGameBatting,
        },
    },
    repositories::game_repository::SqlGameRepository,
};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

const MIN_DEPTH_SAMPLE: u64 = 50;
const MIN_SPRAY_SAMPLE: u64 = 30;
const DEEP_BALL_M: f64 = 100.0;
const MIN_AIR_VLA_DEG: f64 = 10.0;
pub(super) const PULL_EDGE_DEG: f64 = 15.0;
const DEPTH_EDGES: &[f64] = &[70.0, 90.0, DEEP_BALL_M];
const TRIALS: usize = OUTFIELD_ALIGNMENT_ARMS.len();

pub(super) fn side(pull_angle_deg: f64) -> &'static str {
    if !pull_angle_deg.is_finite() {
        "unknown"
    } else if pull_angle_deg >= PULL_EDGE_DEG {
        "pull"
    } else if pull_angle_deg <= -PULL_EDGE_DEG {
        "opposite"
    } else {
        "middle"
    }
}

fn category(alignment: OutfieldBatterAlignment) -> &'static str {
    match (alignment.deeper, alignment.shade_pull) {
        (true, true) => "both_eligible",
        (true, false) => "depth_eligible",
        (false, true) => "pull_side_eligible",
        (false, false) => "standard",
    }
}

#[derive(Default, Serialize)]
struct Tendency {
    depth_sample: u64,
    deep_balls: u64,
    airborne_spray_sample: u64,
    pulled_airborne_balls: u64,
    opposite_airborne_balls: u64,
}

impl Tendency {
    fn observe(&mut self, batting: &PlayerGameBatting) {
        if let Some(depth_m) = first_impact_depth(&batting.ball).filter(|m| m.is_finite()) {
            self.depth_sample += 1;
            self.deep_balls += u64::from(depth_m >= DEEP_BALL_M);
        }
        if batting.ball.launch_angle >= MIN_AIR_VLA_DEG
            && let Some(hand) = batting.hla_handedness_sign
            && (hand == 1.0 || hand == -1.0)
            && batting.final_hla_deg.is_finite()
        {
            self.airborne_spray_sample += 1;
            match side(-hand * batting.final_hla_deg) {
                "pull" => self.pulled_airborne_balls += 1,
                "opposite" => self.opposite_airborne_balls += 1,
                _ => {}
            }
        }
    }

    fn deep_share(&self) -> Option<f64> {
        (self.depth_sample >= MIN_DEPTH_SAMPLE)
            .then(|| self.deep_balls as f64 / self.depth_sample as f64)
    }

    fn pull_share(&self) -> Option<f64> {
        (self.airborne_spray_sample >= MIN_SPRAY_SAMPLE)
            .then(|| self.pulled_airborne_balls as f64 / self.airborne_spray_sample as f64)
    }

    fn alignment(
        &self,
        deep_cutoff: Option<f64>,
        pull_cutoff: Option<f64>,
    ) -> OutfieldBatterAlignment {
        OutfieldBatterAlignment {
            deeper: self.deep_balls > 0
                && self
                    .deep_share()
                    .zip(deep_cutoff)
                    .is_some_and(|(share, cutoff)| share >= cutoff),
            shade_pull: self.pulled_airborne_balls > self.opposite_airborne_balls
                && self
                    .pull_share()
                    .zip(pull_cutoff)
                    .is_some_and(|(share, cutoff)| share >= cutoff),
        }
    }
}

fn upper_quartile(shares: impl Iterator<Item = f64>) -> Option<f64> {
    let mut shares: Vec<_> = shares.collect();
    if shares.is_empty() {
        return None;
    }
    shares.sort_unstable_by(f64::total_cmp);
    Some(shares[(3 * shares.len()).div_ceil(4) - 1])
}

pub(super) struct Scouting {
    seed: u64,
    tendencies: BTreeMap<i64, Tendency>,
    deep_cutoff: Option<f64>,
    pull_cutoff: Option<f64>,
    pub(super) alignments: Rc<BTreeMap<i64, OutfieldBatterAlignment>>,
}

impl Scouting {
    pub(super) fn run(
        args: &Args,
        games: &[GameSchedule],
        repo: &SqlGameRepository,
        simulation: &ScheduledGameSimulation,
        power_median: f64,
    ) -> Result<Self> {
        let seed = (20261203..)
            .find(|seed| !args.seeds.contains(seed))
            .expect("available scouting seed");
        let mut tendencies = BTreeMap::<i64, Tendency>::new();
        for game in games {
            let result = with_outfield_depth_trial(ALIGNMENT_BASE_DEPTH_M, || {
                simulation.simulate(
                    repo,
                    game.clone(),
                    Box::new(RealRng::from_seed(derived_seed(seed, game.id))),
                    power_median,
                    Some(args.max_pitches),
                    false,
                )
            })
            .with_context(|| {
                format!("outfield alignment scouting, seed {seed}, game {}", game.id)
            })?;
            for batting in &result.player_battings {
                let ball = &batting.ball;
                if is_bip(batting.result)
                    && ball.outbound_result != OutboundResult::Foul
                    && !ball.is_foul()
                    && ball.launch_speed.is_finite()
                    && ball.launch_speed > 0.0
                {
                    tendencies
                        .entry(batting.batter_id)
                        .or_default()
                        .observe(batting);
                }
            }
        }
        eprintln!(
            "outfield alignment scouting, seed {seed}: {} games complete",
            games.len()
        );
        let deep_cutoff = upper_quartile(tendencies.values().filter_map(Tendency::deep_share));
        let pull_cutoff = upper_quartile(tendencies.values().filter_map(Tendency::pull_share));
        let alignments = Rc::new(
            tendencies
                .iter()
                .map(|(&id, t)| (id, t.alignment(deep_cutoff, pull_cutoff)))
                .collect(),
        );
        Ok(Self {
            seed,
            tendencies,
            deep_cutoff,
            pull_cutoff,
            alignments,
        })
    }

    pub(super) fn report(&self, ids: &BTreeSet<i64>) -> Value {
        let mut batter_counts = BTreeMap::<&str, u64>::new();
        for &alignment in self.alignments.values() {
            *batter_counts.entry(category(alignment)).or_default() += 1;
        }
        json!({
            "seed": self.seed.to_string(),
            "batter_counts": batter_counts,
            "thresholds": {
                "minimum_depth_sample": MIN_DEPTH_SAMPLE,
                "deep_ball_m": DEEP_BALL_M,
                "deep_share_75th_percentile": self.deep_cutoff,
                "minimum_airborne_spray_sample": MIN_SPRAY_SAMPLE,
                "minimum_airborne_vertical_angle_deg": MIN_AIR_VLA_DEG,
                "pull_side_edge_deg": PULL_EDGE_DEG,
                "pull_share_75th_percentile": self.pull_cutoff,
                "requires_more_pull_than_opposite": true,
            },
            "tracked_batters": ids.iter().map(|id| json!({
                "batter_id": id,
                "tendency": self.tendencies.get(id),
                "alignment": category(self.alignments.get(id).copied().unwrap_or_default()),
            })).collect::<Vec<_>>(),
        })
    }
}

fn verified_play(
    play: &OutfieldAlignmentPlay,
) -> Result<(LiftOutcome, [LiftOutcome; TRIALS]), String> {
    let observed = play.observed.map_err(|error| format!("live:{error}"))?;
    let control = play.control.map_err(|error| format!("control:{error}"))?;
    if control != observed {
        return Err("control_reproduction_mismatch".into());
    }
    let mut alternatives = [observed; TRIALS];
    for ((outcome, alternative), arm) in alternatives
        .iter_mut()
        .zip(play.alternatives)
        .zip(OUTFIELD_ALIGNMENT_ARMS)
    {
        *outcome = alternative.map_err(|error| format!("{arm}:{error}"))?;
    }
    Ok((observed, alternatives))
}

#[derive(Default)]
struct Profile {
    statuses: BTreeMap<String, u64>,
    fair: Group<TRIALS>,
    fair_by_direction: BTreeMap<String, Group<TRIALS>>,
    fair_by_eligibility: BTreeMap<String, Group<TRIALS>>,
    fair_by_depth: BTreeMap<String, Group<TRIALS>>,
}

impl Profile {
    fn observe(&mut self, play: &OutfieldAlignmentPlay) {
        let (before, after) = match verified_play(play) {
            Ok(pair) => pair,
            Err(error) => {
                *self.statuses.entry(error).or_default() += 1;
                return;
            }
        };
        *self.statuses.entry("paired".into()).or_default() += 1;
        let ball = &play.ball;
        if ball.outbound_result == OutboundResult::Foul || ball.is_foul() {
            return;
        }
        self.fair.observe(before, after);
        self.fair_by_direction
            .entry(side(play.pull_angle_deg).into())
            .or_default()
            .observe(before, after);
        self.fair_by_eligibility
            .entry(category(play.alignment).into())
            .or_default()
            .observe(before, after);
        let depth = first_impact_depth(ball)
            .map(|m| band(m, DEPTH_EDGES))
            .unwrap_or_else(|| "no_ground_or_wall_contact".into());
        self.fair_by_depth
            .entry(depth)
            .or_default()
            .observe(before, after);
    }

    fn merge(&mut self, other: Self) {
        merge_counts(&mut self.statuses, other.statuses);
        self.fair.merge(other.fair);
        merge_groups(&mut self.fair_by_direction, other.fair_by_direction);
        merge_groups(&mut self.fair_by_eligibility, other.fair_by_eligibility);
        merge_groups(&mut self.fair_by_depth, other.fair_by_depth);
    }

    fn report(&self) -> Value {
        let report_groups = |groups: &BTreeMap<String, Group<TRIALS>>| {
            groups
                .iter()
                .map(|(key, group)| (key.clone(), group.report(OUTFIELD_ALIGNMENT_ARMS)))
                .collect::<BTreeMap<_, _>>()
        };
        json!({
            "captured_contacts": self.statuses.values().sum::<u64>(),
            "statuses": self.statuses,
            "fair": self.fair.report(OUTFIELD_ALIGNMENT_ARMS),
            "fair_by_spray_direction": report_groups(&self.fair_by_direction),
            "fair_by_scouted_alignment": report_groups(&self.fair_by_eligibility),
            "fair_by_first_impact_depth_m": report_groups(&self.fair_by_depth),
        })
    }
}

pub(super) struct Audit {
    league: Profile,
    batters: BTreeMap<i64, Profile>,
}

impl Audit {
    pub(super) fn new(ids: &BTreeSet<i64>) -> Self {
        Self {
            league: Profile::default(),
            batters: ids.iter().map(|id| (*id, Profile::default())).collect(),
        }
    }

    pub(super) fn observe(&mut self, plays: &[OutfieldAlignmentPlay]) {
        for play in plays {
            self.league.observe(play);
            if let Some(profile) = self.batters.get_mut(&play.batter_id) {
                profile.observe(play);
            }
        }
    }

    pub(super) fn merge(&mut self, other: Self) {
        self.league.merge(other.league);
        for (id, profile) in other.batters {
            self.batters.entry(id).or_default().merge(profile);
        }
    }

    pub(super) fn report(&self) -> Value {
        json!({
            "definition": "Freeze batting tendencies on a separate scouting seed. Replay the same launch, game state and initial fielding RNG under depth-only, pull-side-only and combined policies. Unchanged contacts remain in the common cohort. Only the baseline alignment advances the game. The batting result and airborne catches must agree in the baseline replay before all three alternatives can count.",
            "base_depth_offset_m": ALIGNMENT_BASE_DEPTH_M,
            "deep_depth_offset_m": ALIGNMENT_DEEP_DEPTH_M,
            "center_field_pull_shade_deg": ALIGNMENT_PULL_SHADE_DEG,
            "first_impact_depth_band_edges_m": DEPTH_EDGES,
            "league": self.league.report(),
            "batters": self.batters.iter().map(|(&id, profile)| {
                let mut report = profile.report();
                report["batter_id"] = json!(id);
                report
            }).collect::<Vec<_>>(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn depth_and_shading_require_independent_sample_sizes_and_tendencies() {
        let mut tendency = Tendency {
            depth_sample: 52,
            deep_balls: 13,
            airborne_spray_sample: 20,
            pulled_airborne_balls: 20,
            opposite_airborne_balls: 0,
        };
        assert_eq!(
            upper_quartile([0.55, 0.8, 0.3, 0.2].into_iter()),
            Some(0.55)
        );
        assert_eq!(upper_quartile(std::iter::empty()), None);
        let alignment = tendency.alignment(Some(0.25), Some(0.55));
        assert!(alignment.deeper && !alignment.shade_pull);
        tendency.deep_balls = 12;
        tendency.airborne_spray_sample = 40;
        tendency.pulled_airborne_balls = 22;
        let alignment = tendency.alignment(Some(0.25), Some(0.55));
        assert!(!alignment.deeper && alignment.shade_pull);
        tendency.airborne_spray_sample = 100;
        tendency.opposite_airborne_balls = 29;
        assert!(!tendency.alignment(Some(0.25), Some(0.2)).shade_pull);
        assert_eq!(side(15.0), "pull");
        assert_eq!(side(-15.0), "opposite");
        assert_eq!(side(0.0), "middle");
    }
}
