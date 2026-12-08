use super::{
    ActiveBatter, BattedBallIntent, BatterInfo, BattingFactor, BattingResult, GameError, GameState,
    PitchDisplacement, PitchedBall, adapt_to_pitch_at_count, evaluate_swing_contact_at_pitch,
    intent_aim_offset_m, launch_swing, pre_trial_exit_speed_ms, vertical_contact_policy_offset_m,
};
use crate::domain::{
    resolver::{
        batting_resolver::SwingContactType,
        pitching_resolver::{
            PitchTimingEyeCompression, PitchTimingObservation, pitch_timing_observation_sigma_m,
        },
    },
    shared::ball::{BattedBall, OutboundResult},
};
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

#[derive(Clone, Copy)]
pub struct JointAbilityReference {
    pub swing_power: f64,
    pub live_swing_speed: f64,
    pub live_batting_eye: f64,
    pub contact_upper_thresholds: [f64; 3],
}

#[derive(Clone, Copy)]
pub struct JointAbilityOutcome {
    pub batting: BatterAbilityReplay,
    pub contact_type: SwingContactType,
}

pub struct JointAbilityPitch {
    pub batter_id: i64,
    pub count_seq: u16,
    pub factorial: [JointAbilityOutcome; 8],
    pub individual_only: JointAbilityOutcome,
    pub individual_or_group: JointAbilityOutcome,
    pub group_eligible: bool,
    pub group_selected: bool,
}

struct JointAudit {
    ids: std::collections::BTreeSet<i64>,
    reference: JointAbilityReference,
    pitches: Vec<JointAbilityPitch>,
}

thread_local! {
    static JOINT: RefCell<Option<JointAudit>> = const { RefCell::new(None) };
}

pub fn with_joint_ability_audit<T>(
    ids: &std::collections::BTreeSet<i64>,
    reference: JointAbilityReference,
    run: impl FnOnce() -> T,
) -> (T, Vec<JointAbilityPitch>) {
    struct Restore(Option<JointAudit>);
    impl Drop for Restore {
        fn drop(&mut self) {
            JOINT.replace(self.0.take());
        }
    }
    let _restore = Restore(JOINT.replace(Some(JointAudit {
        ids: ids.clone(),
        reference,
        pitches: Vec::new(),
    })));
    let result = run();
    (
        result,
        JOINT.take().expect("joint ability audit is active").pitches,
    )
}

pub(super) struct JointAbilityDisplacements {
    reference: JointAbilityReference,
    median_eye: PitchDisplacement,
    individual: PitchDisplacement,
    group: Option<PitchDisplacement>,
    group_eligible: bool,
}

fn group_eligible(batter: &BatterInfo, thresholds: [f64; 3]) -> bool {
    [
        batter.batting_eye,
        batter.swing_timing(),
        batter.bat_control,
    ]
    .into_iter()
    .zip(thresholds)
    .any(|(rating, threshold)| rating >= threshold)
}

fn observation_sigma(batter: &BatterInfo, observation: PitchTimingObservation) -> f64 {
    let eye = observation
        .batting_eye_override
        .unwrap_or(batter.batting_eye);
    (pitch_timing_observation_sigma_m(eye) * (1.0 - observation.pitch_familiarity))
        .max(observation.position_noise_floor_m)
}

/// Compute independent sensor policies from the same unmodified batter and observation.
pub(super) fn replay_joint_displacements(
    batter_id: i64,
    batter: &BatterInfo,
    observation: PitchTimingObservation,
    configured_compression: Option<PitchTimingEyeCompression>,
    mut estimate: impl FnMut(f64, PitchTimingObservation) -> Result<PitchDisplacement, GameError>,
) -> Result<Option<JointAbilityDisplacements>, GameError> {
    let reference = JOINT.with_borrow(|slot| {
        slot.as_ref()
            .filter(|audit| audit.ids.contains(&batter_id))
            .map(|audit| audit.reference)
    });
    let Some(reference) = reference else {
        return Ok(None);
    };
    let solo_compression = configured_compression.unwrap_or(PitchTimingEyeCompression {
        scale: 0.75,
        rating_offset: reference.live_batting_eye,
    });
    let individual = PitchTimingObservation {
        batting_eye_override: Some(solo_compression.apply(batter.batting_eye)),
        ..observation
    };
    let group = PitchTimingObservation {
        batting_eye_override: None,
        position_noise_floor_m: observation.position_noise_floor_m.max(0.030),
        ..observation
    };
    let group_eligible = group_eligible(batter, reference.contact_upper_thresholds);
    let group_selected = group_eligible
        && observation.enabled
        && observation_sigma(batter, group) > observation_sigma(batter, individual);

    Ok(Some(JointAbilityDisplacements {
        reference,
        median_eye: estimate(
            reference.live_batting_eye,
            PitchTimingObservation {
                batting_eye_override: configured_compression
                    .map(|c| c.apply(reference.live_batting_eye)),
                ..observation
            },
        )?,
        individual: estimate(batter.batting_eye, individual)?,
        group: group_selected
            .then(|| estimate(batter.batting_eye, group))
            .transpose()?,
        group_eligible,
    }))
}

impl GameState {
    pub(super) fn record_batter_ability_trials(
        &self,
        active: &ActiveBatter,
        pitch: PitchedBall,
        (pitch_displacement, joint): (&PitchDisplacement, Option<&JointAbilityDisplacements>),
        batting_factor: &BattingFactor,
        intent: BattedBallIntent,
        hit_and_run: bool,
    ) -> Result<(), GameError> {
        let donor = AUDIT.with_borrow(|slot| {
            let audit = slot.as_ref()?;
            audit
                .batter_ids
                .iter()
                .position(|&id| id == active.id)
                .map(|index| audit.batters[1 - index])
        });
        if donor.is_none() && joint.is_none() {
            return Ok(());
        }
        let batter = active.batter;
        let pitcher_id = self.current_pitcher()?.id;
        let replay = |variant: BatterInfo, pitch_displacement: &PitchDisplacement| {
            let mut rng = self.rng.fork().ok_or(GameError::PairedContactRng)?;
            let displacement = adapt_to_pitch_at_count(
                pitch_displacement,
                &variant,
                batting_factor,
                self.inning_state.strike,
            );
            let mut error =
                Self::sample_swing_error(rng.as_mut(), &variant, &pitch.actual_location, intent);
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
            Ok::<_, GameError>(JointAbilityOutcome {
                batting: BatterAbilityReplay::new(play.batting_result, play.ball),
                contact_type: contact.adjusted_contact_type,
            })
        };
        if let Some(donor) = donor {
            let result = |variant| Ok::<_, GameError>(replay(variant, pitch_displacement)?.batting);
            let pitch = BatterAbilityPitch {
                count_seq: self.count_seq,
                baseline: result(batter)?,
                swing_speed: result(BatterInfo {
                    swing_speed: donor.swing_speed,
                    ..batter
                })?,
                bat_control: result(BatterInfo {
                    bat_control: donor.bat_control,
                    // Older players may derive timing from bat control. Isolate spatial control.
                    swing_timing: Some(batter.swing_timing()),
                    ..batter
                })?,
                attack_angle: result(BatterInfo {
                    attack_angle: donor.attack_angle,
                    ..batter
                })?,
            };
            AUDIT.with_borrow_mut(|slot| slot.as_mut().unwrap().pitches.push(pitch));
        }
        if let Some(joint) = joint {
            let baseline = replay(batter, pitch_displacement)?;
            let mut factorial = [baseline; 8];
            for (mask, result) in factorial.iter_mut().enumerate().take(7) {
                let use_median_eye = mask & 4 == 0;
                let variant = BatterInfo {
                    swing_power: if mask & 1 == 0 {
                        joint.reference.swing_power
                    } else {
                        batter.swing_power
                    },
                    swing_speed: if mask & 2 == 0 {
                        joint.reference.live_swing_speed
                    } else {
                        batter.swing_speed
                    },
                    batting_eye: if use_median_eye {
                        joint.reference.live_batting_eye
                    } else {
                        batter.batting_eye
                    },
                    ..batter
                };
                *result = replay(
                    variant,
                    if use_median_eye {
                        &joint.median_eye
                    } else {
                        pitch_displacement
                    },
                )?;
            }
            let individual_only = replay(batter, &joint.individual)?;
            let individual_or_group = match &joint.group {
                Some(group) => replay(batter, group)?,
                None => individual_only,
            };
            JOINT.with_borrow_mut(|slot| {
                slot.as_mut().unwrap().pitches.push(JointAbilityPitch {
                    batter_id: active.id,
                    count_seq: self.count_seq,
                    factorial,
                    individual_only,
                    individual_or_group,
                    group_eligible: joint.group_eligible,
                    group_selected: joint.group.is_some(),
                })
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::shared::player::{BatterType, RL, ZoneAptitude};

    #[test]
    fn any_contact_ability_can_qualify_on_its_own() {
        let mut batter = BatterInfo {
            batting_side: RL::Left,
            batter_type: BatterType::ClassicAnalyst,
            zone_aptitude: ZoneAptitude::Balanced,
            hot_zone_scale: 0.0,
            batting_eye: 0.0,
            swing_speed: 34.0,
            swing_power: 0.0,
            attack_angle: 8.0,
            bat_control: 0.0,
            swing_timing: Some(0.0),
            consistency: 0.0,
        };
        assert!(!group_eligible(&batter, [1.0; 3]));
        batter.batting_eye = 1.0;
        assert!(group_eligible(&batter, [1.0; 3]));
        batter.batting_eye = 0.0;
        batter.swing_timing = Some(1.0);
        assert!(group_eligible(&batter, [1.0; 3]));
        batter.swing_timing = Some(0.0);
        batter.bat_control = 1.0;
        assert!(group_eligible(&batter, [1.0; 3]));
    }
}
