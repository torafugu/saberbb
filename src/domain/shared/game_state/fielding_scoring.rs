use super::{ActiveFielder, GameError, GameState, MAX_OUT, Ruling};
use crate::domain::random_provider::{FixedRng, RandomProvider};
use crate::domain::resolver::fielding_physics::{
    CatchType, FieldError, FieldPlayPlayResult, FielderInterception, FieldingSelectionPath,
};
use crate::domain::resolver::fielding_resolver::{
    PlayContext, PlayType, ThrowLeg, ThrowPlan, evaluate_defense_play, plan_retouch_after_catch,
};
use crate::domain::resolver::running_resolver::{
    DoublePlayRunnerAdvanceResult, RunnerAdvanceResult, RunnersOnBase, RunnersUnsaved,
};
use crate::domain::shared::game::BattingResult;
use crate::domain::shared::game_stats::{
    ErrorAdvance, FieldingCredit, FieldingErrorEffect, FieldingMisplay, ThrowMisplayDetails,
    TouchMisplayDetails,
};
use crate::domain::shared::player::{Position, RL};
use crate::domain::shared::stadium::Base;

const BASES: [Base; 4] = [Base::First, Base::Second, Base::Third, Base::Home];

#[derive(Clone, Copy)]
pub(super) struct PlayOutcome {
    pub batting_result: BattingResult,
    pub runners: RunnersUnsaved,
    pub runs: u8,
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
            runs: first.runs_scored + second.map_or(0, |play| play.runs_scored),
            outs: [first_out, second_out],
            force_out: (first_out.is_some() && first.play_type == PlayType::ForcePlay)
                || (second_out.is_some()
                    && second.is_some_and(|play| play.play_type == PlayType::ForcePlay)),
        }
    }

    pub(super) fn ground_ball(
        first: &RunnerAdvanceResult,
        second: Option<&DoublePlayRunnerAdvanceResult>,
        outs_before: u8,
        runners: &RunnersOnBase,
    ) -> Result<Self, GameError> {
        let mut outcome = Self::in_play(first, second);
        if outs_before + 1 == MAX_OUT
            && outcome.outs[0].is_some()
            && first.play_type == PlayType::ForcePlay
        {
            outcome.runs = 0;
        }
        if let Some(second) = second
            && outs_before + 2 == MAX_OUT
            && outcome.outs.iter().all(Option::is_some)
            && outcome.runs > 0
            && (second.play_type == PlayType::ForcePlay
                || runners.total_runner_time(Base::Third, Base::Home)? >= second.defense_time)
        {
            outcome.runs = 0;
        }
        Ok(outcome)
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

#[derive(Clone, Copy)]
pub(super) struct ThrowMisplay {
    leg: ThrowLeg,
    kind: FieldError,
    previous_throwers: [Option<FieldingCredit>; 2],
    preparation_margin_sec: Option<f64>,
    pub delay_sec: f64,
}

fn throwing_error_probability(leg: ThrowLeg, preparation_margin_sec: Option<f64>) -> f64 {
    let distance_risk = 0.002 + 0.00015 * leg.distance_m.clamp(0.0, 100.0);
    let pressure = preparation_margin_sec.map_or(0.0, |margin| {
        let window = (0.65 * leg.thrower_prep_sec).clamp(0.15, 0.65);
        // The throw is most rushed near a runner's deadline. With time to spare,
        // or once the out is clearly beyond reach, a fielder can use a normal release.
        (1.0 - margin.abs() / window).clamp(0.0, 1.0)
    });
    distance_risk * (1.0 + 1.5 * pressure)
}

impl ThrowMisplay {
    // A clean throw leaves a uniform draw for the putout attempt at the end of the chain.
    fn sample(
        legs: impl IntoIterator<Item = ThrowLeg>,
        preparation_margin_sec: Option<f64>,
        rng: &mut dyn RandomProvider,
    ) -> Result<Option<f64>, Self> {
        let preparation_margin_sec = preparation_margin_sec.filter(|margin| margin.is_finite());
        let mut previous_throwers = [None; 2];
        let mut clean_draw = None;
        for leg in legs {
            let distance = leg.distance_m.clamp(0.0, 100.0);
            let throwing = throwing_error_probability(leg, preparation_margin_sec);
            let draw = rng.random();
            let (kind, delay_sec) = if draw < throwing {
                // Recovery includes collecting the loose ball and completing the play.
                let delay = 0.7 + (0.8 + distance * 0.02) * (1.0 - draw / throwing);
                (FieldError::Throwing, delay)
            } else {
                // Reuse the remaining interval to sample reception after an accurate throw.
                let receiving = 0.001 + 0.06 * (1.0 - leg.receiver_catching.clamp(0.0, 1.0));
                let draw = (draw - throwing) / (1.0 - throwing);
                if draw >= receiving {
                    previous_throwers = [previous_throwers[1], Some(leg.thrower)];
                    clean_draw = Some((draw - receiving) / (1.0 - receiving));
                    continue;
                }
                (
                    FieldError::Receiving,
                    0.45 + 1.35 * (1.0 - draw / receiving),
                )
            };
            return Err(Self {
                leg,
                kind,
                delay_sec,
                previous_throwers,
                preparation_margin_sec,
            });
        }
        Ok(clean_draw)
    }

    pub(super) fn score(
        self,
        before: &RunnersOnBase,
        outs_before: u8,
        ordinary: PlayOutcome,
        actual: PlayOutcome,
        target: Base,
        after_first_out: bool,
    ) -> FieldingMisplay {
        let receiving = self.kind == FieldError::Receiving;
        let rule = if receiving {
            ErrorRule::Fielding
        } else if after_first_out {
            ErrorRule::ExtraBasesOnly(target)
        } else {
            ErrorRule::Throw
        };
        let charged_to = if receiving {
            self.leg.receiver
        } else {
            self.leg.thrower
        };
        let mut error = error_effect_for_rule(before, outs_before, ordinary, actual, rule);
        if receiving {
            credit_missed_putout(
                &mut error,
                charged_to,
                self.previous_throwers.into_iter().flatten().chain([self.leg.thrower]),
                after_first_out && ordinary.batting_result == BattingResult::DoublePlay,
            );
        }
        FieldingMisplay {
            fielder_id: charged_to.fielder_id,
            position: charged_to.position,
            kind: self.kind,
            error,
            throw: Some(ThrowMisplayDetails {
                distance_m: self.leg.distance_m,
                recovery_delay_sec: self.delay_sec,
                target_base: target,
                preparation_margin_sec: self.preparation_margin_sec,
                thrower: receiving.then_some(self.leg.thrower),
            }),
            touch: None,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum DefenseMisplay {
    Throw(ThrowMisplay),
    Touch {
        fielder: FieldingCredit,
        kind: FieldError,
        delay_sec: f64,
        throws: ThrowPlan,
    },
}

impl DefenseMisplay {
    pub(super) fn sample(
        throws: ThrowPlan,
        ruling: Ruling,
        play_type: PlayType,
        fielder: FieldingCredit,
        preparation_margin_sec: Option<f64>,
        rng: &mut dyn RandomProvider,
    ) -> Option<Self> {
        let clean_draw =
            match ThrowMisplay::sample(throws.into_iter().flatten(), preparation_margin_sec, rng) {
                Ok(draw) => draw,
                Err(misplay) => return Some(Self::Throw(misplay)),
            };
        let (kind, probability, retry_min, retry_span) = match (ruling, play_type) {
            (Ruling::Out, PlayType::ForcePlay | PlayType::RetouchPlay) => {
                (FieldError::MissedBaseTouch, 0.0015, 0.20, 0.50)
            }
            (Ruling::Out, PlayType::TouchPlay) => (FieldError::MissedTag, 0.0040, 0.25, 0.80),
            _ => return None,
        };
        // Use the remaining interval after a clean reception. A self-play has no throw draw.
        let draw = clean_draw.unwrap_or_else(|| rng.random());
        (draw < probability).then(|| Self::Touch {
            fielder,
            kind,
            delay_sec: retry_min + retry_span * (1.0 - draw / probability),
            throws,
        })
    }

    pub(super) fn delay_sec(self) -> f64 {
        match self {
            Self::Throw(misplay) => misplay.delay_sec,
            Self::Touch { delay_sec, .. } => delay_sec,
        }
    }

    pub(super) fn failed_thrower(self) -> Option<FieldingCredit> {
        match self {
            Self::Throw(miss) => Some(miss.leg.thrower),
            Self::Touch { .. } => None,
        }
    }

    pub(super) fn ball_is_loose(self) -> bool {
        matches!(self, Self::Throw(_))
    }

    pub(super) fn score(
        self,
        before: &RunnersOnBase,
        outs_before: u8,
        ordinary: PlayOutcome,
        actual: PlayOutcome,
        target: Base,
        after_first_out: bool,
    ) -> FieldingMisplay {
        match self {
            Self::Throw(misplay) => misplay.score(
                before,
                outs_before,
                ordinary,
                actual,
                target,
                after_first_out,
            ),
            Self::Touch {
                fielder,
                kind,
                delay_sec,
                throws,
            } => {
                let mut error = error_effect(before, outs_before, ordinary, actual);
                credit_missed_putout(
                    &mut error,
                    fielder,
                    throws.into_iter().flatten().map(|leg| leg.thrower),
                    after_first_out && ordinary.batting_result == BattingResult::DoublePlay,
                );
                FieldingMisplay {
                    fielder_id: fielder.fielder_id,
                    position: fielder.position,
                    kind,
                    error,
                    throw: None,
                    touch: Some(TouchMisplayDetails {
                        retry_delay_sec: delay_sec,
                        target_base: target,
                    }),
                }
            }
        }
    }
}

fn credit_missed_putout(
    error: &mut Option<FieldingErrorEffect>,
    fielder: FieldingCredit,
    throwers: impl IntoIterator<Item = FieldingCredit>,
    prevented_double_play: bool,
) {
    let Some(effect) = error
        .as_mut()
        .filter(|effect| !effect.missed_outs.is_empty())
    else {
        return;
    };
    for thrower in throwers {
        if thrower.fielder_id != fielder.fielder_id && !effect.assists.contains(&thrower) {
            effect.assists.push(thrower);
        }
    }
    effect.prevented_double_play = prevented_double_play;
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
    error_effect_for_rule(before, outs_before, ordinary, actual, ErrorRule::Fielding)
}

#[derive(Clone, Copy)]
enum ErrorRule {
    Fielding,
    Throw,
    ExtraBasesOnly(Base),
}

fn error_effect_for_rule(
    before: &RunnersOnBase,
    outs_before: u8,
    ordinary: PlayOutcome,
    actual: PlayOutcome,
    rule: ErrorRule,
) -> Option<FieldingErrorEffect> {
    let actual_outs = actual.outs.iter().flatten().count();
    let ordinary_outs = ordinary.outs.iter().flatten().count();
    // A fumble recovered in time for a force at any base does not earn an error.
    if matches!(rule, ErrorRule::Fielding) && actual.force_out && actual_outs >= ordinary_outs {
        return None;
    }
    let actual_inning_ended = outs_before as usize + actual_outs >= 3;
    let ids = runner_ids(before);
    let ordinary_destinations = ordinary.destinations(before);
    let actual_destinations = actual.destinations(before);
    let ordinary_runs = if !matches!(rule, ErrorRule::ExtraBasesOnly(_))
        && outs_before as usize + ordinary_outs >= 3
        && ordinary.batting_result != BattingResult::DoublePlay
    {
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
        let ordinary_base = if let (true, ErrorRule::ExtraBasesOnly(target)) =
            (ordinary.outs.contains(&Some(runner_id)), rule)
        {
            BASES.iter().position(|base| *base == target)
        } else {
            ordinary_destinations[index]
        };
        if ordinary.outs.contains(&Some(runner_id)) && !matches!(rule, ErrorRule::ExtraBasesOnly(_))
        {
            effect.missed_outs.push(runner_id);
        } else if let Some(ordinary_base) = ordinary_base
            && ordinary_base < actual_base
            && (outs_before as usize + ordinary_outs < 3
                || matches!(rule, ErrorRule::ExtraBasesOnly(_)))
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

pub(super) fn score_batting_result(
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
        throw: None,
        touch: None,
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
            if before.hit_and_run_head_start > 0.0
                && outs_before < 2
                && let Some((_, retouch, _)) = plan_retouch_after_catch(&ctx)?
            {
                outcome.runners = retouch.unsaved_runners;
                outcome.outs[1] = retouch.target_runner.map(|runner| runner.id);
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
        let (_, result, _, _) = Self::resolve_ball_in_play(
            rng.as_mut(),
            &ctx,
            batting_side,
            outs_before,
            diagnostics,
            self.offense_extra_base_policy(),
            None,
        )?;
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
                throw: None,
                touch: None,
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
                extra_base_tendency: Default::default(),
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
    fn tight_runner_deadlines_raise_throwing_risk_at_the_same_distance() {
        let leg = ThrowLeg {
            from: Default::default(),
            to: Default::default(),
            thrower: FieldingCredit {
                fielder_id: 5,
                position: Position::TB,
            },
            receiver: FieldingCredit {
                fielder_id: 3,
                position: Position::FB,
            },
            receiver_catching: 1.0,
            distance_m: 34.0,
            thrower_prep_sec: 0.60,
        };
        for margin in [None, Some(f64::NAN), Some(0.55), Some(-0.55)] {
            assert!(ThrowMisplay::sample([leg], margin, &mut FixedRng::new(0.012)).is_ok());
        }
        for margin in [0.05, -0.05] {
            let miss =
                ThrowMisplay::sample([leg], Some(margin), &mut FixedRng::new(0.012)).unwrap_err();
            assert_eq!(miss.kind, FieldError::Throwing);
            assert_eq!(miss.preparation_margin_sec, Some(margin));
        }
    }

    #[test]
    fn a_relay_error_is_charged_to_the_leg_that_missed() {
        let right = FieldingCredit {
            fielder_id: 5,
            position: Position::RF,
        };
        let short = FieldingCredit {
            fielder_id: 6,
            position: Position::SS,
        };
        let catcher = FieldingCredit {
            fielder_id: 7,
            position: Position::C,
        };
        let legs = [
            ThrowLeg {
                from: Default::default(),
                to: Default::default(),
                thrower: right,
                receiver: short,
                receiver_catching: 1.0,
                distance_m: 15.0,
                thrower_prep_sec: 0.60,
            },
            ThrowLeg {
                from: Default::default(),
                to: Default::default(),
                thrower: short,
                receiver: catcher,
                receiver_catching: 1.0,
                distance_m: 40.0,
                thrower_prep_sec: 0.60,
            },
        ];
        let miss = ThrowMisplay::sample(legs, None, &mut FixedRng::new(0.006)).unwrap_err();
        assert_eq!(miss.kind, FieldError::Throwing);
        assert_eq!(miss.leg.thrower, short);
        assert!(miss.delay_sec > 0.0);
        assert!(matches!(
            ThrowMisplay::sample([], None, &mut FixedRng::new(0.0)),
            Ok(None)
        ));

        let lead = runner(1);
        let before = RunnersOnBase {
            runner_3rd: Some(lead),
            ..Default::default()
        };
        let clean = PlayOutcome {
            batting_result: BattingResult::Out,
            runners: RunnersUnsaved::default(),
            runs: 0,
            outs: [Some(lead.id), None],
            force_out: false,
        };
        let safe = PlayOutcome {
            runs: 1,
            outs: [None, None],
            ..clean
        };
        for (draw, receiver, assists) in [
            (0.0045, short, vec![right]),
            (0.0085, catcher, vec![right, short]),
        ] {
            let drop = ThrowMisplay::sample(legs, None, &mut FixedRng::new(draw)).unwrap_err();
            let misplay = drop.score(&before, 1, clean, safe, Base::Home, false);
            assert_eq!(misplay.kind, FieldError::Receiving);
            assert_eq!(misplay.fielder_id, receiver.fielder_id);
            assert_eq!(misplay.throw.unwrap().thrower, assists.last().copied());
            assert_eq!(misplay.error.unwrap().assists, assists);
        }
    }

    #[test]
    fn last_double_play_throw_and_reception_have_different_scoring() {
        let batter = runner(1);
        let lead = runner(2);
        let before = RunnersOnBase {
            batter_runner: Some(batter),
            runner_1st: Some(lead),
            ..Default::default()
        };
        let clean = PlayOutcome {
            batting_result: BattingResult::DoublePlay,
            runners: RunnersUnsaved::default(),
            runs: 0,
            outs: [Some(lead.id), Some(batter.id)],
            force_out: true,
        };
        let miss = ThrowMisplay {
            leg: ThrowLeg {
                from: Default::default(),
                to: Default::default(),
                thrower: FieldingCredit {
                    fielder_id: 6,
                    position: Position::SS,
                },
                receiver: FieldingCredit {
                    fielder_id: 7,
                    position: Position::FB,
                },
                receiver_catching: 1.0,
                distance_m: 27.4,
                thrower_prep_sec: 0.60,
            },
            kind: FieldError::Throwing,
            previous_throwers: [None; 2],
            preparation_margin_sec: None,
            delay_sec: 2.0,
        };
        let at_first = PlayOutcome {
            batting_result: BattingResult::Out,
            runners: RunnersUnsaved {
                runner_1st: Some(batter),
                ..Default::default()
            },
            outs: [Some(lead.id), None],
            ..clean
        };
        assert!(
            miss.score(&before, 1, clean, at_first, Base::First, true)
                .error
                .is_none()
        );
        let at_second = PlayOutcome {
            runners: RunnersUnsaved {
                runner_2nd: Some(batter),
                ..Default::default()
            },
            ..at_first
        };
        let effect = miss
            .score(&before, 1, clean, at_second, Base::First, true)
            .error
            .unwrap();
        assert!(effect.missed_outs.is_empty());
        assert_eq!(effect.additional_advances[0].actual_base, Base::Second);

        let drop = ThrowMisplay {
            kind: FieldError::Receiving,
            ..miss
        };
        let misplay = drop.score(&before, 1, clean, at_first, Base::First, true);
        assert_eq!(misplay.fielder_id, miss.leg.receiver.fielder_id);
        let effect = misplay.error.unwrap();
        assert_eq!(effect.missed_outs, [batter.id]);
        assert_eq!(effect.assists, [miss.leg.thrower]);
        assert!(effect.prevented_double_play);
        assert!(
            drop.score(&before, 1, clean, clean, Base::First, true)
                .error
                .is_none()
        );

        let retry = DefenseMisplay::sample(
            [Some(miss.leg), None, None],
            Ruling::Out,
            PlayType::ForcePlay,
            miss.leg.receiver,
            None,
            &mut FixedRng::new(0.0076),
        )
        .unwrap();
        assert!(!retry.ball_is_loose());
        let misplay = retry.score(&before, 1, clean, at_first, Base::First, true);
        assert_eq!(misplay.kind, FieldError::MissedBaseTouch);
        assert_eq!(misplay.fielder_id, miss.leg.receiver.fielder_id);
        assert_eq!(misplay.touch.unwrap().target_base, Base::First);
        let effect = misplay.error.unwrap();
        assert_eq!(effect.missed_outs, [batter.id]);
        assert_eq!(effect.assists, [miss.leg.thrower]);
        assert!(effect.prevented_double_play);
        assert!(
            retry
                .score(&before, 1, clean, clean, Base::First, true)
                .error
                .is_none()
        );
    }

    #[test]
    fn a_tag_miss_requires_an_out_opportunity_and_does_not_imply_a_throw() {
        let fielder = FieldingCredit {
            fielder_id: 7,
            position: Position::C,
        };
        let tag = |ruling| {
            DefenseMisplay::sample(
                [None; 3],
                ruling,
                PlayType::TouchPlay,
                fielder,
                None,
                &mut FixedRng::new(0.0),
            )
        };
        assert!(tag(Ruling::Safe).is_none());
        let retry = tag(Ruling::Out).unwrap();
        let lead = runner(1);
        let before = RunnersOnBase {
            runner_3rd: Some(lead),
            ..Default::default()
        };
        let ordinary = PlayOutcome {
            batting_result: BattingResult::Out,
            runners: RunnersUnsaved::default(),
            runs: 0,
            outs: [Some(lead.id), None],
            force_out: false,
        };
        let actual = PlayOutcome {
            runs: 1,
            outs: [None, None],
            ..ordinary
        };
        let misplay = retry.score(&before, 1, ordinary, actual, Base::Home, false);
        assert_eq!(misplay.kind, FieldError::MissedTag);
        assert_eq!(misplay.fielder_id, fielder.fielder_id);
        assert!(misplay.throw.is_none());
        let effect = misplay.error.unwrap();
        assert_eq!(effect.runs_scored_on_error, 1);
        assert!(effect.assists.is_empty());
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
