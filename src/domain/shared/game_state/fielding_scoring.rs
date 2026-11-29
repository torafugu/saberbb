use super::{ActiveFielder, GameError, GameState, Ruling};
use crate::domain::random_provider::{FixedRng, RandomProvider};
use crate::domain::resolver::fielding_physics::{
    CatchType, FieldPlayPlayResult, FielderInterception, FieldingSelectionPath,
};
use crate::domain::resolver::fielding_resolver::{PlayContext, PlayType, evaluate_defense_play};
use crate::domain::resolver::running_resolver::{
    DoublePlayRunnerAdvanceResult, RunnerAdvanceResult, RunnersOnBase, RunnersUnsaved,
};
use crate::domain::shared::game::BattingResult;
use crate::domain::shared::game_stats::{ErrorAdvance, FieldingErrorEffect, FieldingMisplay};
use crate::domain::shared::player::{Position, RL};
use crate::domain::shared::stadium::Base;

const BASES: [Base; 4] = [Base::First, Base::Second, Base::Third, Base::Home];

#[derive(Clone, Copy)]
pub(super) struct PlayOutcome {
    pub batting_result: BattingResult,
    pub runners: RunnersUnsaved,
    runs: u8,
    outs: [Option<i64>; 2],
    force_out: bool,
}

impl PlayOutcome {
    pub(super) fn in_play(
        first: &RunnerAdvanceResult,
        second: Option<&DoublePlayRunnerAdvanceResult>,
    ) -> Self {
        let first_out = retired_runner(first.ruling, first.target_runner.map(|runner| runner.id));
        let second_out = second.and_then(|play| {
            retired_runner(play.ruling, play.target_runner.map(|runner| runner.id))
        });
        Self {
            batting_result: second.map_or(first.batting_result, |play| play.batting_result),
            runners: second.map_or(first.unsaved_runners, |play| play.unsaved_runners),
            runs: first.runs_scored,
            outs: [first_out, second_out],
            force_out: (first_out.is_some() && first.play_type == PlayType::ForcePlay)
                || second_out.is_some(),
        }
    }

    fn destinations(&self, before: &RunnersOnBase) -> [Option<usize>; 4] {
        let mut runs_left = self.runs;
        runner_ids(before).map(|id| {
            let id = id?;
            if self.outs.contains(&Some(id)) {
                return None;
            }
            if let Some(index) = BASES[..3]
                .iter()
                .position(|base| self.runners.runner_id_on(*base) == Some(id))
            {
                return Some(index);
            }
            // The running resolver stores occupied bases and a run count. Unaccounted
            // runners who scored crossed home in order from the lead runner back.
            if runs_left > 0 {
                runs_left -= 1;
                return Some(3);
            }
            None
        })
    }
}

fn retired_runner(ruling: Ruling, runner: Option<i64>) -> Option<i64> {
    (ruling == Ruling::Out).then_some(runner).flatten()
}

fn runner_ids(before: &RunnersOnBase) -> [Option<i64>; 4] {
    [
        before.runner_3rd,
        before.runner_2nd,
        before.runner_1st,
        before.batter_runner,
    ]
    .map(|runner| runner.map(|runner| runner.id))
}

fn error_effect(
    before: &RunnersOnBase,
    outs_before: u8,
    ordinary: PlayOutcome,
    actual: PlayOutcome,
) -> Option<FieldingErrorEffect> {
    let actual_outs = actual.outs.iter().flatten().count();
    let ordinary_outs = ordinary.outs.iter().flatten().count();
    // A fumble recovered in time for a force at any base does not earn an error.
    if actual.force_out && actual_outs >= ordinary_outs {
        return None;
    }
    let actual_inning_ended = outs_before as usize + actual_outs >= 3;
    let ids = runner_ids(before);
    let ordinary_destinations = ordinary.destinations(before);
    let actual_destinations = actual.destinations(before);
    let ordinary_runs = if outs_before as usize + ordinary_outs >= 3 {
        0
    } else {
        ordinary.runs
    };
    let mut effect = FieldingErrorEffect {
        runs_scored_on_error: actual.runs.saturating_sub(ordinary_runs),
        ..Default::default()
    };
    for (index, runner_id) in ids.into_iter().enumerate() {
        let (Some(runner_id), Some(actual_base)) = (runner_id, actual_destinations[index]) else {
            continue;
        };
        if actual_inning_ended && BASES[actual_base] != Base::Home {
            continue;
        }
        if ordinary.outs.contains(&Some(runner_id)) {
            effect.missed_outs.push(runner_id);
        } else if let Some(ordinary_base) = ordinary_destinations[index]
            && ordinary_base < actual_base
            && outs_before as usize + ordinary_outs < 3
        {
            effect.additional_advances.push(ErrorAdvance {
                runner_id,
                ordinary_base: BASES[ordinary_base],
                actual_base: BASES[actual_base],
            });
        }
    }
    (!effect.missed_outs.is_empty()
        || !effect.additional_advances.is_empty()
        || effect.runs_scored_on_error > 0)
        .then_some(effect)
}

fn hit_bases(result: BattingResult) -> u8 {
    match result {
        BattingResult::Single => 1,
        BattingResult::Double => 2,
        BattingResult::Triple => 3,
        _ => 0,
    }
}

fn score_batting_result(
    ordinary: BattingResult,
    actual: BattingResult,
    missed_out: bool,
) -> BattingResult {
    let ordinary_bases = hit_bases(ordinary);
    if missed_out
        && ordinary_bases == 0
        && (hit_bases(actual) > 0 || actual == BattingResult::FieldersChoice)
    {
        BattingResult::ReachedOnError
    } else if ordinary_bases > 0 && ordinary_bases < hit_bases(actual) {
        ordinary
    } else {
        actual
    }
}

pub(super) fn dropped_foul(fielding: &FieldPlayPlayResult<'_>) -> Option<Vec<FieldingMisplay>> {
    let attempt = &fielding.primary_interception;
    let kind = attempt.error_type?;
    if !attempt.ordinary_ball()?.is_fly_catch {
        return None;
    }
    Some(vec![FieldingMisplay {
        fielder_id: attempt.fielder.id,
        position: attempt.fielder.position,
        kind,
        error: Some(FieldingErrorEffect {
            extended_at_bat: true,
            ..Default::default()
        }),
    }])
}

impl GameState {
    fn ordinary_fielding_outcome(
        &self,
        attempt: &FielderInterception<'_>,
        selection_path: FieldingSelectionPath,
        fielders: &[ActiveFielder],
        before: &RunnersOnBase,
        batting_side: RL,
        outs_before: u8,
        replay_rng: Option<&dyn RandomProvider>,
    ) -> Result<Option<PlayOutcome>, GameError> {
        let Some(ball) = attempt.ordinary_ball() else {
            return Ok(None);
        };
        let ctx = PlayContext {
            runners: before,
            fielders,
            try_catch_fielder: attempt.fielder,
            fielded_ball: &ball,
        };
        let mut rng = replay_rng
            .and_then(RandomProvider::fork)
            .unwrap_or_else(|| Box::new(FixedRng::new(0.5)));
        if ball.is_fly_catch {
            let batter = before.batter_runner.map(|runner| runner.id);
            let mut outcome = PlayOutcome {
                batting_result: BattingResult::Out,
                runners: before.current_runners(),
                runs: 0,
                outs: [batter, None],
                force_out: false,
            };
            if outs_before < 2
                && ball.fielded_by.is_outfielder()
                && (before.has_runner_on(Base::Second) || before.has_runner_on(Base::Third))
            {
                let defense = evaluate_defense_play(&ctx, rng.as_mut())?;
                let tag_up = before.after_tagup(&defense)?;
                outcome.runners = tag_up.unsaved_runners;
                outcome.runs = tag_up.runs_scored;
                outcome.outs[1] =
                    retired_runner(tag_up.ruling, tag_up.target_runner.map(|runner| runner.id));
            }
            return Ok(Some(outcome));
        }

        let mut diagnostics = attempt.diagnostics(selection_path);
        diagnostics.error_type = None;
        diagnostics.catch_time_sec = ball.time_to_field;
        if diagnostics.catch_type == CatchType::Fumble {
            diagnostics.catch_type = CatchType::BounceCatch;
        }
        if ball.fielded_by == Position::RF && diagnostics.catch_type == CatchType::BounceCatch {
            diagnostics.right_field_first_base = super::right_field_first_snapshot(fielders, &ball);
        }
        let (_, result) =
            Self::resolve_ball_in_play(rng.as_mut(), before, &ctx, batting_side, diagnostics)?;
        let result =
            Self::right_field_first_outcome(&ctx, batting_side, diagnostics, &result, outs_before)?
                .map_or(result, |(_, result)| result);
        Ok(Some(PlayOutcome::in_play(&result, None)))
    }

    pub(super) fn score_fielding_misplays(
        &self,
        fielding: &FieldPlayPlayResult<'_>,
        ctx: &PlayContext<'_>,
        batting_side: RL,
        outs_before: u8,
        replay_rng: Option<&dyn RandomProvider>,
        actual: PlayOutcome,
    ) -> (BattingResult, Option<Vec<FieldingMisplay>>) {
        let mut reference = actual;
        let mut batting_result = actual.batting_result;
        let mut misplays = Vec::new();
        // Remove later mistakes first so a covering fielder is only charged for
        // what happened after the ball was already past the initial fielder.
        let primary_path = if fielding.covering_interception.is_some() {
            FieldingSelectionPath::Interception
        } else {
            fielding.selection_path
        };
        let attempts = fielding
            .covering_interception
            .iter()
            .map(|attempt| (attempt, FieldingSelectionPath::Covering))
            .chain(std::iter::once((
                &fielding.primary_interception,
                primary_path,
            )));
        for (attempt, selection_path) in attempts {
            let Some(kind) = attempt.error_type else {
                continue;
            };
            let ordinary = match self.ordinary_fielding_outcome(
                attempt,
                selection_path,
                ctx.fielders,
                ctx.runners,
                batting_side,
                outs_before,
                replay_rng,
            ) {
                Ok(ordinary) => ordinary.unwrap_or(reference),
                Err(error) => {
                    tracing::debug!(fielder_id = attempt.fielder.id, %error, "Could not replay ordinary fielding");
                    reference
                }
            };
            let error = error_effect(ctx.runners, outs_before, ordinary, reference);
            if let Some(effect) = &error {
                batting_result = score_batting_result(
                    ordinary.batting_result,
                    batting_result,
                    !effect.missed_outs.is_empty(),
                );
            }
            reference = ordinary;
            misplays.push(FieldingMisplay {
                fielder_id: attempt.fielder.id,
                position: attempt.fielder.position,
                kind,
                error,
            });
        }
        misplays.reverse();
        (batting_result, (!misplays.is_empty()).then_some(misplays))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::resolver::fielding_resolver::process_fielding;
    use crate::domain::shared::ball::{BattedBall, OutboundResult};
    use crate::domain::shared::game_state::ActiveRunner;
    use crate::domain::shared::player::{FielderType, RunningSkills};
    use crate::domain::test_support::fielder_info;
    use crate::domain::util::PolarPosition;

    fn runner(id: i64) -> ActiveRunner {
        ActiveRunner {
            id,
            skills: RunningSkills {
                speed: 7.0,
                lead_distance: 0.0,
                start_reaction: 0.0,
            },
        }
    }

    #[test]
    fn a_missed_out_and_an_extra_base_produce_different_batting_results() {
        let batter = runner(1);
        let before = RunnersOnBase {
            batter_runner: Some(batter),
            ..Default::default()
        };
        let clean_out = PlayOutcome {
            batting_result: BattingResult::Out,
            runners: RunnersUnsaved::default(),
            runs: 0,
            outs: [Some(batter.id), None],
            force_out: true,
        };
        let safe_at_first = PlayOutcome {
            batting_result: BattingResult::Single,
            runners: RunnersUnsaved {
                runner_1st: Some(batter),
                ..Default::default()
            },
            outs: [None; 2],
            force_out: false,
            ..clean_out
        };
        let effect = error_effect(&before, 0, clean_out, safe_at_first).unwrap();
        assert_eq!(effect.missed_outs, [batter.id]);
        assert!(effect.additional_advances.is_empty());
        assert_eq!(
            score_batting_result(clean_out.batting_result, safe_at_first.batting_result, true),
            BattingResult::ReachedOnError,
        );

        let safe_at_second = PlayOutcome {
            batting_result: BattingResult::Double,
            runners: RunnersUnsaved {
                runner_2nd: Some(batter),
                ..Default::default()
            },
            ..safe_at_first
        };
        let effect = error_effect(&before, 0, safe_at_first, safe_at_second).unwrap();
        assert!(effect.missed_outs.is_empty());
        let [advance] = effect.additional_advances.as_slice() else {
            panic!("expected one extra base")
        };
        assert_eq!(
            (
                advance.runner_id,
                advance.ordinary_base,
                advance.actual_base
            ),
            (batter.id, Base::First, Base::Second)
        );
        assert_eq!(
            score_batting_result(
                safe_at_first.batting_result,
                safe_at_second.batting_result,
                false
            ),
            BattingResult::Single,
        );
        assert!(error_effect(&before, 0, safe_at_first, safe_at_first).is_none());
    }

    #[test]
    fn recovery_for_a_force_out_does_not_charge_a_handling_error() {
        let batter = runner(1);
        let lead = runner(2);
        let before = RunnersOnBase {
            batter_runner: Some(batter),
            runner_1st: Some(lead),
            ..Default::default()
        };
        let ordinary = PlayOutcome {
            batting_result: BattingResult::Out,
            runners: RunnersUnsaved {
                runner_2nd: Some(lead),
                ..Default::default()
            },
            runs: 0,
            outs: [Some(batter.id), None],
            force_out: true,
        };
        let recovery = PlayOutcome {
            runners: RunnersUnsaved {
                runner_1st: Some(batter),
                ..Default::default()
            },
            outs: [Some(lead.id), None],
            ..ordinary
        };
        assert!(error_effect(&before, 0, ordinary, recovery).is_none());
    }

    #[test]
    fn a_dropped_foul_fly_extends_the_plate_appearance() {
        let mut fielder =
            ActiveFielder::new(Position::RF, 20, fielder_info(FielderType::Outfielder));
        fielder.polar_position = PolarPosition::new(75.0, 55.0);
        let ball = BattedBall {
            launch_speed: 120.0,
            launch_angle: 35.0,
            final_position: PolarPosition::new(80.0, 55.0),
            max_height: 35.0,
            total_time: 3.0,
            outbound_result: OutboundResult::InField,
            ..BattedBall::default()
        };
        let fielders = [fielder];
        let play = process_fielding(&mut FixedRng::new(0.0), &fielders, &ball).unwrap();
        assert!(ball.is_foul());
        assert!(!play.result().ball().is_fly_catch);
        let misplays = dropped_foul(&play).unwrap();
        assert_eq!(misplays[0].fielder_id, 20);
        assert!(misplays[0].error.as_ref().unwrap().extended_at_bat);
    }
}
