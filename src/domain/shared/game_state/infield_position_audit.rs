//! Paired full-play replays of fair grounders at alternative middle-infield angles.

use super::{GameState, Ruling, paired_contact::Play};
use crate::domain::{
    resolver::{batting_resolver::SwingContactResult, fielding_physics::CatchType},
    shared::{
        ball::{BattedBall, INFIELD_DISTANCE, OutboundResult, TrajectoryType},
        game::BattingResult,
        game_stats::PlayerGameBattingMetrics,
        player::{Position, RL},
        stadium::Base,
    },
};
use std::cell::RefCell;

pub const INFIELD_SHIFT_ARMS: [&str; 3] = ["toward_second_base", "toward_lines", "toward_pull"];
pub const INFIELD_SHIFT_ANGLE_DEG: f64 = 4.0;
pub(super) const TOWARD_SECOND_BASE_OFFSETS_DEG: [f64; 2] =
    [INFIELD_SHIFT_ANGLE_DEG, -INFIELD_SHIFT_ANGLE_DEG];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GrounderOutcome {
    pub batting: BattingResult,
    pub retrieving_position: Option<Position>,
    pub infield_pickup: bool,
    pub batter_out_at_first: bool,
}

impl GrounderOutcome {
    fn from_play(play: &Play, batter_id: i64) -> Replay {
        let batting = play.batting_result.ok_or("missing_batting_result")?;
        let diagnostics = play.fielding.and_then(|f| f.catch_diagnostics);
        let infield_pickup = diagnostics.is_some_and(|catch| {
            catch.catch_type != CatchType::DirectFly
                && catch.fielder_position.is_infielder()
                && catch
                    .catch_position
                    .is_some_and(|p| p.distance < INFIELD_DISTANCE)
        });
        Ok(Self {
            batting,
            retrieving_position: play.fielding.map(|f| f.catch_fielder_position),
            infield_pickup,
            batter_out_at_first: play.running.iter().any(|r| {
                r.target_runner_id == Some(batter_id)
                    && r.throw_target_base == Base::First
                    && r.ruling == Ruling::Out
            }),
        })
    }
}

type Replay = Result<GrounderOutcome, &'static str>;
type Launch = (BattedBall, PlayerGameBattingMetrics);

pub struct InfieldPositionPlay {
    pub batter_id: i64,
    pub pull_angle_deg: f64,
    pub control: Replay,
    pub observed: Replay,
    pub alternatives: [Replay; INFIELD_SHIFT_ARMS.len()],
}

thread_local! {
    static PLAYS: RefCell<Option<Vec<InfieldPositionPlay>>> = const { RefCell::new(None) };
}

pub fn with_infield_position_audit<T>(run: impl FnOnce() -> T) -> (T, Vec<InfieldPositionPlay>) {
    struct Restore(Option<Vec<InfieldPositionPlay>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            PLAYS.replace(self.0.take());
        }
    }
    let _restore = Restore(PLAYS.replace(Some(Vec::new())));
    let result = run();
    (
        result,
        PLAYS.take().expect("infield position audit is active"),
    )
}

fn trial_offsets(pull_sign: f64) -> [[f64; 2]; INFIELD_SHIFT_ARMS.len()] {
    let angle = INFIELD_SHIFT_ANGLE_DEG;
    [
        TOWARD_SECOND_BASE_OFFSETS_DEG,
        [-angle, angle],
        [pull_sign * angle; 2],
    ]
}

pub(super) fn prepare(
    state: &GameState,
    pitcher_id: i64,
    batter_id: i64,
    batting_side: RL,
    contact: &SwingContactResult,
    launch: Option<Launch>,
) -> Option<InfieldPositionPlay> {
    if !PLAYS.with_borrow(Option::is_some) {
        return None;
    }
    let launch = launch?;
    if launch.0.outbound_result != OutboundResult::InField
        || launch.0.is_foul()
        || launch.0.trajectory() != TrajectoryType::Grounder
    {
        return None;
    }
    let replay = |offsets| {
        let rng = state.rng.fork().ok_or("unforkable_rng")?;
        let mut replay = state.swing_replay_state(rng);
        replay.middle_infield_angle_offsets_deg = offsets;
        let play = replay
            .resolve_replayed_swing(pitcher_id, batter_id, batting_side, contact, Some(launch))
            .map_err(|_| "play_replay_error")?;
        GrounderOutcome::from_play(&play, batter_id)
    };
    let pull_sign = -batting_side.handedness_sign();
    Some(InfieldPositionPlay {
        batter_id,
        pull_angle_deg: launch.1.final_hla_deg * pull_sign,
        control: replay(state.middle_infield_angle_offsets_deg),
        observed: Err("missing_live_batting_result"),
        alternatives: trial_offsets(pull_sign).map(replay),
    })
}

impl InfieldPositionPlay {
    pub(super) fn record(mut self, state: &GameState, count_seq: u16) {
        self.observed = GrounderOutcome::from_play(
            &Play::from_result(&state.game_result, count_seq, None),
            self.batter_id,
        );
        PLAYS.with_borrow_mut(|slot| {
            slot.as_mut()
                .expect("infield position audit is active")
                .push(self);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{
        shared::game_state::{TB, with_middle_infield_shift_trial},
        test_support::game_state,
    };

    #[test]
    fn full_game_shift_uses_the_paired_offsets_and_restores_the_standard_alignment() {
        let (mut shifted, mut standard) = with_middle_infield_shift_trial(true, || {
            (
                game_state(),
                with_middle_infield_shift_trial(false, game_state),
            )
        });
        let mut outside_trial = game_state();
        assert_eq!(
            shifted.middle_infield_angle_offsets_deg,
            trial_offsets(1.0)[0]
        );
        assert_eq!(standard.middle_infield_angle_offsets_deg, [0.0; 2]);
        for half in [TB::Top, TB::Bottom] {
            for game in [&mut shifted, &mut standard, &mut outside_trial] {
                game.inning_tb = half;
            }
            assert_eq!(
                standard.current_fielders(),
                outside_trial.current_fielders()
            );
            for (shifted_fielder, usual) in shifted
                .current_fielders()
                .into_iter()
                .zip(standard.current_fielders())
            {
                let expected_angle = match usual.position {
                    Position::SS => usual.angle() + INFIELD_SHIFT_ANGLE_DEG,
                    Position::SB => usual.angle() - INFIELD_SHIFT_ANGLE_DEG,
                    _ => usual.angle(),
                };
                assert_eq!(shifted_fielder.angle(), expected_angle);
                assert_eq!(shifted_fielder.distance(), usual.distance());
            }
        }
    }

    #[test]
    fn shifts_change_only_middle_infield_angles_and_stay_on_the_same_side() {
        let mut game = game_state();
        let baseline = game.current_fielders();
        for pull_sign in [-1.0, 1.0] {
            for offsets in trial_offsets(pull_sign) {
                game.middle_infield_angle_offsets_deg = offsets;
                for (shifted, usual) in game.current_fielders().into_iter().zip(&baseline) {
                    if usual.position.is_middle_infielder() {
                        let offset = offsets[usize::from(usual.position == Position::SB)];
                        assert_eq!(shifted.distance(), usual.distance());
                        assert_eq!(shifted.angle(), usual.angle() + offset);
                        assert_eq!(shifted.angle().signum(), usual.angle().signum());
                    } else {
                        assert_eq!(&shifted, usual);
                    }
                }
            }
        }
    }
}
