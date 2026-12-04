//! Compare alternative air forces from the same launch and pre-fielding game state.

use super::{
    GameState,
    lift_line_drive_trace::{self, LineDriveTrace},
    paired_contact::Play,
};
use crate::domain::{
    resolver::{
        batting_resolver::{AirborneLiftTrial, SwingContactResult, replay_airborne_lift},
        fielding_physics::CatchType,
    },
    shared::{
        ball::BattedBall,
        game::BattingResult,
        game_stats::{PlayerGameBattingMetrics, PlayerGameFielding},
        player::RL,
    },
};
use std::cell::RefCell;

pub(super) type Replay = Result<LiftOutcome, &'static str>;
type Launch = (BattedBall, PlayerGameBattingMetrics);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LiftOutcome {
    pub batting: BattingResult,
    pub air_catch: bool,
    pub outfield_air_catch: bool,
}

impl LiftOutcome {
    fn new(batting: BattingResult, fielding: Option<&PlayerGameFielding>) -> Self {
        let catch = fielding
            .and_then(|fielding| fielding.catch_diagnostics)
            .filter(|c| {
                batting == BattingResult::Out
                    && c.catch_type == CatchType::DirectFly
                    && c.error_type.is_none()
            });
        Self {
            batting,
            air_catch: catch.is_some(),
            outfield_air_catch: catch.is_some_and(|c| c.fielder_position.is_outfielder()),
        }
    }

    pub(super) fn from_replay(play: &Play) -> Replay {
        let batting = play
            .batting_result
            .ok_or("missing_replayed_batting_result")?;
        Ok(Self::new(batting, play.fielding.as_ref()))
    }

    pub(super) fn from_live(state: &GameState, count_seq: u16) -> Replay {
        let result = &state.game_result;
        let batting = result
            .player_battings
            .last()
            .filter(|row| row.count_seq == count_seq)
            .ok_or("missing_live_batting_result")?;
        let fielding = result
            .player_fieldings
            .iter()
            .rev()
            .take_while(|row| row.count_seq == count_seq)
            .find(|row| row.seq == 1);
        Ok(Self::new(batting.result, fielding))
    }
}

pub struct LiftPlay {
    pub batter_id: i64,
    pub exit_speed_ms: f64,
    pub vertical_angle_deg: f64,
    pub backspin_rpm: f64,
    pub control: Replay,
    pub observed: Replay,
    pub published_strength: Replay,
    pub fixed_spin_axis: Replay,
    pub combined: Replay,
    pub line_drive_trace: Option<Box<LineDriveTrace>>,
}

struct Capture {
    trace_line_drives: bool,
    plays: Vec<LiftPlay>,
}

thread_local! {
    static CAPTURE: RefCell<Option<Capture>> = const { RefCell::new(None) };
}

/// Scope diagnostic-only play replays to a synchronous game simulation.
pub fn with_airborne_lift_audit<T>(run: impl FnOnce() -> T) -> (T, Vec<LiftPlay>) {
    with_capture(false, run)
}

/// Include physical and fielding details for low top-spun out/single transitions.
pub fn with_airborne_lift_line_drive_trace<T>(run: impl FnOnce() -> T) -> (T, Vec<LiftPlay>) {
    with_capture(true, run)
}

fn with_capture<T>(trace_line_drives: bool, run: impl FnOnce() -> T) -> (T, Vec<LiftPlay>) {
    struct Restore(Option<Capture>);
    impl Drop for Restore {
        fn drop(&mut self) {
            CAPTURE.replace(self.0.take());
        }
    }
    let _restore = Restore(CAPTURE.replace(Some(Capture {
        trace_line_drives,
        plays: Vec::new(),
    })));
    let result = run();
    let capture = CAPTURE.take().expect("airborne lift audit is active");
    (result, capture.plays)
}

pub(super) fn prepare(
    state: &GameState,
    pitcher_id: i64,
    batter_id: i64,
    batting_side: RL,
    contact: &SwingContactResult,
    launch: Option<Launch>,
) -> Option<LiftPlay> {
    let trace_line_drives =
        CAPTURE.with_borrow(|capture| capture.as_ref().map(|capture| capture.trace_line_drives))?;
    let (ball, metrics) = launch?;
    let replay = |flight| {
        let rng = state.rng.fork().ok_or("unforkable_rng")?;
        state
            .replay_swing(
                pitcher_id,
                batter_id,
                batting_side,
                contact,
                Some((flight, metrics)),
                rng,
            )
            .map_err(|_| "play_replay_error")
    };
    let control = replay(ball);
    let trial = |model| {
        if metrics.hla_model_version != Some(2) || !metrics.final_hla_deg.is_finite() {
            return Err("missing_launch_direction");
        }
        let trajectory = replay_airborne_lift(&ball, metrics.final_hla_deg, &state.stadium, model)
            .map_err(|_| "trajectory_replay_error")?;
        replay(trajectory)
    };
    let strength = trial(AirborneLiftTrial::PublishedStrength);
    let backspin_rpm = ball.spin_rate * ball.spin_angle.to_radians().cos();
    let line_drive_trace = match (&control, &strength) {
        (Ok(control), Ok(strength))
            if trace_line_drives
                && (10.0..20.0).contains(&ball.launch_angle)
                && backspin_rpm < 0.0 =>
        {
            lift_line_drive_trace::compare(
                state,
                pitcher_id,
                batter_id,
                ball,
                metrics.final_hla_deg,
                control,
                strength,
            )
            .map(Box::new)
        }
        _ => None,
    };
    Some(LiftPlay {
        batter_id,
        exit_speed_ms: ball.launch_speed,
        vertical_angle_deg: ball.launch_angle,
        backspin_rpm,
        control: control
            .as_ref()
            .map_err(|&e| e)
            .and_then(LiftOutcome::from_replay),
        observed: Err("missing_live_batting_result"),
        published_strength: strength
            .as_ref()
            .map_err(|&e| e)
            .and_then(LiftOutcome::from_replay),
        fixed_spin_axis: trial(AirborneLiftTrial::FixedSpinAxis)
            .as_ref()
            .map_err(|&e| e)
            .and_then(LiftOutcome::from_replay),
        combined: trial(AirborneLiftTrial::Combined)
            .as_ref()
            .map_err(|&e| e)
            .and_then(LiftOutcome::from_replay),
        line_drive_trace,
    })
}

impl LiftPlay {
    pub(super) fn record(mut self, state: &GameState, count_seq: u16) {
        self.observed = LiftOutcome::from_live(state, count_seq);
        CAPTURE.with_borrow_mut(|slot| {
            slot.as_mut()
                .expect("airborne lift audit is active")
                .plays
                .push(self);
        });
    }
}
