use super::fielding_config::*;
use super::fielding_formation::FieldingFormation;
use super::running_resolver::{
    DoublePlayRunnerAdvanceResult, OutfieldRunningPlan, RunnerAdvanceResult, RunnersOnBase,
    outfield::DESTINATIONS,
};
use super::throw_target_rules::*;
use crate::domain::random_provider::RandomProvider;
use crate::domain::resolver::fielding_physics::{
    FieldError, FieldPlayPlayResult, FielderCandidateDiagnostics, FielderInterception,
    FieldingSelectionPath, evaluate_airborne_interception,
    evaluate_fielder_interception_with_diagnostics, evaluate_final_pickup,
    evaluate_final_pickup_after, probe_airborne_catches, probe_airborne_catches_coarse,
};
use crate::domain::resolver::fielding_timing::DefenseTimeCalculator;
use crate::domain::shared::ball::{BattedBall, FieldedBall, OutboundResult, TrajectoryType};
use crate::domain::shared::game_state::{ActiveFielder, GameError, Ruling};
use crate::domain::shared::game_stats::FieldingCredit;
use crate::domain::shared::player::{CatcherInfo, PitcherInfo, Position, RL};
use crate::domain::shared::stadium::Base;
use crate::domain::strategy::baserunning_strategy::ExtraBaseTendency;
use crate::domain::util::{PolarPosition, calculate_polar_distance};
use crate::t;
use serde::{Deserialize, Serialize};
use std::fmt::Debug;
use strum_macros::{AsRefStr, EnumString};

pub(crate) fn find_fielder_by_position(
    fielders: &[ActiveFielder],
    position: Position,
) -> Result<&ActiveFielder, GameError> {
    let fielder = fielders
        .iter()
        .find(|i| i.is(position))
        .map(|i| i)
        .ok_or_else(|| GameError::NoPlayerFor(position.to_string()))?;

    Ok(fielder)
}

// CONSTRAINT: Thrower must throw to another base in case double play
fn double_play_defense_play(
    ctx: &PlayContext,
    first_play: &DefensePlayResult,
    double_play_throw_target: &MultiPlayThrowTarget,
) -> Result<DoublePlayDefensePlayResult, GameError> {
    let thrower = find_fielder_by_position(
        ctx.fielders,
        double_play_throw_target.thrower_fielder_position,
    )?;
    let turns_at_second = double_play_throw_target.from_base == Base::Second
        && double_play_throw_target.to_base == Base::First;
    let turns_at_third = double_play_throw_target.from_base == Base::Third
        && first_play.play_type == PlayType::ForcePlay;
    let uses_cover_timing = turns_at_second || turns_at_third;
    let final_position = if uses_cover_timing
        && double_play_throw_target.to_base == Base::First
        && ctx.try_catch_fielder.position == Position::FB
    {
        Position::P
    } else {
        double_play_throw_target.final_fielder_position
    };
    let final_fielder = find_fielder_by_position(ctx.fielders, final_position)?;

    let calculator = DefenseTimeCalculator::default();

    let mut defense_time = calculator.multi_play_throw_time(
        thrower,
        double_play_throw_target.from_base,
        double_play_throw_target.to_base,
    )?;
    if uses_cover_timing {
        let first_play_time = first_play.defense_time;
        if thrower.position != ctx.try_catch_fielder.position {
            let cover_arrival =
                calculator.cover_arrival_time(thrower, double_play_throw_target.from_base);
            // Footwork can begin before receiving the ball. Reserve at least half
            // of the usual preparation time for the transfer and release.
            let prepared =
                (first_play_time - cover_arrival).clamp(0.0, 0.5 * thrower.info.prep_time.max(0.0));
            defense_time -= prepared;
        }
        let receiver_ready =
            calculator.cover_arrival_time(final_fielder, double_play_throw_target.to_base);
        defense_time = defense_time.max(receiver_ready - first_play_time);
    }

    let double_play_defense_play_result = DoublePlayDefensePlayResult {
        throw_target_base: double_play_throw_target.to_base,
        thrower_fielder_id: thrower.id,
        thrower_fielder_position: double_play_throw_target.thrower_fielder_position,
        final_fielder_id: final_fielder.id,
        final_fielder_position: final_fielder.position,
        defense_time: defense_time,
    };
    Ok(double_play_defense_play_result)
}

fn infield_base_defense_play(
    ctx: &PlayContext,
    throw_target: &ThrowTarget,
    origin: &PolarPosition,
    receiver_ready_after_pickup: f64,
) -> Result<(DefensePlayResult, ThrowPlan), GameError> {
    let calculator = DefenseTimeCalculator::default();

    let result = calculator.infield_play_time_with_cover(
        ctx.try_catch_fielder,
        origin,
        throw_target.base,
        matches!(throw_target.play_type, PlayType::ForcePlay | PlayType::RetouchPlay),
        throw_target.final_fielder_position,
        receiver_ready_after_pickup,
    );

    let final_player = find_fielder_by_position(ctx.fielders, result.final_fielder_position)?;
    let cuttoff_fielder_id =
        if let Some(cutoff_fielder_position) = throw_target.cutoff_fielder_position {
            Some(find_fielder_by_position(ctx.fielders, cutoff_fielder_position)?.id)
        } else {
            None
        };

    let defense_play_result = DefensePlayResult {
        time_to_field: ctx.fielded_ball.time_to_field,
        throw_target_base: throw_target.base,
        play_type: throw_target.play_type,
        final_fielder_id: final_player.id,
        final_fielder_position: result.final_fielder_position,
        cutoff_fielder_id: cuttoff_fielder_id,
        cutoff_fielder_position: throw_target.cutoff_fielder_position,
        defense_time: result.defense_time + ctx.fielded_ball.time_to_field,
    };
    let target = throw_target.base.polar_position();
    let plan = [
        result
            .threw
            .then(|| ThrowLeg::new(ctx.try_catch_fielder, final_player, origin, &target)),
        None,
        None,
    ];
    Ok((defense_play_result, plan))
}

pub(crate) fn plan_infield_grounder(
    ctx: &PlayContext,
    outs_before: u8,
    batting_side: RL,
    rng: &mut dyn RandomProvider,
) -> Result<(DefensePlayResult, RunnerAdvanceResult, ThrowPlan), GameError> {
    let origin = ctx.fielded_ball.catch_position;
    let evaluate = |target: &ThrowTarget| {
        let receiver = find_fielder_by_position(ctx.fielders, target.final_fielder_position)?;
        let receiver_ready =
            DefenseTimeCalculator::default().cover_arrival_time(receiver, target.base);
        let (defense, throws) = infield_base_defense_play(
            ctx,
            target,
            &origin,
            (receiver_ready - ctx.fielded_ball.time_to_field).max(0.0),
        )?;
        let advance = ctx.runners.after_infield_grounder(&defense, batting_side)?;
        Ok::<_, GameError>((defense, advance, throws))
    };
    let preferred = judge_infield_grounder_throw_target(ctx, rng);
    if outs_before >= 2 || !ctx.runners.has_runner_on(Base::First) {
        return evaluate(&preferred);
    }

    let force = |base, final_fielder_position| ThrowTarget {
        base,
        play_type: PlayType::ForcePlay,
        final_fielder_position,
        cutoff_fielder_position: None,
    };
    let fielder = ctx.try_catch_fielder.position;
    let cover_first = if fielder == Position::FB {
        Position::P
    } else {
        Position::FB
    };
    let cover_second = match fielder {
        Position::SS | Position::TB => Position::SB,
        Position::SB | Position::FB => Position::SS,
        _ if preferred.base == Base::Second => preferred.final_fielder_position,
        _ if origin.angle > 0.0 => Position::SS,
        _ => Position::SB,
    };
    let first = evaluate(&force(Base::First, cover_first))?;
    let second = evaluate(&force(Base::Second, cover_second))?;
    if second.1.ruling == Ruling::Out
        && let Some(relay) = evaluate_double_play(ctx, &second.0, rng)?
        && ctx
            .runners
            .after_double_play(&relay, &second.1, batting_side)?
            .ruling
            == Ruling::Out
    {
        return Ok(second);
    }

    // Preserve an available out on the lead runner when the relay cannot beat the batter.
    if matches!(preferred.base, Base::Third | Base::Home) {
        let lead = evaluate(&preferred)?;
        if lead.1.ruling == Ruling::Out {
            return Ok(lead);
        }
    }
    Ok(
        if second.1.ruling == Ruling::Out && second.1.time_difference < first.1.time_difference {
            second
        } else {
            first
        },
    )
}

pub(crate) fn plan_retouch_after_catch(
    ctx: &PlayContext,
) -> Result<Option<(DefensePlayResult, RunnerAdvanceResult, ThrowPlan)>, GameError> {
    let ball = ctx.fielded_ball;
    let running_on_pitch = ctx.runners.hit_and_run_head_start > 0.0;
    let infield_liner = ball.fielded_by.is_infielder()
        && ball.ball.trajectory() == TrajectoryType::Liner;
    if !ball.is_fly_catch || !(running_on_pitch || infield_liner) {
        return Ok(None);
    }

    let calculator = DefenseTimeCalculator::default();
    let catcher = ctx.try_catch_fielder.position;
    let assignments: [(Base, &[Position]); 3] = [
        (
            Base::First,
            if catcher == Position::FB {
                &[Position::P]
            } else {
                &[Position::FB]
            },
        ),
        (Base::Second, &[Position::SB, Position::SS]),
        (
            Base::Third,
            if catcher == Position::TB {
                &[Position::SS]
            } else {
                &[Position::TB]
            },
        ),
    ];
    let mut best: Option<(DefensePlayResult, RunnerAdvanceResult, ThrowPlan)> = None;
    for (base, covers) in assignments {
        let Some(runner_time) = ctx.runners.liner_retouch_time(base, ball.time_to_field) else {
            continue;
        };
        let (receiver, receiver_ready) = ctx
            .fielders
            .iter()
            .filter(|fielder| fielder.position != catcher && covers.contains(&fielder.position))
            .map(|fielder| (fielder.position, calculator.cover_arrival_time(fielder, base)))
            .min_by(|(_, first), (_, second)| first.total_cmp(second))
            .unwrap_or((catcher, 0.0));
        let target = ThrowTarget {
            base,
            play_type: PlayType::RetouchPlay,
            final_fielder_position: receiver,
            cutoff_fielder_position: None,
        };
        let (defense, throws) = if ball.fielded_by.is_outfielder() {
            outfield_hit_tagup_defense_play(ctx, &target, &ball.catch_position)?
        } else {
            infield_base_defense_play(
                ctx,
                &target,
                &ball.catch_position,
                (receiver_ready - ball.time_to_field).max(0.0),
            )?
        };
        let advance = ctx.runners.after_liner_retouch(&defense, runner_time)?;
        if advance.ruling == Ruling::Out
            && best.as_ref().is_none_or(|(_, current, _)| {
                advance.time_difference < current.time_difference
            })
        {
            best = Some((defense, advance, throws));
        }
    }
    Ok(best)
}

pub(crate) fn plan_outfield_hit(
    ctx: &PlayContext,
    rng: &mut dyn RandomProvider,
    batting_side: RL,
    outs_before: u8,
    policy: ExtraBaseTendency,
    audit_count: Option<u16>,
) -> Result<(DefensePlayResult, ThrowPlan, OutfieldRunningPlan), GameError> {
    // All candidate clocks and the committed throw start at the same recovery.
    let origin = ctx.fielded_ball.catch_position;
    let normal_target = judge_outfield_hit_throw_target(ctx, rng);
    let (normal, normal_throws) = outfield_hit_tagup_defense_play(ctx, &normal_target, &origin)?;
    let right = ctx.try_catch_fielder.position == Position::RF;
    let cutoff = Some(if right { Position::SB } else { Position::SS });
    let targets = DESTINATIONS.map(|base| {
        if base == normal_target.base {
            return normal_target;
        }
        let final_fielder_position = match base {
            Base::First => Position::FB,
            Base::Second if right => Position::SS,
            Base::Second => Position::SB,
            Base::Third => Position::TB,
            Base::Home => Position::C,
        };
        ThrowTarget {
            base,
            final_fielder_position,
            cutoff_fielder_position: cutoff,
            play_type: PlayType::TouchPlay,
        }
    });
    let mut clocks = [0.0; 4];
    for (clock, target) in clocks.iter_mut().zip(&targets) {
        *clock = if target.base == normal_target.base {
            normal.defense_time
        } else {
            outfield_hit_tagup_defense_play(ctx, target, &origin)?
                .0
                .defense_time
        };
    }
    let running = OutfieldRunningPlan::new(
        ctx.runners,
        batting_side,
        outs_before,
        policy,
        normal.defense_time,
        clocks,
    )?;
    let base = running.contested_base(clocks).unwrap_or(Base::Second);
    let mut target = targets
        .into_iter()
        .find(|target| target.base == base)
        .unwrap();
    target.play_type = running.play_type(base);
    let (defense, throws) = outfield_hit_tagup_defense_play(ctx, &target, &origin)?;
    crate::domain::shared::double_audit::record(
        audit_count,
        ctx,
        batting_side,
        &normal,
        clocks[1],
        normal_throws,
        &defense,
    );
    Ok((defense, throws, running))
}

/// Return absolute time from contact and the route used for scoring and replay.
fn outfield_hit_time(
    ctx: &PlayContext,
    origin: &PolarPosition,
    base: Base,
    touch: bool,
    receiver: &ActiveFielder,
    cutoff: Option<&ActiveFielder>,
) -> (f64, bool, f64) {
    let handler = ctx.try_catch_fielder;
    let pickup = ctx.fielded_ball.time_to_field;
    let clock = DefenseTimeCalculator::default();
    let bag = base.polar_position();
    let cut = clock.cutoff_position(origin, base);
    let turn = |to| super::outfield_turn::preparation(handler, *origin, pickup, to);
    let direct_delay = turn(bag);
    let relay_delay = cutoff.map_or(0., |_| turn(cut));
    let choose = |direct: f64, relay: f64| {
        if relay < direct {
            (relay, true, relay_delay)
        } else {
            (direct, false, direct_delay)
        }
    };
    if let Some(relay) = cutoff
        && let Ok(players) = ctx.fielders.try_into()
        && let Some(plan) = FieldingFormation::with_cutoff(
            players,
            handler.position,
            *origin,
            pickup,
            base,
            touch,
            relay.position,
            direct_delay,
            relay_delay,
        )
    {
        return choose(plan.direct, plan.relay);
    }

    // Shallow hits can mandate a direct throw to a randomly selected cover.
    let tag = if touch { TOUCH_PENALTY_TIME } else { 0. };
    let cover = clock.cover_arrival_time(receiver, base);
    let direct = pickup + clock.direct_throw_time(handler, origin, &bag) + direct_delay;
    let Some(cutoff) = cutoff else {
        return (direct.max(cover) + tag, false, direct_delay);
    };

    // Isolated play scenarios may supply only the participating fielders.
    let ready = FieldingFormation::arrival_at(cutoff, &cut);
    let first = pickup + clock.direct_throw_time(handler, origin, &cut) + relay_delay;
    let relay = first.max(ready) + clock.direct_throw_time(cutoff, &cut, &base.polar_position());
    choose(direct.max(cover) + tag, relay.max(cover) + tag)
}

fn outfield_hit_tagup_defense_play(
    ctx: &PlayContext,
    throw_target: &ThrowTarget,
    origin: &PolarPosition,
) -> Result<(DefensePlayResult, ThrowPlan), GameError> {
    let calculator = DefenseTimeCalculator::default();

    if throw_target.final_fielder_position == ctx.try_catch_fielder.position {
        return infield_base_defense_play(
            ctx,
            &ThrowTarget {
                cutoff_fielder_position: None,
                ..*throw_target
            },
            origin,
            0.0,
        );
    }

    let cutoff_fielder = throw_target
        .cutoff_fielder_position
        .filter(|position| {
            *position != ctx.try_catch_fielder.position
                && *position != throw_target.final_fielder_position
        })
        .map(|position| find_fielder_by_position(ctx.fielders, position))
        .transpose()?;

    let final_player = find_fielder_by_position(ctx.fielders, throw_target.final_fielder_position)?;
    let pickup = ctx.fielded_ball.time_to_field;
    let base = throw_target.base;
    let touch = !matches!(
        throw_target.play_type,
        PlayType::ForcePlay | PlayType::RetouchPlay
    );
    let handler = ctx.try_catch_fielder;
    let (defense_time, uses_relay, turn_sec) =
        if ctx.fielded_ball.is_fly_catch || !handler.position.is_outfielder() {
            // Tag-ups, retouches and infield recoveries retain their own timing.
            let (elapsed, relay) =
                calculator.outfield_throw_time(handler, origin, base, touch, cutoff_fielder);
            (pickup + elapsed, relay, 0.)
        } else {
            outfield_hit_time(ctx, origin, base, touch, final_player, cutoff_fielder)
        };
    let cutoff_fielder_id = if let Some(fielder) = cutoff_fielder {
        Some(fielder.id)
    } else {
        None
    };

    let defense_play_result = DefensePlayResult {
        time_to_field: ctx.fielded_ball.time_to_field,
        throw_target_base: throw_target.base,
        play_type: throw_target.play_type,
        final_fielder_id: final_player.id,
        final_fielder_position: throw_target.final_fielder_position,
        cutoff_fielder_id: cutoff_fielder_id,
        cutoff_fielder_position: cutoff_fielder.map(|fielder| fielder.position),
        defense_time: defense_time,
    };
    let target = throw_target.base.polar_position();
    let mut plan = if let Some(relay) = cutoff_fielder.filter(|_| uses_relay) {
        let cutoff = calculator.cutoff_position(origin, throw_target.base);
        [
            Some(ThrowLeg::new(ctx.try_catch_fielder, relay, origin, &cutoff)),
            Some(ThrowLeg::new(relay, final_player, &cutoff, &target)),
            None,
        ]
    } else {
        [
            Some(ThrowLeg::new(ctx.try_catch_fielder, final_player, origin, &target)),
            None,
            None,
        ]
    };
    // Keep the committed release in sync with the clock used to pick the route.
    if let Some(first) = &mut plan[0] {
        first.thrower_prep_sec += turn_sec;
    }
    Ok((defense_play_result, plan))
}

pub(crate) type ThrowPlan = [Option<ThrowLeg>; 3];

#[derive(Clone, Copy)]
pub(crate) struct ThrowLeg {
    pub from: PolarPosition,
    pub to: PolarPosition,
    pub thrower: FieldingCredit,
    pub receiver: FieldingCredit,
    pub receiver_catching: f64,
    pub distance_m: f64,
    pub thrower_prep_sec: f64,
}

impl ThrowLeg {
    pub(crate) fn new(
        thrower: &ActiveFielder,
        receiver: &ActiveFielder,
        from: &PolarPosition,
        to: &PolarPosition,
    ) -> Self {
        Self {
            from: *from,
            to: *to,
            thrower: FieldingCredit {
                fielder_id: thrower.id,
                position: thrower.position,
            },
            receiver: FieldingCredit {
                fielder_id: receiver.id,
                position: receiver.position,
            },
            receiver_catching: receiver.info.catching,
            distance_m: calculate_polar_distance(from, to),
            thrower_prep_sec: thrower.info.prep_time,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, EnumString, AsRefStr)]
pub enum PlayType {
    Balk,
    Pickoff,
    ForcePlay,
    RetouchPlay,
    TouchPlay,
    CatchPlay,
    ThrowPlay,
    CutOffPlay,
}
impl std::fmt::Display for PlayType {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            PlayType::Balk => write!(f, "{}", t!("balk")),
            PlayType::Pickoff => write!(f, "{}", t!("pickoff")),
            PlayType::ForcePlay => write!(f, "{}", t!("force_play")),
            PlayType::RetouchPlay => write!(f, "{}", t!("retouch")),
            PlayType::TouchPlay => write!(f, "{}", t!("touch_play")),
            PlayType::CatchPlay => write!(f, "{}", t!("catch_play")),
            PlayType::ThrowPlay => write!(f, "{}", t!("throw_play")),
            PlayType::CutOffPlay => write!(f, "{}", t!("cutoff_play")),
        }
    }
}

#[derive(Debug)]
pub struct StealDefensePlayResult {
    pub throw_target_base: Base,
    pub final_fielder_position: Position,
    pub cutoff_fielder_position: Option<Position>,
    pub defense_time: f64,
}

#[derive(Debug)]
pub struct PlayContext<'a> {
    pub runners: &'a RunnersOnBase,
    pub fielders: &'a [ActiveFielder],
    pub try_catch_fielder: &'a ActiveFielder,
    pub fielded_ball: &'a FieldedBall,
}

// CONSTRAINT: PlayType must be ForcePlay
#[derive(Debug)]
pub struct MultiPlayThrowTarget {
    pub from_base: Base,
    pub to_base: Base,
    pub thrower_fielder_position: Position,
    pub final_fielder_position: Position,
}

#[derive(Debug)]
pub struct MultiPlayThrowTargetPlan {
    pub from_base: Base,
    pub to_base: Base,
    pub thrower_fielder_position: CoverAssignment,
    pub final_fielder_position: CoverAssignment,
}

#[derive(Clone, Copy, Debug)]
pub struct ThrowTarget {
    pub base: Base,
    pub play_type: PlayType,
    pub final_fielder_position: Position,
    pub cutoff_fielder_position: Option<Position>,
}

#[derive(Debug)]
pub struct ThrowTargetPlan {
    pub base: Base,
    pub play_type: PlayType,
    pub final_fielder_position: CoverAssignment,
    pub cutoff_fielder_position: Option<CoverAssignment>,
}

#[derive(Debug)]
struct CoverDecision<'a> {
    middle_infield_ss_weight: f64,
    rng: &'a mut dyn RandomProvider,
}
impl<'a> CoverDecision<'a> {
    fn resolve(
        &mut self,
        assignment: CoverAssignment,
        final_fielder_position: Position,
    ) -> Position {
        match assignment {
            CoverAssignment::Fixed(position) => position,

            CoverAssignment::MiddleInfieldRandom => {
                if self.rng.random() < self.middle_infield_ss_weight {
                    Position::SS
                } else {
                    Position::SB
                }
            }

            CoverAssignment::OppositeMiddleInfielder => match final_fielder_position {
                Position::SS => Position::SB,
                Position::SB => Position::SS,
                _ => {
                    if self.rng.random() < self.middle_infield_ss_weight {
                        Position::SS
                    } else {
                        Position::SB
                    }
                }
            },

            CoverAssignment::OppositeFirstInfielder => match final_fielder_position {
                Position::FB => Position::P,
                _ => Position::FB,
            },

            CoverAssignment::CutoffByOutfieldSide => match final_fielder_position {
                Position::RF => Position::SB,
                _ => Position::SS,
            },

            CoverAssignment::FinalFielderByOutfieldSide => match final_fielder_position {
                Position::RF => Position::SS,
                _ => Position::SB,
            },
        }
    }
}

fn resolve_multiplay_throw_target_plan(
    final_fielder_position: Position,
    plan: MultiPlayThrowTargetPlan,
    decision: &mut CoverDecision,
) -> MultiPlayThrowTarget {
    MultiPlayThrowTarget {
        from_base: plan.from_base,
        to_base: plan.to_base,
        thrower_fielder_position: decision
            .resolve(plan.thrower_fielder_position, final_fielder_position),
        final_fielder_position: decision
            .resolve(plan.final_fielder_position, final_fielder_position),
    }
}

fn resolve_throw_target_plan(
    final_fielder_position: Position,
    plan: ThrowTargetPlan,
    decision: &mut CoverDecision,
) -> ThrowTarget {
    ThrowTarget {
        base: plan.base,
        play_type: plan.play_type,
        final_fielder_position: decision
            .resolve(plan.final_fielder_position, final_fielder_position),
        cutoff_fielder_position: plan
            .cutoff_fielder_position
            .map(|assignment| decision.resolve(assignment, final_fielder_position)),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoverAssignment {
    Fixed(Position),

    // NOTE: Choose SS/SB by configured probability.
    MiddleInfieldRandom,

    // NOTE: If SS fields the ball, SB covers. If SB fields the ball, SS covers.
    OppositeMiddleInfielder,

    // NOTE: If FB fields the ball, P covers. If P fields the ball, FB covers.
    OppositeFirstInfielder,

    // NOTE: For throws from outfield: RF uses SB as cutoff, LF/CF uses SS.
    CutoffByOutfieldSide,

    // NOTE: For throws from outfield: RF uses SB as cutoff then SS, LF/CF uses SS then SB.
    FinalFielderByOutfieldSide,
}

fn select_multiplay_throw_target(
    ctx: &DefensePlayResult,
    rules: &[MultiplayThrowRule],
) -> Option<MultiPlayThrowTargetPlan> {
    rules
        .iter()
        .find(|rule| (rule.applies)(ctx))
        .map(|rule| (rule.target)(ctx))
        .expect("throw target rules must include a default rule")
}

fn select_throw_target(ctx: &PlayContext, rules: &[ThrowRule]) -> ThrowTargetPlan {
    rules
        .iter()
        .find(|rule| (rule.applies)(ctx))
        .map(|rule| (rule.target)(ctx))
        .expect("throw target rules must include a default rule")
}

fn judge_tagup_throw_target(ctx: &PlayContext, rng: &mut dyn RandomProvider) -> ThrowTarget {
    let plan = select_throw_target(ctx, TAGUP_RULES);

    resolve_throw_target_plan(
        ctx.try_catch_fielder.position,
        plan,
        &mut CoverDecision {
            middle_infield_ss_weight: WEIGHT_SS_BASE_COVER,
            rng: rng,
        },
    )
}

fn judge_double_play_throw_target(
    ctx: &DefensePlayResult,
    rng: &mut dyn RandomProvider,
) -> Option<MultiPlayThrowTarget> {
    if let Some(plan) = select_multiplay_throw_target(ctx, INFIELD_GROUNDER_DOUBLE_PLAY_RULES) {
        Some(resolve_multiplay_throw_target_plan(
            ctx.final_fielder_position,
            plan,
            &mut CoverDecision {
                middle_infield_ss_weight: WEIGHT_SS_BASE_COVER,
                rng: rng,
            },
        ))
    } else {
        None
    }
}

fn judge_infield_grounder_throw_target(
    ctx: &PlayContext,
    rng: &mut dyn RandomProvider,
) -> ThrowTarget {
    let plan = select_throw_target(ctx, INFIELD_GROUNDER_RULES);

    resolve_throw_target_plan(
        ctx.try_catch_fielder.position,
        plan,
        &mut CoverDecision {
            middle_infield_ss_weight: WEIGHT_SS_BASE_COVER,
            rng: rng,
        },
    )
}

fn judge_outfield_hit_throw_target(ctx: &PlayContext, rng: &mut dyn RandomProvider) -> ThrowTarget {
    let plan = select_throw_target(ctx, OUTFIELD_HIT_RULES);

    resolve_throw_target_plan(
        ctx.try_catch_fielder.position,
        plan,
        &mut CoverDecision {
            middle_infield_ss_weight: WEIGHT_SS_BASE_COVER,
            rng: rng,
        },
    )
}

#[derive(Debug)]
pub struct DoublePlayDefensePlayResult {
    pub throw_target_base: Base,
    pub thrower_fielder_id: i64,
    pub thrower_fielder_position: Position,
    pub final_fielder_id: i64,
    pub final_fielder_position: Position,
    /// Time for the relay alone, starting after the first play.
    pub defense_time: f64,
}

#[derive(Clone, Debug)]
pub struct DefensePlayResult {
    pub time_to_field: f64,
    pub throw_target_base: Base,
    pub play_type: PlayType,
    pub final_fielder_id: i64,
    pub final_fielder_position: Position,
    pub cutoff_fielder_id: Option<i64>,
    pub cutoff_fielder_position: Option<Position>,
    pub defense_time: f64,
}

impl DefensePlayResult {
    pub(crate) fn putout_fielder(&self) -> FieldingCredit {
        FieldingCredit {
            fielder_id: self.final_fielder_id,
            position: self.final_fielder_position,
        }
    }
}

pub(crate) fn steal_pitch_arrival_time(pitcher: &PitcherInfo, pitch_flight_time: f64) -> f64 {
    // The stored delivery attribute is centered at zero in generated and legacy rosters.
    let motion = 1.20 + 0.12 * pitcher.delivery_motion_time.clamp(-3.0, 3.0);
    motion + pitch_flight_time
}

pub(crate) fn steal_defense_time(
    target_base: Base,
    pitcher: &PitcherInfo,
    catcher: &CatcherInfo,
    pitch_flight_time: f64,
) -> f64 {
    let throw_time = |base: Base| {
        calculate_polar_distance(&Base::Home.polar_position(), &base.polar_position())
            / catcher.fielder_info.throw_speed
    };
    let flight = if target_base == Base::Home {
        // On a delayed first-and-third steal the middle infielder can return
        // the throw without tagging at second. Use a reference relay exchange.
        2.0 * throw_time(Base::Second) + 0.30
    } else {
        throw_time(target_base)
    };
    steal_pitch_arrival_time(pitcher, pitch_flight_time)
        + catcher.fielder_info.prep_time
        + flight
        + TOUCH_PENALTY_TIME
}

pub fn evaluate_base_stealing(
    target_base: Base,
    pitcher: &PitcherInfo,
    catcher: &CatcherInfo,
    pitch_flight_time: f64,
    rng: &mut dyn RandomProvider,
) -> StealDefensePlayResult {
    let mut middle_fielder = || {
        if rng.random() < WEIGHT_SS_BASE_COVER {
            Position::SS
        } else {
            Position::SB
        }
    };
    let (final_fielder_position, cutoff_fielder_position) = match target_base {
        Base::Second => (middle_fielder(), None),
        Base::Third => (Position::TB, None),
        Base::Home => (Position::C, Some(middle_fielder())),
        Base::First => (Position::FB, None),
    };

    StealDefensePlayResult {
        throw_target_base: target_base,
        final_fielder_position,
        cutoff_fielder_position,
        defense_time: steal_defense_time(target_base, pitcher, catcher, pitch_flight_time),
    }
}

pub fn evaluate_double_play(
    ctx: &PlayContext,
    defense_play_result: &DefensePlayResult,
    rng: &mut dyn RandomProvider,
) -> Result<Option<DoublePlayDefensePlayResult>, GameError> {
    judge_double_play_throw_target(defense_play_result, rng)
        .map(|target| double_play_defense_play(ctx, defense_play_result, &target))
        .transpose()
}

pub(crate) fn plan_double_play(
    ctx: &PlayContext,
    first_play: &DefensePlayResult,
    first_advance: &RunnerAdvanceResult,
    batting_side: RL,
    rng: &mut dyn RandomProvider,
) -> Result<Option<(DoublePlayDefensePlayResult, DoublePlayRunnerAdvanceResult)>, GameError> {
    let evaluate = |defense: DoublePlayDefensePlayResult| {
        let advance = ctx
            .runners
            .after_double_play(&defense, first_advance, batting_side)?;
        Ok::<_, GameError>((defense, advance))
    };
    let ordinary_relay = evaluate_double_play(ctx, first_play, rng)?
        .filter(|defense| {
            first_advance
                .unsaved_runners
                .runner_id_on(defense.throw_target_base)
                .is_some()
        })
        .map(evaluate)
        .transpose()?;

    // Retiring the lead runner at third leaves the runner from first forced at second.
    if first_play.throw_target_base == Base::Third
        && first_play.play_type == PlayType::ForcePlay
        && first_advance.ruling == Ruling::Out
        && ctx.runners.runner_1st.is_some_and(|runner| {
            first_advance.unsaved_runners.runner_id_on(Base::Second) == Some(runner.id)
        })
        && let Some(cover) = [Position::SB, Position::SS].into_iter().find(|&position| {
            position != first_play.final_fielder_position
                && position != ctx.try_catch_fielder.position
                && ctx
                    .fielders
                    .iter()
                    .any(|fielder| fielder.position == position)
        })
    {
        let target = MultiPlayThrowTarget {
            from_base: Base::Third,
            to_base: Base::Second,
            thrower_fielder_position: first_play.final_fielder_position,
            final_fielder_position: cover,
        };
        let second = evaluate(double_play_defense_play(ctx, first_play, &target)?)?;
        if second.1.ruling == Ruling::Out
            && ordinary_relay
                .as_ref()
                .is_none_or(|(_, advance)| second.1.time_difference < advance.time_difference)
        {
            return Ok(Some(second));
        }
    }
    Ok(ordinary_relay)
}

pub fn evaluate_defense_play(
    ctx: &PlayContext,
    rng: &mut dyn RandomProvider,
) -> Result<DefensePlayResult, GameError> {
    evaluate_defense_play_from(ctx, rng, None, None).map(|(play, _)| play)
}

pub(crate) fn evaluate_defense_play_from(
    ctx: &PlayContext,
    rng: &mut dyn RandomProvider,
    pre_fence_pickup: Option<PolarPosition>,
    recovery_position: Option<PolarPosition>,
) -> Result<(DefensePlayResult, ThrowPlan), GameError> {
    // The unfielded ball may continue rolling after the outfielder has it.
    let origin = recovery_position.or(pre_fence_pickup).unwrap_or_else(|| {
        if ctx.fielded_ball.fielded_by.is_outfielder() {
            ctx.fielded_ball.catch_position
        } else {
            ctx.fielded_ball.ball.final_position
        }
    });
    if ctx.fielded_ball.ball.is_infield() && pre_fence_pickup.is_none() {
        let throw_target = judge_infield_grounder_throw_target(ctx, rng);
        infield_base_defense_play(ctx, &throw_target, &origin, 0.0)
    } else {
        let throw_target = if ctx.fielded_ball.is_fly_catch {
            judge_tagup_throw_target(ctx, rng)
        } else {
            judge_outfield_hit_throw_target(ctx, rng)
        };

        outfield_hit_tagup_defense_play(ctx, &throw_target, &origin)
    }
}

// Determine whether a fielder is in the ball's trajectory lane (lateral coverage)
fn is_ball_in_fielder_lane(fielder: &ActiveFielder, ball_angle: f64, extra_deg: f64) -> bool {
    // If the angle difference is within coverage range, the fielder is in the lane
    (fielder.angle() - ball_angle).abs() <= fielder.info.coverage_angle() + extra_deg
}

/// Degrees added to each side of the supplemental outfield search in scheduled games.
pub const SCHEDULED_OUTFIELD_AIR_DIRECTION_EXTRA_DEG: f64 = 2.0;

thread_local! {
    static OUTFIELD_AIR_DIRECTION_EXTRA_DEG: std::cell::Cell<Option<f64>> =
        const { std::cell::Cell::new(None) };
}

/// Enable the supplemental airborne search for this comparison arm on the current thread.
pub fn with_outfield_air_direction_trial<T>(enabled: bool, run: impl FnOnce() -> T) -> T {
    with_outfield_air_direction_expansion(if enabled { f64::INFINITY } else { 0.0 }, run)
}

/// Widen each side of the direction filter for supplemental airborne searches.
/// Zero disables them. Positive infinity removes their direction limit.
pub fn with_outfield_air_direction_expansion<T>(extra_deg: f64, run: impl FnOnce() -> T) -> T {
    assert!((0.0..=f64::INFINITY).contains(&extra_deg));
    struct Restore(Option<f64>);
    impl Drop for Restore {
        fn drop(&mut self) {
            OUTFIELD_AIR_DIRECTION_EXTRA_DEG.set(self.0);
        }
    }
    let _restore = Restore(OUTFIELD_AIR_DIRECTION_EXTRA_DEG.replace(Some(extra_deg)));
    run()
}

pub(crate) fn with_scheduled_outfield_air_direction<T>(run: impl FnOnce() -> T) -> T {
    // Explicit angle sweeps measure the original directional search in isolation.
    if OUTFIELD_AIR_DIRECTION_EXTRA_DEG.get().is_some() {
        return run();
    }
    with_outfield_air_direction_expansion(SCHEDULED_OUTFIELD_AIR_DIRECTION_EXTRA_DEG, || {
        AirCandidatePolicy::Both.run(run)
    })
}

/// Additional airborne searches after the ordinary and two-degree outfield passes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum AirCandidatePolicy {
    Legacy,
    Direction,
    Distance,
    Both,
}

thread_local! {
    static AIR_CANDIDATE_POLICY: std::cell::Cell<Option<AirCandidatePolicy>> =
        const { std::cell::Cell::new(None) };
}

impl AirCandidatePolicy {
    pub(crate) fn run<T>(self, run: impl FnOnce() -> T) -> T {
        struct Restore(Option<AirCandidatePolicy>);
        impl Drop for Restore {
            fn drop(&mut self) {
                AIR_CANDIDATE_POLICY.set(self.0);
            }
        }
        let _restore = Restore(AIR_CANDIDATE_POLICY.replace(Some(self)));
        run()
    }

    fn admits(self, direction: bool, distance: bool) -> bool {
        match self {
            Self::Legacy => false,
            Self::Direction => distance && !direction,
            Self::Distance => direction && !distance,
            Self::Both => !direction || !distance,
        }
    }
}

// Evaluate fielders on the trajectory lane from front to back (revised over-the-head version)
pub fn process_fielding<'a>(
    rng: &mut dyn RandomProvider,
    fielders: &'a [ActiveFielder],
    ball: &'a BattedBall,
) -> Result<FieldPlayPlayResult<'a>, GameError> {
    // Preserve fielder order and evaluate each eligible fielder exactly once.
    let mut candidate_diagnostics = Vec::with_capacity(fielders.len());
    let mut interceptions: Vec<FielderInterception> = Vec::new();
    let air_probes = probe_airborne_catches(ball, fielders);
    let coarse_probes = probe_airborne_catches_coarse(ball, fielders);
    for ((fielder, air_probe), coarse_probe) in fielders.iter().zip(air_probes).zip(coarse_probes) {
        let lane_eligible = is_ball_in_fielder_lane(fielder, ball.angle(), 0.0);
        let distance_eligible = fielder.distance() <= ball.distance();
        let mut candidate = FielderCandidateDiagnostics {
            fielder_id: fielder.id,
            fielder_position: fielder.position,
            lane_eligible,
            distance_eligible,
            required_margin_sec: fielder.risk_tolerance.required_margin_sec(),
            search: None,
            air_probe: Some(air_probe),
            air_probe_coarse: Some(coarse_probe),
            interception_catch_type: None,
            interception_error_type: None,
            interception_time_sec: None,
            selected: false,
            selected_path: None,
        };
        if lane_eligible && distance_eligible {
            let (interception, diagnostics) =
                evaluate_fielder_interception_with_diagnostics(rng, ball, fielder);
            candidate.search = Some(diagnostics);
            if let Some(interception) = interception {
                candidate.interception_catch_type = Some(interception.catch_type);
                candidate.interception_error_type = interception.error_type;
                candidate.interception_time_sec = Some(interception.catch_time_sec);
                interceptions.push(interception);
            }
        }
        candidate_diagnostics.push(candidate);
    }

    // Finish the ordinary search first so its draws and any airborne attempt
    // take precedence. The diagnostic arm only adds pre-impact interceptions.
    let extra_deg = OUTFIELD_AIR_DIRECTION_EXTRA_DEG.get().unwrap_or(0.0);
    if extra_deg > 0.0
        && matches!(ball.outbound_result, OutboundResult::InField | OutboundResult::GroundRuleDouble)
        && !candidate_diagnostics.iter().any(|candidate| {
            candidate.search.is_some_and(|search| search.risk_ok_samples > 0)
        })
    {
        for (fielder, candidate) in fielders.iter().zip(&candidate_diagnostics) {
            if fielder.position.is_outfielder()
                && !candidate.lane_eligible
                && candidate.distance_eligible
                && (extra_deg.is_infinite() || is_ball_in_fielder_lane(fielder, ball.angle(), extra_deg))
                && candidate.air_probe.is_some_and(|probe| probe.risk_ok_samples > 0)
                && let Some(interception) = evaluate_airborne_interception(rng, ball, fielder)
            {
                interceptions.push(interception);
            }
        }
    }

    // Add only previously untested candidates. A probe qualifies a search,
    // never an automatic catch. Preserve all ordinary and supplemental draws.
    if let Some(policy) = AIR_CANDIDATE_POLICY.get()
        && policy != AirCandidatePolicy::Legacy
        && matches!(ball.outbound_result, OutboundResult::InField | OutboundResult::GroundRuleDouble)
        && !candidate_diagnostics.iter().any(|c| c.search.is_some_and(|s| s.risk_ok_samples > 0))
        && !interceptions.iter().any(|i| i.catch_type == super::fielding_physics::CatchType::DirectFly)
    {
        for (fielder, c) in fielders.iter().zip(&candidate_diagnostics) {
            let scheduled = extra_deg > 0.0 && fielder.position.is_outfielder()
                && !c.lane_eligible && c.distance_eligible
                && (extra_deg.is_infinite() || is_ball_in_fielder_lane(fielder, ball.angle(), extra_deg));
            if !scheduled && policy.admits(c.lane_eligible, c.distance_eligible)
                && c.air_probe.is_some_and(|probe| probe.risk_ok_samples > 0)
                && let Some(interception) = evaluate_airborne_interception(rng, ball, fielder)
            {
                interceptions.push(interception);
            }
        }
    }

    // Resolve the earliest interception before evaluating pickups.
    if !interceptions.is_empty() {
        interceptions.sort_by(|a, b| a.selection_time_sec().total_cmp(&b.selection_time_sec()));
        let primary = interceptions
            .into_iter()
            .next()
            .ok_or(GameError::NoFieldersToPickUp)?;

        // Normal catch or fumble (handled on the spot) completes the play
        if primary.error_type != Some(FieldError::Passed) {
            return Ok(FieldPlayPlayResult::new(
                FieldingSelectionPath::Interception,
                primary,
                None,
                candidate_diagnostics,
            ));
        }

        // Evaluate teammates only after the ball has passed the initial fielder.
        let covering = fielders
            .iter()
            .filter(|fielder| !std::ptr::eq(*fielder, primary.fielder))
            .map(|f| evaluate_final_pickup_after(rng, ball, f, primary.catch_time_sec))
            .min_by(|a, b| a.selection_time_sec().total_cmp(&b.selection_time_sec()))
            // Single-fielder scenarios have no backup player.
            .unwrap_or_else(|| {
                evaluate_final_pickup_after(rng, ball, primary.fielder, primary.catch_time_sec)
            });

        return Ok(FieldPlayPlayResult::new(
            FieldingSelectionPath::Covering,
            primary,
            Some(covering),
            candidate_diagnostics,
        ));
    }

    // No one intercepted the ball, so choose the earliest pickup.
    let mut final_pickups: Vec<FielderInterception> = fielders
        .iter()
        .map(|f| evaluate_final_pickup(rng, ball, f))
        .collect();

    final_pickups.sort_by(|a, b| a.selection_time_sec().total_cmp(&b.selection_time_sec()));

    let covering = final_pickups
        .into_iter()
        .next()
        .ok_or_else(|| GameError::NoPlayerFor("pickup the ball".to_string()))?;

    Ok(FieldPlayPlayResult::new(
        FieldingSelectionPath::FinalPickup,
        covering,
        None,
        candidate_diagnostics,
    ))
}

#[cfg(test)]
#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::random_provider::FixedRng;
    use crate::domain::resolver::fielding_physics::{
        CatchType, FielderRiskTolerance, evaluate_fielder_interception,
    };
    use crate::domain::shared::ball::{OutboundResult, TrajectoryType};
    use crate::domain::shared::game_state::ActiveRunner;
    use crate::domain::shared::player::PitcherCharacter;
    use crate::domain::shared::player::{
        ArmSlot, FielderInfo, FielderType, PitcherStyle, RL, RunningSkills,
    };
    use crate::domain::test_support::{active_fielder as fielder, default_fielders};
    use crate::domain::util::PolarPosition;

    fn assert_near(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() < 1e-9,
            "expected {actual} to be near {expected}"
        );
    }

    fn ball(
        trajectory: TrajectoryType,
        distance: f64,
        angle: f64,
        hang_time: f64,
        launch_speed: f64,
        launch_angle: f64,
    ) -> BattedBall {
        let final_position = PolarPosition::new(distance, angle);
        let (first_bounce_position, first_bounce_time) = match trajectory {
            TrajectoryType::Grounder => (Some(PolarPosition::new(0.0, angle)), Some(0.0)),
            TrajectoryType::Liner => (Some(final_position), Some(hang_time)),
            TrajectoryType::Fly | TrajectoryType::PopUp | TrajectoryType::NA => (None, None),
        };

        BattedBall {
            launch_speed,
            launch_angle,
            spin_rate: 0.0,
            spin_angle: 0.0,
            final_position,
            max_height: if trajectory == TrajectoryType::Grounder {
                0.0
            } else {
                launch_angle.max(0.0)
            },
            total_time: hang_time,
            first_bounce_position,
            first_bounce_time,
            fence_impact_position: None,
            fence_impact_time: None,
            outbound_result: OutboundResult::InField,
        }
    }

    fn fielded_ball(
        ball: BattedBall,
        fielded_by: Position,
        time_to_field: f64,
        is_fly_catch: bool,
    ) -> FieldedBall {
        FieldedBall {
            catch_position: ball.final_position,
            ball,
            fielded_by,
            time_to_field,
            is_fly_catch,
        }
    }

    fn runners_on_base(
        runner_1st_speed: Option<f64>,
        runner_2nd_speed: Option<f64>,
        runner_3rd_speed: Option<f64>,
    ) -> RunnersOnBase {
        fn runner(speed: f64) -> ActiveRunner {
            ActiveRunner {
                id: 0,
                skills: RunningSkills {
                    extra_base_tendency: Default::default(),
                    speed: speed,
                    lead_distance: 0.0,
                    start_reaction: 0.1,
                },
            }
        }

        RunnersOnBase {
            batter_runner: Some(runner(7.0)),
            runner_1st: runner_1st_speed.map(runner),
            runner_2nd: runner_2nd_speed.map(runner),
            runner_3rd: runner_3rd_speed.map(runner),
            ..Default::default()
        }
    }

    #[test]
    fn infield_grounder_uses_the_pickup_point_to_choose_between_two_outs_and_one() {
        let mut runners = runners_on_base(Some(8.8), None, None);
        runners.batter_runner.as_mut().unwrap().skills.speed = 5.5;
        let fielders = default_fielders();
        let third_baseman = find_fielder_by_position(&fielders, Position::TB).unwrap();
        let grounder = ball(TrajectoryType::Grounder, 80.0, -29.0, 4.0, 95.0, -5.0);
        let mut fielded = fielded_ball(grounder, Position::TB, 0.8, false);
        fielded.catch_position = PolarPosition::new(33.0, -31.0);

        for (outs_before, control_time, expected_base) in [
            (0, 0.8, Base::Second),
            (1, 0.8, Base::Second),
            (2, 0.8, Base::First),
            (1, 3.1, Base::First),
        ] {
            fielded.time_to_field = control_time;
            let ctx = PlayContext {
                runners: &runners,
                fielders: &fielders,
                try_catch_fielder: third_baseman,
                fielded_ball: &fielded,
            };
            let (defense, advance, throws) =
                plan_infield_grounder(&ctx, outs_before, RL::Left, &mut *fixed_rng()).unwrap();
            assert_eq!(defense.throw_target_base, expected_base);
            assert_eq!(advance.ruling, Ruling::Out);
            assert_near(
                throws[0].unwrap().distance_m,
                calculate_polar_distance(&fielded.catch_position, &expected_base.polar_position()),
            );
        }
    }

    fn pitcher(delivery_motion_time: f64) -> PitcherInfo {
        PitcherInfo {
            height: 1.85,
            extension: 1.8,
            throw_side: RL::Right,
            arm_slot: ArmSlot::ThreeQuarter,
            pitcher_style: PitcherStyle::BalancedPitcher,
            pitcher_character: PitcherCharacter::Balanced,
            velocity: 0.0,
            spin_rate: 0.0,
            control: 0.0,
            stamina: 0.0,
            injury_proneness: 0.0,
            clutch: 0.0,
            hpp: 0.0,
            platoon_splitting: 0.0,
            delivery_motion_time,
            set_position_stability: 0.0,
            consistency: 0.03,
            pitch_skills: vec![],
            fielder_info: FielderInfo {
                fielder_type: FielderType::Pitcher,
                throw_speed: 40.0,
                running_speed: 7.0,
                reaction: 0.5,
                prep_time: 0.65,
                catching: 0.8,
                reach_height: 2.5,
                reach_range: 0.0,
            },
        }
    }

    fn catcher(prep_time: f64, throw_speed: f64) -> CatcherInfo {
        CatcherInfo::from_fielder_info(FielderInfo {
            fielder_type: FielderType::Catcher,
            throw_speed,
            running_speed: 7.0,
            reaction: 0.5,
            prep_time,
            catching: 0.8,
            reach_height: 2.5,
            reach_range: 0.0,
        })
    }

    fn fixed_rng() -> Box<dyn RandomProvider> {
        Box::new(FixedRng::new(0.1))
    }

    fn expected_steal_defense_time(
        target_base: Base,
        pitcher: &PitcherInfo,
        catcher: &CatcherInfo,
    ) -> f64 {
        let throw_distance =
            calculate_polar_distance(&Base::Home.polar_position(), &target_base.polar_position());

        (1.20 + 0.12 * pitcher.delivery_motion_time)
            + 0.42
            + catcher.fielder_info.prep_time
            + (throw_distance / catcher.fielder_info.throw_speed)
            + 0.3
    }

    fn assert_target(target: ThrowTarget, expected_base: Base, expected_play_type: PlayType) {
        assert_eq!(target.base, expected_base);
        assert_eq!(target.play_type, expected_play_type);
    }

    #[test]
    fn fielder_new_sets_polar_position_and_skills() {
        let fielder = ActiveFielder {
            position: Position::CF,
            id: 0,
            info: FielderInfo {
                fielder_type: FielderType::Outfielder,
                throw_speed: 38.0,
                running_speed: 7.5,
                reaction: 0.3,
                prep_time: 0.5,
                catching: 0.8,
                reach_height: 2.5,
                reach_range: 0.0,
            },
            polar_position: PolarPosition::new(80.0, 0.0),
            risk_tolerance: FielderRiskTolerance::Balanced,
        };

        assert_eq!(fielder.position, Position::CF);
        assert_near(fielder.distance(), 80.0);
        assert_near(fielder.angle(), 0.0);
        assert_near(fielder.x(), 0.0);
        assert_near(fielder.y(), 80.0);
        assert_near(fielder.info.throw_speed, 38.0);
        assert_near(fielder.info.running_speed, 7.5);
        assert_near(fielder.info.reaction, 0.3);
        assert_near(fielder.info.prep_time, 0.5);
    }

    #[test]
    fn calculate_cutoff_position_keeps_throw_line_and_uses_midpoint_weight() {
        let catch_position = PolarPosition::new(90.0, -20.0);
        let calculator = DefenseTimeCalculator::default();

        let cutoff_position = calculator.cutoff_position(&catch_position, Base::Home);

        assert_near(cutoff_position.angle, catch_position.angle);
        assert_near(cutoff_position.distance, 90.0 * 0.45);
        assert_near(cutoff_position.x, 40.5 * (-20.0_f64).to_radians().sin());
        assert_near(cutoff_position.y, 40.5 * (-20.0_f64).to_radians().cos());
    }

    #[test]
    fn evaluate_base_stealing_to_second_returns_defense_time_and_covering_fielder() {
        let pitcher = pitcher(1.0);
        let catcher = catcher(0.4, 35.0);
        let mut rng = fixed_rng();

        let result = evaluate_base_stealing(Base::Second, &pitcher, &catcher, 0.42, &mut *rng);

        assert_eq!(result.throw_target_base, Base::Second);
        assert!(matches!(
            result.final_fielder_position,
            Position::SS | Position::SB
        ));
        assert_near(
            result.defense_time,
            expected_steal_defense_time(Base::Second, &pitcher, &catcher),
        );
    }

    #[test]
    fn evaluate_base_stealing_to_third_returns_shorter_throw_time() {
        let pitcher = pitcher(1.0);
        let catcher = catcher(0.4, 35.0);
        let mut second_rng = fixed_rng();
        let mut third_rng = fixed_rng();
        let second_result =
            evaluate_base_stealing(Base::Second, &pitcher, &catcher, 0.42, &mut *second_rng);
        let third_result = evaluate_base_stealing(Base::Third, &pitcher, &catcher, 0.42, &mut *third_rng);

        assert_eq!(third_result.throw_target_base, Base::Third);
        assert_eq!(third_result.final_fielder_position, Position::TB);
        assert_near(
            third_result.defense_time,
            expected_steal_defense_time(Base::Third, &pitcher, &catcher),
        );
        assert!(third_result.defense_time < second_result.defense_time);
    }

    #[test]
    fn evaluate_double_play_returns_second_throw_to_first_after_force_at_second() {
        let fielders = default_fielders();
        let runners = runners_on_base(Some(6.5), None, Some(6.8));
        let ball = ball(TrajectoryType::Grounder, 35.0, -25.0, 1.0, 95.0, 4.0);
        let thrower = fielders
            .iter()
            .find(|fielder| fielder.is(Position::SS))
            .unwrap();
        let fielded_ball = fielded_ball(ball, thrower.position, 1.0, false);
        let throw_distance = calculate_polar_distance(
            &Base::Second.polar_position(),
            &Base::First.polar_position(),
        );
        let ctx = PlayContext {
            runners: &runners,
            fielders: &fielders,
            try_catch_fielder: thrower,
            fielded_ball: &fielded_ball,
        };
        let first_play = DefensePlayResult {
            time_to_field: 1.0,
            throw_target_base: Base::Second,
            play_type: PlayType::ForcePlay,
            final_fielder_id: 0,
            final_fielder_position: Position::SS,
            cutoff_fielder_id: None,
            cutoff_fielder_position: None,
            defense_time: 1.2,
        };

        let mut rng = fixed_rng();

        let result = evaluate_double_play(&ctx, &first_play, &mut *rng)
            .unwrap()
            .unwrap();
        let expected_defense_time = thrower.info.prep_time
            + DefenseTimeCalculator::default()
                .ball_flight_time(throw_distance, thrower.info.throw_speed);

        assert_eq!(result.throw_target_base, Base::First);
        assert_eq!(result.final_fielder_position, Position::FB);
        assert_near(result.defense_time, expected_defense_time);
    }

    #[test]
    fn evaluate_double_play_returns_error_when_thrower_is_missing() {
        let fielders = [fielder(Position::SS, 35.0, -33.0)];
        let runners = runners_on_base(Some(7.0), None, None);
        let ball = ball(TrajectoryType::Grounder, 35.0, -25.0, 1.0, 95.0, 4.0);
        let fielded_ball = fielded_ball(ball, fielders[0].position, 1.0, false);
        let ctx = PlayContext {
            runners: &runners,
            fielders: &fielders,
            try_catch_fielder: &fielders[0],
            fielded_ball: &fielded_ball,
        };
        let first_play = DefensePlayResult {
            time_to_field: 1.0,
            throw_target_base: Base::Second,
            play_type: PlayType::ForcePlay,
            final_fielder_id: 0,
            final_fielder_position: Position::SB,
            cutoff_fielder_id: None,
            cutoff_fielder_position: None,
            defense_time: 1.2,
        };

        let mut rng = fixed_rng();

        let result = evaluate_double_play(&ctx, &first_play, &mut *rng);

        assert!(
            matches!(result, Err(GameError::NoPlayerFor(position)) if position == Position::SB.to_string())
        );
    }

    #[test]
    fn third_base_force_selects_the_relay_with_the_larger_out_margin() {
        let fielders = default_fielders();
        let third_baseman = find_fielder_by_position(&fielders, Position::TB).unwrap();
        let ball = ball(TrajectoryType::Grounder, 33.0, -40.0, 1.0, 95.0, -4.0);
        let fielded = fielded_ball(ball, Position::TB, 1.2, false);
        let first = DefensePlayResult {
            time_to_field: 1.2,
            throw_target_base: Base::Third,
            play_type: PlayType::ForcePlay,
            final_fielder_id: third_baseman.id,
            final_fielder_position: Position::TB,
            cutoff_fielder_id: None,
            cutoff_fielder_position: None,
            defense_time: 2.1,
        };

        for (runner_speed, batter_speed, lead_speed, base, ruling) in [
            (7.0, 8.5, 7.0, Base::Second, Ruling::Out),
            (10.0, 6.0, 7.0, Base::First, Ruling::Out),
            (10.0, 12.0, 7.0, Base::First, Ruling::Safe),
            (7.0, 12.0, 20.0, Base::First, Ruling::Safe),
        ] {
            let mut runners = runners_on_base(Some(runner_speed), Some(lead_speed), None);
            let batter = runners.batter_runner.as_mut().unwrap();
            batter.id = 100;
            batter.skills.speed = batter_speed;
            runners.runner_1st.as_mut().unwrap().id = 101;
            runners.runner_2nd.as_mut().unwrap().id = 102;
            let ctx = PlayContext {
                runners: &runners,
                fielders: &fielders,
                try_catch_fielder: third_baseman,
                fielded_ball: &fielded,
            };
            let first_advance = runners.after_infield_grounder(&first, RL::Left).unwrap();
            let (defense, advance) =
                plan_double_play(&ctx, &first, &first_advance, RL::Left, &mut *fixed_rng())
                    .unwrap()
                    .unwrap();

            assert_eq!(defense.throw_target_base, base);
            assert_eq!(advance.ruling, ruling);
            if base == Base::Second {
                assert_eq!(defense.final_fielder_position, Position::SB);
                assert_eq!(advance.play_type, PlayType::ForcePlay);
                assert_eq!(
                    advance.batting_result,
                    crate::domain::shared::game::BattingResult::DoublePlay
                );
                assert_eq!(advance.unsaved_runners.runner_id_on(Base::First), Some(100));
                assert_eq!(advance.unsaved_runners.runner_id_on(Base::Second), None);
                assert_eq!(advance.unsaved_runners.runner_id_on(Base::Third), None);
            }
        }
    }

    #[test]
    fn the_relay_uses_prepared_footwork_and_waits_for_first_base_cover() {
        let mut fielders = default_fielders();
        let pitcher = fielders
            .iter_mut()
            .find(|fielder| fielder.is(Position::P))
            .unwrap();
        pitcher.polar_position = Base::First.polar_position();
        let runners = runners_on_base(Some(6.5), None, None);
        let ball = ball(TrajectoryType::Grounder, 35.0, 30.0, 1.0, 95.0, -4.0);
        let fielded = fielded_ball(ball, Position::FB, 1.0, false);
        let calculator = DefenseTimeCalculator::default();
        let cover = find_fielder_by_position(&fielders, Position::SS).unwrap();
        let second_ready = calculator.cover_arrival_time(cover, Base::Second);
        let nominal = calculator
            .multi_play_throw_time(cover, Base::Second, Base::First)
            .unwrap();
        let prepared = 0.5 * cover.info.prep_time;
        let relay = |fielders: &[ActiveFielder], time| {
            let ctx = PlayContext {
                runners: &runners,
                fielders,
                try_catch_fielder: find_fielder_by_position(fielders, Position::FB).unwrap(),
                fielded_ball: &fielded,
            };
            let first = DefensePlayResult {
                time_to_field: 1.0,
                throw_target_base: Base::Second,
                play_type: PlayType::ForcePlay,
                final_fielder_id: cover.id,
                final_fielder_position: Position::SS,
                cutoff_fielder_id: None,
                cutoff_fielder_position: None,
                defense_time: time,
            };
            evaluate_double_play(&ctx, &first, &mut *fixed_rng())
                .unwrap()
                .unwrap()
        };
        let just_ready = relay(&fielders, second_ready);
        assert_eq!(just_ready.final_fielder_position, Position::P);
        assert_near(just_ready.defense_time, nominal);
        let early = relay(&fielders, second_ready + 1.0);
        assert_near(early.defense_time, nominal - prepared);

        let mut late = fielders.clone();
        let pitcher = late
            .iter_mut()
            .find(|fielder| fielder.is(Position::P))
            .unwrap();
        pitcher.polar_position = Base::Home.polar_position();
        pitcher.info.running_speed = 3.0;
        let first_ready = calculator.cover_arrival_time(pitcher, Base::First);
        assert_near(
            relay(&late, second_ready).defense_time,
            first_ready - second_ready,
        );
    }

    #[test]
    fn fielder_interception_returns_direct_fly_when_fielder_reaches_airborne_ball() {
        let center_fielder = fielder(Position::CF, 75.0, 0.0);
        let fly_ball = ball(TrajectoryType::Fly, 80.0, 0.0, 3.0, 120.0, 35.0);
        let mut rng = fixed_rng();

        let interception =
            evaluate_fielder_interception(&mut *rng, &fly_ball, &center_fielder).unwrap();
        let result = interception.ball();

        assert_eq!(interception.catch_type, CatchType::DirectFly);
        assert_eq!(interception.error_type, None);
        assert!(result.is_fly_catch);
        assert!(result.time_to_field <= fly_ball.total_time);
        assert_near(result.ball.angle(), 0.0);
    }

    #[test]
    fn final_pickup_handles_airborne_ball_that_falls_in() {
        let center_fielder = fielder(Position::CF, 60.0, 0.0);
        let liner = ball(TrajectoryType::Liner, 80.0, 0.0, 1.0, 100.0, 15.0);
        let original_distance = liner.distance();
        let original_hang_time = liner.total_time;
        let mut rng = fixed_rng();

        let interception = evaluate_final_pickup(&mut *rng, &liner, &center_fielder);
        let result = interception.ball();

        assert_eq!(interception.catch_type, CatchType::FinalPickup);
        assert!(!result.is_fly_catch);
        assert!(result.time_to_field > original_hang_time);
        assert_near(result.catch_position.distance, original_distance);
        assert_near(result.ball.angle(), 0.0);
    }

    #[test]
    fn fielder_interception_treats_grounders_as_bounce_catches() {
        let shortstop = fielder(Position::SS, 30.0, -5.0);
        let grounder = ball(TrajectoryType::Grounder, 32.0, -5.0, 0.9, 95.0, 4.0);
        let mut rng = fixed_rng();

        let interception = evaluate_fielder_interception(&mut *rng, &grounder, &shortstop).unwrap();
        let result = interception.ball();

        assert_eq!(interception.catch_type, CatchType::BounceCatch);
        assert!(!result.is_fly_catch);
        assert!(result.time_to_field <= grounder.total_time);
        assert_near(result.ball.angle(), -5.0);
    }

    #[test]
    fn final_pickup_adds_delay_when_liner_gets_past_fielder() {
        let center_fielder = fielder(Position::CF, 80.0, 0.0);
        let liner_beyond_fielder = ball(TrajectoryType::Liner, 90.0, 0.0, 2.0, 110.0, 15.0);
        let mut rng = fixed_rng();

        let interception = evaluate_final_pickup(&mut *rng, &liner_beyond_fielder, &center_fielder);
        let result = interception.ball();

        assert_eq!(interception.catch_type, CatchType::FinalPickup);
        assert!(!result.is_fly_catch);
        assert!(result.time_to_field > liner_beyond_fielder.total_time);
        assert_near(
            result.catch_position.distance,
            liner_beyond_fielder.distance(),
        );
    }

    #[test]
    fn fine_air_probe_does_not_select_a_fielder_or_consume_play_rng() {
        use crate::domain::random_provider::RealRng;
        let mut fielder = fielder(Position::CF, 90.0, 0.0);
        fielder.id = 6755;
        let mut fly = ball(TrajectoryType::Fly, 80.0, 0.0, 6.0, 30.0, 40.0);
        fly.first_bounce_time = Some(4.0);
        fly.first_bounce_position = Some(PolarPosition::new(75.0, 0.0));
        fly.max_height = 20.0;
        let fielders = [fielder];
        let mut rng = RealRng::from_seed(42);
        let mut expected_rng = RealRng::from_seed(42);
        let result = process_fielding(&mut rng, &fielders, &fly).unwrap();
        let candidate = &result.candidate_diagnostics[0];
        assert!(!candidate.distance_eligible);
        assert!(candidate.search.is_none());
        assert!(candidate.air_probe.unwrap().risk_ok_samples > 0);
        assert!(candidate.air_probe_coarse.unwrap().risk_ok_samples > 0);
        // A diagnostic success must not turn the actual pickup into a fly out.
        assert_eq!(result.selection_path, FieldingSelectionPath::FinalPickup);
        assert_eq!(result.result().catch_type, CatchType::FinalPickup);
        // The actual path draws exactly once for its single final-pickup evaluation.
        expected_rng.random();
        assert_eq!(rng.random(), expected_rng.random());
        let trial = with_outfield_air_direction_trial(true, || {
            process_fielding(&mut *fixed_rng(), &fielders, &fly).unwrap()
        });
        assert_eq!(trial.result().catch_type, CatchType::FinalPickup);
        let scheduled = with_scheduled_outfield_air_direction(|| {
            process_fielding(&mut *fixed_rng(), &fielders, &fly).unwrap()
        });
        assert_eq!(scheduled.result().catch_type, CatchType::DirectFly);
        for trial in [AirCandidatePolicy::Distance, AirCandidatePolicy::Both] {
            let result = trial.run(|| process_fielding(&mut *fixed_rng(), &fielders, &fly).unwrap());
            assert_eq!(result.result().catch_type, CatchType::DirectFly);
        }
        assert!(AIR_CANDIDATE_POLICY.get().is_none());
    }

    #[test]
    fn candidate_trials_relax_only_the_requested_filters() {
        use AirCandidatePolicy::*;
        for (lane, distance, expected) in [
            (true, true, [false, false, false]),
            (false, true, [true, false, true]),
            (true, false, [false, true, true]),
            (false, false, [false, false, true]),
        ] {
            assert_eq!([Direction, Distance, Both].map(|t| t.admits(lane, distance)), expected);
        }
    }

    #[test]
    fn fine_air_probe_includes_fielders_excluded_by_direction() {
        let fielder = fielder(Position::LF, 80.0, -26.0);
        let mut fly = ball(TrajectoryType::Fly, 100.0, -13.775, 6.0, 30.0, 40.0);
        fly.first_bounce_time = Some(4.0);
        fly.first_bounce_position = Some(PolarPosition::new(75.0, -13.867));
        fly.max_height = 20.0;
        let fielders = [fielder];
        let result = process_fielding(&mut *fixed_rng(), &fielders, &fly).unwrap();
        let candidate = &result.candidate_diagnostics[0];
        assert!(!candidate.lane_eligible);
        assert!(candidate.search.is_none());
        assert!(candidate.air_probe.unwrap().risk_ok_samples > 0);
        assert_eq!(result.selection_path, FieldingSelectionPath::FinalPickup);

        let trial = with_outfield_air_direction_trial(true, || {
            process_fielding(&mut *fixed_rng(), &fielders, &fly).unwrap()
        });
        assert!(candidate.distance_eligible);
        assert_eq!(trial.primary_interception.catch_type, CatchType::DirectFly);
        assert!(!trial.primary_interception.is_error());
        assert!(trial.primary_interception.catch_time_sec < fly.first_bounce_time.unwrap());
        assert!(trial.candidate_diagnostics[0].selected);
        assert!(trial.candidate_diagnostics[0].search.is_none());
        assert_eq!(
            process_fielding(&mut *fixed_rng(), &fielders, &fly).unwrap().selection_path,
            FieldingSelectionPath::FinalPickup,
        );
    }

    #[test]
    fn outfield_air_direction_sweep_respects_the_extra_angle_on_both_sides() {
        let fielders = [fielder(Position::LF, 80.0, -26.0)];
        let fielder = &fielders[0];
        for side in [-1.0, 1.0] {
            let angle = fielder.angle() + side * (fielder.info.coverage_angle() + 6.0);
            let mut fly = ball(TrajectoryType::Fly, 100.0, angle, 6.0, 30.0, 40.0);
            fly.first_bounce_time = Some(4.0);
            fly.first_bounce_position = Some(PolarPosition::new(75.0, -13.867));
            fly.max_height = 20.0;
            for (extra_deg, expected) in [
                (0.0, CatchType::FinalPickup),
                (5.0, CatchType::FinalPickup),
                (10.0, CatchType::DirectFly),
                (f64::INFINITY, CatchType::DirectFly),
            ] {
                let result = with_outfield_air_direction_expansion(extra_deg, || {
                    process_fielding(&mut *fixed_rng(), &fielders, &fly).unwrap()
                });
                assert_eq!(result.result().catch_type, expected);
                assert!(!result.candidate_diagnostics[0].lane_eligible);
            }
        }
    }

    #[test]
    fn scheduled_air_search_covers_beyond_two_degrees_and_preserves_explicit_trials() {
        let fielders = [fielder(Position::LF, 80.0, -26.0)];
        let fielder = &fielders[0];
        for (gap, expected) in [(1.0, CatchType::DirectFly), (3.0, CatchType::FinalPickup)] {
            let angle = fielder.angle() + fielder.info.coverage_angle() + gap;
            let mut fly = ball(TrajectoryType::Fly, 100.0, angle, 6.0, 30.0, 40.0);
            fly.first_bounce_time = Some(4.0);
            fly.first_bounce_position = Some(PolarPosition::new(75.0, -13.867));
            fly.max_height = 20.0;
            let play = || process_fielding(&mut *fixed_rng(), &fielders, &fly).unwrap();

            let scheduled = with_scheduled_outfield_air_direction(&play);
            assert_eq!(scheduled.result().catch_type, CatchType::DirectFly);
            let legacy =
                with_scheduled_outfield_air_direction(|| AirCandidatePolicy::Legacy.run(&play));
            assert_eq!(legacy.result().catch_type, expected);
            assert!(!scheduled.candidate_diagnostics[0].lane_eligible);
            assert!(scheduled.candidate_diagnostics[0].search.is_none());

            let control = with_outfield_air_direction_expansion(0.0, || {
                with_scheduled_outfield_air_direction(&play)
            });
            assert_eq!(control.result().catch_type, CatchType::FinalPickup);
            let unrestricted = with_outfield_air_direction_trial(true, || {
                with_scheduled_outfield_air_direction(&play)
            });
            assert_eq!(unrestricted.result().catch_type, CatchType::DirectFly);
            assert_eq!(play().result().catch_type, CatchType::FinalPickup);
        }
    }

    #[test]
    fn scheduled_search_can_catch_a_fly_outside_both_filters() {
        let fielders = [fielder(Position::LF, 80.0, -26.0)];
        let mut fly = ball(TrajectoryType::Fly, 79.0, -13.775, 6.0, 30.0, 40.0);
        fly.first_bounce_time = Some(4.0);
        fly.first_bounce_position = Some(PolarPosition::new(75.0, -13.867));
        fly.max_height = 20.0;
        let play = || process_fielding(&mut *fixed_rng(), &fielders, &fly).unwrap();
        with_scheduled_outfield_air_direction(|| {
            for policy in [
                AirCandidatePolicy::Legacy,
                AirCandidatePolicy::Direction,
                AirCandidatePolicy::Distance,
            ] {
                assert_eq!(policy.run(&play).result().catch_type, CatchType::FinalPickup);
            }
            let result = play();
            let candidate = &result.candidate_diagnostics[0];
            assert!(!candidate.lane_eligible && !candidate.distance_eligible);
            assert_eq!(result.result().catch_type, CatchType::DirectFly);
            assert!(result.result().catch_time_sec < fly.first_bounce_time.unwrap());
        });
        assert_eq!(play().result().catch_type, CatchType::FinalPickup);
    }

    #[test]
    fn airborne_only_search_stops_at_bounce_or_fence() {
        let fielder = fielder(Position::LF, 80.0, -26.0);
        for (bounce, fence) in [(Some(0.10), Some(4.0)), (Some(4.0), Some(0.10))] {
            let mut fly = ball(TrajectoryType::Fly, 100.0, -13.775, 6.0, 30.0, 40.0);
            fly.first_bounce_time = bounce;
            fly.fence_impact_time = fence;
            assert!(evaluate_airborne_interception(&mut *fixed_rng(), &fly, &fielder).is_none());
        }
    }

    #[test]
    fn candidate_diagnostics_include_every_active_fielder_and_filter_decision() {
        let fielders = default_fielders();
        let grounder = ball(TrajectoryType::Grounder, 50.0, 0.0, 2.0, 90.0, 5.0);
        let mut rng = fixed_rng();
        let result = process_fielding(&mut *rng, &fielders, &grounder).unwrap();
        assert_eq!(result.candidate_diagnostics.len(), fielders.len());
        assert_eq!(result.candidate_diagnostics.iter().filter(|c| c.selected).count(), 1);
        for (fielder, diagnostics) in fielders.iter().zip(&result.candidate_diagnostics) {
            assert_eq!(diagnostics.fielder_position, fielder.position);
            assert_eq!(diagnostics.fielder_id, fielder.id);
            assert_eq!(diagnostics.lane_eligible, is_ball_in_fielder_lane(fielder, grounder.angle(), 0.0));
            assert_eq!(diagnostics.distance_eligible, fielder.distance() <= grounder.distance());
            assert_eq!(diagnostics.search.is_some(),
                diagnostics.lane_eligible && diagnostics.distance_eligible);
            assert_eq!(diagnostics.air_probe.unwrap().step_sec, 0.01);
            assert_eq!(diagnostics.air_probe_coarse.unwrap().step_sec, 0.05);
            if let Some(search) = diagnostics.search {
                // A ground ball has an evaluated search, but no airborne sample.
                assert_eq!(search.air_samples, 0);
                assert_eq!(search.max_air_margin_sec, None);
            }
            if diagnostics.selected {
                assert_eq!(diagnostics.fielder_position, result.result().fielder.position);
                assert_eq!(diagnostics.selected_path, Some(result.selection_path));
            } else {
                assert_eq!(diagnostics.selected_path, None);
            }
        }
        let center = result.candidate_diagnostics.iter()
            .find(|c| c.fielder_position == Position::CF).unwrap();
        assert!(center.lane_eligible);
        assert!(!center.distance_eligible);
        assert_eq!(center.end_reason(),
            crate::domain::resolver::fielding_physics::CandidateEndReason::FilteredDistance);
    }

    #[test]
    fn process_fielding_uses_reachable_infielder_for_short_grounders() {
        let fielders = [
            fielder(Position::SB, 35.0, 0.0),
            fielder(Position::LF, 42.0, 0.0),
            fielder(Position::CF, 70.0, 0.0),
        ];
        let grounder = ball(TrajectoryType::Grounder, 40.0, 0.0, 1.0, 90.0, 5.0);
        let mut rng = FixedRng::new(0.5);

        let result = process_fielding(&mut rng, &fielders, &grounder).unwrap();

        assert_eq!(result.primary_interception.fielder.position, Position::SB);
        assert_eq!(
            result.primary_interception.catch_type,
            CatchType::BounceCatch
        );
        assert!(result.covering_interception.is_none());
    }

    #[test]
    fn process_fielding_uses_outfielder_for_deep_airborne_balls() {
        let mut fielders = [
            fielder(Position::SB, 60.0, 0.0),
            fielder(Position::LF, 82.0, -13.0),
            fielder(Position::CF, 76.0, 0.0),
        ];
        fielders[2].risk_tolerance = FielderRiskTolerance::Aggressive;
        let fly_ball = ball(TrajectoryType::Fly, 78.0, 0.0, 3.0, 120.0, 35.0);
        let mut rng = fixed_rng();

        let result = process_fielding(&mut *rng, &fielders, &fly_ball).unwrap();

        assert_eq!(result.primary_interception.fielder.position, Position::CF);
        assert_eq!(result.primary_interception.catch_type, CatchType::DirectFly);
        let diagnostics = result.diagnostics();
        assert_eq!(diagnostics.selection_path, FieldingSelectionPath::Interception);
        assert_eq!(diagnostics.fielder_position, Position::CF);
        assert_eq!(diagnostics.catch_type, CatchType::DirectFly);
        assert_eq!(diagnostics.error_type, None);
        assert_eq!(diagnostics.catch_time_sec, result.result().catch_time_sec);
        assert_eq!(diagnostics.catch_z_m, result.result().catch_z_m);
        assert_eq!(diagnostics.waiting_time_sec, result.result().waiting_time_sec);
        assert_eq!(diagnostics.first_bounce_time, fly_ball.first_bounce_time);
        assert!(result.covering_interception.is_none());
    }

    #[test]
    fn is_ball_in_fielder_lane_uses_position_specific_coverage() {
        let pitcher = fielder(Position::P, 18.0, 0.0);
        let shortstop = fielder(Position::SS, 30.0, -7.5);
        let left_fielder = fielder(Position::LF, 80.0, -8.0);

        assert!(is_ball_in_fielder_lane(&pitcher, 4.0, 0.0));
        assert!(!is_ball_in_fielder_lane(&pitcher, 4.1, 0.0));
        assert!(is_ball_in_fielder_lane(&shortstop, 0.0, 0.0));
        assert!(is_ball_in_fielder_lane(&left_fielder, 0.0, 0.0));
        assert!(!is_ball_in_fielder_lane(&left_fielder, 0.1, 0.0));
    }

    #[test]
    fn process_fielding_returns_front_lane_fielder_for_reachable_grounder() {
        let fielders = [
            fielder(Position::SS, 28.0, 1.0),
            fielder(Position::CF, 80.0, 0.0),
        ];
        let grounder = ball(TrajectoryType::Grounder, 90.0, 0.0, 3.0, 95.0, 5.0);
        let mut rng = FixedRng::new(0.5);

        let result = process_fielding(&mut rng, &fielders, &grounder).unwrap();

        assert_eq!(result.primary_interception.fielder.position, Position::SS);
        assert_eq!(
            result.primary_interception.ball.trajectory(),
            TrajectoryType::Grounder
        );
        assert_eq!(
            result.primary_interception.catch_type,
            CatchType::BounceCatch
        );
        assert!(result.covering_interception.is_none());
    }

    #[test]
    fn process_fielding_skips_fielder_when_airborne_ball_is_over_reach() {
        let fielders = [
            fielder(Position::SS, 35.0, 0.0),
            fielder(Position::CF, 80.0, 0.0),
        ];
        let fly_ball = ball(TrajectoryType::Fly, 85.0, 0.0, 3.5, 130.0, 35.0);
        let mut rng = fixed_rng();

        let result = process_fielding(&mut *rng, &fielders, &fly_ball).unwrap();

        assert_eq!(result.primary_interception.fielder.position, Position::CF);
        assert_eq!(
            result.primary_interception.ball.trajectory(),
            TrajectoryType::Fly
        );
        assert_eq!(result.primary_interception.catch_type, CatchType::DirectFly);
        assert!(result.covering_interception.is_none());
    }

    #[test]
    fn process_fielding_falls_back_to_outfield_pickup_when_lane_misses() {
        let fielders = [
            fielder(Position::SS, 30.0, -30.0),
            fielder(Position::CF, 78.0, 0.0),
        ];
        let grounder = ball(TrajectoryType::Grounder, 80.0, 25.0, 2.0, 90.0, 5.0);
        let mut rng = fixed_rng();

        let result = process_fielding(&mut *rng, &fielders, &grounder).unwrap();
        let final_handler = result.result();

        assert_eq!(final_handler.fielder.position, Position::CF);
        assert_eq!(final_handler.ball.trajectory(), TrajectoryType::Grounder);
        assert_eq!(final_handler.catch_type, CatchType::FinalPickup);
        let diagnostics = result.diagnostics();
        assert_eq!(diagnostics.selection_path, FieldingSelectionPath::FinalPickup);
        assert_eq!(diagnostics.fielder_position, Position::CF);
        assert_eq!(diagnostics.catch_type, CatchType::FinalPickup);
        assert_eq!(diagnostics.first_bounce_time, grounder.first_bounce_time);
        let selected = result.candidate_diagnostics.iter().find(|c| c.selected).unwrap();
        assert_eq!(selected.fielder_position, Position::CF);
        assert!(!selected.lane_eligible);
        assert!(selected.search.is_none());
        assert_eq!(selected.selected_path, Some(FieldingSelectionPath::FinalPickup));
    }

    #[test]
    fn first_infielder_keeps_the_pickup_when_he_fumbles_a_stopped_grounder() {
        let mut first = fielder(Position::SS, 41.0, 0.0);
        first.info.catching = 0.98;
        let mut backup = fielder(Position::SB, 44.0, 0.0);
        backup.info.catching = 1.0;
        let fielders = [first, backup];
        let grounder = ball(TrajectoryType::Grounder, 40.0, 0.0, 0.25, 40.0, 0.0);
        let mut rng = FixedRng::new(0.05);
        let result = process_fielding(&mut rng, &fielders, &grounder).unwrap();
        let alternate = evaluate_final_pickup(&mut rng, &grounder, &fielders[1]);

        assert_eq!(result.selection_path, FieldingSelectionPath::FinalPickup);
        assert_eq!(result.primary_interception.fielder.position, Position::SS);
        assert_eq!(result.primary_interception.error_type, Some(FieldError::Fumble));
        assert!(alternate.catch_time_sec < result.primary_interception.catch_time_sec);
    }

    #[test]
    fn process_fielding_diagnostics_follow_covering_fielder_after_passed_ball() {
        let mut fielders = [
            fielder(Position::SS, 30.0, 0.0),
            fielder(Position::CF, 80.0, 0.0),
        ];
        // CF is available for covering but is not an interception candidate.
        fielders[1].polar_position = PolarPosition::new(110.0, 0.0);
        let grounder = ball(TrajectoryType::Grounder, 100.0, 0.0, 3.0, 90.0, 5.0);
        let mut rng = FixedRng::new(0.0);
        let result = process_fielding(&mut rng, &fielders, &grounder).unwrap();
        assert_eq!(result.selection_path, FieldingSelectionPath::Covering);
        assert_eq!(result.primary_interception.error_type, Some(FieldError::Passed));
        let ordinary = result.primary_interception.ordinary_ball().unwrap();
        assert_eq!(ordinary.fielded_by, Position::SS);
        assert!(ordinary.time_to_field < result.result().catch_time_sec);
        let selected = result.covering_interception.as_ref().unwrap();
        assert_eq!(selected.fielder.position, Position::CF);
        assert!(
            selected.pickup.unwrap().pickup_time_sec >= result.primary_interception.catch_time_sec
        );
        let diagnostics = result.diagnostics();
        assert_eq!(diagnostics.fielder_position, selected.fielder.position);
        assert_eq!(diagnostics.catch_type, selected.catch_type);
        assert_eq!(diagnostics.error_type, selected.error_type);
        assert_eq!(diagnostics.catch_time_sec, selected.catch_time_sec);
        assert_eq!(diagnostics.catch_z_m, selected.catch_z_m);
        assert_eq!(diagnostics.waiting_time_sec, selected.waiting_time_sec);
        assert_eq!(diagnostics.first_bounce_time, grounder.first_bounce_time);
    }

    #[test]
    fn judge_optimal_target_general_chooses_home_force_with_bases_loaded_grounder() {
        let pitcher = fielder(Position::P, 18.0, 0.0);
        let grounder = ball(TrajectoryType::Grounder, 18.0, 0.0, 0.8, 95.0, 4.0);
        let fielders = default_fielders();
        let runners = runners_on_base(Some(7.0), Some(7.0), Some(7.0));
        let fielded_ball = fielded_ball(grounder, pitcher.position, 0.8, false);
        let ctx = PlayContext {
            runners: &runners,
            fielders: &fielders,
            try_catch_fielder: &pitcher,
            fielded_ball: &fielded_ball,
        };

        let mut rng = fixed_rng();

        let target = judge_infield_grounder_throw_target(&ctx, &mut *rng);

        assert_target(target, Base::Home, PlayType::ForcePlay);
    }

    #[test]
    fn judge_optimal_target_general_chooses_third_force_for_left_side_grounder() {
        let third_baseman = fielder(Position::TB, 32.0, -35.0);
        let grounder = ball(TrajectoryType::Grounder, 30.0, -35.0, 1.0, 95.0, 4.0);
        let fielders = default_fielders();
        let runners = runners_on_base(Some(7.0), Some(7.0), None);
        let fielded_ball = fielded_ball(grounder, third_baseman.position, 1.0, false);
        let ctx = PlayContext {
            runners: &runners,
            fielders: &fielders,
            try_catch_fielder: &third_baseman,
            fielded_ball: &fielded_ball,
        };

        let mut rng = fixed_rng();

        let target = judge_infield_grounder_throw_target(&ctx, &mut *rng);

        assert_target(target, Base::Third, PlayType::ForcePlay);
    }

    #[test]
    fn judge_optimal_target_general_throws_home_on_shallow_hit_with_lead_runner() {
        let center_fielder = fielder(Position::CF, 75.0, 0.0);
        let shallow_hit = ball(TrajectoryType::Liner, 70.0, 0.0, 3.0, 100.0, 15.0);
        let fielders = default_fielders();
        let runners = runners_on_base(None, None, Some(7.0));
        let fielded_ball = fielded_ball(shallow_hit, center_fielder.position, 3.0, false);
        let ctx = PlayContext {
            runners: &runners,
            fielders: &fielders,
            try_catch_fielder: &center_fielder,
            fielded_ball: &fielded_ball,
        };

        let mut rng = fixed_rng();

        let target = judge_outfield_hit_throw_target(&ctx, &mut *rng);

        assert_target(target, Base::Home, PlayType::TouchPlay);
    }

    #[test]
    fn judge_optimal_target_general_chooses_third_on_shallow_center_hit_with_runner_on_first() {
        let center_fielder = fielder(Position::CF, 75.0, 0.0);
        let shallow_hit = ball(TrajectoryType::Liner, 72.0, 5.0, 3.8, 100.0, 15.0);
        let fielders = default_fielders();
        let runners = runners_on_base(Some(7.0), None, None);
        let fielded_ball = fielded_ball(shallow_hit, center_fielder.position, 3.8, false);
        let ctx = PlayContext {
            runners: &runners,
            fielders: &fielders,
            try_catch_fielder: &center_fielder,
            fielded_ball: &fielded_ball,
        };

        let mut rng = fixed_rng();

        let target = judge_outfield_hit_throw_target(&ctx, &mut *rng);

        assert_target(target, Base::Third, PlayType::TouchPlay);
    }

    #[test]
    fn judge_optimal_target_general_chooses_second_for_deep_extra_base_hit() {
        let left_fielder = fielder(Position::LF, 90.0, -25.0);
        let deep_hit = ball(TrajectoryType::Fly, 95.0, -20.0, 5.0, 120.0, 35.0);
        let fielders = default_fielders();
        let runners = runners_on_base(None, None, None);
        let fielded_ball = fielded_ball(deep_hit, left_fielder.position, 5.0, false);
        let ctx = PlayContext {
            runners: &runners,
            fielders: &fielders,
            try_catch_fielder: &left_fielder,
            fielded_ball: &fielded_ball,
        };

        let mut rng = fixed_rng();

        let target = judge_outfield_hit_throw_target(&ctx, &mut *rng);

        assert_target(target, Base::Second, PlayType::TouchPlay);
    }

    #[test]
    fn evaluate_defense_play_handles_infield_grounder_to_first() {
        let first_baseman = fielder(Position::FB, 28.0, 40.0);
        let catch_position = PolarPosition::new(20.0, 35.0);
        let grounder = ball(
            TrajectoryType::Grounder,
            catch_position.distance,
            catch_position.angle,
            0.8,
            95.0,
            4.0,
        );
        let runners = runners_on_base(None, None, None);
        let fielders = default_fielders();
        let fielded_ball = fielded_ball(grounder, first_baseman.position, 0.8, false);
        let ctx = PlayContext {
            runners: &runners,
            fielders: &fielders,
            try_catch_fielder: &first_baseman,
            fielded_ball: &fielded_ball,
        };

        let mut rng = fixed_rng();

        let (result, throws) = evaluate_defense_play_from(&ctx, &mut *rng, None, None).unwrap();
        let running_distance =
            calculate_polar_distance(&catch_position, &Base::First.polar_position());
        let expected_defense_time =
            fielded_ball.time_to_field + running_distance / first_baseman.info.running_speed;

        assert_eq!(result.time_to_field, 0.8);
        assert_eq!(result.throw_target_base, Base::First);
        assert_eq!(result.play_type, PlayType::ForcePlay);
        assert_eq!(result.final_fielder_position, Position::FB);
        assert_eq!(result.cutoff_fielder_position, None);
        assert!(throws.iter().all(Option::is_none));
        assert_near(result.defense_time, expected_defense_time);

        let recovery_position = PolarPosition::new(25.0, 40.0);
        let (recovery, throws) =
            evaluate_defense_play_from(&ctx, &mut *fixed_rng(), None, Some(recovery_position))
                .unwrap();
        let recovery_distance =
            calculate_polar_distance(&recovery_position, &Base::First.polar_position());
        let expected_recovery_time =
            fielded_ball.time_to_field + recovery_distance / first_baseman.info.running_speed;
        assert_eq!(recovery.play_type, result.play_type);
        assert_eq!(recovery.throw_target_base, result.throw_target_base);
        assert!(throws.iter().all(Option::is_none));
        assert_near(recovery.defense_time, expected_recovery_time);
    }

    #[test]
    fn evaluate_defense_play_handles_tagup_throw_home_with_cutoff() {
        let left_fielder = fielder(Position::LF, 78.0, -20.0);
        let catch_position = PolarPosition::new(78.0, -20.0);
        let shallow_hit = ball(
            TrajectoryType::Liner,
            catch_position.distance,
            catch_position.angle,
            3.2,
            100.0,
            15.0,
        );
        let runners = runners_on_base(None, None, Some(10.0));
        let fielders = default_fielders();
        let fielded_ball = fielded_ball(shallow_hit, left_fielder.position, 3.2, true);
        let ctx = PlayContext {
            runners: &runners,
            fielders: &fielders,
            try_catch_fielder: &left_fielder,
            fielded_ball: &fielded_ball,
        };

        let mut rng = fixed_rng();

        let result = evaluate_defense_play(&ctx, &mut *rng).unwrap();
        let shortstop = fielders
            .iter()
            .find(|fielder| fielder.is(Position::SS))
            .unwrap();
        let expected_defense_time = fielded_ball.time_to_field
            + DefenseTimeCalculator::default().best_outfield_throw_time(
                &left_fielder,
                &catch_position,
                Base::Home,
                true,
                Some(shortstop),
            );

        assert_eq!(result.time_to_field, 3.2);
        assert_eq!(result.throw_target_base, Base::Home);
        assert_eq!(result.play_type, PlayType::TouchPlay);
        assert_eq!(result.final_fielder_position, Position::C);
        assert_eq!(result.cutoff_fielder_position, Some(Position::SS));
        assert_near(result.defense_time, expected_defense_time);
    }

    fn live_outfield_return(
        fielders: &[ActiveFielder; 9],
        play_type: PlayType,
        cutoff: Option<Position>,
        caught: bool,
    ) -> (DefensePlayResult, ThrowPlan) {
        let hit = ball(TrajectoryType::Fly, 110.0, 28.0, 5.0, 45.0, 23.0);
        let fielded = fielded_ball(hit, Position::RF, 5.0, caught);
        let ctx = PlayContext {
            runners: &runners_on_base(None, None, None),
            fielders,
            try_catch_fielder: &fielders[6],
            fielded_ball: &fielded,
        };
        let target = ThrowTarget {
            base: Base::Third,
            play_type,
            final_fielder_position: Position::TB,
            cutoff_fielder_position: cutoff,
        };
        outfield_hit_tagup_defense_play(&ctx, &target, &fielded.catch_position).unwrap()
    }

    fn identified_fielders() -> [ActiveFielder; 9] {
        let mut team = default_fielders();
        for (index, player) in team.iter_mut().enumerate() {
            player.id = index as i64 + 1;
        }
        team
    }

    #[test]
    fn turn_trial_delays_only_the_first_release_and_respects_waits() {
        use crate::domain::resolver::outfield_turn::{recovery, with_peak};
        let team = identified_fielders();
        for cutoff in [None, Some(Position::SB)] {
            let play = |caught| live_outfield_return(&team, PlayType::TouchPlay, cutoff, caught);
            let (base, legs) = play(false);
            let fly = play(true).0.defense_time;
            with_peak(0.6, || {
                let (trial, throws) = play(false);
                let extra = throws[0].unwrap().thrower_prep_sec - legs[0].unwrap().thrower_prep_sec;
                assert!(extra > 0. && extra <= 0.6);
                assert_near(trial.defense_time, base.defense_time + extra);
                assert_eq!(throws[1].map(|l| l.thrower_prep_sec), legs[1].map(|l| l.thrower_prep_sec));
                assert_near(play(true).0.defense_time, fly);
                let _wait = recovery(1.);
                assert_near(play(false).0.defense_time, base.defense_time);
            });
            assert_near(play(false).0.defense_time, base.defense_time);
        }
    }

    #[test]
    fn relay_adds_one_tag_only_on_an_outfield_hit_touch_play() {
        let team = identified_fielders();
        let cutoff = Some(Position::SB);
        let (touch, throws) = live_outfield_return(&team, PlayType::TouchPlay, cutoff, false);
        let (force, _) = live_outfield_return(&team, PlayType::ForcePlay, cutoff, false);
        let (fly, _) = live_outfield_return(&team, PlayType::TouchPlay, cutoff, true);
        let origin = PolarPosition::new(110.0, 28.0);
        let expected = 5.0
            + DefenseTimeCalculator::default().relay_throw_time(
                &team[6],
                &origin,
                Base::Third,
                &team[3],
            );
        assert_eq!(throws[0].unwrap().receiver.position, Position::SB);
        assert_eq!(throws[1].unwrap().receiver.position, Position::TB);
        assert_near(force.defense_time, expected);
        assert_near(touch.defense_time, expected + TOUCH_PENALTY_TIME);
        assert_near(fly.defense_time, expected);
    }

    #[test]
    fn selected_cutoff_controls_route_and_matches_the_throw_legs() {
        let mut team = identified_fielders();
        // The rule can choose SS even when a ball is handled in right.
        team[5].polar_position = team[3].polar_position;
        let cutoff = Some(Position::SS);
        let (early, throws) = live_outfield_return(&team, PlayType::TouchPlay, cutoff, false);
        assert_eq!(throws[1].unwrap().thrower.position, Position::SS);
        team[5].info.running_speed = 0.5;
        let (late, throws) = live_outfield_return(&team, PlayType::TouchPlay, cutoff, false);
        assert!(late.defense_time > early.defense_time);
        assert_eq!(throws[0].unwrap().receiver.position, Position::TB);
        assert!(throws[1].is_none());
        let (direct, _) = live_outfield_return(&team, PlayType::TouchPlay, None, false);
        assert_near(late.defense_time, direct.defense_time);
    }

    #[test]
    fn late_base_cover_delays_direct_and_relay_eligible_plays() {
        let mut team = identified_fielders();
        team[4].info.running_speed = 0.25;
        let ready = DefenseTimeCalculator::default().cover_arrival_time(&team[4], Base::Third);
        for cutoff in [None, Some(Position::SB)] {
            let (touch, throws) = live_outfield_return(&team, PlayType::TouchPlay, cutoff, false);
            let (force, _) = live_outfield_return(&team, PlayType::ForcePlay, cutoff, false);
            assert_near(touch.defense_time, ready + TOUCH_PENALTY_TIME);
            assert_near(force.defense_time, ready);
            crate::domain::resolver::outfield_turn::with_peak(1.2, || {
                let (trial, _) = live_outfield_return(&team, PlayType::TouchPlay, cutoff, false);
                assert_near(trial.defense_time, touch.defense_time);
            });
            assert!(throws[1].is_none());
        }
    }

    #[test]
    fn outfield_returns_ignore_motion_after_recovery() {
        let team = identified_fielders();
        let cf = team.iter().find(|p| p.position == Position::CF).unwrap();
        let pickup = PolarPosition::new(120.9, -18.47);
        for occupied in [false, true] {
            let mut runners = runners_on_base(occupied.then_some(7.2), None, None);
            runners.batter_runner.as_mut().unwrap().id = 11;
            let resolve = |stop| {
                let hit = ball(TrajectoryType::Fly, stop, -18., 5., 120., 35.);
                let mut fielded = fielded_ball(hit, Position::CF, 5.85, false);
                fielded.catch_position = pickup;
                let ctx = PlayContext {
                    runners: &runners,
                    fielders: &team,
                    try_catch_fielder: cf,
                    fielded_ball: &fielded,
                };
                let (play, throws) = if occupied {
                    let (play, throws, _) = plan_outfield_hit(
                        &ctx,
                        &mut *fixed_rng(),
                        RL::Right,
                        0,
                        ExtraBaseTendency::Balanced,
                        None,
                    )
                    .unwrap();
                    (play, throws)
                } else {
                    evaluate_defense_play_from(&ctx, &mut *fixed_rng(), None, None).unwrap()
                };
                assert_eq!(throws[0].unwrap().from, pickup);
                (
                    play.throw_target_base,
                    play.defense_time,
                    throws[0].unwrap().distance_m,
                )
            };
            assert_eq!(resolve(103.5), resolve(120.9));
        }
    }

    #[test]
    fn evaluate_defense_play_handles_deep_outfield_hit_to_second() {
        let center_fielder = fielder(Position::CF, 90.0, 0.0);
        let deep_hit = ball(TrajectoryType::Fly, 95.0, 0.0, 5.0, 120.0, 35.0);
        let runners = runners_on_base(None, None, None);
        let fielders = default_fielders();
        let fielded_ball = fielded_ball(deep_hit.clone(), center_fielder.position, 5.0, false);
        let ctx = PlayContext {
            runners: &runners,
            fielders: &fielders,
            try_catch_fielder: &center_fielder,
            fielded_ball: &fielded_ball,
        };

        let mut rng = fixed_rng();

        let result = evaluate_defense_play(&ctx, &mut *rng).unwrap();
        let shortstop = fielders
            .iter()
            .find(|fielder| fielder.is(Position::SS))
            .unwrap();
        let expected_defense_time = fielded_ball.time_to_field
            + DefenseTimeCalculator::default().best_outfield_throw_time(
                &center_fielder,
                &deep_hit.final_position,
                Base::Second,
                true,
                Some(shortstop),
            );

        assert_eq!(result.time_to_field, 5.0);
        assert_eq!(result.throw_target_base, Base::Second);
        assert_eq!(result.play_type, PlayType::TouchPlay);
        assert_eq!(result.final_fielder_position, Position::SB);
        assert_eq!(result.cutoff_fielder_position, Some(Position::SS));
        assert_near(result.defense_time, expected_defense_time);

        let pickup_position = PolarPosition::new(78.0, -8.0);
        let (trial, _) =
            evaluate_defense_play_from(&ctx, &mut *fixed_rng(), Some(pickup_position), None).unwrap();
        let expected_trial_time = fielded_ball.time_to_field
            + DefenseTimeCalculator::default().best_outfield_throw_time(
                &center_fielder,
                &pickup_position,
                Base::Second,
                true,
                Some(shortstop),
            );
        assert_eq!(trial.throw_target_base, result.throw_target_base);
        assert_near(trial.defense_time, expected_trial_time);
        assert!(trial.defense_time < result.defense_time);
        let (recovery, _) =
            evaluate_defense_play_from(&ctx, &mut *fixed_rng(), None, Some(pickup_position)).unwrap();
        assert_eq!(recovery.throw_target_base, result.throw_target_base);
        assert_near(recovery.defense_time, expected_trial_time);
    }
}
