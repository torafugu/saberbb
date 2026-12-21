use super::batting_calibration::{BATTING_EYE_TIMING_MIDPOINT, uncorrected_fraction};
use crate::domain::random_provider::{RandomProvider, choose_item_weighted};
use crate::domain::shared::ball::{BallLocation, BallMovement, BallZone, PitchedBall};
use crate::domain::shared::batter_pitch_history::BatterPitchHistory;
use crate::domain::shared::pitcher_fatigue::PitchExecutionFatigue;
use crate::domain::shared::player::{CatcherInfo, PitchType, PitcherInfo, RL};
use crate::domain::strategy::pitching_strategy::{PitchCall, default_location_distribution};
use crate::domain::util::GRAVITY;
use crate::domain::util::{compress_centered_ability, sigmoid};
use crate::error::AppError;
use serde::{Deserialize, Serialize};

const PITCH_OFFSET_DECISION_RATIO: f64 = 0.6;

// Pitch decelerates by approx. 8–10% from initial velocity due to air resistance by the time it reaches the mitt,
// so the average speed during flight is approx. 95% (0.95) of initial velocity
const AIR_DRAG_FACTOR: f64 = 0.95;
const TIMING_OBSERVATION_TIMES_SEC: [f64; 2] = [0.050, 0.150];
// Longitudinal position uncertainty and the batter's prior speed uncertainty.
const TIMING_POSITION_SIGMA_M: f64 = 0.040;
/// Irreducible longitudinal observation uncertainty used by the pitch timing model.
pub const DEFAULT_PITCH_TIMING_OBSERVATION_NOISE_FLOOR_MM: f64 = 23.1;
const TIMING_PRIOR_SPEED_SIGMA_MS: f64 = 2.5;
const TRACKING_POSITION_SIGMA_M: f64 = 0.008;
const TRACKING_POSITION_NOISE_FLOOR_M: f64 = 0.004;
const TRACKING_PRIOR_ACCEL_SIGMA_MS2: f64 = 4.0;
const TRACKING_START_SEC: f64 = 0.020;
// Reserve time to turn the curvature estimate into a swing-height or lateral adjustment.
const TRACKING_ADJUSTMENT_LEAD_SEC: f64 = 0.100;
const REFERENCE_PITCH_SPIN_RPM: f64 = 2300.0;

#[derive(Clone, Copy, Debug)]
pub(crate) struct PitchTimingEyeCompression {
    pub(crate) scale: f64,
    pub(crate) rating_offset: f64,
}

impl PitchTimingEyeCompression {
    pub(crate) fn apply(self, batting_eye: f64) -> f64 {
        compress_centered_ability(batting_eye - self.rating_offset, self.scale) + self.rating_offset
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct PitchTimingObservation {
    pub(crate) enabled: bool,
    pub(crate) track_break: bool,
    pub(crate) batting_eye_override: Option<f64>,
    pub(crate) position_noise_floor_m: f64,
    pub(crate) pitch_familiarity: f64,
}

thread_local! {
    static OBSERVATION_NOISE_FLOOR_M: std::cell::Cell<f64> = const {
        std::cell::Cell::new(DEFAULT_PITCH_TIMING_OBSERVATION_NOISE_FLOOR_MM / 1000.0)
    };
}

impl PitchTimingObservation {
    pub(crate) fn position_sigma(self, batting_eye: f64) -> f64 {
        let eye = self.batting_eye_override.unwrap_or(batting_eye);
        (pitch_timing_observation_sigma_m(eye) * (1.0 - self.pitch_familiarity))
            .max(self.position_noise_floor_m)
    }

    pub(crate) fn for_game(enabled: bool) -> Self {
        Self {
            enabled,
            track_break: true,
            batting_eye_override: None,
            position_noise_floor_m: OBSERVATION_NOISE_FLOOR_M.get(),
            pitch_familiarity: 0.0,
        }
    }
}

/// Use a longitudinal position-noise floor during a synchronous diagnostic replay.
pub fn with_pitch_timing_observation_noise_floor<T>(floor_m: f64, run: impl FnOnce() -> T) -> T {
    assert!(floor_m.is_finite() && floor_m >= 0.0);
    struct Restore(f64);
    impl Drop for Restore {
        fn drop(&mut self) {
            OBSERVATION_NOISE_FLOOR_M.set(self.0);
        }
    }
    let _restore = Restore(OBSERVATION_NOISE_FLOOR_M.replace(floor_m));
    run()
}

pub fn pitch_timing_observation_sigma_m(batting_eye: f64) -> f64 {
    TIMING_POSITION_SIGMA_M * (-0.5 * batting_eye.clamp(-4.0, 4.0)).exp()
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PitchLocationSettings {
    pub(crate) error_floor: f64,
    pub(crate) irreducible_error: f64,
    pub(crate) control_cap: Option<f64>,
    pub(crate) control_above_cap_scale: f64,
}

impl PitchLocationSettings {
    fn effective_control(self, control: f64) -> f64 {
        match self.control_cap {
            Some(cap) if control > cap && self.control_above_cap_scale == 0.0 => cap,
            Some(cap) if control > cap && self.control_above_cap_scale < 1.0 => {
                cap + (control - cap) * self.control_above_cap_scale
            }
            _ => control,
        }
    }

    pub(crate) fn error_std_dev(self, control: f64) -> f64 {
        self.pitch_error_std_dev(control, 1.0)
    }

    fn pitch_error_std_dev(self, control: f64, precision_scale: f64) -> f64 {
        let control_error = (1.0 - sigmoid(self.effective_control(control))) * precision_scale;
        // Preserve the handling of invalid abilities by the random provider.
        let base_error = if self.error_floor > 0.0 && control_error < self.error_floor {
            self.error_floor
        } else {
            control_error
        };
        if self.irreducible_error > 0.0 {
            base_error.hypot(self.irreducible_error)
        } else {
            base_error
        }
    }
}

/// Provisional blocking model for takes below the low wild-pitch limit.
pub(crate) fn low_pitch_block_probability(location: BallLocation, pitch_blocking: f64) -> f64 {
    let depth = (BallLocation::WILD_PITCH_LOW_Y - location.y).max(0.0);
    let lateral = location.x.abs();
    let skill = pitch_blocking - CatcherInfo::standard_pitch_blocking();
    sigmoid(2.2 - 3.5 * depth - lateral - 0.35 * lateral * lateral + 1.5 * skill)
}

pub fn calculate_hanging_pitch_effect(
    rng: &mut dyn RandomProvider,
    pitcher: &PitcherInfo,
) -> Option<f64> {
    // TODO: Add effect of difficulty of pitch type
    // TODO: Add effect of proficiency of pitch type
    if rng.random() < pitcher.consistency {
        Some(rng.normal_factor_std_10_percent())
    } else {
        None
    }
}

pub fn create_pitch(
    rng: &mut dyn RandomProvider,
    pitcher: &PitcherInfo,
    hanging_pitch_effect: Option<f64>,
    base_four_seam_speed: f64,
) -> Result<PitchedBall, AppError> {
    sample_repertoire_pitch(
        rng,
        pitcher,
        hanging_pitch_effect,
        base_four_seam_speed,
        None,
        None,
    )
}

pub(crate) fn create_expected_pitch(
    rng: &mut dyn RandomProvider,
    pitcher: &PitcherInfo,
    hanging_pitch_effect: Option<f64>,
    base_four_seam_speed: f64,
    history: Option<&BatterPitchHistory>,
    previous: Option<PitchType>,
) -> Result<PitchedBall, AppError> {
    let mut pitch = sample_repertoire_pitch(
        rng,
        pitcher,
        hanging_pitch_effect,
        base_four_seam_speed,
        history,
        previous,
    )?;
    // Use the stock pitch-generation means as the batter's reference repertoire.
    let (speed_ratio, spin_ratio, spin_angle, spin_efficiency) =
        reference_pitch_profile(pitch.pitch_type);
    let relative_spin_angle = if pitcher.throw_side == RL::Left {
        -spin_angle
    } else {
        spin_angle
    };
    pitch.speed = base_four_seam_speed * speed_ratio;
    pitch.spin_rate = REFERENCE_PITCH_SPIN_RPM * spin_ratio * speed_ratio;
    pitch.spin_angle = (pitcher.base_spin_angle() + relative_spin_angle).rem_euclid(360.0);
    pitch.spin_efficiency = spin_efficiency;
    pitch.flight_time = calculate_flight_time(pitch.speed, pitch.release_point.y);
    Ok(pitch)
}

/// Stock speed and spin used by the batter's prior and the pitch-call evaluator.
pub(crate) fn reference_pitch_profile(pitch_type: PitchType) -> (f64, f64, f64, f64) {
    match pitch_type {
        PitchType::FourSeamFastball => (1.00, 1.00, 0.0, 0.95),
        PitchType::Cutter => (0.95, 0.98, -45.0, 0.80),
        PitchType::Curveball => (0.85, 1.15, 150.0, 0.85),
        PitchType::Slider => (0.90, 1.10, -90.0, 0.85),
        PitchType::Changeup => (0.90, 0.70, 30.0, 0.80),
        PitchType::Splitter => (0.90, 0.45, 0.0, 0.20),
    }
}

fn sample_repertoire_pitch(
    rng: &mut dyn RandomProvider,
    pitcher: &PitcherInfo,
    hanging_pitch_effect: Option<f64>,
    base_four_seam_speed: f64,
    history: Option<&BatterPitchHistory>,
    previous: Option<PitchType>,
) -> Result<PitchedBall, AppError> {
    let pitch_effect = if let Some(effect) = hanging_pitch_effect {
        effect
    } else {
        rng.normal_factor_std_1_percent()
    };

    let pitch_call = if let Some(history) = history {
        let mut repertoire = pitcher.pitch_skill_distribution();
        for item in &mut repertoire {
            item.weight =
                history.contextual_prediction_weight(item.name.pitch_type, item.weight, previous);
        }
        let calls = pitcher.pitch_calling_distribution(repertoire, default_location_distribution());
        *choose_item_weighted(rng, &calls)?
    } else {
        pitcher.sample_pitch_calling(rng)?
    };
    create_pitch_for_call(
        rng,
        pitcher,
        pitch_call,
        Some(pitch_effect),
        base_four_seam_speed,
    )
}

/// Execute a selected call without sampling a replacement pitch or target.
pub fn create_pitch_for_call(
    rng: &mut dyn RandomProvider,
    pitcher: &PitcherInfo,
    pitch_call: PitchCall,
    hanging_pitch_effect: Option<f64>,
    base_four_seam_speed: f64,
) -> Result<PitchedBall, AppError> {
    create_pitch_for_call_with_execution(
        rng,
        pitcher,
        pitch_call,
        hanging_pitch_effect,
        base_four_seam_speed,
        PitchLocationSettings::default(),
        PitchExecutionFatigue::default(),
    )
}

pub(crate) fn create_pitch_for_call_with_execution(
    rng: &mut dyn RandomProvider,
    pitcher: &PitcherInfo,
    pitch_call: PitchCall,
    hanging_pitch_effect: Option<f64>,
    base_four_seam_speed: f64,
    location_settings: PitchLocationSettings,
    fatigue: PitchExecutionFatigue,
) -> Result<PitchedBall, AppError> {
    let pitch_skill = pitcher.select_pitch_skill(pitch_call.pitch_type);
    // Reject corrupt/legacy skills before generating a trajectory or consuming RNG.
    if !pitch_skill.spin_efficiency.is_finite()
        || !(0.0..=1.0).contains(&pitch_skill.spin_efficiency)
    {
        return Err(AppError::InvalidInput(format!(
            "spin_efficiency for {:?} must be finite and in [0, 1], got {}. Regenerate player skills before creating new game data",
            pitch_skill.pitch_type, pitch_skill.spin_efficiency
        )));
    }
    let precision_scale = crate::domain::development::pitches::error_scale(
        pitch_skill.pitch_type, pitch_skill.control,
    );
    let pitch_effect = hanging_pitch_effect.unwrap_or_else(|| {
        1.0 + (rng.normal_factor_std_1_percent() - 1.0) * precision_scale
    });
    let base_spin_angle = pitcher.base_spin_angle();
    let pitch_spin_angle = (pitch_skill.spin_angle * pitch_effect).clamp(-180.0, 180.0);

    let final_spin_angle = if pitcher.throw_side == RL::Left {
        (base_spin_angle - pitch_spin_angle + 360.0) % 360.0
    } else {
        (base_spin_angle + pitch_spin_angle + 360.0) % 360.0
    };

    let speed = pitcher.velocity * pitch_skill.velocity * pitch_effect - fatigue.speed_loss_ms();

    // NOTE: Speed-based correction (slower pitches have lower spin rate)
    let speed_factor = speed / base_four_seam_speed;

    let raw_spin_rate =
        pitcher.spin_rate * pitch_skill.spin_rate * pitch_effect.max(1.0) * speed_factor;
    let release_point = pitcher.calculate_release_point(rng);
    let flight_time = calculate_flight_time(speed, release_point.y);

    let aim_location = pitch_call.aim_location();
    let actual_location = sample_ball_location(
        rng,
        pitch_call.target_zone.zone(),
        aim_location,
        location_settings.pitch_error_std_dev(pitcher.control, precision_scale)
            * fatigue.location_error_scale(),
    );

    Ok(PitchedBall {
        pitch_type: pitch_skill.pitch_type,
        speed,
        spin_rate: raw_spin_rate,
        spin_angle: final_spin_angle,
        spin_efficiency: pitch_skill.spin_efficiency,
        release_point: release_point,
        flight_time: flight_time,
        aim_zone: pitch_call.target_zone,
        aim_location: aim_location,
        actual_location: actual_location,
    })
}

fn sample_ball_location(
    rng: &mut dyn RandomProvider,
    zone: BallZone,
    aim: BallLocation,
    std_dev: f64,
) -> BallLocation {
    let norm_x = aim.x + zone.width() * rng.normal_std(std_dev);
    let norm_y = aim.y + zone.height() * rng.normal_std(std_dev);

    BallLocation {
        x: norm_x,
        y: norm_y,
    }
}

pub fn calculate_flight_time(speed: f64, release_point_y: f64) -> f64 {
    // 1. Calculate average pitch speed accounting for air resistance deceleration
    let avg_v_ms = speed * AIR_DRAG_FACTOR;

    // 2. Y-axis distance the ball actually travels (m)
    // (assumes release_point.y is already calculated as "18.44 - extension")
    let flight_distance_y = release_point_y;

    // 3. Flight time t = distance / average speed
    let flight_time = flight_distance_y / avg_v_ms;

    flight_time
}

#[derive(Clone, Copy, Default, PartialEq, Debug, Serialize, Deserialize)]
pub struct PitchDisplacement {
    pub crossfire_multiplier: f64,
    pub release_x_factor: f64,
    pub horizontal_offset_m: f64,
    pub vertical_offset_m: f64,
    pub timing_offset_sec: f64,
}

pub fn calculate_ball_movement(ball: &PitchedBall) -> BallMovement {
    let flight_time = calculate_flight_time(ball.speed, ball.release_point.y);

    let movement_x_m = 0.5 * ball.get_side_accel() * flight_time.powi(2);
    let net_vertical_accel = ball.get_vertical_accel() - GRAVITY;
    let movement_z_m = 0.5 * net_vertical_accel * flight_time.powi(2);

    BallMovement {
        x_m: movement_x_m,
        z_m: movement_z_m,
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct LocationBias {
    pub timing_bias_sec: f64,
    pub spatial_bias_x: f64,
    pub spatial_bias_y: f64,
}

pub fn calculate_location_bias(location: BallLocation) -> LocationBias {
    // 1. Inside (x < 0) tends to make batter late (+), Outside (x > 0) tends to make batter early (-)
    // Inside pitches jam the batter up to +0.012s (12ms), outside pitches can be waited on -0.010s
    // let timing_bias = -location.x * 0.010 + location.y * 0.005;
    let timing_bias = -location.x * 0.0 + location.y * 0.0;

    // 2. Lateral offset bias: Inside tends to jam (-), Outside tends to hit the end of the bat (+)
    // let spatial_x = location.x * 0.20;
    let spatial_x = location.x * 0.0;

    // 3. Vertical offset bias: High (norm_y > 0) tends to hit above the ball (+), Low (norm_y < 0) tends to hit below (-)
    // let spatial_y = location.y * 0.15;
    let spatial_y = location.y * 0.0;

    LocationBias {
        timing_bias_sec: timing_bias,
        spatial_bias_x: spatial_x,
        spatial_bias_y: spatial_y,
    }
}

pub fn calculate_pitch_offset(
    rng: &mut dyn RandomProvider,
    pitched_ball: &PitchedBall,
    expected_ball: &PitchedBall,
    matchup: &MatchupContext,
    location_bias: &LocationBias,
    batting_eye: f64,
    base_four_seam_speed: f64,
) -> PitchDisplacement {
    calculate_pitch_offset_with_timing(
        rng,
        pitched_ball,
        expected_ball,
        matchup,
        location_bias,
        batting_eye,
        base_four_seam_speed,
        PitchTimingObservation::default(),
    )
}

pub(crate) fn calculate_pitch_offset_with_timing(
    rng: &mut dyn RandomProvider,
    pitched_ball: &PitchedBall,
    expected_ball: &PitchedBall,
    matchup: &MatchupContext,
    location_bias: &LocationBias,
    batting_eye: f64,
    base_four_seam_speed: f64,
    observation: PitchTimingObservation,
) -> PitchDisplacement {
    let timing_offset_sec = calculate_timing_offset(
        rng,
        pitched_ball,
        expected_ball,
        observation.batting_eye_override.unwrap_or(batting_eye),
        base_four_seam_speed,
        observation,
    ) + location_bias.timing_bias_sec;

    let remaining_time = pitched_ball.flight_time * (1.0 - PITCH_OFFSET_DECISION_RATIO);
    let actual_accel = [
        pitched_ball.get_side_accel(),
        pitched_ball.get_vertical_accel(),
    ];
    let prior_accel = [
        expected_ball.get_side_accel(),
        expected_ball.get_vertical_accel(),
    ];
    let residual = if observation.track_break {
        tracked_break_residual(
            rng,
            actual_accel,
            prior_accel,
            pitched_ball.flight_time.min(expected_ball.flight_time) * PITCH_OFFSET_DECISION_RATIO,
            batting_eye,
            observation.pitch_familiarity,
        )
    } else {
        std::array::from_fn(|axis| {
            (actual_accel[axis] - prior_accel[axis]) * (1.0 - observation.pitch_familiarity)
        })
    };
    let [offset_x, offset_y] = residual.map(|accel| 0.5 * accel * remaining_time.powi(2));
    let crossfire_multiplier = matchup.crossfire_perceived_multiplier();
    let release_x_factor = 1.0 + pitched_ball.release_point.x.abs() * 0.15;
    let enhanced_offset_x =
        offset_x * crossfire_multiplier * release_x_factor + location_bias.spatial_bias_x;
    let enhanced_offset_y = offset_y + location_bias.spatial_bias_y;

    PitchDisplacement {
        crossfire_multiplier: crossfire_multiplier,
        release_x_factor: release_x_factor,
        horizontal_offset_m: enhanced_offset_x,
        vertical_offset_m: enhanced_offset_y,
        timing_offset_sec: timing_offset_sec,
    }
}

/// Estimate curvature from three equally spaced, noisy early positions on each axis.
fn tracked_break_residual(
    rng: &mut dyn RandomProvider,
    actual: [f64; 2],
    prior: [f64; 2],
    last_sample_sec: f64,
    batting_eye: f64,
    familiarity: f64,
) -> [f64; 2] {
    let step = (last_sample_sec - TRACKING_ADJUSTMENT_LEAD_SEC - TRACKING_START_SEC) * 0.5;
    if !step.is_finite() || step <= 0.0 {
        return std::array::from_fn(|axis| actual[axis] - prior[axis]);
    }
    let position_sigma = (TRACKING_POSITION_SIGMA_M
        * (-0.5 * batting_eye.clamp(-4.0, 4.0)).exp()
        * (1.0 - familiarity))
        .max(TRACKING_POSITION_NOISE_FLOOR_M);
    // For constant acceleration, (p2 - 2*p1 + p0) / step² cancels the initial
    // position and velocity. Gravity is common to both trajectories. With
    // independent position errors the resulting observation has variance 6σ²/step⁴.
    let acceleration_sigma = 6.0_f64.sqrt() * position_sigma / step.powi(2);
    let prior_variance = TRACKING_PRIOR_ACCEL_SIGMA_MS2.powi(2);
    let weight = prior_variance / (prior_variance + acceleration_sigma.powi(2));
    // Draw the noise of the second difference directly. This is equivalent to
    // drawing three position errors and avoids using exact curvature as the estimate.
    std::array::from_fn(|axis| {
        let sensor_error = rng.normal_std(1.0) * acceleration_sigma;
        (actual[axis] - prior[axis]) * (1.0 - weight) - weight * sensor_error
    })
}

pub struct MatchupContext {
    pub throw_side: RL,
    pub batting_side: RL,
}

impl MatchupContext {
    /// Perceived crossfire multiplier based on pitcher/batter handedness matchup
    pub fn crossfire_perceived_multiplier(&self) -> f64 {
        match (self.throw_side, self.batting_side) {
            // Left-handed pitcher vs right-handed batter: least familiar, comes from the blind side, so the effect is amplified
            (RL::Left, RL::Right) => 1.30,

            // Right-handed pitcher vs left-handed batter: physically the same diagonal, but left-handed batters are used to right-handed pitchers, so standard
            (RL::Right, RL::Left) => 1.05,

            // Same side (right vs right, left vs left): only the arm angle (blind side) intimidation, no diagonal
            _ => 1.00,
        }
    }
}

// Calculate the Timing Offset (seconds) from the batter's prediction and the actual pitch
// NOTE: Timing when the batter initiates the swing (e.g. 12m from the pitcher / approx. 0.15s before impact)
fn calculate_timing_offset(
    rng: &mut dyn RandomProvider,
    pitched_ball: &PitchedBall,
    expected_ball: &PitchedBall,
    batting_eye: f64,
    base_four_seam_speed: f64,
    observation: PitchTimingObservation,
) -> f64 {
    // Both timing models use the same two normal draws.
    let release_factor = rng.normal_factor_std_1_percent();
    let perceived_release_error = rng.normal_std_1_percent();

    if observation.enabled
        && let Some(offset) = observed_pitch_timing_offset(
            pitched_ball,
            expected_ball,
            batting_eye,
            [
                (release_factor - 1.0) * 100.0,
                perceived_release_error * 100.0,
            ],
            observation.position_noise_floor_m,
            observation.pitch_familiarity,
        )
    {
        return offset;
    }

    let actual_release_point = pitched_ball.release_point.y * release_factor;
    let actual_flight_time = calculate_flight_time(pitched_ball.speed, actual_release_point);

    let residual = uncorrected_fraction(batting_eye, BATTING_EYE_TIMING_MIDPOINT);

    // 2. Predicted flight time the batter calculates in their mind
    let release_point_seen_from_batter =
        actual_release_point * (1.0 + perceived_release_error * residual);
    let expected_flight_time =
        calculate_flight_time(expected_ball.speed, release_point_seen_from_batter);

    // 3. Adjustment based on pitch speed
    let speed_factor = (pitched_ball.speed / base_four_seam_speed).min(1.0);

    // 4. Flight time difference (pure physical timing offset)
    // Sign convention for why raw_delta_t > 0 means late:
    // actual_time > expected_time (ball arrives slower) = batter swung too early (Early)
    // actual_time < expected_time (ball arrives faster) = batter swung late (Late)
    let delta_t_sec = (expected_flight_time - actual_flight_time) * residual * speed_factor;

    delta_t_sec * (1.0 - observation.pitch_familiarity)
}

fn observed_pitch_timing_offset(
    actual: &PitchedBall,
    expected: &PitchedBall,
    batting_eye: f64,
    noise: [f64; 2],
    position_noise_floor_m: f64,
    pitch_familiarity: f64,
) -> Option<f64> {
    let flight_time = actual.flight_time;
    if !flight_time.is_finite() || flight_time <= TIMING_OBSERVATION_TIMES_SEC[1] {
        return None;
    }

    // The pitch model uses constant longitudinal speed equal to its flight average.
    // Sample only the early positions before passing them to the batter's estimator.
    let skill_sigma = pitch_timing_observation_sigma_m(batting_eye) * (1.0 - pitch_familiarity);
    let position_sigma = if skill_sigma < position_noise_floor_m {
        position_noise_floor_m
    } else {
        skill_sigma
    };
    let positions = std::array::from_fn(|i| {
        actual.release_point.y * (1.0 - TIMING_OBSERVATION_TIMES_SEC[i] / flight_time)
            + position_sigma * noise[i]
    });
    let arrival = estimate_observed_arrival_time(
        positions,
        expected.speed * AIR_DRAG_FACTOR,
        position_sigma,
    )?;
    // The realized arrival time is used to score the prediction.
    Some(arrival - flight_time)
}

fn estimate_observed_arrival_time(
    positions: [f64; 2],
    prior_speed: f64,
    position_sigma: f64,
) -> Option<f64> {
    let [first, last] = positions;
    if !(first.is_finite()
        && last.is_finite()
        && first > last
        && last > 0.0
        && prior_speed.is_finite()
        && prior_speed > 0.0
        && position_sigma.is_finite()
        && position_sigma >= 0.0)
    {
        return None;
    }

    let [first_time, last_time] = TIMING_OBSERVATION_TIMES_SEC;
    let interval = last_time - first_time;
    let observed_speed = (first - last) / interval;
    // Independent position errors contribute to both ends of the speed measurement.
    let observed_variance = 2.0 * (position_sigma / interval).powi(2);
    let prior_variance = TIMING_PRIOR_SPEED_SIGMA_MS.powi(2);
    let observation_weight = prior_variance / (prior_variance + observed_variance);
    let estimated_speed = prior_speed + observation_weight * (observed_speed - prior_speed);
    let arrival = (first_time + last_time) * 0.5 + (first + last) * 0.5 / estimated_speed;
    (arrival.is_finite() && arrival > last_time).then_some(arrival)
}

// TODO: half_height_m and half_height_m should be related with batter's height
pub struct StrikeZoneDimensions {
    pub half_width_m: f64,
    pub half_height_m: f64,
    pub center_height_m: f64,
}

impl Default for StrikeZoneDimensions {
    fn default() -> Self {
        Self {
            // Half width of home plate (m): 17 inches / 2 ≈ 0.216m
            half_width_m: 0.216,
            // Half height of the batter's strike zone (m): (Top - Bottom) / 2 (standard: approx. 0.325m)
            half_height_m: 0.325,
            // Height of the strike zone center (m): (Top + Bottom) / 2 (standard: approx. 0.825m)
            center_height_m: 0.825,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::random_provider::{FixedRng, RealRng};
    use crate::domain::shared::ball::BallLocation;
    use crate::domain::shared::player::PitcherCharacter;
    use crate::domain::shared::player::{
        ArmSlot, FielderInfo, FielderType, PitchSkill, PitchType, PitcherStyle,
    };
    use crate::domain::strategy::pitching_strategy::{Margin, TargetZone};
    use crate::domain::util::Vector3D;

    const EPSILON: f64 = 1e-9;
    const TEST_BATTING_EYE: f64 = 0.0;
    const TEST_BASE_FOUR_SEAM_SPEED: f64 = 40.833;

    fn assert_near(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() < EPSILON,
            "expected {actual} to be near {expected}"
        );
    }

    #[test]
    fn pitch_location_floor_only_widens_tighter_distributions() {
        let aim = BallLocation { x: -0.6, y: -0.6 };
        let sample = |control, floor| {
            let settings = PitchLocationSettings {
                error_floor: floor,
                ..Default::default()
            };
            sample_ball_location(
                &mut RealRng::from_seed(42),
                TargetZone::LowInside.zone(),
                aim,
                settings.error_std_dev(control),
            )
        };

        assert_eq!(sample(0.0, 0.0), sample(0.0, 0.2));

        let baseline = sample(3.0, 0.0);
        let widened = sample(3.0, 0.2);
        let scale = 0.2 / (1.0 - sigmoid(3.0));
        assert_near(widened.x - aim.x, (baseline.x - aim.x) * scale);
        assert_near(widened.y - aim.y, (baseline.y - aim.y) * scale);
    }

    #[test]
    fn irreducible_pitch_error_preserves_order_and_combines_variances() {
        let baseline = PitchLocationSettings::default();
        let trial = PitchLocationSettings {
            irreducible_error: 0.20,
            ..baseline
        };
        let low = trial.error_std_dev(0.0);
        let high = trial.error_std_dev(2.0);
        assert_near(low.powi(2), baseline.error_std_dev(0.0).powi(2) + 0.04);
        assert_near(high.powi(2), baseline.error_std_dev(2.0).powi(2) + 0.04);
        assert!(high > 0.20 && high < low);
        assert!(high / baseline.error_std_dev(2.0) > low / baseline.error_std_dev(0.0));

        let floored = PitchLocationSettings {
            error_floor: 0.25,
            ..trial
        };
        assert_near(floored.error_std_dev(2.0), 0.25_f64.hypot(0.20));
    }

    #[test]
    fn execution_control_attenuation_only_widens_location_error_above_the_cap() {
        let pitch_type = PitchType::FourSeamFastball;
        let mut pitcher = pitcher(RL::Right, vec![pitch_skill(pitch_type, 0.0, 2200.0)]);
        let call = PitchCall {
            pitch_type,
            target_zone: TargetZone::LowInside,
            margin: Margin::Edge,
        };
        let roll = |pitcher: &PitcherInfo, control_cap, control_above_cap_scale| {
            create_pitch_for_call_with_execution(
                &mut RealRng::from_seed(42),
                pitcher,
                call,
                None,
                TEST_BASE_FOUR_SEAM_SPEED,
                PitchLocationSettings {
                    control_cap,
                    control_above_cap_scale,
                    ..Default::default()
                },
                PitchExecutionFatigue::from_load_ratio(1.0),
            )
            .unwrap()
        };
        pitcher.control = 2.07;
        let uncapped = roll(&pitcher, None, 0.25);
        let capped = roll(&pitcher, Some(1.2), 0.0);
        let attenuated = roll(&pitcher, Some(1.2), 0.25);
        assert_eq!(pitcher.control, 2.07);
        let aim = uncapped.aim_location;
        for (pitch, effective_control) in [(&capped, 1.2), (&attenuated, 1.4175)] {
            assert_eq!(pitch.aim_location, aim);
            assert_eq!(pitch.speed, uncapped.speed);
            assert_eq!(pitch.spin_rate, uncapped.spin_rate);
            let ratio = (1.0 - sigmoid(effective_control)) / (1.0 - sigmoid(2.07));
            assert_near(
                pitch.actual_location.x - aim.x,
                ratio * (uncapped.actual_location.x - aim.x),
            );
            assert_near(
                pitch.actual_location.y - aim.y,
                ratio * (uncapped.actual_location.y - aim.y),
            );
        }
        assert_eq!(
            uncapped.actual_location,
            roll(&pitcher, Some(1.2), 1.0).actual_location
        );

        pitcher.control = 1.6;
        let intermediate = roll(&pitcher, Some(1.2), 0.25);
        assert!(
            (intermediate.actual_location.x - aim.x).abs()
                > (attenuated.actual_location.x - aim.x).abs()
        );

        pitcher.control = 1.2;
        assert_eq!(
            capped.actual_location,
            roll(&pitcher, Some(1.2), 0.25).actual_location
        );
        pitcher.control = 1.19;
        assert_eq!(
            roll(&pitcher, None, 0.0).actual_location,
            roll(&pitcher, Some(1.2), 0.25).actual_location
        );
    }

    #[test]
    fn fatigue_slows_the_pitch_and_widens_location_error_around_the_same_target() {
        let pitch_type = PitchType::FourSeamFastball;
        let pitcher = pitcher(RL::Right, vec![pitch_skill(pitch_type, 0.0, 2200.0)]);
        let call = PitchCall {
            pitch_type,
            target_zone: TargetZone::LowInside,
            margin: Margin::Edge,
        };
        let roll = |fatigue, settings| {
            create_pitch_for_call_with_execution(
                &mut RealRng::from_seed(42),
                &pitcher,
                call,
                None,
                TEST_BASE_FOUR_SEAM_SPEED,
                settings,
                fatigue,
            )
            .unwrap()
        };
        let settings = PitchLocationSettings::default();
        let fatigue = PitchExecutionFatigue::from_load_ratio(1.0);
        let baseline = roll(PitchExecutionFatigue::default(), settings);
        let tired = roll(fatigue, settings);
        let aim = baseline.aim_location;

        assert_eq!(tired.aim_location, aim);
        assert_eq!(tired.pitch_type, baseline.pitch_type);
        assert_near(baseline.speed - tired.speed, 1.0);
        let trial = PitchLocationSettings {
            irreducible_error: 0.20,
            ..settings
        };
        let widened = roll(fatigue, trial);
        let precision = crate::domain::development::pitches::error_scale(
            pitch_type, pitcher.select_pitch_skill(pitch_type).control,
        );
        let scale = trial.pitch_error_std_dev(pitcher.control, precision)
            / settings.pitch_error_std_dev(pitcher.control, precision);
        assert_eq!(widened.aim_location, aim);
        assert_eq!(widened.speed, tired.speed);
        assert_eq!(widened.spin_rate, tired.spin_rate);
        assert_near(
            widened.actual_location.x - aim.x,
            scale * (tired.actual_location.x - aim.x),
        );
        assert_near(
            widened.actual_location.y - aim.y,
            scale * (tired.actual_location.y - aim.y),
        );
        assert_near(
            tired.actual_location.x - aim.x,
            1.25 * (baseline.actual_location.x - aim.x),
        );
        assert_near(
            tired.actual_location.y - aim.y,
            1.25 * (baseline.actual_location.y - aim.y),
        );
        assert!(tired.flight_time > baseline.flight_time);
    }

    fn pitch_skill(pitch_type: PitchType, spin_angle: f64, spin_rate_rpm: f64) -> PitchSkill {
        let base_pitcher_spin_rate = 2200.0;

        PitchSkill::from_prob(
            pitch_type,
            spin_type_velocity(pitch_type),
            0.5,
            0.5,
            0.5,
            spin_rate_rpm / base_pitcher_spin_rate,
            spin_angle,
            1.0,
            1.0,
        )
    }

    fn spin_type_velocity(pitch_type: PitchType) -> f64 {
        match pitch_type {
            PitchType::FourSeamFastball => 1.0,
            PitchType::Slider => 0.88,
            _ => 0.9,
        }
    }

    fn expected_raw_spin_rate(
        pitcher_velocity: f64,
        pitch_skill_velocity: f64,
        pitch_skill_spin_rate: f64,
        pitch_effect: f64,
        base_four_seam_speed: f64,
    ) -> f64 {
        let speed = pitcher_velocity * pitch_skill_velocity * pitch_effect;
        2200.0 * pitch_skill_spin_rate * pitch_effect.max(1.0) * (speed / base_four_seam_speed)
    }

    fn pitcher(throw_side: RL, pitch_skills: Vec<PitchSkill>) -> PitcherInfo {
        PitcherInfo::from_prob(
            1.80,
            1.80,
            throw_side,
            ArmSlot::ThreeQuarter,
            PitcherStyle::BalancedPitcher,
            PitcherCharacter::Balanced,
            41.67,
            2200.0,
            0.5,
            0.5,
            0.5,
            0.5,
            0.0,
            0.0,
            1.5,
            0.03,
            pitch_skills,
            FielderInfo {
                fielder_type: FielderType::Pitcher,
                throw_speed: 40.0,
                running_speed: 7.0,
                reaction: 0.5,
                prep_time: 0.65,
                catching: 0.8,
                reach_height: 2.5,
                reach_range: 0.0,
            },
        )
    }

    fn pitched_ball(
        speed: f64,
        spin_rate: f64,
        spin_angle: f64,
        spin_efficiency: f64,
        release_x: f64,
        release_y: f64,
        flight_time: f64,
    ) -> PitchedBall {
        PitchedBall {
            pitch_type: PitchType::FourSeamFastball,
            speed,
            spin_rate,
            spin_angle,
            spin_efficiency,
            release_point: Vector3D {
                x: release_x,
                y: release_y,
                z: 1.7,
            },
            flight_time,
            aim_zone: TargetZone::Center,
            aim_location: BallLocation { x: 0.0, y: 0.0 },
            actual_location: BallLocation { x: 0.0, y: 0.0 },
        }
    }

    fn zero_location_bias() -> LocationBias {
        LocationBias {
            timing_bias_sec: 0.0,
            spatial_bias_x: 0.0,
            spatial_bias_y: 0.0,
        }
    }

    #[test]
    fn create_pitch_rejects_invalid_skill_efficiency() {
        for efficiency in [-0.01, 1.032204, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut skill = pitch_skill(PitchType::FourSeamFastball, 20.0, 2300.0);
            skill.spin_efficiency = efficiency;
            let pitcher = pitcher(RL::Right, vec![skill]);
            let error = create_pitch(
                &mut FixedRng::new(0.0),
                &pitcher,
                None,
                TEST_BASE_FOUR_SEAM_SPEED,
            )
            .unwrap_err();
            assert!(matches!(error, AppError::InvalidInput(_)));
            assert!(error.to_string().contains("spin_efficiency"));
        }
    }

    #[test]
    fn create_pitch_preserves_valid_efficiency_including_boundaries() {
        for efficiency in [0.0, 0.73, 1.0] {
            let mut skill = pitch_skill(PitchType::FourSeamFastball, 20.0, 2300.0);
            skill.spin_efficiency = efficiency;
            let pitcher = pitcher(RL::Right, vec![skill]);
            let ball = create_pitch(
                &mut FixedRng::new(0.0),
                &pitcher,
                None,
                TEST_BASE_FOUR_SEAM_SPEED,
            )
            .unwrap();
            assert_eq!(ball.spin_efficiency, efficiency);
        }
    }

    #[test]
    fn create_pitch_uses_pitcher_pitch_skill_and_release_point() {
        let mut rng = FixedRng::new(0.0);
        let pitcher = pitcher(
            RL::Right,
            vec![pitch_skill(PitchType::FourSeamFastball, 20.0, 2300.0)],
        );
        let pitch_skill = pitcher.pitch_skills[0];

        let ball = create_pitch(&mut rng, &pitcher, None, TEST_BASE_FOUR_SEAM_SPEED)
            .expect("pitch should be created");

        assert_eq!(ball.pitch_type, PitchType::FourSeamFastball);
        assert_near(ball.speed, 41.67);
        assert_near(
            ball.spin_rate,
            expected_raw_spin_rate(
                pitcher.velocity,
                pitch_skill.velocity,
                pitch_skill.spin_rate,
                1.0,
                TEST_BASE_FOUR_SEAM_SPEED,
            ),
        );
        assert_near(ball.spin_angle, 75.0);
        assert_near(ball.spin_efficiency, 1.0);
        assert_near(ball.release_point.x, 0.55);
        assert_near(ball.release_point.y, 16.64);
        assert_near(ball.release_point.z, 1.71);
        assert_near(ball.flight_time, 16.64 / (41.67 * 0.95));
        assert_near(ball.aim_location.x, 0.75);
        assert_near(ball.aim_location.y, -0.75);
    }

    #[test]
    fn create_pitch_mirrors_spin_angle_and_release_for_left_hander() {
        let mut rng = FixedRng::new(0.0);
        let pitcher = pitcher(RL::Left, vec![pitch_skill(PitchType::Slider, 20.0, 2300.0)]);
        let pitch_skill = pitcher.pitch_skills[0];

        let ball = create_pitch(&mut rng, &pitcher, None, TEST_BASE_FOUR_SEAM_SPEED)
            .expect("pitch should be created");

        assert_eq!(ball.pitch_type, PitchType::Slider);
        assert_near(ball.speed, 41.67 * 0.88);
        assert_near(
            ball.spin_rate,
            expected_raw_spin_rate(
                pitcher.velocity,
                pitch_skill.velocity,
                pitch_skill.spin_rate,
                1.0,
                TEST_BASE_FOUR_SEAM_SPEED,
            ),
        );
        assert_near(ball.spin_angle, 285.0);
        assert_near(ball.release_point.x, -0.55);
    }

    #[test]
    fn create_pitch_uses_base_four_seam_speed_for_spin_factor() {
        let mut rng = FixedRng::new(0.0);
        let pitcher = pitcher(
            RL::Right,
            vec![pitch_skill(PitchType::FourSeamFastball, 20.0, 2300.0)],
        );
        let pitch_skill = pitcher.pitch_skills[0];
        let base_four_seam_speed = TEST_BASE_FOUR_SEAM_SPEED * 2.0;

        let ball = create_pitch(&mut rng, &pitcher, None, base_four_seam_speed)
            .expect("pitch should be created");

        assert_near(
            ball.spin_rate,
            expected_raw_spin_rate(
                pitcher.velocity,
                pitch_skill.velocity,
                pitch_skill.spin_rate,
                1.0,
                base_four_seam_speed,
            ),
        );
    }

    #[test]
    fn calculate_hanging_pitch_effect_returns_shared_effect_when_consistency_roll_hits() {
        let mut rng = FixedRng::new(0.0);
        let pitcher = pitcher(
            RL::Right,
            vec![pitch_skill(PitchType::FourSeamFastball, 20.0, 2300.0)],
        );

        assert_eq!(
            calculate_hanging_pitch_effect(&mut rng, &pitcher),
            Some(1.0)
        );
    }

    #[test]
    fn calculate_hanging_pitch_effect_returns_none_when_consistency_roll_misses() {
        let mut rng = FixedRng::new(1.0);
        let pitcher = pitcher(
            RL::Right,
            vec![pitch_skill(PitchType::FourSeamFastball, 20.0, 2300.0)],
        );

        assert_eq!(calculate_hanging_pitch_effect(&mut rng, &pitcher), None);
    }

    #[test]
    fn create_pitch_applies_hanging_pitch_effect_to_speed_spin_and_spin_angle() {
        let mut rng = FixedRng::new(0.0);
        let pitcher = pitcher(
            RL::Right,
            vec![pitch_skill(PitchType::FourSeamFastball, 20.0, 2300.0)],
        );
        let pitch_skill = pitcher.pitch_skills[0];

        let ball = create_pitch(&mut rng, &pitcher, Some(0.9), TEST_BASE_FOUR_SEAM_SPEED)
            .expect("pitch should be created");

        assert_near(ball.speed, 41.67 * 0.9);
        assert_near(
            ball.spin_rate,
            expected_raw_spin_rate(
                pitcher.velocity,
                pitch_skill.velocity,
                pitch_skill.spin_rate,
                0.9,
                TEST_BASE_FOUR_SEAM_SPEED,
            ),
        );
        assert_near(ball.spin_angle, 73.0);
    }

    #[test]
    fn calculate_pitch_displacement_extracts_horizontal_spin_direction() {
        let right_break = pitched_ball(41.67, 2300.0, 90.0, 1.0, 0.0, 16.64, 0.42);
        let left_break = pitched_ball(41.67, 2300.0, 270.0, 1.0, 0.0, 16.64, 0.42);
        let flight_time = calculate_flight_time(41.67, 16.64);
        let expected_right_horizontal = 0.5 * right_break.get_side_accel() * flight_time.powi(2);
        let expected_right_vertical = 0.5 * right_break.get_vertical_accel() * flight_time.powi(2);
        let expected_left_horizontal = 0.5 * left_break.get_side_accel() * flight_time.powi(2);
        let expected_left_vertical = 0.5 * left_break.get_vertical_accel() * flight_time.powi(2);

        let right_displacement = calculate_ball_movement(&right_break);
        let left_displacement = calculate_ball_movement(&left_break);

        assert_near(right_displacement.x_m, expected_right_horizontal);
        assert_near(
            right_displacement.z_m,
            expected_right_vertical - 0.5 * GRAVITY * flight_time.powi(2),
        );
        assert_near(left_displacement.x_m, expected_left_horizontal);
        assert_near(
            left_displacement.z_m,
            expected_left_vertical - 0.5 * GRAVITY * flight_time.powi(2),
        );
    }

    #[test]
    fn calculate_pitch_displacement_returns_raw_physical_movement_for_extreme_spin() {
        let extreme_side_spin = pitched_ball(41.67, 9200.0, 90.0, 1.0, 0.0, 16.64, 0.42);
        let extreme_topspin = pitched_ball(41.67, 9200.0, 180.0, 1.0, 0.0, 16.64, 0.42);
        let flight_time = calculate_flight_time(41.67, 16.64);
        let expected_horizontal = 0.5 * extreme_side_spin.get_side_accel() * flight_time.powi(2);
        let expected_vertical = 0.5 * extreme_topspin.get_vertical_accel() * flight_time.powi(2);

        assert_near(
            calculate_ball_movement(&extreme_side_spin).x_m,
            expected_horizontal,
        );
        assert_near(
            calculate_ball_movement(&extreme_topspin).z_m,
            expected_vertical - 0.5 * GRAVITY * flight_time.powi(2),
        );
    }

    #[test]
    fn calculate_late_break_displacement_uses_remaining_acceleration_after_decision() {
        let mut rng = FixedRng::new(0.0);
        let ball = pitched_ball(41.67, 2500.0, 90.0, 1.0, 0.0, 16.64, 0.42);
        let expected_ball = pitched_ball(41.67, 2500.0, 0.0, 1.0, 0.0, 16.64, 0.42);
        let side_accel = ball.get_side_accel();
        let vertical_accel = ball.get_vertical_accel() - expected_ball.get_vertical_accel();
        let remaining_time = 0.42_f64 * 0.4;
        let expected_horizontal = 0.5 * side_accel * remaining_time.powi(2);
        let expected_vertical = 0.5 * vertical_accel * remaining_time.powi(2);

        let displacement = calculate_pitch_offset(
            &mut rng,
            &ball,
            &expected_ball,
            &MatchupContext {
                throw_side: RL::Right,
                batting_side: RL::Right,
            },
            &zero_location_bias(),
            TEST_BATTING_EYE,
            TEST_BASE_FOUR_SEAM_SPEED,
        );

        assert_near(displacement.horizontal_offset_m, expected_horizontal);
        assert_near(displacement.vertical_offset_m, expected_vertical);
        assert_near(displacement.crossfire_multiplier, 1.0);
        assert_near(displacement.release_x_factor, 1.0);
    }

    #[test]
    fn matchup_context_weights_unfamiliar_crossfire_most_heavily() {
        assert_near(
            MatchupContext {
                throw_side: RL::Left,
                batting_side: RL::Right,
            }
            .crossfire_perceived_multiplier(),
            1.30,
        );
        assert_near(
            MatchupContext {
                throw_side: RL::Right,
                batting_side: RL::Left,
            }
            .crossfire_perceived_multiplier(),
            1.05,
        );
        assert_near(
            MatchupContext {
                throw_side: RL::Right,
                batting_side: RL::Right,
            }
            .crossfire_perceived_multiplier(),
            1.00,
        );
    }

    #[test]
    fn expected_pitch_reuses_the_draw_and_reweights_only_observed_repertoire() {
        use crate::domain::shared::player::PitchType;
        use crate::domain::test_support::pitcher_info;

        let pitcher = pitcher_info();
        let mut history = BatterPitchHistory::default();
        for _ in 0..20 {
            history.record(PitchType::Slider, None);
        }
        let mut rng = FixedRng::new(0.5);
        let baseline =
            create_expected_pitch(&mut rng, &pitcher, Some(1.0), 41.67, None, None).unwrap();
        let adapted =
            create_expected_pitch(&mut rng, &pitcher, Some(1.0), 41.67, Some(&history), None)
                .unwrap();
        assert_eq!(baseline.pitch_type, PitchType::FourSeamFastball);
        assert_eq!(adapted.pitch_type, PitchType::Slider);
    }

    #[test]
    fn a_curveball_leaves_a_later_and_lower_read_on_the_same_fastball() {
        use crate::domain::test_support::pitcher_info;

        let fastball = PitchType::FourSeamFastball;
        let curve = PitchType::Curveball;
        let mut pitcher = pitcher_info();
        pitcher.pitch_skills[0].velocity = 1.0;
        pitcher.pitch_skills[0].usage = 0.0;
        pitcher.pitch_skills[1].pitch_type = curve;
        pitcher.pitch_skills[1].velocity = 0.85;
        pitcher.pitch_skills[1].usage = 0.0;
        let predict = |draw, history, previous| {
            create_expected_pitch(
                &mut FixedRng::new(draw),
                &pitcher,
                Some(1.0),
                41.67,
                history,
                previous,
            )
            .unwrap()
        };
        let actual = predict(0.1, None, None);
        assert_eq!(actual.pitch_type, fastball);

        let mut history = BatterPitchHistory::default();
        history.record(fastball, None);
        history.record(curve, None);
        let bias = calculate_location_bias(actual.actual_location);
        let matchup = MatchupContext {
            throw_side: RL::Right,
            batting_side: RL::Right,
        };
        let after = |previous| {
            (0..100).fold([0.0, 0.0], |[timing, height], step| {
                let guess = predict(
                    (f64::from(step) + 0.5) / 100.0,
                    Some(&history),
                    Some(previous),
                );
                let offset = calculate_pitch_offset_with_timing(
                    &mut FixedRng::new(0.0),
                    &actual,
                    &guess,
                    &matchup,
                    &bias,
                    0.0,
                    41.67,
                    PitchTimingObservation::for_game(true),
                );
                [
                    timing + offset.timing_offset_sec,
                    height + offset.vertical_offset_m,
                ]
            })
        };
        let after_fastball = after(fastball);
        let after_curve = after(curve);
        assert!(
            after_curve[0] > after_fastball[0],
            "{after_curve:?} vs {after_fastball:?}"
        );
        assert!(
            after_curve[1] > after_fastball[1],
            "{after_curve:?} vs {after_fastball:?}"
        );
    }

    #[test]
    fn same_repertoire_uses_same_reference_even_for_different_spin_and_execution() {
        let first = crate::domain::test_support::pitcher_info();
        let mut second = first.clone();
        second.spin_rate *= 1.45;
        second.velocity *= 1.1;
        let reference = |pitcher: &PitcherInfo, execution| {
            create_expected_pitch(
                &mut FixedRng::new(0.5),
                pitcher,
                Some(execution),
                41.67,
                None,
                None,
            )
            .unwrap()
        };
        let first = reference(&first, 1.0);
        let second = reference(&second, 0.9);
        assert_eq!(first.pitch_type, second.pitch_type);
        assert_near(first.speed, second.speed);
        assert_near(first.get_side_accel(), second.get_side_accel());
        assert_near(first.get_vertical_accel(), second.get_vertical_accel());
    }

    #[test]
    fn tracking_corrects_misreads_and_keeps_unexpected_break_when_the_type_is_right() {
        // Zero observation noise samples let us isolate the weight on the trajectory.
        let residual = |eye, actual: [f64; 2], prior| {
            tracked_break_residual(&mut FixedRng::new(0.0), actual, prior, 0.24, eye, 0.0)
        };
        let curve_prior = [0.0, -2.0];
        let fastball_prior = [0.0, 4.0];
        let ordinary = residual(0.0, curve_prior, fastball_prior)[1];
        let better_tracker = residual(2.0, curve_prior, fastball_prior)[1];
        assert!(-6.0 < ordinary && ordinary < 0.0);
        assert!(better_tracker.abs() < ordinary.abs());
        assert_near(residual(0.0, curve_prior, curve_prior)[1], 0.0);
        let sharp_curve = residual(0.0, [0.0, -5.0], curve_prior)[1];
        assert!(-3.0 < sharp_curve && sharp_curve < 0.0);
    }

    #[test]
    fn familiarity_reduces_track_error_without_removing_location_bias_or_noise_floor() {
        let ball = pitched_ball(36.0, 2300.0, 90.0, 1.0, 0.8, 16.64, 0.48);
        let expected = pitched_ball(41.67, 2300.0, 0.0, 1.0, 0.0, 16.64, 0.42);
        let matchup = MatchupContext { throw_side: RL::Right, batting_side: RL::Right };
        let bias = LocationBias { spatial_bias_x: 0.02, spatial_bias_y: -0.02, timing_bias_sec: 0.005 };
        let offset = |familiarity| {
            calculate_pitch_offset_with_timing(
                &mut FixedRng::new(0.0), &ball, &expected, &matchup, &bias,
                TEST_BATTING_EYE, TEST_BASE_FOUR_SEAM_SPEED,
                PitchTimingObservation { pitch_familiarity: familiarity, ..Default::default() },
            )
        };
        let ordinary = offset(0.0);
        let familiar = offset(0.15);
        assert_near(familiar.horizontal_offset_m - bias.spatial_bias_x,
            0.85 * (ordinary.horizontal_offset_m - bias.spatial_bias_x));
        assert_near(familiar.vertical_offset_m - bias.spatial_bias_y,
            0.85 * (ordinary.vertical_offset_m - bias.spatial_bias_y));
        assert_near(familiar.timing_offset_sec - bias.timing_bias_sec,
            0.85 * (ordinary.timing_offset_sec - bias.timing_bias_sec));
        let timing = |familiarity| {
            observed_pitch_timing_offset(&ball, &expected, 0.0, [0.2, -0.2], 0.1, familiarity)
        };
        assert_eq!(timing(0.0), timing(0.15));
        assert!(timing(0.0).is_some());
    }

    #[test]
    fn calculate_pitch_offset_enhances_horizontal_late_break_by_matchup_and_release_width() {
        let mut rng = FixedRng::new(0.0);
        let ball = pitched_ball(41.67, 2300.0, 90.0, 1.0, 0.80, 16.64, 0.42);
        let expected_ball = pitched_ball(41.67, 2300.0, 0.0, 1.0, 0.0, 16.64, 0.42);

        let same_side = calculate_pitch_offset(
            &mut rng,
            &ball,
            &expected_ball,
            &MatchupContext {
                throw_side: RL::Right,
                batting_side: RL::Right,
            },
            &zero_location_bias(),
            TEST_BATTING_EYE,
            TEST_BASE_FOUR_SEAM_SPEED,
        );
        let crossfire = calculate_pitch_offset(
            &mut rng,
            &ball,
            &expected_ball,
            &MatchupContext {
                throw_side: RL::Left,
                batting_side: RL::Right,
            },
            &zero_location_bias(),
            TEST_BATTING_EYE,
            TEST_BASE_FOUR_SEAM_SPEED,
        );

        assert!(crossfire.horizontal_offset_m > same_side.horizontal_offset_m);
        assert_near(crossfire.vertical_offset_m, same_side.vertical_offset_m);
        assert_near(same_side.crossfire_multiplier, 1.0);
        assert_near(crossfire.crossfire_multiplier, 1.30);
        assert_near(same_side.release_x_factor, 1.0 + 0.80 * 0.15);
        assert_near(crossfire.release_x_factor, same_side.release_x_factor);
    }

    #[test]
    fn calculate_location_bias_is_disabled() {
        for location in [
            BallLocation { x: -0.5, y: 0.4 },
            BallLocation { x: 0.5, y: -0.4 },
            BallLocation { x: 0.0, y: 0.0 },
        ] {
            let bias = calculate_location_bias(location);
            assert_near(bias.timing_bias_sec, 0.0);
            assert_near(bias.spatial_bias_x, 0.0);
            assert_near(bias.spatial_bias_y, 0.0);
        }
    }

    #[test]
    fn calculate_pitch_offset_adds_location_bias_to_displacement() {
        let mut rng = FixedRng::new(0.0);
        let ball = pitched_ball(41.67, 2300.0, 0.0, 1.0, 0.0, 16.64, 0.42);
        let expected_ball = pitched_ball(41.67, 2300.0, 0.0, 1.0, 0.0, 16.64, 0.42);
        let location_bias = LocationBias {
            timing_bias_sec: 0.007,
            spatial_bias_x: -0.1,
            spatial_bias_y: 0.06,
        };

        let displacement = calculate_pitch_offset(
            &mut rng,
            &ball,
            &expected_ball,
            &MatchupContext {
                throw_side: RL::Right,
                batting_side: RL::Right,
            },
            &location_bias,
            TEST_BATTING_EYE,
            TEST_BASE_FOUR_SEAM_SPEED,
        );

        assert_near(
            displacement.horizontal_offset_m,
            location_bias.spatial_bias_x,
        );
        assert_near(displacement.vertical_offset_m, location_bias.spatial_bias_y);
        assert_near(
            displacement.timing_offset_sec,
            location_bias.timing_bias_sec,
        );
    }

    #[test]
    fn early_observations_update_arrival_in_both_directions() {
        let prior_speed = 38.0;
        let release_distance = 17.0;
        for actual_speed in [34.0, 42.0] {
            let positions =
                TIMING_OBSERVATION_TIMES_SEC.map(|time| release_distance - actual_speed * time);
            let prior_arrival = release_distance / prior_speed;
            let actual_arrival = release_distance / actual_speed;
            let updated =
                estimate_observed_arrival_time(positions, prior_speed, TIMING_POSITION_SIGMA_M)
                    .unwrap();
            assert!(updated > prior_arrival.min(actual_arrival));
            assert!(updated < prior_arrival.max(actual_arrival));
            assert_near(
                estimate_observed_arrival_time(positions, prior_speed, 0.0).unwrap(),
                actual_arrival,
            );
        }
    }

    #[test]
    fn batting_eye_makes_timing_less_sensitive_to_observation_error() {
        let expected = pitched_ball(40.0, 2300.0, 0.0, 1.0, 0.0, 17.0, 0.0);
        let mut actual = expected;
        actual.flight_time = calculate_flight_time(actual.speed, actual.release_point.y);
        let noise = [1.0, -1.0];
        let high_eye = observed_pitch_timing_offset(&actual, &expected, 2.0, noise, 0.0, 0.0).unwrap();
        let low_eye = observed_pitch_timing_offset(&actual, &expected, -1.0, noise, 0.0, 0.0).unwrap();
        assert!(high_eye.abs() < low_eye.abs());
    }

    #[test]
    fn observation_noise_floor_only_limits_high_precision() {
        let mut pitch = pitched_ball(40.0, 2300.0, 0.0, 1.0, 0.0, 17.0, 0.0);
        pitch.flight_time = calculate_flight_time(pitch.speed, pitch.release_point.y);
        let noise = [1.0, -1.0];
        let floor = pitch_timing_observation_sigma_m(1.0);
        let timing = |eye, floor| observed_pitch_timing_offset(&pitch, &pitch, eye, noise, floor, 0.0).unwrap();
        assert_eq!(timing(2.0, floor), timing(1.0, 0.0));
        assert_ne!(timing(2.0, floor), timing(2.0, 0.0));
        assert_eq!(timing(0.0, floor), timing(0.0, 0.0));
    }

    #[test]
    fn scheduled_observation_floor_is_scoped_to_the_replay() {
        let floor = || PitchTimingObservation::for_game(true).position_noise_floor_m;
        let live = DEFAULT_PITCH_TIMING_OBSERVATION_NOISE_FLOOR_MM / 1000.0;
        assert_eq!(floor(), live);
        with_pitch_timing_observation_noise_floor(0.0, || assert_eq!(floor(), 0.0));
        with_pitch_timing_observation_noise_floor(0.0189, || {
            assert_eq!(floor(), 0.0189);
            with_pitch_timing_observation_noise_floor(0.0231, || assert_eq!(floor(), 0.0231));
            assert_eq!(floor(), 0.0189);
        });
        assert_eq!(floor(), live);
    }

    #[test]
    fn timing_observation_preserves_pitch_offsets_and_rng_position() {
        let expected = pitched_ball(40.0, 2300.0, 0.0, 1.0, 0.0, 17.0, 0.0);
        let mut actual = pitched_ball(35.0, 1800.0, 30.0, 1.0, 0.0, 17.0, 0.0);
        actual.flight_time = calculate_flight_time(actual.speed, actual.release_point.y);
        let matchup = MatchupContext {
            throw_side: RL::Right,
            batting_side: RL::Right,
        };
        let bias = calculate_location_bias(actual.actual_location);
        let mut legacy_rng = RealRng::from_seed(17);
        let mut observed_rng = RealRng::from_seed(17);
        let calculate = |rng: &mut dyn RandomProvider, observe| {
            calculate_pitch_offset_with_timing(
                rng,
                &actual,
                &expected,
                &matchup,
                &bias,
                TEST_BATTING_EYE,
                TEST_BASE_FOUR_SEAM_SPEED,
                PitchTimingObservation { enabled: observe, ..Default::default() },
            )
        };
        let legacy = calculate(&mut legacy_rng, false);
        let observed = calculate(&mut observed_rng, true);
        assert_ne!(legacy.timing_offset_sec, observed.timing_offset_sec);
        assert_eq!(
            legacy,
            PitchDisplacement {
                timing_offset_sec: legacy.timing_offset_sec,
                ..observed
            }
        );
        assert_eq!(legacy_rng.random(), observed_rng.random());

        actual.flight_time = TIMING_OBSERVATION_TIMES_SEC[1];
        assert!(observed_pitch_timing_offset(&actual, &expected, 0.0, [0.0; 2], 0.0, 0.0).is_none());
    }

    #[test]
    fn compressed_batting_eye_changes_only_pitch_timing() {
        let expected = pitched_ball(40.0, 2300.0, 0.0, 1.0, 0.0, 17.0, 0.0);
        let mut actual = pitched_ball(35.0, 1800.0, 30.0, 1.0, 0.0, 17.0, 0.0);
        actual.flight_time = calculate_flight_time(actual.speed, actual.release_point.y);
        let matchup = MatchupContext { throw_side: RL::Right, batting_side: RL::Right };
        let bias = calculate_location_bias(actual.actual_location);
        let eye = 2.1 - 0.25;
        let timing_eye = PitchTimingEyeCompression { scale: 0.5, rating_offset: -0.25 }.apply(eye);
        assert_near(timing_eye, 0.5 * 4.2_f64.asinh() - 0.25);

        for observe in [false, true] {
            let calculate = |eye, batting_eye_override| {
                let mut rng = RealRng::from_seed(17);
                let offset = calculate_pitch_offset_with_timing(
                    &mut rng,
                    &actual,
                    &expected,
                    &matchup,
                    &bias,
                    eye,
                    TEST_BASE_FOUR_SEAM_SPEED,
                    PitchTimingObservation {
                        batting_eye_override,
                        // Isolate compression: the live noise floor clamps both eye ratings.
                        position_noise_floor_m: 0.0,
                        pitch_familiarity: 0.15,
                        ..PitchTimingObservation::for_game(observe)
                    },
                );
                (offset, rng.random())
            };
            let (baseline, baseline_rng) = calculate(eye, None);
            let (compressed, compressed_rng) = calculate(eye, Some(timing_eye));
            let (lower_eye, _) = calculate(timing_eye, None);
            assert_ne!(compressed.timing_offset_sec, baseline.timing_offset_sec);
            assert_eq!(compressed.timing_offset_sec, lower_eye.timing_offset_sec);
            assert_eq!(
                compressed,
                PitchDisplacement { timing_offset_sec: compressed.timing_offset_sec, ..baseline }
            );
            assert_eq!(compressed_rng, baseline_rng);
        }
    }

    #[test]
    fn calculate_timing_offset_is_negative_for_slower_than_expected_pitch() {
        let mut rng = FixedRng::new(0.0);
        let ball = pitched_ball(37.5, 2300.0, 0.0, 1.0, 0.0, 1.75, 0.42);
        let expected_ball = pitched_ball(41.67, 2300.0, 0.0, 1.0, 0.0, 1.75, 0.42);

        assert!(
            calculate_timing_offset(
                &mut rng,
                &ball,
                &expected_ball,
                TEST_BATTING_EYE,
                TEST_BASE_FOUR_SEAM_SPEED,
                PitchTimingObservation::default(),
            ) < 0.0
        );
    }

    #[test]
    fn calculate_timing_offset_is_positive_for_faster_than_expected_pitch() {
        let mut rng = FixedRng::new(0.0);
        let ball = pitched_ball(44.44, 2300.0, 0.0, 1.0, 0.0, 1.75, 0.42);
        let expected_ball = pitched_ball(41.67, 2300.0, 0.0, 1.0, 0.0, 1.75, 0.42);

        assert!(
            calculate_timing_offset(
                &mut rng,
                &ball,
                &expected_ball,
                TEST_BATTING_EYE,
                TEST_BASE_FOUR_SEAM_SPEED,
                PitchTimingObservation::default(),
            ) > 0.0
        );
    }
}
