//! After the first throw is committed to second, the batter can round for third.
use super::{
    fielding_config::TOUCH_PENALTY_TIME,
    fielding_formation::FieldingFormation,
    fielding_resolver::{
        DefensePlayResult, PlayContext, PlayType, ThrowLeg, ThrowPlan, find_fielder_by_position,
    },
    fielding_timing::DefenseTimeCalculator,
    running_resolver::RunnerAdvanceResult,
};
use crate::domain::{
    shared::{
        game::BattingResult,
        game_state::{ActiveRunner, GameError, Ruling},
        player::{Position, RL},
        stadium::Base,
    },
    strategy::baserunning_strategy::ExtraBaseTendency,
};

// Both observations are time from an observable action, not from contact.
const READ_THROW_SEC: f64 = 0.20;
const READ_TURN_SEC: f64 = 0.20;

pub(crate) struct Attempt {
    pub batter: ActiveRunner,
    pub arrival: f64,
    pub defense: DefensePlayResult,
    pub throws: ThrowPlan,
}

pub(crate) mod pursuit;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum Decision {
    OtherTarget,
    ThirdOccupied,
    MissingThrowOrBatter,
    OtherRunner,
    AlreadyReceived,
    InsufficientLead,
    AttemptSafe,
    AttemptOut,
}

pub(crate) fn try_third(
    ctx: &PlayContext,
    original: &DefensePlayResult,
    advance: &RunnerAdvanceResult,
    throws: ThrowPlan,
    side: RL,
    waiting_sec: f64,
    policy: ExtraBaseTendency,
) -> Result<Option<Attempt>, GameError> {
    let (attempt, decision) = decide(ctx, original, advance, throws, side, policy, true)?;
    if advance.batting_result == BattingResult::Double {
        crate::domain::shared::outfield_advance_audit::observe_pursuit(|audit| {
            audit.observe(
                ctx,
                original,
                advance,
                throws,
                side,
                policy,
                waiting_sec,
                decision,
            );
        });
    }
    Ok(attempt)
}

fn decide(
    ctx: &PlayContext,
    original: &DefensePlayResult,
    advance: &RunnerAdvanceResult,
    mut throws: ThrowPlan,
    side: RL,
    policy: ExtraBaseTendency,
    live: bool,
) -> Result<(Option<Attempt>, Decision), GameError> {
    if original.throw_target_base != Base::Second
        || original.play_type != PlayType::TouchPlay
        || advance.batting_result != BattingResult::Double
        || advance.ruling != Ruling::Safe
    {
        return Ok((None, Decision::OtherTarget));
    }
    if advance.unsaved_runners.runner_3rd.is_some() {
        return Ok((None, Decision::ThirdOccupied));
    }
    let (Some(first), Some(batter)) = (throws[0], ctx.runners.batter_runner) else {
        return Ok((None, Decision::MissingThrowOrBatter));
    };
    if advance.unsaved_runners.runner_id_on(Base::Second) != Some(batter.id)
        || advance.target_runner.map(|r| r.id) != Some(batter.id)
    {
        return Ok((None, Decision::OtherRunner));
    }

    let clock = DefenseTimeCalculator::default();
    let second = find_fielder_by_position(ctx.fielders, original.final_fielder_position)?;
    let third = find_fielder_by_position(ctx.fielders, Position::TB)?;
    let bag = Base::Third.polar_position();
    let second_bag = Base::Second.polar_position();
    let cover = clock.cover_arrival_time(third, Base::Third);
    // The first throw cannot be recalled. Preserve its actual cutoff point even
    // when the relay later changes direction.
    let mut release = original.time_to_field + first.thrower_prep_sec;
    let relay = if throws[1].is_some() {
        let player = find_fielder_by_position(ctx.fielders, first.receiver.position)?;
        let flight =
            clock.ball_flight_time(first.distance_m, ctx.try_catch_fielder.info.throw_speed);
        release = release.max(FieldingFormation::arrival_at(player, &first.to) - flight);
        Some((player, release + flight))
    } else {
        None
    };

    let recognized = release + READ_THROW_SEC;
    let turn = advance.runner_time.max(recognized);
    // Remove the prospective tag at second. A throw already received by
    // the time the batter turns does not present this opportunity.
    let received = original.defense_time - TOUCH_PENALTY_TIME;
    if turn >= received {
        return Ok((None, Decision::AlreadyReceived));
    }
    let arrival =
        ctx.runners.batter_runner_time_to(Base::Third, true, side)? + (turn - advance.runner_time);
    let seen_turn = turn + READ_TURN_SEC;
    let via_second = (received.max(seen_turn) + clock.direct_throw_time(second, &second_bag, &bag))
        .max(cover)
        + TOUCH_PENALTY_TIME;
    // The runner judges the observed return, without knowing the relay's response.
    if via_second - arrival < policy.required_margin(batter.skills.extra_base_tendency) {
        return Ok((None, Decision::InsufficientLead));
    }

    let mut defense_time = via_second;
    let mut last = second;
    let mut from = second_bag;
    let mut index = if relay.is_some() { 2 } else { 1 };
    if let Some((cutoff, caught)) = relay {
        let deadline = caught + cutoff.info.prep_time;
        let redirected = (caught + clock.direct_throw_time(cutoff, &first.to, &bag)).max(cover)
            + TOUCH_PENALTY_TIME;
        if seen_turn < deadline && redirected < via_second {
            defense_time = redirected;
            last = cutoff;
            from = first.to;
            index = 1;
        }
    }
    throws[index] = Some(ThrowLeg::new(last, third, &from, &bag));
    if live {
        tracing::debug!(target: "saberbb::secondary_advance",
        batter_id = batter.id, release, recognized, turn, received, via_second,
        relay_release = ?relay.map(|(p, t)| t + p.info.prep_time),
        redirected = last.position != second.position, arrival, defense_time,
        "batter attempts third");
    }
    let outcome = if defense_time >= arrival {
        Decision::AttemptSafe
    } else {
        Decision::AttemptOut
    };
    Ok((
        Some(Attempt {
            batter,
            arrival,
            defense: DefensePlayResult {
                time_to_field: original.time_to_field,
                throw_target_base: Base::Third,
                play_type: PlayType::TouchPlay,
                final_fielder_id: third.id,
                final_fielder_position: third.position,
                cutoff_fielder_id: Some(last.id),
                cutoff_fielder_position: Some(last.position),
                defense_time,
            },
            throws,
        }),
        outcome,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{
        resolver::running_resolver::{OutfieldRunningPlan, RunnersOnBase},
        shared::ball::{BattedBall, FieldedBall},
        test_support::{active_runner, default_fielders},
        util::PolarPosition,
    };

    // RF -> SS or RF -> SB -> SS. Slow arm at second makes a return via
    // the bag attractive, even when the cutoff could still throw to third.
    fn play(
        pickup: f64,
        relay: bool,
        arm: f64,
        blocked: bool,
        policy: ExtraBaseTendency,
    ) -> Option<Attempt> {
        let mut players = default_fielders();
        for (i, p) in players.iter_mut().enumerate() {
            p.id = i as i64 + 1;
        }
        players[5].info.throw_speed = arm;
        let (rf, cut, ss) = (&players[6], &players[3], &players[5]);
        let origin = PolarPosition::new(100., 0.);
        let ball = FieldedBall {
            ball: BattedBall::default(),
            fielded_by: Position::RF,
            catch_position: origin,
            time_to_field: pickup,
            is_fly_catch: false,
        };
        let mut batter = active_runner(11);
        batter.skills.speed = 8.;
        let runners = RunnersOnBase {
            batter_runner: Some(batter),
            ..Default::default()
        };
        let ctx = PlayContext {
            fielders: &players,
            try_catch_fielder: rf,
            runners: &runners,
            fielded_ball: &ball,
        };
        let clock = DefenseTimeCalculator::default();
        let bag = Base::Second.polar_position();
        let point = clock.cutoff_position(&origin, Base::Second);
        let (throws, elapsed) = if relay {
            (
                [
                    Some(ThrowLeg::new(rf, cut, &origin, &point)),
                    Some(ThrowLeg::new(cut, ss, &point, &bag)),
                    None,
                ],
                clock.relay_throw_time(rf, &origin, Base::Second, cut),
            )
        } else {
            (
                [Some(ThrowLeg::new(rf, ss, &origin, &bag)), None, None],
                clock.direct_throw_time(rf, &origin, &bag),
            )
        };
        let defense = DefensePlayResult {
            time_to_field: pickup,
            throw_target_base: Base::Second,
            play_type: PlayType::TouchPlay,
            final_fielder_id: ss.id,
            final_fielder_position: ss.position,
            cutoff_fielder_id: relay.then_some(cut.id),
            cutoff_fielder_position: relay.then_some(cut.position),
            defense_time: pickup + elapsed + TOUCH_PENALTY_TIME,
        };
        let mut advance = runners.after_outfield_hit(&defense, RL::Right).unwrap();
        if blocked {
            advance.unsaved_runners.runner_3rd = Some(active_runner(99));
        }
        try_third(&ctx, &defense, &advance, throws, RL::Right, 0., policy).unwrap()
    }

    fn resolve(a: &Attempt) -> RunnerAdvanceResult {
        OutfieldRunningPlan::continue_to_third(None, a.batter, a.arrival, 0).resolve(&a.defense)
    }

    #[test]
    fn committed_direct_throw_is_forwarded_without_a_tag_at_second() {
        let a = play(6.5, false, 12., false, ExtraBaseTendency::Balanced).unwrap();
        assert_eq!(a.throws[0].unwrap().receiver.position, Position::SS);
        assert_eq!(a.throws[1].unwrap().thrower.position, Position::SS);
        assert!(a.throws[2].is_none());
        let expected = 6.5
            + 0.6
            + DefenseTimeCalculator::default()
                .ball_flight_time(a.throws[0].unwrap().distance_m, 35.)
            + 0.6
            + a.throws[1].unwrap().distance_m / 12.
            + TOUCH_PENALTY_TIME;
        assert!((expected - a.defense.defense_time).abs() < 1e-9);
        let result = resolve(&a);
        assert_eq!(result.batting_result, BattingResult::Triple);
        assert_eq!(result.unsaved_runners.runner_id_on(Base::Third), Some(11));
    }

    #[test]
    fn cutoff_can_redirect_before_release_and_retire_batter_after_double() {
        let a = play(6.5, true, 12., false, ExtraBaseTendency::Balanced).unwrap();
        assert_eq!(a.throws[0].unwrap().receiver.position, Position::SB);
        assert_eq!(a.throws[0].unwrap().to, a.throws[1].unwrap().from);
        assert_eq!(a.throws[1].unwrap().receiver.position, Position::TB);
        assert!(a.throws[2].is_none());
        let result = resolve(&a);
        assert_eq!(result.ruling, Ruling::Out);
        assert_eq!(result.batting_result, BattingResult::Double);
        assert!(
            result.unsaved_runners.runner_2nd.is_none()
                && result.unsaved_runners.runner_3rd.is_none()
        );
    }

    #[test]
    fn late_turn_keeps_both_original_legs() {
        let a = play(5.6, true, 9., false, ExtraBaseTendency::Balanced).unwrap();
        assert_eq!(
            a.throws.map(|leg| leg.unwrap().receiver.position),
            [Position::SB, Position::SS, Position::TB]
        );
        assert_eq!(resolve(&a).ruling, Ruling::Safe);
    }

    #[test]
    fn late_release_delays_departure_until_the_throw_is_recognized() {
        let a = play(7.4, false, 12., false, ExtraBaseTendency::Balanced).unwrap();
        let runners = RunnersOnBase {
            batter_runner: Some(a.batter),
            ..Default::default()
        };
        let second = runners
            .batter_runner_time_to(Base::Second, true, RL::Right)
            .unwrap();
        let third = runners
            .batter_runner_time_to(Base::Third, true, RL::Right)
            .unwrap();
        let recognized = 7.4 + a.throws[0].unwrap().thrower_prep_sec + READ_THROW_SEC;
        assert!(recognized > second);
        assert!((a.arrival - third - (recognized - second)).abs() < 1e-9);
    }

    #[test]
    fn respect_occupied_third_and_required_margin() {
        use ExtraBaseTendency::*;
        assert!(play(6.5, false, 12., true, Aggressive).is_none());
        assert!(play(6.5, false, 35., false, Balanced).is_none());
        assert!(play(6.5, false, 18., false, Aggressive).is_some());
        assert!(play(6.5, false, 18., false, Conservative).is_none());
    }

    #[test]
    fn audit_observes_decisions_without_changing_attempts() {
        use crate::domain::shared::outfield_advance_audit::OutfieldAdvanceAudit;
        let mut audit = OutfieldAdvanceAudit::default();
        audit.observe_game(|| {
            let play_one =
                |relay, arm, blocked| play(6.5, relay, arm, blocked, ExtraBaseTendency::Balanced);
            assert!(play_one(false, 35., false).is_none());
            assert!(play_one(false, 12., true).is_none());
            assert_eq!(
                resolve(&play_one(false, 12., false).unwrap()).ruling,
                Ruling::Safe
            );
            assert_eq!(
                resolve(&play_one(true, 12., false).unwrap()).ruling,
                Ruling::Out
            );
        });
        let report = serde_json::to_value(audit).unwrap();
        let p = &report["pursuit"];
        assert_eq!(p["provisional_doubles"], 4);
        for reason in [
            "attempt_safe",
            "attempt_out",
            "third_occupied",
            "insufficient_lead",
        ] {
            assert_eq!(p["live"][reason], 1);
        }
        assert_eq!(p["replay_errors"], 0);
        for peak in ["200ms", "400ms", "600ms"] {
            let counts = p["by_peak_delay"][peak].as_object().unwrap();
            assert_eq!(counts.values().map(|n| n.as_u64().unwrap()).sum::<u64>(), 4);
        }
    }
}
