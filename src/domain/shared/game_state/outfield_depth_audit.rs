//! Replay the full fielding play with only the outfield starting depths changed.

use super::{
    GameState,
    airborne_lift_audit::{LiftOutcome, Replay},
};
use crate::domain::{
    resolver::batting_resolver::SwingContactResult,
    shared::{ball::BattedBall, game_stats::PlayerGameBattingMetrics, player::RL},
};
use std::cell::RefCell;

/// Signed radial offsets from the ordinary starting positions, in meters.
pub const OUTFIELD_DEPTH_OFFSETS_M: [i8; 4] = [-6, -3, 3, 6];

pub struct OutfieldDepthPlay {
    pub batter_id: i64,
    pub ball: BattedBall,
    pub control: Replay,
    pub observed: Replay,
    pub alternatives: [Replay; OUTFIELD_DEPTH_OFFSETS_M.len()],
}

thread_local! {
    static PLAYS: RefCell<Option<Vec<OutfieldDepthPlay>>> = const { RefCell::new(None) };
}

/// Collect paired depth replays during a synchronous game simulation.
pub fn with_outfield_depth_audit<T>(run: impl FnOnce() -> T) -> (T, Vec<OutfieldDepthPlay>) {
    struct Restore(Option<Vec<OutfieldDepthPlay>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            PLAYS.replace(self.0.take());
        }
    }
    let _restore = Restore(PLAYS.replace(Some(Vec::new())));
    let result = run();
    let plays = PLAYS.take().expect("depth audit is active");
    (result, plays)
}

pub(super) fn prepare(
    state: &GameState,
    pitcher_id: i64,
    batter_id: i64,
    batting_side: RL,
    contact: &SwingContactResult,
    launch: Option<(BattedBall, PlayerGameBattingMetrics)>,
) -> Option<OutfieldDepthPlay> {
    if !PLAYS.with_borrow(Option::is_some) {
        return None;
    }
    let (ball, _) = launch?;
    let replay = |depth_m| {
        let rng = state.rng.fork().ok_or("unforkable_rng")?;
        let mut replay = state.swing_replay_state(rng);
        replay.outfield_depth_offset_m = depth_m;
        let play = replay
            .resolve_replayed_swing(pitcher_id, batter_id, batting_side, contact, launch)
            .map_err(|_| "play_replay_error")?;
        LiftOutcome::from_replay(&play)
    };
    Some(OutfieldDepthPlay {
        batter_id,
        ball,
        control: replay(0),
        observed: Err("missing_live_batting_result"),
        alternatives: OUTFIELD_DEPTH_OFFSETS_M.map(replay),
    })
}

impl OutfieldDepthPlay {
    pub(super) fn record(mut self, state: &GameState, count_seq: u16) {
        self.observed = LiftOutcome::from_live(state, count_seq);
        PLAYS.with_borrow_mut(|slot| {
            slot.as_mut().expect("depth audit is active").push(self);
        });
    }
}
