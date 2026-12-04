//! Compare alternative air forces from the same launch and pre-fielding game state.

use super::{GameState, paired_contact::Play};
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

type Replay = Result<LiftOutcome, &'static str>;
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

    fn from_replay(play: Play) -> Replay {
        let batting = play
            .batting_result
            .ok_or("missing_replayed_batting_result")?;
        Ok(Self::new(batting, play.fielding.as_ref()))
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
}

thread_local! {
    static CAPTURE: RefCell<Option<Vec<LiftPlay>>> = const { RefCell::new(None) };
}

/// Scope diagnostic-only play replays to a synchronous game simulation.
pub fn with_airborne_lift_audit<T>(run: impl FnOnce() -> T) -> (T, Vec<LiftPlay>) {
    struct Restore(Option<Vec<LiftPlay>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            CAPTURE.replace(self.0.take());
        }
    }
    let _restore = Restore(CAPTURE.replace(Some(Vec::new())));
    let result = run();
    let plays = CAPTURE.take().expect("airborne lift audit is active");
    (result, plays)
}

pub(super) fn prepare(
    state: &GameState,
    pitcher_id: i64,
    batter_id: i64,
    batting_side: RL,
    contact: &SwingContactResult,
    launch: Option<Launch>,
) -> Option<LiftPlay> {
    if !CAPTURE.with_borrow(Option::is_some) {
        return None;
    }
    let (ball, metrics) = launch?;
    let replay = |flight| {
        let rng = state.rng.fork().ok_or("unforkable_rng")?;
        let play = state
            .replay_swing(
                pitcher_id,
                batter_id,
                batting_side,
                contact,
                Some((flight, metrics)),
                rng,
            )
            .map_err(|_| "play_replay_error")?;
        LiftOutcome::from_replay(play)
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
    Some(LiftPlay {
        batter_id,
        exit_speed_ms: ball.launch_speed,
        vertical_angle_deg: ball.launch_angle,
        backspin_rpm: ball.spin_rate * ball.spin_angle.to_radians().cos(),
        control,
        observed: Err("missing_live_batting_result"),
        published_strength: trial(AirborneLiftTrial::PublishedStrength),
        fixed_spin_axis: trial(AirborneLiftTrial::FixedSpinAxis),
        combined: trial(AirborneLiftTrial::Combined),
    })
}

impl LiftPlay {
    pub(super) fn record(mut self, state: &GameState, count_seq: u16) {
        let result = &state.game_result;
        if let Some(batting) = result
            .player_battings
            .last()
            .filter(|row| row.count_seq == count_seq)
        {
            let fielding = result
                .player_fieldings
                .iter()
                .rev()
                .take_while(|row| row.count_seq == count_seq)
                .find(|row| row.seq == 1);
            self.observed = Ok(LiftOutcome::new(batting.result, fielding));
        }
        CAPTURE.with_borrow_mut(|slot| {
            slot.as_mut()
                .expect("airborne lift audit is active")
                .push(self);
        });
    }
}
