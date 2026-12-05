//! Paired flight and fielding results from identical realized contacts.

use super::bip_audit::band;
use saberbb::domain::shared::{
    game::BattingResult,
    game_state::{LiftOutcome, LiftPlay},
};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const TRIALS: [&str; 3] = ["published_strength", "fixed_spin_axis", "combined"];
const EV_EDGES: &[f64] = &[30.0, 40.2336, 45.0, 49.1744];
const VLA_EDGES: &[f64] = &[0.0, 10.0, 20.0, 25.0, 30.0, 35.0, 45.0];
const BACKSPIN_EDGES: &[f64] = &[-1500.0, -500.0, -100.0, 0.0, 100.0, 500.0, 1500.0];

fn is_hit(result: BattingResult) -> bool {
    matches!(
        result,
        BattingResult::Single
            | BattingResult::Double
            | BattingResult::Triple
            | BattingResult::HomeRun
    )
}

pub(super) fn merge_counts(target: &mut BTreeMap<String, u64>, source: BTreeMap<String, u64>) {
    for (key, n) in source {
        *target.entry(key).or_default() += n;
    }
}

#[derive(Default, Serialize)]
struct Outcomes {
    batting: BTreeMap<String, u64>,
    hits: u64,
    home_runs: u64,
    airborne_catches: u64,
    outfield_airborne_catches: u64,
}

impl Outcomes {
    fn observe(&mut self, outcome: LiftOutcome) {
        *self
            .batting
            .entry(outcome.batting.as_ref().into())
            .or_default() += 1;
        self.hits += u64::from(is_hit(outcome.batting));
        self.home_runs += u64::from(outcome.batting == BattingResult::HomeRun);
        self.airborne_catches += u64::from(outcome.air_catch);
        self.outfield_airborne_catches += u64::from(outcome.outfield_air_catch);
    }

    fn merge(&mut self, other: Self) {
        merge_counts(&mut self.batting, other.batting);
        self.hits += other.hits;
        self.home_runs += other.home_runs;
        self.airborne_catches += other.airborne_catches;
        self.outfield_airborne_catches += other.outfield_airborne_catches;
    }
}

#[derive(Default, Serialize)]
pub(super) struct Change {
    gained: u64,
    lost: u64,
}

impl Change {
    pub(super) fn observe(&mut self, before: bool, after: bool) {
        self.gained += u64::from(!before && after);
        self.lost += u64::from(before && !after);
    }

    pub(super) fn merge(&mut self, other: Self) {
        self.gained += other.gained;
        self.lost += other.lost;
    }
}

#[derive(Default, Serialize)]
struct Trial {
    outcomes: Outcomes,
    batting_result_transitions: BTreeMap<String, BTreeMap<String, u64>>,
    hits: Change,
    home_runs: Change,
    outfield_airborne_catches: Change,
}

impl Trial {
    fn observe(&mut self, before: LiftOutcome, after: LiftOutcome) {
        self.outcomes.observe(after);
        self.hits
            .observe(is_hit(before.batting), is_hit(after.batting));
        self.home_runs.observe(
            before.batting == BattingResult::HomeRun,
            after.batting == BattingResult::HomeRun,
        );
        self.outfield_airborne_catches
            .observe(before.outfield_air_catch, after.outfield_air_catch);
        *self
            .batting_result_transitions
            .entry(before.batting.as_ref().into())
            .or_default()
            .entry(after.batting.as_ref().into())
            .or_default() += 1;
    }

    fn merge(&mut self, other: Self) {
        self.outcomes.merge(other.outcomes);
        self.hits.merge(other.hits);
        self.home_runs.merge(other.home_runs);
        self.outfield_airborne_catches
            .merge(other.outfield_airborne_catches);
        for (before, after) in other.batting_result_transitions {
            merge_counts(
                self.batting_result_transitions.entry(before).or_default(),
                after,
            );
        }
    }
}

pub(super) struct Group<const N: usize> {
    baseline: Outcomes,
    trials: [Trial; N],
    paired: u64,
}

impl<const N: usize> Default for Group<N> {
    fn default() -> Self {
        Self {
            baseline: Outcomes::default(),
            trials: std::array::from_fn(|_| Trial::default()),
            paired: 0,
        }
    }
}

impl<const N: usize> Group<N> {
    pub(super) fn observe(&mut self, before: LiftOutcome, after: [LiftOutcome; N]) {
        self.paired += 1;
        self.baseline.observe(before);
        for (trial, after) in self.trials.iter_mut().zip(after) {
            trial.observe(before, after);
        }
    }

    pub(super) fn merge(&mut self, other: Self) {
        self.paired += other.paired;
        self.baseline.merge(other.baseline);
        for (a, b) in self.trials.iter_mut().zip(other.trials) {
            a.merge(b);
        }
    }

    pub(super) fn report<K: Ord + Serialize>(&self, trials: [K; N]) -> Value {
        json!({
            "paired": self.paired,
            "baseline": self.baseline,
            "trials": trials.into_iter().zip(&self.trials).collect::<BTreeMap<_, _>>(),
        })
    }
}

pub(super) fn merge_groups<const N: usize>(
    target: &mut BTreeMap<String, Group<N>>,
    source: BTreeMap<String, Group<N>>,
) {
    for (key, group) in source {
        target.entry(key).or_default().merge(group);
    }
}

pub(super) fn verified_play(play: &LiftPlay) -> Result<(LiftOutcome, [LiftOutcome; 3]), String> {
    let observed = play.observed.map_err(|error| format!("live:{error}"))?;
    let control = play.control.map_err(|error| format!("control:{error}"))?;
    if control != observed {
        return Err("control_reproduction_mismatch".into());
    }
    let strength = play
        .published_strength
        .map_err(|error| format!("published_strength:{error}"))?;
    let axis = play
        .fixed_spin_axis
        .map_err(|error| format!("fixed_spin_axis:{error}"))?;
    let combined = play.combined.map_err(|error| format!("combined:{error}"))?;
    Ok((observed, [strength, axis, combined]))
}

#[derive(Default)]
struct Profile {
    statuses: BTreeMap<String, u64>,
    overall: Group<3>,
    by_spin_direction: BTreeMap<String, Group<3>>,
    by_launch: BTreeMap<String, Group<3>>,
}

impl Profile {
    fn observe(&mut self, play: &LiftPlay) {
        let (before, after) = match verified_play(play) {
            Ok(pair) => pair,
            Err(error) => {
                *self.statuses.entry(error).or_default() += 1;
                return;
            }
        };
        *self.statuses.entry("paired".into()).or_default() += 1;
        self.overall.observe(before, after);
        let direction = if play.backspin_rpm < 0.0 {
            "topspin_component"
        } else {
            "nonnegative_backspin"
        };
        self.by_spin_direction
            .entry(direction.into())
            .or_default()
            .observe(before, after);
        let ev = band(play.exit_speed_ms, EV_EDGES);
        let vla = band(play.vertical_angle_deg, VLA_EDGES);
        let spin = band(play.backspin_rpm, BACKSPIN_EDGES);
        self.by_launch
            .entry(format!("ev_ms:{ev}|vla_deg:{vla}|backspin_rpm:{spin}"))
            .or_default()
            .observe(before, after);
    }

    fn merge(&mut self, other: Self) {
        merge_counts(&mut self.statuses, other.statuses);
        self.overall.merge(other.overall);
        merge_groups(&mut self.by_spin_direction, other.by_spin_direction);
        merge_groups(&mut self.by_launch, other.by_launch);
    }

    fn report(&self, detailed: bool) -> Value {
        let report_groups = |groups: &BTreeMap<String, Group<3>>| {
            groups
                .iter()
                .map(|(key, group)| (key.clone(), group.report(TRIALS)))
                .collect::<BTreeMap<_, _>>()
        };
        let mut data = json!({
            "captured_contacts": self.statuses.values().sum::<u64>(),
            "statuses": self.statuses,
            "overall": self.overall.report(TRIALS),
            "by_spin_direction": report_groups(&self.by_spin_direction),
        });
        if detailed {
            data["by_launch_band"] = json!(report_groups(&self.by_launch));
        }
        data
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

    pub(super) fn observe(&mut self, plays: &[LiftPlay]) {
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
                let mut data = profile.report(detailed);
                data["batter_id"] = json!(id);
                data
            })
            .collect::<Vec<_>>();
        json!({
            "definition": "Each trial starts with the same realized launch, stadium, game state and pre-fielding RNG state. Alternate lift applies until the first ground or wall contact. Captured contacts include fouls. Paired counts require control reproduction and results for all three trials. Only the ordinary play advances the scheduled game.",
            "band_edges": {"exit_speed_ms": EV_EDGES, "vertical_angle_deg": VLA_EDGES, "backspin_rpm": BACKSPIN_EDGES},
            "league": self.league.report(detailed),
            "batters": batters,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paired_totals_only_include_reproduced_contacts_with_all_trials() {
        let out = LiftOutcome {
            batting: BattingResult::Out,
            air_catch: true,
            outfield_air_catch: true,
        };
        let hr = LiftOutcome {
            batting: BattingResult::HomeRun,
            air_catch: false,
            outfield_air_catch: false,
        };
        let mut play = LiftPlay {
            batter_id: 1,
            exit_speed_ms: 46.0,
            vertical_angle_deg: 22.0,
            backspin_rpm: -750.0,
            control: Ok(out),
            observed: Ok(out),
            published_strength: Ok(hr),
            fixed_spin_axis: Ok(out),
            combined: Ok(hr),
            line_drive_trace: None,
        };
        let mut p = Profile::default();
        p.observe(&play);
        play.control = Ok(hr);
        p.observe(&play);
        play.control = Ok(out);
        play.combined = Err("trajectory_replay_error");
        p.observe(&play);
        let r = p.report(true);
        assert_eq!(r["statuses"]["paired"], 1);
        assert_eq!(r["statuses"]["control_reproduction_mismatch"], 1);
        assert_eq!(r["statuses"]["combined:trajectory_replay_error"], 1);
        let result = &r["overall"]["trials"]["published_strength"];
        assert_eq!(result["home_runs"]["gained"], 1);
        assert_eq!(result["outfield_airborne_catches"]["lost"], 1);
        assert_eq!(result["batting_result_transitions"]["Out"]["HomeRun"], 1);
    }
}
