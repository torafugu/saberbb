//! Summarize paired center field depth trials on the same recorded launches.

use super::{
    bip_audit::{band, is_bip},
    outfield_depth_sweep::first_impact_depth,
    paired_airborne_lift::{Group, merge_counts, merge_groups},
    single_profile::is_center_hard_liner,
};
use saberbb::domain::shared::{
    game::{BattingResult, GameResult},
    game_state::{
        CENTER_FIELD_DEPTH_DELTAS_M, CenterFieldDepthPlay, CenterFieldDepthPolicyPlay, LiftOutcome,
    },
};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const TRIAL_COUNT: usize = CENTER_FIELD_DEPTH_DELTAS_M.len();
const DEPTH_EDGES_M: &[f64] = &[60.0, 70.0, 80.0, 90.0, 100.0, 110.0];

fn verified_play(
    play: &CenterFieldDepthPlay,
    recorded_result: BattingResult,
) -> Result<(LiftOutcome, [LiftOutcome; TRIAL_COUNT]), String> {
    let observed = play.observed.map_err(|error| format!("live:{error}"))?;
    if observed.batting != recorded_result {
        return Err("recorded_result_mismatch".into());
    }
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
    fn observe(
        &mut self,
        play: &CenterFieldDepthPlay,
        recorded_result: BattingResult,
        center_hard_liner: bool,
    ) {
        let pair = verified_play(play, recorded_result);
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
        // A provisional batted ball can be removed when the game enforces a balk.
        let recorded: BTreeMap<_, _> = result
            .player_battings
            .iter()
            .filter(|batting| is_bip(batting.result) || batting.result == BattingResult::HomeRun)
            .map(|batting| ((batting.count_seq, batting.batter_id), batting))
            .collect();
        for play in plays {
            let Some(batting) = recorded.get(&(play.count_seq, play.batter_id)) else {
                continue;
            };
            let center_hard_liner = is_center_hard_liner(batting);
            self.league.observe(play, batting.result, center_hard_liner);
            if let Some(batter) = self.batters.get_mut(&play.batter_id) {
                batter.observe(play, batting.result, center_hard_liner);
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

#[derive(Default, Serialize)]
struct PolicyCounts {
    batted_plays: u64,
    runs_on_batted_plays: u64,
    plays_with_runner_snapshots: u64,
    existing_runners_advancing_on_base: u64,
    bases_gained_by_existing_runners_still_on_base: u64,
}

impl PolicyCounts {
    fn observe_runners(&mut self, play: &CenterFieldDepthPolicyPlay) {
        self.plays_with_runner_snapshots += 1;
        for (base, runner) in play.runners_before.iter().enumerate() {
            let Some(runner) = runner else { continue };
            if let Some(next) = play
                .runners_after
                .iter()
                .position(|id| id.as_ref() == Some(runner))
                && next > base
            {
                self.existing_runners_advancing_on_base += 1;
                self.bases_gained_by_existing_runners_still_on_base += (next - base) as u64;
            }
        }
    }

    fn merge(&mut self, other: Self) {
        self.batted_plays += other.batted_plays;
        self.runs_on_batted_plays += other.runs_on_batted_plays;
        self.plays_with_runner_snapshots += other.plays_with_runner_snapshots;
        self.existing_runners_advancing_on_base += other.existing_runners_advancing_on_base;
        self.bases_gained_by_existing_runners_still_on_base +=
            other.bases_gained_by_existing_runners_still_on_base;
    }
}

pub(super) struct PolicyAudit(BTreeMap<i64, PolicyCounts>);

impl PolicyAudit {
    pub(super) fn new(ids: &BTreeSet<i64>) -> Self {
        Self(
            ids.iter()
                .map(|&id| (id, PolicyCounts::default()))
                .collect(),
        )
    }

    pub(super) fn observe(&mut self, plays: &[CenterFieldDepthPolicyPlay], result: &GameResult) {
        let snapshots: BTreeMap<_, _> = plays
            .iter()
            .map(|play| ((play.count_seq, play.batter_id), play))
            .collect();
        let runs: BTreeMap<_, _> = result
            .innings
            .iter()
            .flat_map(|inning| &inning.counts)
            .filter(|count| count.point > 0)
            .map(|count| (count.seq, count.point))
            .collect();
        for batting in &result.player_battings {
            if !(is_bip(batting.result) || batting.result == BattingResult::HomeRun) {
                continue;
            }
            let Some(counts) = self.0.get_mut(&batting.batter_id) else {
                continue;
            };
            counts.batted_plays += 1;
            counts.runs_on_batted_plays +=
                u64::from(runs.get(&batting.count_seq).copied().unwrap_or(0));
            if let Some(play) = snapshots.get(&(batting.count_seq, batting.batter_id)) {
                counts.observe_runners(play);
            }
        }
    }

    pub(super) fn merge(&mut self, other: Self) {
        for (id, counts) in other.0 {
            self.0.entry(id).or_default().merge(counts);
        }
    }

    pub(super) fn report(&self) -> Value {
        json!({
            "definition": "Runs on batted plays come from the final scoring count of balls in play and home runs. Runner advancement compares occupied bases before and after that play for existing runners who remain on base. Scored runners contribute to the runs count.",
            "by_batter": self.0,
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
        profile.observe(&play, BattingResult::Single, true);
        play.observed = Ok(out);
        play.control = Ok(out);
        play.alternatives = [Ok(out), Ok(double)];
        profile.observe(&play, BattingResult::Out, false);
        play.control = Ok(single);
        profile.observe(&play, BattingResult::Out, true);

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

    #[test]
    fn a_balk_replacing_the_contact_keeps_it_out_of_the_report() {
        use saberbb::domain::shared::game_stats::PlayerGameBattingMetrics;

        let ball = BattedBall::default();
        let out = LiftOutcome {
            batting: BattingResult::Out,
            air_catch: true,
            outfield_air_catch: true,
        };
        let mut result = GameResult::new(1, chrono::NaiveDate::default(), &[], &[]);
        result.add_player_batting(
            1,
            10,
            521,
            PlayerGameBattingMetrics::default(),
            ball,
            None,
            BattingResult::BalkNoStop,
        );
        let mut audit = Audit::new(&BTreeSet::from([521]));
        audit.observe(
            &[CenterFieldDepthPlay {
                count_seq: 1,
                batter_id: 521,
                ball,
                control: Ok(out),
                observed: Ok(out),
                alternatives: [Ok(out), Ok(out)],
            }],
            &result,
        );
        assert_eq!(audit.report()["league"]["statuses"], json!({}));
    }
}
