//! Replay the full fielding play with alternative outfield starting positions.

use super::{
    GameState, with_outfield_depth_trial,
    airborne_lift_audit::{LiftOutcome, Replay},
};
use crate::domain::{
    resolver::batting_resolver::SwingContactResult,
    shared::{
        ball::{BattedBall, OutboundResult},
        game_stats::PlayerGameBattingMetrics,
        player::RL,
        stadium::Base,
    },
};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::Arc;

/// Signed radial offsets from the ordinary starting positions, in meters.
pub const OUTFIELD_DEPTH_OFFSETS_M: [i8; 4] = [-6, -3, 3, 6];
pub const ALIGNMENT_BASE_DEPTH_M: i8 = 3;
pub const ALIGNMENT_DEEP_DEPTH_M: i8 = 6;
pub const ALIGNMENT_PULL_SHADE_DEG: f64 = 4.0;
pub const OUTFIELD_ALIGNMENT_ARMS: [&str; 3] = ["depth_only", "pull_side_only", "combined"];
/// Center fielder depth relative to the live alignment. Negative values move toward home.
pub const CENTER_FIELD_DEPTH_DELTAS_M: [i8; 2] = [-3, -6];

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct OutfieldBatterAlignment {
    pub deeper: bool,
    pub shade_pull: bool,
}

pub struct OutfieldDepthPlay {
    pub batter_id: i64,
    pub ball: BattedBall,
    pub control: Replay,
    pub observed: Replay,
    pub alternatives: [Replay; OUTFIELD_DEPTH_OFFSETS_M.len()],
}

pub struct OutfieldAlignmentPlay {
    pub batter_id: i64,
    pub ball: BattedBall,
    pub pull_angle_deg: f64,
    pub alignment: OutfieldBatterAlignment,
    pub control: Replay,
    pub observed: Replay,
    pub alternatives: [Replay; OUTFIELD_ALIGNMENT_ARMS.len()],
}

pub struct CenterFieldDepthPlay {
    pub count_seq: u16,
    pub batter_id: i64,
    pub ball: BattedBall,
    pub control: Replay,
    pub observed: Replay,
    pub alternatives: [Replay; CENTER_FIELD_DEPTH_DELTAS_M.len()],
}

pub struct CenterFieldDepthPolicyPlay {
    pub count_seq: u16,
    pub batter_id: i64,
    pub runners_before: [Option<i64>; 3],
    pub runners_after: [Option<i64>; 3],
}

struct CenterFieldDepthPolicy {
    batters: Arc<BTreeSet<i64>>,
    delta_m: i8,
    plays: Vec<CenterFieldDepthPolicyPlay>,
}

struct AlignmentCapture {
    by_batter: Rc<BTreeMap<i64, OutfieldBatterAlignment>>,
    plays: Vec<OutfieldAlignmentPlay>,
}

thread_local! {
    static PLAYS: RefCell<Option<Vec<OutfieldDepthPlay>>> = const { RefCell::new(None) };
    static ALIGNMENT: RefCell<Option<AlignmentCapture>> = const { RefCell::new(None) };
    static CENTER_DEPTH: RefCell<Option<Vec<CenterFieldDepthPlay>>> = const { RefCell::new(None) };
    static CENTER_POLICY: RefCell<Option<CenterFieldDepthPolicy>> = const { RefCell::new(None) };
}

/// Run a full game with a depth delta for the center fielder keyed by the active batter.
pub fn with_center_field_depth_policy<T>(
    batters: Arc<BTreeSet<i64>>,
    delta_m: i8,
    run: impl FnOnce() -> T,
) -> (T, Vec<CenterFieldDepthPolicyPlay>) {
    struct Restore(Option<CenterFieldDepthPolicy>);
    impl Drop for Restore {
        fn drop(&mut self) {
            CENTER_POLICY.replace(self.0.take());
        }
    }
    let _restore = Restore(CENTER_POLICY.replace(Some(CenterFieldDepthPolicy {
        batters,
        delta_m,
        plays: Vec::new(),
    })));
    let result = run();
    let capture = CENTER_POLICY
        .take()
        .expect("center field depth policy is active");
    (result, capture.plays)
}

pub(super) fn policy_depth_delta_m(batter_id: i64) -> i8 {
    CENTER_POLICY.with_borrow(|slot| {
        slot.as_ref()
            .filter(|policy| policy.batters.contains(&batter_id))
            .map_or(0, |policy| policy.delta_m)
    })
}

fn occupied_bases(state: &GameState) -> [Option<i64>; 3] {
    let runners = state.inning_state.runners.current_runners();
    [Base::First, Base::Second, Base::Third].map(|base| runners.runner_id_on(base))
}

impl CenterFieldDepthPolicyPlay {
    pub(super) fn prepare(state: &GameState, batter_id: i64) -> Option<Self> {
        CENTER_POLICY.with_borrow(|slot| {
            slot.as_ref()
                .filter(|policy| policy.batters.contains(&batter_id))
                .map(|_| Self {
                    count_seq: state.count_seq,
                    batter_id,
                    runners_before: occupied_bases(state),
                    runners_after: [None; 3],
                })
        })
    }

    pub(super) fn record(mut self, state: &GameState) {
        self.runners_after = occupied_bases(state);
        CENTER_POLICY.with_borrow_mut(|slot| {
            slot.as_mut()
                .expect("center field depth policy is active")
                .plays
                .push(self);
        });
    }
}

/// Compare center fielder depth on realized contacts without advancing the live game.
pub fn with_center_field_depth_audit<T>(run: impl FnOnce() -> T) -> (T, Vec<CenterFieldDepthPlay>) {
    struct Restore(Option<Vec<CenterFieldDepthPlay>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            CENTER_DEPTH.replace(self.0.take());
        }
    }
    let _restore = Restore(CENTER_DEPTH.replace(Some(Vec::new())));
    let result = run();
    let plays = CENTER_DEPTH
        .take()
        .expect("center field depth audit is active");
    (result, plays)
}

/// Collect paired depth replays with a zero-offset control during a synchronous game.
pub fn with_outfield_depth_audit<T>(run: impl FnOnce() -> T) -> (T, Vec<OutfieldDepthPlay>) {
    struct Restore(Option<Vec<OutfieldDepthPlay>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            PLAYS.replace(self.0.take());
        }
    }
    let _restore = Restore(PLAYS.replace(Some(Vec::new())));
    let result = with_outfield_depth_trial(0, run);
    let plays = PLAYS.take().expect("depth audit is active");
    (result, plays)
}

/// Capture alignment replays against profiles fixed before the simulated games.
pub fn with_outfield_alignment_audit<T>(
    by_batter: Rc<BTreeMap<i64, OutfieldBatterAlignment>>,
    run: impl FnOnce() -> T,
) -> (T, Vec<OutfieldAlignmentPlay>) {
    struct Restore(Option<AlignmentCapture>);
    impl Drop for Restore {
        fn drop(&mut self) {
            ALIGNMENT.replace(self.0.take());
        }
    }
    let _restore = Restore(ALIGNMENT.replace(Some(AlignmentCapture {
        by_batter,
        plays: Vec::new(),
    })));
    let result = run();
    let capture = ALIGNMENT.take().expect("alignment audit is active");
    (result, capture.plays)
}

type Launch = (BattedBall, PlayerGameBattingMetrics);

pub(super) fn replay_outfield(
    state: &GameState,
    pitcher_id: i64,
    batter_id: i64,
    batting_side: RL,
    contact: &SwingContactResult,
    launch: Launch,
    adjust: impl FnOnce(&mut GameState),
) -> Replay {
    let rng = state.rng.fork().ok_or("unforkable_rng")?;
    let mut replay = state.swing_replay_state(rng);
    adjust(&mut replay);
    let play = replay
        .resolve_replayed_swing(pitcher_id, batter_id, batting_side, contact, Some(launch))
        .map_err(|_| "play_replay_error")?;
    LiftOutcome::from_replay(&play)
}

pub(super) fn prepare_center_field_depth(
    state: &GameState,
    pitcher_id: i64,
    batter_id: i64,
    batting_side: RL,
    contact: &SwingContactResult,
    launch: Option<Launch>,
) -> Option<CenterFieldDepthPlay> {
    if !CENTER_DEPTH.with_borrow(Option::is_some) {
        return None;
    }
    let launch = launch?;
    if launch.0.outbound_result == OutboundResult::Foul {
        return None;
    }
    let replay = |delta_m| {
        replay_outfield(
            state,
            pitcher_id,
            batter_id,
            batting_side,
            contact,
            launch,
            |replay| {
                replay.center_field_depth_offset_m += delta_m;
            },
        )
    };
    Some(CenterFieldDepthPlay {
        count_seq: state.count_seq,
        batter_id,
        ball: launch.0,
        control: replay(0),
        observed: Err("missing_live_batting_result"),
        alternatives: CENTER_FIELD_DEPTH_DELTAS_M.map(replay),
    })
}

impl CenterFieldDepthPlay {
    pub(super) fn record(mut self, state: &GameState) {
        self.observed = LiftOutcome::from_live(state, self.count_seq);
        CENTER_DEPTH.with_borrow_mut(|slot| {
            slot.as_mut()
                .expect("center field depth audit is active")
                .push(self);
        });
    }
}

pub(super) fn prepare(
    state: &GameState,
    pitcher_id: i64,
    batter_id: i64,
    batting_side: RL,
    contact: &SwingContactResult,
    launch: Option<Launch>,
) -> Option<OutfieldDepthPlay> {
    if !PLAYS.with_borrow(Option::is_some) {
        return None;
    }
    let launch = launch?;
    let replay = |depth_m| {
        replay_outfield(
            state,
            pitcher_id,
            batter_id,
            batting_side,
            contact,
            launch,
            |replay| {
                replay.outfield_depth_offset_m = depth_m;
                replay.center_field_angle_offset_deg = 0.0;
            },
        )
    };
    Some(OutfieldDepthPlay {
        batter_id,
        ball: launch.0,
        control: replay(0),
        observed: Err("missing_live_batting_result"),
        alternatives: OUTFIELD_DEPTH_OFFSETS_M.map(replay),
    })
}

pub(super) fn prepare_alignment(
    state: &GameState,
    pitcher_id: i64,
    batter_id: i64,
    batting_side: RL,
    contact: &SwingContactResult,
    launch: Option<Launch>,
) -> Option<OutfieldAlignmentPlay> {
    let alignment = ALIGNMENT.with_borrow(|capture| {
        capture
            .as_ref()
            .map(|c| c.by_batter.get(&batter_id).copied().unwrap_or_default())
    })?;
    let launch = launch?;
    let base_depth_m = state.outfield_depth_offset_m;
    let base_angle_deg = state.center_field_angle_offset_deg;
    let pull_sign = -batting_side.handedness_sign();
    let replay = |depth_m, angle_deg| {
        replay_outfield(
            state,
            pitcher_id,
            batter_id,
            batting_side,
            contact,
            launch,
            |replay| {
                replay.outfield_depth_offset_m = depth_m;
                replay.center_field_angle_offset_deg = angle_deg;
            },
        )
    };
    let control = replay(base_depth_m, base_angle_deg);
    let depth_m = if alignment.deeper {
        base_depth_m + (ALIGNMENT_DEEP_DEPTH_M - ALIGNMENT_BASE_DEPTH_M)
    } else {
        base_depth_m
    };
    let angle_deg = if alignment.shade_pull {
        base_angle_deg + pull_sign * ALIGNMENT_PULL_SHADE_DEG
    } else {
        base_angle_deg
    };
    let depth_only = if alignment.deeper {
        replay(depth_m, base_angle_deg)
    } else {
        control
    };
    let pull_side_only = if alignment.shade_pull {
        replay(base_depth_m, angle_deg)
    } else {
        control
    };
    let combined = match (alignment.deeper, alignment.shade_pull) {
        (true, true) => replay(depth_m, angle_deg),
        (true, false) => depth_only,
        (false, true) => pull_side_only,
        (false, false) => control,
    };
    Some(OutfieldAlignmentPlay {
        batter_id,
        ball: launch.0,
        pull_angle_deg: pull_sign * launch.1.final_hla_deg,
        alignment,
        control,
        observed: Err("missing_live_batting_result"),
        alternatives: [depth_only, pull_side_only, combined],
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

impl OutfieldAlignmentPlay {
    pub(super) fn record(mut self, state: &GameState, count_seq: u16) {
        self.observed = LiftOutcome::from_live(state, count_seq);
        ALIGNMENT.with_borrow_mut(|slot| {
            slot.as_mut()
                .expect("alignment audit is active")
                .plays
                .push(self);
        });
    }
}
