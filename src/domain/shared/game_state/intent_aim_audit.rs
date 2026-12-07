use super::{ActiveFielder, DEFAULT_LINE_DRIVE_LIFT_OFFSET_MM, GameError, GameState, SwingReplay};
use crate::domain::{
    resolver::{
        batting_resolver::{
            BattingFactor, ContactProtectionTrial, SwingExecutionError, adapt_to_pitch_at_count,
            swing_execution_geometry, vertical_contact_ranges_at_x,
            with_two_strike_bat_control_correction_trial,
        },
        fielding_physics::FieldPlayPlayResult,
        pitching_resolver::{PitchDisplacement, StrikeZoneDimensions, calculate_location_bias},
    },
    shared::{
        ball::{BattedBall, PitchedBall},
        infield_opportunity_audit::{IntentAimInfield, intent_aim_infield},
        observation_update::{SENSOR_SIGMA_M, standard_noise, update_forecast},
        player::BatterInfo,
        swing_prediction::collect_input,
    },
    strategy::batting_strategy::BattedBallIntent,
    util::compress_centered_ability,
};
use serde::Serialize;
use std::cell::{Cell, RefCell};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct IntentAimOffsets {
    pub contact_first_mm: i32,
    pub line_drive_mm: i32,
}

impl Default for IntentAimOffsets {
    fn default() -> Self {
        Self {
            contact_first_mm: 0,
            line_drive_mm: i32::from(DEFAULT_LINE_DRIVE_LIFT_OFFSET_MM),
        }
    }
}

impl IntentAimOffsets {
    pub(super) fn offset_m(self, intent: BattedBallIntent) -> f64 {
        let mm = match intent {
            BattedBallIntent::ContactFirst => self.contact_first_mm,
            BattedBallIntent::LineDrive => self.line_drive_mm,
        };
        f64::from(mm) / 1000.0
    }
}

pub struct IntentAimSwing {
    pub batter_id: i64,
    pub count_seq: u16,
    pub intent: BattedBallIntent,
    pub plays: Vec<IntentAimPlay>,
    pub protection_plays: Option<[SwingReplay; 3]>,
    pub vertical_break_plays: Option<[SwingReplay; 2]>,
    pub predicted_contact_correction_m: Option<f64>,
    pub batting_eye_timing: Option<BattingEyeTimingReplay>,
}

#[derive(Clone, Debug)]
pub struct BattingEyeTimingReplay {
    pub strikes: u8,
    pub live_batting_eye: f64,
    /// Each arm stores pre-adaptation, adapted, and executed timing error in seconds.
    pub offsets_sec: Vec<[f64; 3]>,
}

#[derive(Clone, Copy)]
pub enum PitchTimingTrial {
    MedianEye(f64),
    ObservationNoiseFloorM(f64),
    CenteredEye { scale: f64, rating_offset: f64 },
}

#[derive(Clone, Copy, Debug)]
pub struct IntentAimPlay {
    pub batting: SwingReplay,
    pub infield: Option<IntentAimInfield>,
}

#[derive(Clone, Copy)]
enum Trial {
    Aim {
        offsets: IntentAimOffsets,
        measure_retention: bool,
    },
    ContactFirstSpeed(f64),
    LengthLoss(f64),
    BatControl(BatControlAxesTrial),
    SwingTimingCompression(SwingTimingCompressionTrial),
    PitchTiming(Option<PitchTimingTrial>),
    TwoStrikeBatControlCorrection(f64),
    AttackAngle(f64),
    LineDriveAttackTiming(LineDriveAttackTimingTrial),
    TimingGeometry(PitchBatTimingTrial),
    DownwardTimingHeight(Option<f64>),
    PredictedContactCorrection(bool),
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct BatControlAxesTrial {
    pub spatial_delta: f64,
    pub timing_delta: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct SwingTimingCompressionTrial {
    pub correction_scale: Option<f64>,
    pub execution_scale: Option<f64>,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct PitchBatTimingTrial {
    pub contact_first_z_mm: i32,
    pub contact_first_attack_deg: i32,
    pub use_path_mismatch: bool,
    pub contact_first_vertical_bat_control_delta: f64,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct LineDriveAttackTimingTrial {
    pub attack_delta_deg: f64,
    pub timing_height: bool,
}

#[derive(Clone, Copy, PartialEq)]
struct ReplayInputs {
    aim_m: f64,
    speed_factor: f64,
    length_loss: Option<f64>,
    attack_delta_deg: f64,
    use_path_mismatch: bool,
    vertical_bat_control_delta: f64,
    bat_control_delta: f64,
    bat_control_timing_delta: f64,
    swing_timing_compression: SwingTimingCompressionTrial,
    timing_offset_override_sec: Option<f64>,
    two_strike_bat_control_retention: Option<f64>,
    downward_timing_height_scale: f64,
    predicted_contact_correction: bool,
}

impl Trial {
    fn inputs(self, intent: BattedBallIntent) -> ReplayInputs {
        let mut inputs = ReplayInputs {
            aim_m: super::intent_aim_offset_m(intent),
            speed_factor: 1.0,
            length_loss: None,
            attack_delta_deg: 0.0,
            use_path_mismatch: false,
            vertical_bat_control_delta: 0.0,
            bat_control_delta: 0.0,
            bat_control_timing_delta: 0.0,
            swing_timing_compression: SwingTimingCompressionTrial::default(),
            timing_offset_override_sec: None,
            two_strike_bat_control_retention: None,
            downward_timing_height_scale: 1.0,
            predicted_contact_correction: false,
        };
        match self {
            Self::Aim {
                offsets,
                measure_retention,
            } => {
                inputs.aim_m = offsets.offset_m(intent);
                inputs.length_loss = measure_retention.then_some(0.0);
            }
            Self::ContactFirstSpeed(factor) if intent == BattedBallIntent::ContactFirst => {
                inputs.speed_factor = factor;
            }
            Self::ContactFirstSpeed(_) => {}
            Self::LengthLoss(loss) => inputs.length_loss = Some(loss),
            Self::BatControl(trial) => {
                inputs.bat_control_delta = trial.spatial_delta;
                inputs.bat_control_timing_delta = trial.timing_delta;
            }
            Self::SwingTimingCompression(trial) => inputs.swing_timing_compression = trial,
            Self::PitchTiming(_) => {}
            Self::TwoStrikeBatControlCorrection(retained) => {
                inputs.two_strike_bat_control_retention = Some(retained);
            }
            Self::AttackAngle(delta) => inputs.attack_delta_deg = delta,
            Self::LineDriveAttackTiming(trial) => {
                if intent == BattedBallIntent::LineDrive {
                    inputs.attack_delta_deg = trial.attack_delta_deg;
                    inputs.use_path_mismatch = trial.timing_height;
                }
            }
            Self::TimingGeometry(trial) => {
                if intent == BattedBallIntent::ContactFirst {
                    inputs.aim_m = f64::from(trial.contact_first_z_mm) / 1000.0;
                    inputs.attack_delta_deg = f64::from(trial.contact_first_attack_deg);
                    inputs.vertical_bat_control_delta =
                        trial.contact_first_vertical_bat_control_delta;
                }
                inputs.use_path_mismatch = trial.use_path_mismatch;
                // Request the launch retention measurement with zero additional length loss.
                inputs.length_loss = Some(0.0);
            }
            Self::PredictedContactCorrection(enabled) => {
                inputs.use_path_mismatch = true;
                inputs.length_loss = Some(0.0);
                inputs.predicted_contact_correction = enabled;
            }
            Self::DownwardTimingHeight(scale) => {
                inputs.use_path_mismatch = scale.is_some();
                inputs.downward_timing_height_scale = scale.unwrap_or(1.0);
                inputs.length_loss = Some(0.0);
            }
        }
        inputs
    }
}

/// The two local sagittal paths meet ahead of the plate for an early swing and
/// behind it for a late one. A positive height difference puts the ball above the bat.
fn timing_height_error_m(
    late_sec: f64,
    pitch_forward_speed: f64,
    pitch_vertical_speed: f64,
    bat_speed: f64,
    attack_deg: f64,
) -> f64 {
    let (bat_vertical, bat_forward) = attack_deg.to_radians().sin_cos();
    let bat_forward = bat_speed * bat_forward;
    let bat_vertical = bat_speed * bat_vertical;
    late_sec * (pitch_forward_speed * bat_vertical + bat_forward * pitch_vertical_speed)
        / (pitch_forward_speed + bat_forward)
}

#[derive(Clone, Copy)]
pub struct TwoStrikePitch {
    pub count_seq: u16,
    pub intent: BattedBallIntent,
    pub distance_from_zone_edge: f64,
    pub swung: bool,
}

struct Audit {
    arms: Vec<Trial>,
    audit_doubles: bool,
    audit_protection: bool,
    audit_vertical_break: bool,
    swings: Vec<IntentAimSwing>,
}

thread_local! {
    static TWO_STRIKE_PITCHES: RefCell<Option<Vec<TwoStrikePitch>>> = const { RefCell::new(None) };
    static AUDIT: RefCell<Option<Audit>> = const { RefCell::new(None) };
    static INFIELD_CAPTURE: Cell<InfieldCapture> = const { Cell::new(InfieldCapture::Inactive) };
}

pub(super) fn discard_pitch(count_seq: u16) {
    AUDIT.with_borrow_mut(|slot| {
        if let Some(audit) = slot {
            audit.swings.retain(|swing| swing.count_seq != count_seq);
        }
    });
    TWO_STRIKE_PITCHES.with_borrow_mut(|slot| {
        if let Some(pitches) = slot {
            pitches.retain(|pitch| pitch.count_seq != count_seq);
        }
    });
}

#[derive(Clone, Copy)]
enum InfieldCapture {
    Inactive,
    Pending,
    Observed(IntentAimInfield),
}

fn capture_infield(
    run: impl FnOnce() -> Result<SwingReplay, GameError>,
) -> Result<IntentAimPlay, GameError> {
    struct Restore(InfieldCapture);
    impl Drop for Restore {
        fn drop(&mut self) {
            INFIELD_CAPTURE.set(self.0);
        }
    }
    let _restore = Restore(INFIELD_CAPTURE.replace(InfieldCapture::Pending));
    let batting = run()?;
    let infield = match INFIELD_CAPTURE.get() {
        InfieldCapture::Observed(observation) => Some(observation),
        _ => None,
    };
    Ok(IntentAimPlay { batting, infield })
}

pub(super) fn record_infield(
    ball: &BattedBall,
    fielders: &[ActiveFielder],
    play: &FieldPlayPlayResult<'_>,
) {
    if matches!(INFIELD_CAPTURE.get(), InfieldCapture::Pending)
        && let Some(observation) = intent_aim_infield(ball, fielders, play)
    {
        INFIELD_CAPTURE.set(InfieldCapture::Observed(observation));
    }
}

/// Replay every live swing at the supplied absolute aim offsets in order.
pub fn with_intent_aim_audit<T>(
    arms: &[IntentAimOffsets],
    run: impl FnOnce() -> T,
) -> (T, Vec<IntentAimSwing>) {
    with_aim_trials(arms, false, run)
}

/// Replay aim offsets with EV retention and record the live two-strike pitch decisions.
pub fn with_contact_approach_audit<T>(
    arms: &[IntentAimOffsets],
    audit_protection: bool,
    audit_vertical_break: bool,
    run: impl FnOnce() -> T,
) -> (T, Vec<IntentAimSwing>, Vec<TwoStrikePitch>) {
    struct Restore(Option<Vec<TwoStrikePitch>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            TWO_STRIKE_PITCHES.replace(self.0.take());
        }
    }
    let _restore = Restore(TWO_STRIKE_PITCHES.replace(Some(Vec::new())));
    let (result, swings) = with_aim_trials(arms, true, || {
        AUDIT.with_borrow_mut(|slot| {
            let audit = slot.as_mut().expect("intent aim audit is active");
            audit.audit_protection = audit_protection;
            audit.audit_vertical_break = audit_vertical_break;
        });
        run()
    });
    let pitches = TWO_STRIKE_PITCHES
        .take()
        .expect("two-strike pitch audit is active");
    (result, swings, pitches)
}

pub(super) fn record_two_strike_pitch(
    count_seq: u16,
    distance_from_zone_edge: f64,
    swung: bool,
    intent: impl FnOnce() -> BattedBallIntent,
) {
    TWO_STRIKE_PITCHES.with_borrow_mut(|slot| {
        if let Some(pitches) = slot {
            pitches.push(TwoStrikePitch {
                count_seq,
                intent: intent(),
                distance_from_zone_edge,
                swung,
            });
        }
    });
}

fn with_aim_trials<T>(
    arms: &[IntentAimOffsets],
    measure_retention: bool,
    run: impl FnOnce() -> T,
) -> (T, Vec<IntentAimSwing>) {
    with_trials(
        arms.iter()
            .copied()
            .map(|offsets| Trial::Aim {
                offsets,
                measure_retention,
            })
            .collect(),
        false,
        run,
    )
}

/// Replay the same swing decisions with a speed multiplier on ContactFirst.
pub fn with_contact_first_speed_audit<T>(
    factors: &[f64],
    run: impl FnOnce() -> T,
) -> (T, Vec<IntentAimSwing>) {
    with_trials(
        factors
            .iter()
            .copied()
            .map(Trial::ContactFirstSpeed)
            .collect(),
        false,
        run,
    )
}

/// Replay the execution of each live swing with only bat control changed.
pub fn with_bat_control_audit<T>(
    deltas: &[f64],
    run: impl FnOnce() -> T,
) -> (T, Vec<IntentAimSwing>) {
    with_trials(
        deltas.iter().map(|&delta| Trial::BatControl(BatControlAxesTrial {
            spatial_delta: delta,
            timing_delta: delta,
        })).collect(),
        false,
        run,
    )
}

/// Replay spatial and timing execution with independently varied bat control.
pub fn with_bat_control_axes_audit<T>(
    trials: &[BatControlAxesTrial],
    run: impl FnOnce() -> T,
) -> (T, Vec<IntentAimSwing>) {
    with_trials(trials.iter().copied().map(Trial::BatControl).collect(), false, run)
}

/// Replay the timing correction and timing jitter with independent rating compression.
pub fn with_swing_timing_compression_audit<T>(
    trials: &[SwingTimingCompressionTrial],
    run: impl FnOnce() -> T,
) -> (T, Vec<IntentAimSwing>) {
    with_trials(
        trials.iter().copied().map(Trial::SwingTimingCompression).collect(),
        false,
        run,
    )
}

/// Replay the same swings with alternate pitch timing estimates.
pub fn with_pitch_timing_audit<T>(
    trials: &[PitchTimingTrial],
    run: impl FnOnce() -> T,
) -> (T, Vec<IntentAimSwing>) {
    let arms = std::iter::once(Trial::PitchTiming(None))
        .chain(trials.iter().map(|&trial| Trial::PitchTiming(Some(trial))))
        .collect();
    with_trials(arms, false, run)
}

pub(super) fn replay_pitch_timing(
    mut estimate: impl FnMut(PitchTimingTrial) -> Result<f64, GameError>,
) -> Result<Vec<f64>, GameError> {
    AUDIT.with_borrow(|slot| {
        slot.as_ref()
            .into_iter()
            .flat_map(|audit| &audit.arms)
            .filter_map(|arm| match arm {
                Trial::PitchTiming(Some(trial)) => Some(estimate(*trial)),
                _ => None,
            })
            .collect()
    })
}

/// Replay live swings with a two-strike retention trial on pitch correction only.
pub fn with_two_strike_bat_control_correction_audit<T>(
    fractions: &[f64],
    run: impl FnOnce() -> T,
) -> (T, Vec<IntentAimSwing>) {
    with_trials(
        fractions
            .iter()
            .copied()
            .map(Trial::TwoStrikeBatControlCorrection)
            .collect(),
        false,
        run,
    )
}

/// Shift the attack angle of both live swing intents by each supplied delta.
pub fn with_attack_angle_audit<T>(
    deltas_deg: &[f64],
    run: impl FnOnce() -> T,
) -> (T, Vec<IntentAimSwing>) {
    with_trials(
        deltas_deg.iter().copied().map(Trial::AttackAngle).collect(),
        false,
        run,
    )
}

/// Vary LineDrive attack angle and the vertical displacement caused by timing.
pub fn with_line_drive_attack_timing_audit<T>(
    trials: &[LineDriveAttackTimingTrial],
    run: impl FnOnce() -> T,
) -> (T, Vec<IntentAimSwing>) {
    with_trials(
        trials
            .iter()
            .copied()
            .map(Trial::LineDriveAttackTiming)
            .collect(),
        false,
        run,
    )
}

/// Replay both intents with the original contact geometry and alternate length attenuation.
pub fn with_contact_length_audit<T>(
    losses: &[f64],
    run: impl FnOnce() -> T,
) -> (T, Vec<IntentAimSwing>) {
    with_trials(
        losses.iter().copied().map(Trial::LengthLoss).collect(),
        false,
        run,
    )
}

/// Replay ContactFirst aim and attack angle with and without pitch–bat timing geometry.
pub fn with_pitch_bat_timing_audit<T>(
    trials: &[PitchBatTimingTrial],
    audit_doubles: bool,
    run: impl FnOnce() -> T,
) -> (T, Vec<IntentAimSwing>) {
    with_trials(
        trials.iter().copied().map(Trial::TimingGeometry).collect(),
        audit_doubles,
        run,
    )
}

/// Keep both live aims and scale only timing-derived displacement below the ball.
pub fn with_downward_timing_height_audit<T>(
    scales: &[Option<f64>],
    run: impl FnOnce() -> T,
) -> (T, Vec<IntentAimSwing>) {
    with_trials(
        scales
            .iter()
            .copied()
            .map(Trial::DownwardTimingHeight)
            .collect(),
        false,
        run,
    )
}

/// Compare the same original aim and 1x timing height with forecast-based Z correction off/on.
pub fn with_predicted_contact_correction_audit<T>(
    run: impl FnOnce() -> T,
) -> (T, Vec<IntentAimSwing>) {
    let arms = vec![
        Trial::DownwardTimingHeight(None),
        Trial::PredictedContactCorrection(false),
        Trial::PredictedContactCorrection(true),
    ];
    with_trials(arms, false, run)
}

const PREDICTED_CONTACT_INTERIOR_M: f64 = 0.008;
const PREDICTED_CONTACT_CORRECTION_CAP_M: f64 = 0.030;

fn correction_from_predicted_offset(x: f64, z: f64, bat_angle_deg: f64) -> f64 {
    let Some([(length_min, length_max), (thickness_min, thickness_max)]) =
        vertical_contact_ranges_at_x(x, bat_angle_deg)
    else {
        return 0.0;
    };
    let min = length_min.max(thickness_min);
    let max = length_max.min(thickness_max);
    if min > max {
        return 0.0;
    }
    let margin = PREDICTED_CONTACT_INTERIOR_M;
    let target = if max - min <= 2.0 * margin {
        min.midpoint(max)
    } else {
        z.clamp(min + margin, max - margin)
    };
    let cap = PREDICTED_CONTACT_CORRECTION_CAP_M;
    cap * ((target - z) / cap).tanh()
}

fn predicted_contact_correction(
    batter: &BatterInfo,
    pitch: &PitchedBall,
    prior: &PitchedBall,
    game_id: u32,
    count_seq: u16,
    aim_m: f64,
) -> Option<f64> {
    let input = collect_input(batter, pitch, prior).ok()?;
    let history = input.observation_history.as_deref()?;
    let updated = update_forecast(
        history,
        SENSOR_SIGMA_M,
        input.batting_eye,
        standard_noise(game_id, count_seq),
    )
    .ok()?;
    // Anchor the planned swing to the initial forecast; the observer supplies only
    // the revised prediction and the frozen legacy replay supplies collision truth.
    let x = updated.forecast.position_world_m[0] - input.forecast.position_world_m[0];
    let z = updated.forecast.position_world_m[2] - input.forecast.position_world_m[2] + aim_m;
    Some(correction_from_predicted_offset(
        x,
        z,
        input.planned_bat_angle_deg,
    ))
}

fn scale_downward_timing_height(height_m: f64, scale: f64) -> f64 {
    if height_m > 0.0 {
        height_m * scale
    } else {
        height_m
    }
}

fn with_trials<T>(
    arms: Vec<Trial>,
    audit_doubles: bool,
    run: impl FnOnce() -> T,
) -> (T, Vec<IntentAimSwing>) {
    struct Restore(Option<Audit>);
    impl Drop for Restore {
        fn drop(&mut self) {
            AUDIT.replace(self.0.take());
        }
    }
    let _restore = Restore(AUDIT.replace(Some(Audit {
        arms,
        audit_doubles,
        audit_protection: false,
        audit_vertical_break: false,
        swings: Vec::new(),
    })));
    let result = run();
    (
        result,
        AUDIT.take().expect("intent aim audit is active").swings,
    )
}

fn scaled_vertical_break_displacement(
    raw: PitchDisplacement,
    location_bias_z: f64,
    factor: f64,
) -> PitchDisplacement {
    PitchDisplacement {
        vertical_offset_m: location_bias_z + (raw.vertical_offset_m - location_bias_z) * factor,
        ..raw
    }
}

impl GameState {
    pub(super) fn record_intent_aim_trials(
        &self,
        intent: BattedBallIntent,
        batter: &BatterInfo,
        (pitch, prior): (PitchedBall, PitchedBall),
        (raw_displacement, trial_timings): (&PitchDisplacement, &[f64]),
        batting_factor: &BattingFactor,
        swing_error: &SwingExecutionError,
    ) -> Result<(), GameError> {
        AUDIT.with_borrow_mut(|slot| {
            let Some(audit) = slot.as_mut() else {
                return Ok(());
            };
            let Some(active) = &self.inning_state.active_batter else {
                return Ok(());
            };
            let strikes = self.inning_state.strike;
            if strikes != 2
                && matches!(audit.arms.first(), Some(Trial::TwoStrikeBatControlCorrection(_)))
            {
                return Ok(());
            }
            let adapt = |raw: &PitchDisplacement, batter: &BatterInfo| {
                adapt_to_pitch_at_count(raw, batter, batting_factor, strikes)
            };
            let adapted = adapt(raw_displacement, batter);
            let batting_eye_timing = (!trial_timings.is_empty()).then(|| {
                let arm = |raw, corrected| [raw, corrected, corrected + swing_error.additional_timing_sec];
                let baseline = arm(raw_displacement.timing_offset_sec, adapted.timing_offset_sec);
                let trials = trial_timings.iter().map(|&trial| {
                    let displacement = PitchDisplacement { timing_offset_sec: trial, ..*raw_displacement };
                    arm(trial, adapt(&displacement, batter).timing_offset_sec)
                });
                BattingEyeTimingReplay {
                    strikes,
                    live_batting_eye: batter.batting_eye,
                    offsets_sec: std::iter::once(baseline).chain(trials).collect(),
                }
            });
            let mut unique = Vec::new();
            let mut plays = Vec::with_capacity(audit.arms.len());
            let mut predicted_contact_correction_m = None;
            for (index, arm) in audit.arms.iter().enumerate() {
                let mut inputs = arm.inputs(intent);
                if matches!(arm, Trial::PitchTiming(Some(_))) {
                    let timing = batting_eye_timing.as_ref().ok_or(GameError::InvalidPitchTimingGeometry)?;
                    inputs.timing_offset_override_sec = Some(timing.offsets_sec[index][1]);
                }
                if let Some(&(_, play)) = unique.iter().find(|(seen, _)| *seen == inputs) {
                    plays.push(play);
                    continue;
                }
                let trial_batter = BatterInfo {
                    swing_speed: batter.swing_speed * inputs.speed_factor,
                    bat_control: batter.bat_control + inputs.bat_control_delta,
                    swing_timing: Some(batter.swing_timing() + inputs.bat_control_timing_delta),
                    ..*batter
                };
                let (mut displacement, mut error) =
                    if inputs.bat_control_delta == 0.0 && inputs.bat_control_timing_delta == 0.0 {
                        (adapted, *swing_error)
                    } else {
                        let geometry = if inputs.bat_control_delta == 0.0 {
                            *swing_error
                        } else {
                            swing_execution_geometry(&trial_batter, &pitch.actual_location)
                        };
                        (
                            adapt(raw_displacement, &trial_batter),
                            geometry.with_rescaled_offsets(*swing_error, batter, &trial_batter),
                        )
                    };
                let compressed_batter = |scale| BatterInfo {
                    swing_timing: Some(compress_centered_ability(batter.swing_timing(), scale)),
                    ..*batter
                };
                if let Some(scale) = inputs.swing_timing_compression.correction_scale {
                    displacement.timing_offset_sec =
                        adapt(raw_displacement, &compressed_batter(scale)).timing_offset_sec;
                }
                if let Some(scale) = inputs.swing_timing_compression.execution_scale {
                    error.additional_timing_sec = swing_error
                        .with_rescaled_offsets(*swing_error, batter, &compressed_batter(scale))
                        .additional_timing_sec;
                }
                if let Some(retained) = inputs.two_strike_bat_control_retention {
                    displacement = with_two_strike_bat_control_correction_trial(retained, || {
                        adapt(raw_displacement, batter)
                    });
                }
                if let Some(offset) = inputs.timing_offset_override_sec {
                    displacement.timing_offset_sec = offset;
                }
                // Keep the live horizontal and timing corrections, even in the reduced-control arm.
                if inputs.vertical_bat_control_delta != 0.0 {
                    let vertical_batter = BatterInfo {
                        bat_control: batter.bat_control + inputs.vertical_bat_control_delta,
                        ..*batter
                    };
                    displacement.vertical_offset_m =
                        adapt(raw_displacement, &vertical_batter).vertical_offset_m;
                }
                if inputs.aim_m != 0.0 {
                    error.additional_z_m += inputs.aim_m;
                }
                if inputs.attack_delta_deg != 0.0 {
                    error.actual_attack_angle_deg += inputs.attack_delta_deg;
                }
                if inputs.use_path_mismatch {
                    let velocity = pitch
                        .velocity_at_plate(&StrikeZoneDimensions::default())
                        .filter(|v| v.is_finite() && v.y < 0.0)
                        .ok_or(GameError::InvalidPitchTimingGeometry)?;
                    let height_m = timing_height_error_m(
                        displacement.timing_offset_sec + error.additional_timing_sec,
                        -velocity.y,
                        velocity.z,
                        trial_batter.swing_speed,
                        error.actual_attack_angle_deg,
                    );
                    error.additional_z_m +=
                        scale_downward_timing_height(height_m, inputs.downward_timing_height_scale);
                }
                if inputs.predicted_contact_correction {
                    predicted_contact_correction_m = predicted_contact_correction(
                        batter,
                        &pitch,
                        &prior,
                        self.game_result.id,
                        self.count_seq,
                        inputs.aim_m,
                    );
                }
                let play = capture_infield(|| {
                    self.replay_swing_variant(
                        active.id,
                        &trial_batter,
                        pitch,
                        &displacement,
                        error,
                        (
                            inputs.length_loss,
                            audit.audit_doubles,
                            None,
                            predicted_contact_correction_m
                                .filter(|_| inputs.predicted_contact_correction)
                                .unwrap_or_default(),
                        ),
                    )
                })?;
                unique.push((inputs, play));
                plays.push(play);
            }
            let mut live_aim_error = *swing_error;
            live_aim_error.additional_z_m += super::intent_aim_offset_m(intent);
            let protection_plays = if audit.audit_protection
                && self.inning_state.strike == 2
                && intent == BattedBallIntent::ContactFirst
            {
                let replay = |trial| {
                    self.replay_swing_variant(
                        active.id,
                        batter,
                        pitch,
                        &adapted,
                        live_aim_error,
                        (Some(0.0), false, Some(trial), 0.0),
                    )
                };
                Some([
                    replay(ContactProtectionTrial::EdgeCorrection)?,
                    replay(ContactProtectionTrial::ReducedCenterCorrection)?,
                    replay(ContactProtectionTrial::Combined)?,
                ])
            } else {
                None
            };
            let vertical_break_plays = if audit.audit_vertical_break {
                let location_bias_z = calculate_location_bias(pitch.actual_location).spatial_bias_y;
                let replay = |factor| {
                    let scaled = scaled_vertical_break_displacement(
                        *raw_displacement,
                        location_bias_z,
                        factor,
                    );
                    let displacement = adapt(&scaled, batter);
                    self.replay_swing_variant(
                        active.id,
                        batter,
                        pitch,
                        &displacement,
                        live_aim_error,
                        (None, false, None, 0.0),
                    )
                };
                Some([replay(0.0)?, replay(0.5)?])
            } else {
                None
            };
            audit.swings.push(IntentAimSwing {
                batter_id: active.id,
                count_seq: self.count_seq,
                intent,
                plays,
                protection_plays,
                vertical_break_plays,
                predicted_contact_correction_m,
                batting_eye_timing,
            });
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{
        PitchDisplacement, scale_downward_timing_height, scaled_vertical_break_displacement,
        timing_height_error_m,
    };

    #[test]
    fn line_drive_attack_timing_varies_only_the_existing_line_drive_intent() {
        use super::{BattedBallIntent, LineDriveAttackTimingTrial, Trial};

        for (attack_delta_deg, timing_height) in
            [(0.0, false), (5.0, false), (0.0, true), (5.0, true)]
        {
            let trial = Trial::LineDriveAttackTiming(LineDriveAttackTimingTrial {
                attack_delta_deg,
                timing_height,
            });
            let contact_first = trial.inputs(BattedBallIntent::ContactFirst);
            assert!(
                contact_first == Trial::AttackAngle(0.0).inputs(BattedBallIntent::ContactFirst)
            );

            let line_drive = trial.inputs(BattedBallIntent::LineDrive);
            let mut expected =
                Trial::AttackAngle(attack_delta_deg).inputs(BattedBallIntent::LineDrive);
            expected.use_path_mismatch = timing_height;
            assert!(line_drive == expected);
        }
    }

    #[test]
    fn forecast_correction_preserves_safe_aim_and_saturates_toward_contact() {
        use super::correction_from_predicted_offset as correction;
        assert_eq!(correction(0.0, 0.02, 0.0), 0.0);
        assert_eq!(correction(0.17, 0.09, 0.0), 0.0);
        let near = correction(0.0, 0.065, 0.0);
        let outside = correction(0.0, 0.080, 0.0);
        let far = correction(0.0, 0.20, 0.0);
        assert!(0.0 > near && near > outside && outside > far && far.abs() <= 0.030);
        assert!((correction(0.0, -0.080, 0.0) + outside).abs() < 1e-12);
        assert!(0.080 + outside < 0.070);
    }

    #[test]
    fn scales_only_timing_height_below_the_ball() {
        assert_eq!(scale_downward_timing_height(0.04, 1.0), 0.04);
        assert_eq!(scale_downward_timing_height(0.04, 1.5), 0.06);
        assert_eq!(scale_downward_timing_height(0.04, 2.0), 0.08);
        assert_eq!(scale_downward_timing_height(0.0, 2.0), 0.0);
        assert_eq!(scale_downward_timing_height(-0.04, 2.0), -0.04);
    }

    #[test]
    fn scales_signed_vertical_break_while_preserving_location_bias() {
        for break_z in [-0.06, 0.06] {
            let bias_z = 0.02;
            let raw = PitchDisplacement {
                crossfire_multiplier: 1.2,
                release_x_factor: 1.1,
                horizontal_offset_m: 0.03,
                vertical_offset_m: bias_z + break_z,
                timing_offset_sec: -0.005,
            };
            for factor in [0.0, 0.5, 1.0] {
                let trial = scaled_vertical_break_displacement(raw, bias_z, factor);
                assert!((trial.vertical_offset_m - (bias_z + break_z * factor)).abs() < 1e-12);
                assert_eq!(trial.crossfire_multiplier, raw.crossfire_multiplier);
                assert_eq!(trial.release_x_factor, raw.release_x_factor);
                assert_eq!(trial.horizontal_offset_m, raw.horizontal_offset_m);
                assert_eq!(trial.timing_offset_sec, raw.timing_offset_sec);
            }
        }
    }

    #[test]
    fn matched_paths_or_on_time_swings_add_no_height_error() {
        assert!(
            timing_height_error_m(0.010, 40.0, -10.0, 32.0, 0.25_f64.atan().to_degrees()).abs()
                < 1e-12
        );
        assert_eq!(timing_height_error_m(0.0, 40.0, -10.0, 32.0, 25.0), 0.0);
    }

    #[test]
    fn opposite_timing_errors_move_contact_to_opposite_sides() {
        let late = timing_height_error_m(0.010, 40.0, -4.0, 32.0, 20.0);
        let early = timing_height_error_m(-0.010, 40.0, -4.0, 32.0, 20.0);
        assert!(late > 0.04 && late < 0.05);
        assert_eq!(early, -late);
        assert!(timing_height_error_m(0.010, 40.0, -4.0, 32.0, 0.0) < 0.0);
    }
}
