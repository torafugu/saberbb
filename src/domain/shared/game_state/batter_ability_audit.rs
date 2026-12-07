use super::{
    ActiveBatter, BattedBallIntent, BatterInfo, BattingFactor, BattingResult, GameError, GameState,
    PitchDisplacement, PitchedBall, adapt_to_pitch_at_count, evaluate_swing_contact_at_pitch,
    intent_aim_offset_m, launch_swing, pre_trial_exit_speed_ms, vertical_contact_policy_offset_m,
};
use crate::domain::shared::ball::{BattedBall, OutboundResult};
use std::cell::RefCell;

/// One swing on the live pitch, with the live count, intent and defense held fixed.
#[derive(Clone, Copy)]
pub struct BatterAbilityReplay {
    pub result: Option<BattingResult>,
    pub fair_ball: Option<BattedBall>,
}

impl BatterAbilityReplay {
    pub fn new(result: Option<BattingResult>, ball: Option<BattedBall>) -> Self {
        Self {
            result,
            fair_ball: ball
                .filter(|ball| ball.outbound_result != OutboundResult::Foul && !ball.is_foul()),
        }
    }
}

pub struct BatterAbilityPitch {
    pub count_seq: u16,
    pub baseline: BatterAbilityReplay,
    pub swing_speed: BatterAbilityReplay,
    pub bat_control: BatterAbilityReplay,
    pub attack_angle: BatterAbilityReplay,
}

struct Audit {
    batter_ids: [i64; 2],
    batters: [BatterInfo; 2],
    pitches: Vec<BatterAbilityPitch>,
}

thread_local! {
    static AUDIT: RefCell<Option<Audit>> = const { RefCell::new(None) };
}

/// Substitute each batter's game-adjusted ability values into the other batter's swings.
pub fn with_batter_ability_audit<T>(
    batter_ids: [i64; 2],
    batters: [BatterInfo; 2],
    run: impl FnOnce() -> T,
) -> (T, Vec<BatterAbilityPitch>) {
    struct Restore(Option<Audit>);
    impl Drop for Restore {
        fn drop(&mut self) {
            AUDIT.replace(self.0.take());
        }
    }
    let _restore = Restore(AUDIT.replace(Some(Audit {
        batter_ids,
        batters,
        pitches: Vec::new(),
    })));
    let result = run();
    (
        result,
        AUDIT
            .take()
            .expect("batter ability audit is active")
            .pitches,
    )
}

impl GameState {
    pub(super) fn record_batter_ability_trials(
        &self,
        active: &ActiveBatter,
        pitch: PitchedBall,
        pitch_displacement: &PitchDisplacement,
        batting_factor: &BattingFactor,
        intent: BattedBallIntent,
        hit_and_run: bool,
    ) -> Result<(), GameError> {
        AUDIT.with_borrow_mut(|slot| {
            let Some(audit) = slot.as_mut() else {
                return Ok(());
            };
            let Some(index) = audit.batter_ids.iter().position(|&id| id == active.id) else {
                return Ok(());
            };
            let batter = active.batter;
            let donor = audit.batters[1 - index];
            let pitcher_id = self.current_pitcher()?.id;
            let replay = |variant: BatterInfo| {
                let mut rng = self.rng.fork().ok_or(GameError::PairedContactRng)?;
                let displacement = adapt_to_pitch_at_count(
                    pitch_displacement,
                    &variant,
                    batting_factor,
                    self.inning_state.strike,
                );
                let mut error = Self::sample_swing_error(
                    rng.as_mut(),
                    &variant,
                    &pitch.actual_location,
                    intent,
                );
                error.additional_z_m += intent_aim_offset_m(intent);
                let baseline_z_m = displacement.vertical_offset_m + error.additional_z_m;
                error.additional_z_m += vertical_contact_policy_offset_m(baseline_z_m, || {
                    pre_trial_exit_speed_ms(&variant, pitch.speed, &displacement, &error)
                });
                let contact = evaluate_swing_contact_at_pitch(
                    rng.as_mut(),
                    &variant,
                    pitch.actual_location,
                    &displacement,
                    error,
                );
                let flight = launch_swing(rng.as_mut(), &variant, pitch, &contact, &self.stadium)?;
                let mut scratch = self.swing_replay_state(rng);
                if hit_and_run {
                    scratch.prepare_hit_and_run_head_start(pitch.flight_time);
                }
                let play = scratch.resolve_replayed_swing(
                    pitcher_id,
                    active.id,
                    variant.batting_side,
                    &contact,
                    flight,
                )?;
                Ok::<_, GameError>(BatterAbilityReplay::new(play.batting_result, play.ball))
            };
            audit.pitches.push(BatterAbilityPitch {
                count_seq: self.count_seq,
                baseline: replay(batter)?,
                swing_speed: replay(BatterInfo {
                    swing_speed: donor.swing_speed,
                    ..batter
                })?,
                bat_control: replay(BatterInfo {
                    bat_control: donor.bat_control,
                    // Older players may derive timing from bat control. Isolate spatial control.
                    swing_timing: Some(batter.swing_timing()),
                    ..batter
                })?,
                attack_angle: replay(BatterInfo {
                    attack_angle: donor.attack_angle,
                    ..batter
                })?,
            });
            Ok(())
        })
    }
}
