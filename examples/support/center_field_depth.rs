//! Summarize paired center field depth trials on the same recorded launches.

use super::{
    bip_audit::{band, is_bip},
    outfield_depth_sweep::first_impact_depth,
    paired_airborne_lift::{Group, merge_counts, merge_groups},
    single_profile::is_center_hard_liner,
};
use saberbb::domain::shared::{
    game::{BattingResult, GameResult},
    game_state::{CENTER_FIELD_DEPTH_DELTAS_M, CenterFieldDepthPlay, LiftOutcome},
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const TRIAL_COUNT: usize = CENTER_FIELD_DEPTH_DELTAS_M.len();
const DEPTH_EDGES_M: &[f64] = &[60.0, 70.0, 80.0, 90.0, 100.0, 110.0];

fn verified_play(
    play: &CenterFieldDepthPlay,
) -> Result<(LiftOutcome, [LiftOutcome; TRIAL_COUNT]), String> {
    let observed = play.observed.map_err(|error| format!("live:{error}"))?;
    let control = play.control.map_err(|error| format!("control:{error}"))?;
    if control != observed {
        return Err("control_reproduction_mismatch".into());
    }
    let mut alternatives = [observed; TRIAL_COUNT];
    for ((outcome, alternative), delta) in alternatives
        .iter_mut()
        .zip(play.alternatives)
        .zip(CENTER_FIELD_DEPTH_DELTAS_M)
    {
        *outcome = alternative.map_err(|error| format!("delta_{delta}_m:{error}"))?;
    }
    Ok((observed, alternatives))
}

#[derive(Default)]
struct Profile {
    statuses: BTreeMap<String, u64>,
    center_hard_liner_statuses: BTreeMap<String, u64>,
    overall: Group<TRIAL_COUNT>,
    center_hard_liners: Group<TRIAL_COUNT>,
    by_depth: BTreeMap<String, Group<TRIAL_COUNT>>,
    center_hard_liners_by_depth: BTreeMap<String, Group<TRIAL_COUNT>>,
}

impl Profile {
    fn observe(&mut self, play: &CenterFieldDepthPlay, center_hard_liner: bool) {
        let pair = verified_play(play);
        let status = pair.as_ref().map_or_else(|err| err.as_str(), |_| "paired");
        *self.statuses.entry(status.into()).or_default() += 1;
        if center_hard_liner {
            *self
                .center_hard_liner_statuses
                .entry(status.into())
                .or_default() += 1;
        }
        let Ok((before, after)) = pair else { return };
        let depth = first_impact_depth(&play.ball)
            .map(|distance| band(distance, DEPTH_EDGES_M))
            .unwrap_or_else(|| "no_ground_or_wall_contact".into());
        self.overall.observe(before, after);
        self.by_depth
            .entry(depth.clone())
            .or_default()
            .observe(before, after);
        if center_hard_liner {
            self.center_hard_liners.observe(before, after);
            self.center_hard_liners_by_depth
                .entry(depth)
                .or_default()
                .observe(before, after);
        }
    }

    fn merge(&mut self, other: Self) {
        merge_counts(&mut self.statuses, other.statuses);
        merge_counts(
            &mut self.center_hard_liner_statuses,
            other.center_hard_liner_statuses,
        );
        self.overall.merge(other.overall);
        self.center_hard_liners.merge(other.center_hard_liners);
        merge_groups(&mut self.by_depth, other.by_depth);
        merge_groups(
            &mut self.center_hard_liners_by_depth,
            other.center_hard_liners_by_depth,
        );
    }

    fn report(&self) -> Value {
        let by_depth = |groups: &BTreeMap<String, Group<TRIAL_COUNT>>| {
            groups
                .iter()
                .map(|(band, group)| (band.clone(), group.report(CENTER_FIELD_DEPTH_DELTAS_M)))
                .collect::<BTreeMap<_, _>>()
        };
        json!({
            "statuses": self.statuses,
            "center_hard_liner_statuses": self.center_hard_liner_statuses,
            "overall": self.overall.report(CENTER_FIELD_DEPTH_DELTAS_M),
            "center_hard_liners": self.center_hard_liners.report(CENTER_FIELD_DEPTH_DELTAS_M),
            "by_first_impact_depth_m": by_depth(&self.by_depth),
            "center_hard_liners_by_first_impact_depth_m": by_depth(&self.center_hard_liners_by_depth),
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
            batters: ids.iter().map(|&id| (id, Profile::default())).collect(),
        }
    }

    pub(super) fn observe(&mut self, plays: &[CenterFieldDepthPlay], result: &GameResult) {
        let center_liners: BTreeSet<_> = result
            .player_battings
            .iter()
            .filter(|batting| is_center_hard_liner(batting))
            .map(|batting| batting.count_seq)
            .collect();
        for play in plays {
            if play.observed.is_ok_and(|outcome| {
                !is_bip(outcome.batting) && outcome.batting != BattingResult::HomeRun
            }) {
                continue;
            }
            let center_hard_liner = center_liners.contains(&play.count_seq);
            self.league.observe(play, center_hard_liner);
            if let Some(batter) = self.batters.get_mut(&play.batter_id) {
                batter.observe(play, center_hard_liner);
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
            "definition": "Only center field depth changes. Deltas are relative to the +3 m outfield baseline with the middle infield 4 degrees toward second. Trials share the live launch, pre-fielding game state, and initial fielding RNG. Only the live play advances the game. The baseline cohort is scored balls in play and home runs from non-foul flights. Paired totals require control reproduction and both alternative results. First impact depth is from home plate to projected ground or wall contact without fielders. Center hard liners are the 45–50 m/s middle-direction liner cell of the singles profile.",
            "trial_center_field_depth_deltas_m": CENTER_FIELD_DEPTH_DELTAS_M,
            "first_impact_depth_edges_m": DEPTH_EDGES_M,
            "league": self.league.report(),
            "batters": self.batters.iter().map(|(&id, profile)| {
                let mut row = profile.report();
                row["batter_id"] = json!(id);
                row
            }).collect::<Vec<_>>(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use saberbb::domain::shared::ball::BattedBall;

    #[test]
    fn transition_counts_include_failed_pairs_and_both_directions_of_change() {
        let outcome = |batting| LiftOutcome {
            batting,
            air_catch: batting == BattingResult::Out,
            outfield_air_catch: batting == BattingResult::Out,
        };
        let out = outcome(BattingResult::Out);
        let single = outcome(BattingResult::Single);
        let double = outcome(BattingResult::Double);
        let mut play = CenterFieldDepthPlay {
            count_seq: 1,
            batter_id: 521,
            ball: BattedBall::default(),
            observed: Ok(single),
            control: Ok(single),
            alternatives: [Ok(out), Ok(out)],
        };
        let mut profile = Profile::default();
        profile.observe(&play, true);
        play.observed = Ok(out);
        play.control = Ok(out);
        play.alternatives = [Ok(out), Ok(double)];
        profile.observe(&play, false);
        play.control = Ok(single);
        profile.observe(&play, true);

        let report = profile.report();
        assert_eq!(report["statuses"]["control_reproduction_mismatch"], 1);
        assert_eq!(report["overall"]["paired"], 2);
        assert_eq!(report["center_hard_liners"]["paired"], 1);
        assert_eq!(
            report["overall"]["trials"]["-3"]["batting_result_transitions"]["Single"]["Out"],
            1
        );
        assert_eq!(
            report["overall"]["trials"]["-6"]["batting_result_transitions"]["Out"]["Double"],
            1
        );
    }
}
