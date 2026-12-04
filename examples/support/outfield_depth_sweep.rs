//! Aggregate depth replays on one common cohort, including unchanged outcomes.

use super::{
    bip_audit::band,
    paired_airborne_lift::{Group, merge_counts, merge_groups},
};
use saberbb::domain::shared::{
    ball::{BattedBall, OutboundResult},
    game_state::{LiftOutcome, OUTFIELD_DEPTH_OFFSETS_M, OutfieldDepthPlay},
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const TRIAL_COUNT: usize = OUTFIELD_DEPTH_OFFSETS_M.len();
const EV_EDGES: &[f64] = &[30.0, 40.2336, 45.0, 49.1744];
const VLA_EDGES: &[f64] = &[0.0, 10.0, 20.0, 25.0, 35.0, 45.0];
const DEPTH_EDGES: &[f64] = &[50.0, 70.0, 80.0, 90.0, 100.0, 110.0];

pub(super) fn first_impact_depth(ball: &BattedBall) -> Option<f64> {
    let bounce = ball.first_bounce_time.zip(ball.first_bounce_position);
    let wall = ball.fence_impact_time.zip(ball.fence_impact_position);
    bounce
        .into_iter()
        .chain(wall)
        .min_by(|(a, _), (b, _)| a.total_cmp(b))
        .map(|(_, impact)| impact.distance)
}

fn verified_play(
    play: &OutfieldDepthPlay,
) -> Result<(LiftOutcome, [LiftOutcome; TRIAL_COUNT]), String> {
    let observed = play.observed.map_err(|error| format!("live:{error}"))?;
    let control = play.control.map_err(|error| format!("control:{error}"))?;
    if control != observed {
        return Err("control_reproduction_mismatch".into());
    }
    let mut alternatives = [observed; TRIAL_COUNT];
    for ((outcome, alternative), offset) in alternatives
        .iter_mut()
        .zip(play.alternatives)
        .zip(OUTFIELD_DEPTH_OFFSETS_M)
    {
        *outcome = alternative.map_err(|error| format!("offset_{offset}_m:{error}"))?;
    }
    Ok((observed, alternatives))
}

#[derive(Default)]
struct Profile {
    statuses: BTreeMap<String, u64>,
    overall: Group<TRIAL_COUNT>,
    fair: Group<TRIAL_COUNT>,
    foul: Group<TRIAL_COUNT>,
    by_depth: BTreeMap<String, Group<TRIAL_COUNT>>,
    by_ev: BTreeMap<String, Group<TRIAL_COUNT>>,
    by_vla: BTreeMap<String, Group<TRIAL_COUNT>>,
    by_vla_and_depth: BTreeMap<String, Group<TRIAL_COUNT>>,
}

impl Profile {
    fn observe(&mut self, play: &OutfieldDepthPlay) {
        let (before, after) = match verified_play(play) {
            Ok(pair) => pair,
            Err(error) => {
                *self.statuses.entry(error).or_default() += 1;
                return;
            }
        };
        *self.statuses.entry("paired".into()).or_default() += 1;
        self.overall.observe(before, after);
        let ball = &play.ball;
        if ball.outbound_result == OutboundResult::Foul || ball.is_foul() {
            self.foul.observe(before, after);
            return;
        }
        self.fair.observe(before, after);
        let depth = first_impact_depth(ball)
            .map(|distance| band(distance, DEPTH_EDGES))
            .unwrap_or_else(|| "no_ground_or_wall_contact".into());
        let ev = band(ball.launch_speed, EV_EDGES);
        let vla = band(ball.launch_angle, VLA_EDGES);
        self.by_vla_and_depth
            .entry(format!("vla_deg:{vla}|depth_m:{depth}"))
            .or_default()
            .observe(before, after);
        self.by_depth
            .entry(depth)
            .or_default()
            .observe(before, after);
        self.by_ev.entry(ev).or_default().observe(before, after);
        self.by_vla.entry(vla).or_default().observe(before, after);
    }

    fn merge(&mut self, other: Self) {
        merge_counts(&mut self.statuses, other.statuses);
        self.overall.merge(other.overall);
        self.fair.merge(other.fair);
        self.foul.merge(other.foul);
        merge_groups(&mut self.by_depth, other.by_depth);
        merge_groups(&mut self.by_ev, other.by_ev);
        merge_groups(&mut self.by_vla, other.by_vla);
        merge_groups(&mut self.by_vla_and_depth, other.by_vla_and_depth);
    }

    fn report(&self, detailed: bool) -> Value {
        let report_groups = |groups: &BTreeMap<String, Group<TRIAL_COUNT>>| {
            groups
                .iter()
                .map(|(key, group)| (key.clone(), group.report(OUTFIELD_DEPTH_OFFSETS_M)))
                .collect::<BTreeMap<_, _>>()
        };
        let mut report = json!({
            "captured_contacts": self.statuses.values().sum::<u64>(),
            "statuses": self.statuses,
            "overall": self.overall.report(OUTFIELD_DEPTH_OFFSETS_M),
            "fair": self.fair.report(OUTFIELD_DEPTH_OFFSETS_M),
            "foul": self.foul.report(OUTFIELD_DEPTH_OFFSETS_M),
            "fair_by_first_impact_depth_m": report_groups(&self.by_depth),
            "fair_by_exit_speed_ms": report_groups(&self.by_ev),
            "fair_by_vertical_angle_deg": report_groups(&self.by_vla),
        });
        if detailed {
            report["fair_by_vertical_angle_and_depth"] =
                json!(report_groups(&self.by_vla_and_depth));
        }
        report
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
            batters: ids.iter().map(|&id| (id, Profile::default())).collect(),
        }
    }

    pub(super) fn observe(&mut self, plays: &[OutfieldDepthPlay]) {
        for play in plays {
            self.league.observe(play);
            if let Some(batter) = self.batters.get_mut(&play.batter_id) {
                batter.observe(play);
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
            "definition": "All trials use the same realized trajectory, game state and initial fielding RNG. Offsets shift all three outfielders along their existing angles. Positive offsets are deeper. Only the ordinary play advances the scheduled game. Paired totals require control reproduction and all four alternative results. Fair depth is the radial distance at the first ground or wall impact of the unfielded trajectory.",
            "baseline_depth_offset_m": 0,
            "trial_depth_offsets_m": OUTFIELD_DEPTH_OFFSETS_M,
            "band_edges": {"first_impact_depth_m": DEPTH_EDGES, "exit_speed_ms": EV_EDGES, "vertical_angle_deg": VLA_EDGES},
            "league": self.league.report(detailed),
            "batters": batters,
        })
    }
}
