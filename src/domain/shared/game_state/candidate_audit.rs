//! Matched airborne candidate trials, each from a fresh fork of the live state.
use super::{
    GameState,
    airborne_lift_audit::{LiftOutcome, Replay},
    outfield_depth_audit::replay_outfield,
};
use crate::domain::{
    resolver::{batting_resolver::SwingContactResult, fielding_resolver::AirCandidatePolicy},
    shared::{
        ball::{BattedBall, OutboundResult},
        game_stats::PlayerGameBattingMetrics,
        player::RL,
    },
};
use std::cell::RefCell;

pub struct CandidatePlay {
    pub count_seq: u16,
    pub ball: BattedBall,
    pub observed: Replay,
    pub control: Replay,
    pub alternatives: [Replay; 3],
}

thread_local! {
    static CAPTURE: RefCell<Option<Vec<CandidatePlay>>> = const { RefCell::new(None) };
}

pub fn with_candidate_audit<T>(run: impl FnOnce() -> T) -> (T, Vec<CandidatePlay>) {
    struct Restore(Option<Vec<CandidatePlay>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            CAPTURE.replace(self.0.take());
        }
    }
    let _restore = Restore(CAPTURE.replace(Some(Vec::new())));
    let result = run();
    (result, CAPTURE.take().unwrap())
}

pub(super) fn prepare(
    state: &GameState,
    pitcher_id: i64,
    batter_id: i64,
    side: RL,
    contact: &SwingContactResult,
    flight: Option<(BattedBall, PlayerGameBattingMetrics)>,
) -> Option<CandidatePlay> {
    if !CAPTURE.with_borrow(Option::is_some) {
        return None;
    }
    let launch = flight?;
    if !matches!(
        launch.0.outbound_result,
        OutboundResult::InField | OutboundResult::GroundRuleDouble
    ) {
        return None;
    }
    let replay = || replay_outfield(state, pitcher_id, batter_id, side, contact, launch, |_| {});
    use AirCandidatePolicy::*;
    Some(CandidatePlay {
        count_seq: state.count_seq,
        ball: launch.0,
        observed: Err("missing_live_result"),
        control: Legacy.run(replay),
        alternatives: [Direction, Distance, Both].map(|arm| arm.run(replay)),
    })
}

impl CandidatePlay {
    pub(super) fn record(mut self, state: &GameState, seq: u16) {
        self.observed = LiftOutcome::from_live(state, seq);
        CAPTURE.with_borrow_mut(|slot| slot.as_mut().unwrap().push(self));
    }
}
