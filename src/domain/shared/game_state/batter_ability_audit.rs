use super::{
    ActiveBatter, BattedBallIntent, BatterInfo, BattingFactor, BattingResult, GameError, GameState,
    PitchDisplacement, PitchedBall, adapt_to_pitch_at_count, evaluate_swing_contact_at_pitch,
    intent_aim_offset_m, launch_swing, pre_trial_exit_speed_ms, vertical_contact_policy_offset_m,
};
use crate::domain::{
    resolver::{
        batting_resolver::{SwingContactType, with_swing_timing_execution_compression},
        pitching_resolver::{
            PitchTimingEyeCompression, PitchTimingObservation, pitch_timing_observation_sigma_m,
        },
    },
    shared::ball::{BattedBall, OutboundResult},
    util::compress_centered_ability,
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

pub const ABILITY_NAMES: [&str; 6] = [
    "swing_power",
    "swing_speed",
    "batting_eye",
    "swing_timing",
    "bat_control",
    "attack_angle",
];
const EYE: usize = 2;
const TIMING: usize = 3;
pub const EYE_TIMING_MASK: u8 = (1 << EYE) | (1 << TIMING);

pub fn batting_ability_values(batter: &BatterInfo) -> [f64; 6] {
    [
        batter.swing_power,
        batter.swing_speed,
        batter.batting_eye,
        batter.swing_timing(),
        batter.bat_control,
        batter.attack_angle,
    ]
}

fn with_ability_values(batter: BatterInfo, values: [f64; 6]) -> BatterInfo {
    let [
        swing_power,
        swing_speed,
        batting_eye,
        swing_timing,
        bat_control,
        attack_angle,
    ] = values;
    BatterInfo {
        swing_power,
        swing_speed,
        batting_eye,
        swing_timing: Some(swing_timing),
        bat_control,
        attack_angle,
        ..batter
    }
}

pub fn outstanding_ability_subsets(values: [f64; 6], upper: [f64; 6]) -> impl Iterator<Item = u8> {
    let mask = values
        .into_iter()
        .zip(upper)
        .enumerate()
        .fold(0, |mask, (axis, (value, limit))| {
            mask | (u8::from(value > limit) << axis)
        });
    (1..=mask).filter(move |&subset| subset & mask == subset && subset.count_ones() >= 2)
}

#[derive(Clone, Copy)]
pub struct AbilitySubsetReplay {
    pub mask: u8,
    pub median_reset: JointAbilityOutcome,
    pub or_correction: JointAbilityOutcome,
    pub selected_axis: Option<usize>,
}

#[derive(Clone, Copy)]
pub struct JointAbilityReference {
    pub swing_power: f64,
    pub live_swing_speed: f64,
    pub live_batting_eye: f64,
    pub contact_upper_thresholds: [f64; 3],
    pub ability_medians: [f64; 6],
    pub ability_p80: [f64; 6],
    pub individual_timing_scale: Option<f64>,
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
    pub eye_timing_factorial: [JointAbilityOutcome; 4],
    pub eye_timing_correction: JointAbilityOutcome,
    pub eye_timing_selected_axis: Option<usize>,
    pub subsets: Vec<AbilitySubsetReplay>,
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
    reduced_eye: Option<PitchDisplacement>,
    individual: PitchDisplacement,
    group: Option<PitchDisplacement>,
    group_eligible: bool,
}

fn reduced_rating(value: f64, threshold: f64) -> f64 {
    value - 0.5 * (value - threshold).max(0.0)
}

fn strongest_axis(mask: u8, values: [f64; 6], reference: JointAbilityReference) -> Option<usize> {
    let excess = |axis: usize| {
        let upper = reference.ability_p80[axis];
        (values[axis] - upper) / (upper - reference.ability_medians[axis]).max(f64::EPSILON)
    };
    (0..ABILITY_NAMES.len())
        .filter(|&axis| mask & (1 << axis) != 0 && excess(axis) > 0.0)
        .max_by(|&a, &b| excess(a).total_cmp(&excess(b)).then_with(|| b.cmp(&a)))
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

    let eye = batter.batting_eye;
    let reduced_eye = reduced_rating(eye, reference.ability_p80[EYE]);
    let reduced_eye = (reduced_eye < observation.batting_eye_override.unwrap_or(eye))
        .then(|| {
            estimate(
                eye,
                PitchTimingObservation {
                    batting_eye_override: Some(reduced_eye),
                    ..observation
                },
            )
        })
        .transpose()?;

    Ok(Some(JointAbilityDisplacements {
        reference,
        reduced_eye,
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
            let reference = joint.reference;
            let values = batting_ability_values(&batter);
            let reset = |mask: u8| {
                let target = std::array::from_fn(|axis| {
                    if mask & (1 << axis) != 0 {
                        reference.ability_medians[axis]
                    } else {
                        values[axis]
                    }
                });
                replay(
                    with_ability_values(batter, target),
                    if mask & (1 << EYE) != 0 {
                        &joint.median_eye
                    } else {
                        pitch_displacement
                    },
                )
            };
            let eye_timing_factorial = [
                reset(EYE_TIMING_MASK)?,
                reset(1 << TIMING)?,
                reset(1 << EYE)?,
                baseline,
            ];

            let mut cached_corrections = [None; 6];
            let mut correct = |mask: u8| -> Result<_, GameError> {
                let Some(axis) = strongest_axis(mask, values, reference) else {
                    return Ok((baseline, None));
                };
                let outcome = match cached_corrections[axis] {
                    Some(outcome) => outcome,
                    None => {
                        let mut target = values;
                        target[axis] = reduced_rating(target[axis], reference.ability_p80[axis]);
                        let outcome = match axis {
                            EYE => match &joint.reduced_eye {
                                Some(pitch) => replay(batter, pitch)?,
                                None => baseline,
                            },
                            TIMING => {
                                let individual = reference
                                    .individual_timing_scale
                                    .map_or(values[TIMING], |s| {
                                        compress_centered_ability(values[TIMING], s)
                                    });
                                if individual <= target[TIMING] {
                                    baseline
                                } else {
                                    with_swing_timing_execution_compression(None, || {
                                        replay(
                                            with_ability_values(batter, target),
                                            pitch_displacement,
                                        )
                                    })?
                                }
                            }
                            _ => replay(with_ability_values(batter, target), pitch_displacement)?,
                        };
                        cached_corrections[axis] = Some(outcome);
                        outcome
                    }
                };
                Ok((outcome, Some(axis)))
            };
            let (eye_timing_correction, eye_timing_selected_axis) = correct(EYE_TIMING_MASK)?;
            let subsets = outstanding_ability_subsets(values, reference.ability_p80)
                .map(|mask| {
                    let (or_correction, selected_axis) = correct(mask)?;
                    Ok(AbilitySubsetReplay {
                        mask,
                        median_reset: reset(mask)?,
                        or_correction,
                        selected_axis,
                    })
                })
                .collect::<Result<_, GameError>>()?;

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
                    eye_timing_factorial,
                    eye_timing_correction,
                    eye_timing_selected_axis,
                    subsets,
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
    fn exhaustive_screen_covers_every_pair_and_larger_subset() {
        let masks: Vec<_> = outstanding_ability_subsets([2.0; 6], [1.0; 6]).collect();
        assert_eq!(masks.len(), 57);
        assert_eq!(
            masks.iter().filter(|mask| mask.count_ones() == 2).count(),
            15
        );
        assert!(masks.contains(&EYE_TIMING_MASK));
        assert!(
            outstanding_ability_subsets([1.0; 6], [1.0; 6])
                .next()
                .is_none()
        );
        assert_eq!(
            outstanding_ability_subsets([2.0, 2.0, 0.0, 2.0, 0.0, 0.0], [1.0; 6])
                .collect::<Vec<_>>(),
            vec![3, 9, 10, 11],
        );
    }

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
