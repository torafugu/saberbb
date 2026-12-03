use crate::domain::random_provider::RandomProvider;
use crate::domain::shared::ball::{BattedBall, FieldedBall, OutboundResult, TrajectoryType};
use crate::domain::shared::flight_drag;
use crate::domain::shared::game_state::ActiveFielder;
use crate::domain::shared::player::Position;
use crate::domain::util::PolarPosition;

use serde::{Deserialize, Serialize};
use strum_macros::AsRefStr;

const DT: f64 = 0.05;
const AIR_PROBE_STEP_SEC: f64 = 0.01;
// Numerical tolerance only: do not treat the same event time, represented a few
// ULPs earlier, as a direct fly. This is far smaller than the 10 ms search step.
const AIR_EVENT_EPS_SEC: f64 = 1e-9;
const GROUNDER_PREPARATION_SEC: f64 = 0.30;

fn is_infield_ground_ball(ball: &BattedBall, fielder: &ActiveFielder, time_sec: f64) -> bool {
    let position = fielder.position;
    (position.is_corner_infielder() || position.is_middle_infielder())
        && ball.outbound_result == OutboundResult::InField
        && !ball.is_foul()
        && ball
            .first_bounce_time
            .is_some_and(|bounce| (0.0..=time_sec).contains(&bounce))
}

fn infield_ground_ball_misplay_probability(
    ball: &BattedBall,
    fielder: &ActiveFielder,
    time_sec: f64,
    waiting_time_sec: f64,
) -> Option<f64> {
    if !is_infield_ground_ball(ball, fielder, time_sec) {
        return None;
    }

    // A small execution risk remains at full skill. Keep the skill term continuous
    // through the 0.99–1.00 range used by generated fielders.
    let skill_risk = 0.004 + 3.0 * (1.0 - fielder.info.catching.clamp(0.0, 1.0));
    let difficulty = if time_sec < ball.total_time {
        let rushed = 1.0 - (waiting_time_sec / GROUNDER_PREPARATION_SEC).clamp(0.0, 1.0);
        // Launch speed is a proxy for pace while the reconstructed ball is moving.
        let hard_hit = ((ball.launch_speed - 15.0) / 30.0).clamp(0.0, 1.0);
        1.0 + 1.4 * rushed + 0.9 * hard_hit
    } else {
        // Once the ball stops there is no incoming pace or arrival deadline.
        1.0
    };
    Some((skill_risk * difficulty).clamp(0.0, 0.25))
}

fn third_base_liner_misplay_risk(
    ball: &BattedBall,
    fielder: &ActiveFielder,
    distance_m: f64,
    time_sec: f64,
    waiting_time_sec: f64,
) -> f64 {
    if fielder.position != Position::TB
        || time_sec >= 1.35
        || ball.outbound_result != OutboundResult::InField
        || ball.is_foul()
        || ball.trajectory() != TrajectoryType::Liner
    {
        return 0.0;
    }

    // Quadratic drag gives v(s) = v(0) * exp(-k*s) along a straight flight.
    // Use the reconstructed distance and the live drag model for this short-flight estimate.
    let drag = flight_drag::drag_per_m(flight_drag::current_model(), ball.spin_rate.max(0.0));
    let arrival_speed = ball.launch_speed * (-drag * distance_m).exp();
    let pace = ((arrival_speed - 25.0) / 17.0).clamp(0.0, 1.0);
    let short_flight = ((1.35 - time_sec) / 0.65).clamp(0.0, 1.0);
    let rushed = 1.0 - (waiting_time_sec / 0.30).clamp(0.0, 1.0);
    let skill_risk = 0.025 + 6.0 * (1.0 - fielder.info.catching.clamp(0.0, 1.0));
    skill_risk * pace * short_flight * (0.5 + 0.5 * rushed)
}

fn direct_flight_end_time(ball: &BattedBall) -> f64 {
    let total = ball.total_time.max(0.0);
    ball.first_bounce_time.into_iter().chain(ball.fence_impact_time)
        .filter(|time| time.is_finite() && (0.0..=total).contains(time))
        .fold(total, f64::min)
}

fn is_before_air_event(time: f64, end: f64) -> bool {
    end - time > AIR_EVENT_EPS_SEC
}

/// Full airborne scan, independent of candidate filters, early returns and errors.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct AirCatchProbeDiagnostics {
    pub step_sec: f64,
    pub air_samples: u32,
    pub height_ok_samples: u32,
    pub reachable_samples: u32,
    pub risk_ok_samples: u32,
    pub max_margin_sec: Option<f64>,
    pub max_margin_time_sec: Option<f64>,
    pub max_margin_height_m: Option<f64>,
    pub first_catch_time_sec: Option<f64>,
    pub first_catch_height_m: Option<f64>,
    pub first_catch_margin_sec: Option<f64>,
}

/// Branch of process_fielding that selected the effective interception.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, AsRefStr)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum FieldingSelectionPath {
    Interception,
    Covering,
    FinalPickup,
}

/// Policy is recorded so diagnostics can distinguish historical fallback clocks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, AsRefStr)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum PickupFallbackPolicy {
    #[default]
    LegacyBallEnd,
    ReachableArrival,
}

/// Fresh in-memory pickup provenance. Existing SQL fielding columns do not persist it.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct PickupTimingDiagnostics {
    pub fielder_id: i64,
    pub initial_position: PolarPosition,
    pub prep_time_sec: f64,
    pub running_speed_ms: f64,
    pub catching: f64,
    pub search_start_sec: f64,
    pub search_step_sec: f64,
    /// Arrival/search instant, before handling delay (not catch_time_sec).
    pub pickup_time_sec: f64,
    pub pickup_position: PolarPosition,
    pub handling_delay_sec: f64,
    /// The draw already consumed by gameplay, never a new diagnostic draw.
    pub handling_random: Option<f64>,
    pub safety_fallback: bool,
    #[serde(default)]
    pub fallback_policy: PickupFallbackPolicy,
}
/// In-memory inputs for a hypothetical throw to first after a right-field catch.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct RightFieldFirstBaseSnapshot {
    pub catch_position: PolarPosition,
    pub cover_start: PolarPosition,
    pub cover_prep_sec: f64,
    pub cover_speed_ms: f64,
}

/// Snapshot of the effective interception; capturing it consumes no random values.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct FieldingCatchDiagnostics {
    pub selection_path: FieldingSelectionPath,
    pub fielder_position: crate::domain::shared::player::Position,
    pub catch_type: CatchType,
    pub error_type: Option<FieldError>,
    pub catch_time_sec: f64,
    pub catch_z_m: f64,
    /// Position of the selected interception. Older diagnostics may omit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catch_position: Option<PolarPosition>,
    pub waiting_time_sec: f64,
    pub first_bounce_time: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pickup: Option<PickupTimingDiagnostics>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub right_field_first_base: Option<RightFieldFirstBaseSnapshot>,
}

impl FieldingCatchDiagnostics {
    pub fn pre_fence_pickup_position(&self, ball: &BattedBall) -> Option<PolarPosition> {
        let pickup = self.pickup?;
        let fence = ball.fence_impact_time?;
        (pickup.pickup_time_sec < fence).then_some(pickup.pickup_position)
    }
}

/// Types of fielding errors
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, AsRefStr)]
pub enum FieldError {
    Fumble, // Fumbling around at the hands (processing time delay)
    Passed, // Ball gets by / tunneled (slips behind, transitions to covering play)
    Throwing,
    Receiving,
    MissedBaseTouch,
    MissedTag,
}

/// Diagnostics of the actual search prefix, ending at the first interception or exhaustion.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct AirSearchDiagnostics {
    pub air_samples: u32,
    pub height_ok_samples: u32,
    pub reachable_samples: u32,
    pub risk_ok_samples: u32,
    pub max_air_margin_sec: Option<f64>,
    pub max_air_margin_time_sec: Option<f64>,
    pub max_air_margin_height_m: Option<f64>,
    pub last_evaluated_time_sec: Option<f64>,
    /// Original draw, retained only in memory for a paired diagnostic replay.
    #[serde(skip)]
    pub fielding_error_draw: Option<f64>,
    pub end_reason: CandidateEndReason,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, AsRefStr)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum CandidateEndReason {
    FilteredLane,
    FilteredDistance,
    DirectFly,
    BounceCatch,
    FieldingError,
    #[default]
    NoInterception,
}

/// One row for every active fielder, including fielders rejected before the search.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct FielderCandidateDiagnostics {
    pub fielder_id: i64,
    pub fielder_position: crate::domain::shared::player::Position,
    pub lane_eligible: bool,
    pub distance_eligible: bool,
    pub required_margin_sec: f64,
    pub search: Option<AirSearchDiagnostics>,
    /// None only for legacy values; new plays probe every active fielder.
    #[serde(default)]
    pub air_probe: Option<AirCatchProbeDiagnostics>,
    /// Full-interval 50 ms control probe; absent in older records.
    #[serde(default)]
    pub air_probe_coarse: Option<AirCatchProbeDiagnostics>,
    pub interception_catch_type: Option<CatchType>,
    pub interception_error_type: Option<FieldError>,
    pub interception_time_sec: Option<f64>,
    pub selected: bool,
    pub selected_path: Option<FieldingSelectionPath>,
}
impl FielderCandidateDiagnostics {
    pub fn end_reason(&self) -> CandidateEndReason {
        if !self.lane_eligible {
            CandidateEndReason::FilteredLane
        } else if !self.distance_eligible {
            CandidateEndReason::FilteredDistance
        } else {
            self.search
                .map_or(CandidateEndReason::NoInterception, |s| s.end_reason)
        }
    }
}

pub struct FieldPlayPlayResult<'a> {
    pub selection_path: FieldingSelectionPath,
    pub candidate_diagnostics: Vec<FielderCandidateDiagnostics>,
    pub primary_interception: FielderInterception<'a>, // Main play (or the one who let it pass)
    pub covering_interception: Option<FielderInterception<'a>>, // Covering fielder when the ball gets by
}
impl<'a> FieldPlayPlayResult<'a> {
    pub fn new(
        selection_path: FieldingSelectionPath,
        primary_interception: FielderInterception<'a>,
        covering_interception: Option<FielderInterception<'a>>,
        mut candidate_diagnostics: Vec<FielderCandidateDiagnostics>,
    ) -> Self {
        let selected = covering_interception.as_ref().unwrap_or(&primary_interception);
        for candidate in &mut candidate_diagnostics {
            candidate.selected = candidate.fielder_id == selected.fielder.id
                && candidate.fielder_position == selected.fielder.position;
            candidate.selected_path = candidate.selected.then_some(selection_path);
        }
        Self {
            selection_path,
            primary_interception,
            covering_interception,
            candidate_diagnostics,
        }
    }

    pub fn diagnostics(&self) -> FieldingCatchDiagnostics {
        self.result().diagnostics(self.selection_path)
    }

    pub fn result(&self) -> &FielderInterception<'a> {
        self.covering_interception.as_ref().unwrap_or(&self.primary_interception)
    }
}

#[derive(Debug, Clone)]
pub struct FielderInterception<'a> {
    pub fielder: &'a ActiveFielder,
    pub catch_type: CatchType,
    pub error_type: Option<FieldError>, // None: normal play / Some(FieldError): error occurred
    pub catch_time_sec: f64,            // Completion time of catch/pickup (s)
    pub catch_distance_m: f64,          // Polar r: catch/pickup distance (m)
    pub catch_spray_angle_deg: f64,     // Polar θ: catch/pickup azimuth angle (deg)
    pub catch_z_m: f64,                 // Ball height Z at the moment of catch
    pub waiting_time_sec: f64, // Time the fielder waited at the landing point (s) (>=0 means comfortable)
    pub ball: &'a BattedBall,
    pub pickup: Option<PickupTimingDiagnostics>,
    // Ball-control time and flight state for the same attempt without the handling mistake.
    ordinary_control: Option<(f64, bool)>,
}
impl<'a> FielderInterception<'a> {
    pub(crate) fn diagnostics(&self, selection_path: FieldingSelectionPath) -> FieldingCatchDiagnostics {
        FieldingCatchDiagnostics {
            selection_path,
            fielder_position: self.fielder.position,
            catch_type: self.catch_type,
            error_type: self.error_type,
            catch_time_sec: self.catch_time_sec,
            catch_z_m: self.catch_z_m,
            catch_position: Some(PolarPosition::new(
                self.catch_distance_m,
                self.catch_spray_angle_deg,
            )),
            waiting_time_sec: self.waiting_time_sec,
            first_bounce_time: self.ball.first_bounce_time,
            pickup: self.pickup,
            right_field_first_base: None,
        }
    }
    // Helper to check whether the play recorded an error
    pub fn is_error(&self) -> bool {
        self.error_type.is_some()
    }

    pub(crate) fn selection_time_sec(&self) -> f64 {
        if let Some((ordinary_time, false)) = self.ordinary_control
            && self.error_type == Some(FieldError::Fumble)
            && is_infield_ground_ball(
                self.ball,
                self.fielder,
                self.pickup.map_or(ordinary_time, |pickup| pickup.pickup_time_sec),
            )
        {
            // The initial touch stops the ground ball before the fielder secures it.
            return ordinary_time;
        }
        self.catch_time_sec
    }

    pub fn ball(&self) -> FieldedBall {
        let is_fly_catch = self.catch_type == CatchType::DirectFly && !self.is_error();

        FieldedBall {
            ball: self.ball.clone(),
            fielded_by: self.fielder.position,
            catch_position: PolarPosition::new(self.catch_distance_m, self.catch_spray_angle_deg),
            time_to_field: self.catch_time_sec,
            is_fly_catch: is_fly_catch,
        }
    }

    pub(crate) fn ordinary_ball(&self) -> Option<FieldedBall> {
        let (time_to_field, is_fly_catch) = self.ordinary_control?;
        Some(FieldedBall {
            time_to_field,
            is_fly_catch,
            ..self.ball()
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, AsRefStr)]
pub enum CatchType {
    DirectFly,   // No-bounce catch
    BounceCatch, // Catch on one bounce / in the middle of a grounder
    FinalPickup, // Pickup at the final resting point
    Fumble,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FielderRiskTolerance {
    Aggressive, // Go for the no-bounce catch even when it's right at the limit (high risk, high reward)
    Balanced,   // Normal fielding judgment
    Conservative, // Prioritize avoiding errors/misses; safely field it on one bounce (low risk)
}

thread_local! {
    static PRE_FENCE_PICKUP_TRIAL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static DIRECT_CATCH_MARGIN_SCALE: std::cell::Cell<f64> = const { std::cell::Cell::new(0.5) };
}

/// Scope the live margin override to one diagnostic trial on this thread.
pub fn with_direct_catch_margin_scale<T>(scale: f64, run: impl FnOnce() -> T) -> T {
    assert!(scale.is_finite() && (0.0..=1.0).contains(&scale));
    struct Restore(f64);
    impl Drop for Restore {
        fn drop(&mut self) {
            DIRECT_CATCH_MARGIN_SCALE.set(self.0);
        }
    }
    let _restore = Restore(DIRECT_CATCH_MARGIN_SCALE.replace(scale));
    run()
}

/// Enable pre-fence pickups only during this diagnostic trial on the current thread.
pub fn with_pre_fence_pickup_trial<T>(run: impl FnOnce() -> T) -> T {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            PRE_FENCE_PICKUP_TRIAL.set(self.0);
        }
    }
    let _restore = Restore(PRE_FENCE_PICKUP_TRIAL.replace(true));
    run()
}

impl FielderRiskTolerance {
    pub fn required_margin_sec(self) -> f64 {
        let margin = match self {
            Self::Aggressive => 0.0,
            Self::Balanced => 0.15,
            Self::Conservative => 0.35,
        };
        margin * DIRECT_CATCH_MARGIN_SCALE.get()
    }
}

/// Probe all active fielders at 10 ms without mutating state or drawing randomness.
/// The trajectory samples are shared by the fielders to avoid repeated reconstruction.
/// A successful probe is geometric feasibility, not a guaranteed catch or play result.
pub fn probe_airborne_catches(
    ball: &BattedBall,
    fielders: &[ActiveFielder],
) -> Vec<AirCatchProbeDiagnostics> {
    probe_airborne_catches_with_stride(ball, fielders, 1)
}

/// Control probe with identical conditions and interval, on every fifth 10 ms tick.
/// This intentionally does not reproduce the normal search's accumulated float times,
/// random errors, filters, or early return. Only the sampling stride differs.
pub fn probe_airborne_catches_coarse(
    ball: &BattedBall,
    fielders: &[ActiveFielder],
) -> Vec<AirCatchProbeDiagnostics> {
    probe_airborne_catches_with_stride(ball, fielders, 5)
}

fn probe_airborne_catches_with_stride(
    ball: &BattedBall,
    fielders: &[ActiveFielder],
    stride: u32,
) -> Vec<AirCatchProbeDiagnostics> {
    let step_sec = AIR_PROBE_STEP_SEC * f64::from(stride);
    if fielders.is_empty() || !ball.total_time.is_finite() || ball.total_time <= 0.0 {
        return probe_airborne_samples(&[], fielders, step_sec);
    }

    let mut samples = Vec::new();
    let mut sample_index = 0_u32;
    loop {
        // Use integer ticks rather than accumulating rounding error in t += step.
        let t = 0.10 + f64::from(sample_index) * AIR_PROBE_STEP_SEC;
        if t >= ball.total_time {
            break;
        }
        let (_, _, x, y, height, is_direct) = estimate_ball_state_at_time(t, ball);
        if !is_direct {
            break; // Neither ground nor fence rebounds qualify as direct flies.
        }
        samples.push((t, x, y, height));
        sample_index += stride;
    }

    probe_airborne_samples(&samples, fielders, step_sec)
}

/// Evaluate the live reach and risk equations on the integrated pre-bounce flight.
pub(crate) fn probe_integrated_airborne_catches(
    ball: &BattedBall,
    flight: &[super::batting_resolver::GrounderFlightSample],
    fielders: &[ActiveFielder],
) -> Vec<AirCatchProbeDiagnostics> {
    let end = direct_flight_end_time(ball);
    let samples: Vec<_> = flight
        .iter()
        .take_while(|sample| !sample.after_bounce && is_before_air_event(sample.time_sec, end))
        .filter(|sample| sample.time_sec + AIR_EVENT_EPS_SEC >= 0.10)
        .map(|sample| {
            (
                sample.time_sec,
                sample.position.x,
                sample.position.y,
                sample.height_m,
            )
        })
        .collect();
    probe_airborne_samples(&samples, fielders, AIR_PROBE_STEP_SEC)
}

fn probe_airborne_samples(
    samples: &[(f64, f64, f64, f64)],
    fielders: &[ActiveFielder],
    step_sec: f64,
) -> Vec<AirCatchProbeDiagnostics> {
    let mut results = vec![
        AirCatchProbeDiagnostics {
            step_sec,
            ..AirCatchProbeDiagnostics::default()
        };
        fielders.len()
    ];
    for (fielder, result) in fielders.iter().zip(&mut results) {
        let rad = fielder.polar_position.angle.to_radians();
        let f_x = fielder.polar_position.distance * rad.sin();
        let f_y = fielder.polar_position.distance * rad.cos();
        let speed = fielder.info.running_speed;
        let prep_time = fielder.info.prep_time;
        let required_margin = fielder.risk_tolerance.required_margin_sec();
        for &(t, x, y, height) in samples {
            result.air_samples += 1;
            if !height.is_finite()
                || !fielder.info.reach_height.is_finite()
                || height > fielder.info.reach_height
            {
                continue;
            }
            result.height_ok_samples += 1;
            if !speed.is_finite() || speed <= 0.0 || !prep_time.is_finite() {
                continue;
            }
            let movement = ((x - f_x).powi(2) + (y - f_y).powi(2)).sqrt();
            let margin = t - (prep_time + movement / speed);
            if !margin.is_finite() {
                continue;
            }
            if result.max_margin_sec.is_none_or(|best| margin > best) {
                result.max_margin_sec = Some(margin);
                result.max_margin_time_sec = Some(t);
                result.max_margin_height_m = Some(height);
            }
            if margin < 0.0 {
                continue;
            }
            result.reachable_samples += 1;
            if margin < required_margin {
                continue;
            }
            result.risk_ok_samples += 1;
            if result.first_catch_time_sec.is_none() {
                result.first_catch_time_sec = Some(t);
                result.first_catch_height_m = Some(height);
                result.first_catch_margin_sec = Some(margin);
            }
        }
    }
    results
}

pub fn evaluate_fielder_interception<'a>(
    rng: &mut dyn RandomProvider,
    ball: &'a BattedBall,
    fielder: &'a ActiveFielder,
) -> Option<FielderInterception<'a>> {
    evaluate_fielder_interception_with_diagnostics(rng, ball, fielder).0
}

pub fn evaluate_fielder_interception_with_diagnostics<'a>(
    rng: &mut dyn RandomProvider,
    ball: &'a BattedBall,
    fielder: &'a ActiveFielder,
) -> (Option<FielderInterception<'a>>, AirSearchDiagnostics) {
    evaluate_fielder_interception_with_margin(
        rng,
        ball,
        fielder,
        fielder.risk_tolerance.required_margin_sec(),
    )
}

pub(crate) fn evaluate_fielder_interception_with_margin<'a>(
    rng: &mut dyn RandomProvider,
    ball: &'a BattedBall,
    fielder: &'a ActiveFielder,
    required_margin_sec: f64,
) -> (Option<FielderInterception<'a>>, AirSearchDiagnostics) {
    let mut diagnostics = AirSearchDiagnostics::default();
    let interception = search_fielder_interception(
        rng, ball, fielder, required_margin_sec, false, &mut diagnostics,
    );
    (interception, diagnostics)
}

pub(crate) fn evaluate_airborne_interception<'a>(
    rng: &mut dyn RandomProvider,
    ball: &'a BattedBall,
    fielder: &'a ActiveFielder,
) -> Option<FielderInterception<'a>> {
    search_fielder_interception(
        rng,
        ball,
        fielder,
        fielder.risk_tolerance.required_margin_sec(),
        true,
        &mut AirSearchDiagnostics::default(),
    )
}

fn search_fielder_interception<'a>(
    rng: &mut dyn RandomProvider,
    ball: &'a BattedBall,
    fielder: &'a ActiveFielder,
    required_margin_sec: f64,
    airborne_only: bool,
    diagnostics: &mut AirSearchDiagnostics,
) -> Option<FielderInterception<'a>> {
    // Fielder's Cartesian coordinates (x, y)
    let f_rad = fielder.polar_position.angle.to_radians();
    let f_x0 = fielder.polar_position.distance * f_rad.sin();
    let f_y0 = fielder.polar_position.distance * f_rad.cos();

    if !ball.total_time.is_finite() || ball.total_time < 0.10 {
        return None;
    }
    let direct_until = direct_flight_end_time(ball);
    let mut sample_index = 0_u32;

    // Match the fine probe's integer 10 ms grid while airborne. After the first
    // ground/fence event, resume the original 0.10 + n * 0.05 ground grid.
    loop {
        let t = 0.10 + f64::from(sample_index) * AIR_PROBE_STEP_SEC;
        if t > ball.total_time {
            break;
        }
        let before_air_event = is_before_air_event(t, direct_until);
        if airborne_only && !before_air_event {
            break;
        }
        if !before_air_event && sample_index % 5 != 0 {
            sample_index += 5 - sample_index % 5;
            continue;
        }
        sample_index += if before_air_event { 1 } else { 5 };
        // Get the ball's polar coordinates (b_r, b_theta), height, and Cartesian coordinates
        let (b_r, b_theta, b_x, b_y, b_z, is_direct) = estimate_ball_state_at_time(t, ball);
        diagnostics.last_evaluated_time_sec = Some(t);
        if is_direct {
            diagnostics.air_samples += 1;
        }

        // Only points where the ball is at the fielder's catchable height become the movement target.
        if b_z <= fielder.info.reach_height {
            // Calculate the fielder's movement distance to the ball's straight-line trajectory and required time (only movement uses Cartesian distance temporarily)
            let move_dist = ((b_x - f_x0).powi(2) + (b_y - f_y0).powi(2)).sqrt();
            let fielder_needed_time =
                fielder.info.prep_time + (move_dist / fielder.info.running_speed);

            if is_direct {
                diagnostics.height_ok_samples += 1;
                let margin = t - fielder_needed_time;
                if diagnostics.max_air_margin_sec.is_none_or(|best| margin > best) {
                    diagnostics.max_air_margin_sec = Some(margin);
                    diagnostics.max_air_margin_time_sec = Some(t);
                    diagnostics.max_air_margin_height_m = Some(b_z);
                }
            }

            // Can the fielder reach the target point by the ball's arrival time t?
            if fielder_needed_time <= t {
                let waiting_time = t - fielder_needed_time;

                // 1. No-bounce catch avoidance judgment based on FielderRiskTolerance
                if is_direct {
                    diagnostics.reachable_samples += 1;
                    let is_acceptable_risk = waiting_time >= required_margin_sec;

                    // If the risk is deemed too high, skip the catch at this (no-bounce) point
                    // and continue the loop to find a safe point after the first bounce
                    if !is_acceptable_risk {
                        continue;
                    }
                    diagnostics.risk_ok_samples += 1;
                }

                let error_probability =
                    infield_ground_ball_misplay_probability(ball, fielder, t, waiting_time)
                        .unwrap_or_else(|| {
                            let difficulty = if waiting_time < 0.2 { 3.0 } else { 1.0 };
                            let base_error_rate = (1.0 - fielder.info.catching).clamp(0.01, 0.50);
                            let liner_risk = if is_direct {
                                third_base_liner_misplay_risk(ball, fielder, b_r, t, waiting_time)
                            } else {
                                0.0
                            };
                            (base_error_rate * difficulty * 0.10 + liner_risk).clamp(0.0, 0.25)
                        });
                let rng_value = rng.random();
                diagnostics.fielding_error_draw = Some(rng_value);

                if rng_value < error_probability {
                    diagnostics.end_reason = CandidateEndReason::FieldingError;
                    if waiting_time >= 0.25 {
                        // [Fumble]: stopped it in front of the body but fumbled at the hands (time delay)
                        let fumble_penalty_sec = 1.2 + (rng_value * 10.0) % 0.8;
                        return Some(FielderInterception {
                            fielder: fielder,
                            catch_type: CatchType::Fumble,
                            error_type: Some(FieldError::Fumble),
                            catch_time_sec: t + fumble_penalty_sec,
                            catch_distance_m: b_r,
                            catch_spray_angle_deg: b_theta,
                            catch_z_m: 0.0,
                            waiting_time_sec: 0.0,
                            ball: ball,
                            pickup: None,
                            ordinary_control: Some((t, is_direct)),
                        });
                    } else {
                        // [Passed]: caught up but touched/deflected it behind (error confirmed)
                        return Some(FielderInterception {
                            fielder: fielder,
                            catch_type: if is_direct {
                                CatchType::DirectFly
                            } else {
                                CatchType::BounceCatch
                            },
                            error_type: Some(FieldError::Passed),
                            catch_time_sec: t, // Time the ball got by
                            catch_distance_m: b_r,
                            catch_spray_angle_deg: b_theta,
                            catch_z_m: b_z,
                            waiting_time_sec: waiting_time,
                            ball: ball,
                            pickup: None,
                            ordinary_control: Some((t, is_direct)),
                        });
                    }
                }

                // Normal catch
                diagnostics.end_reason = if is_direct {
                    CandidateEndReason::DirectFly
                } else {
                    CandidateEndReason::BounceCatch
                };
                return Some(FielderInterception {
                    fielder: fielder,
                    catch_type: if is_direct {
                        CatchType::DirectFly
                    } else {
                        CatchType::BounceCatch
                    },
                    error_type: None,
                    catch_time_sec: t,
                    catch_distance_m: b_r,
                    catch_spray_angle_deg: b_theta,
                    catch_z_m: b_z,
                    waiting_time_sec: t - fielder_needed_time,
                    ball: ball,
                    pickup: None,
                    ordinary_control: None,
                });
            }
        }
    }

    None // No acceptable interception on either the air or ground grid
}

/// Reconstruct a coarse trajectory through the recorded ground/fence events.
/// Horizontal segments are straight lines in Cartesian space. The initial flight
/// remains a height envelope, not a replay of the batting physics integration.
pub fn estimate_ball_state_at_time(
    time_sec: f64,
    ball: &BattedBall,
) -> (f64, f64, f64, f64, f64, bool) {
    let total_time = ball.total_time.max(0.0);
    let t = time_sec.max(0.0).min(total_time);
    if total_time == 0.0 {
        let position = ball.final_position;
        return (position.distance, position.angle, position.x, position.y, 0.0, false);
    }

    // Ignore out-of-range timestamps. Time-only legacy records still establish
    // a flight boundary; their missing horizontal anchor uses the final ray.
    let valid_time = |time: f64| time.is_finite() && (0.0..=total_time).contains(&time);
    let bounce_time = ball.first_bounce_time.filter(|time| valid_time(*time));
    let fence_time = ball.fence_impact_time.filter(|time| valid_time(*time));
    let fallback_position = |time: f64| {
        PolarPosition::new(ball.final_position.distance * (time / total_time), ball.final_position.angle)
    };
    let bounce = bounce_time.map(|time| {
        (time, ball.first_bounce_position.unwrap_or_else(|| fallback_position(time)))
    });
    let fence = fence_time.map(|time| {
        (time, ball.fence_impact_position.unwrap_or_else(|| fallback_position(time)))
    });

    // Include both events, regardless of which happened first. For simultaneous
    // events the ground anchor wins; no division by a zero-duration segment occurs.
    let mut events = [fence, bounce];
    if events[0].is_none()
        || matches!((events[0], events[1]), (Some(a), Some(b)) if b.0 < a.0)
    {
        events.swap(0, 1);
    }
    let mut start_time = 0.0;
    let mut start_position = PolarPosition::new(0.0, ball.final_position.angle);
    let mut end_time = total_time;
    let mut end_position = ball.final_position;
    for (event_time, event_position) in events.into_iter().flatten() {
        if t < event_time {
            end_time = event_time;
            end_position = event_position;
            break;
        }
        start_time = event_time;
        start_position = event_position;
    }
    let duration = end_time - start_time;
    let progress = if duration > 0.0 {
        ((t - start_time) / duration).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let x = start_position.x + (end_position.x - start_position.x) * progress;
    let y = start_position.y + (end_position.y - start_position.y) * progress;
    let distance = x.hypot(y);
    let angle = if distance > 0.0 {
        x.atan2(y).to_degrees()
    } else {
        end_position.angle
    };

    // A ball is no longer a direct fly after either a ground bounce or a fence
    // collision, including when the other event is recorded at a later time.
    let direct_until = direct_flight_end_time(ball);
    let is_direct = is_before_air_event(t, direct_until);

    // Rolling time must not stretch the initial airborne arc. When the fence
    // precedes the ground, retain airborne height until that first ground contact,
    // while is_direct is already false. With no ground event, use the fence/end
    // as the available height boundary. Subsequent ground hops are not reconstructed.
    let flight_time = bounce_time.or(fence_time).unwrap_or(total_time);
    let height = if flight_time > 0.0 && t < flight_time {
        let flight_progress = t / flight_time;
        (4.0 * flight_progress * (1.0 - flight_progress) * ball.max_height).max(0.0)
    } else {
        0.0
    };

    (distance, angle, x, y, height, is_direct)
}

// Final processing when a hit gets through or the ball gets past the fielder
#[derive(Debug, Clone, Copy, Serialize)]
pub(crate) struct ReachablePickup {
    pub time_sec: f64,
    pub position: PolarPosition,
    pub fielder_arrival_sec: f64,
}

fn search_reachable_pickup(
    ball: &BattedBall,
    fielder: &ActiveFielder,
    start_sec: f64,
    in_window: impl Fn(f64) -> bool,
    earliest_control_sec: f64,
) -> Option<ReachablePickup> {
    let f_rad = fielder.polar_position.angle.to_radians();
    let f_x0 = fielder.polar_position.distance * f_rad.sin();
    let f_y0 = fielder.polar_position.distance * f_rad.cos();
    let mut t = start_sec;
    while in_window(t) {
        let (r, theta, x, y, _, _) = estimate_ball_state_at_time(t, ball);
        let distance = ((x - f_x0).powi(2) + (y - f_y0).powi(2)).sqrt();
        let arrival = fielder.info.prep_time + distance / fielder.info.running_speed;
        if arrival <= t && earliest_control_sec <= t {
            return Some(ReachablePickup {
                time_sec: t,
                position: PolarPosition::new(r, theta),
                fielder_arrival_sec: arrival,
            });
        }
        t += DT;
    }
    None
}

pub(crate) fn pre_fence_pickup(
    ball: &BattedBall,
    fielder: &ActiveFielder,
    earliest_control_sec: f64,
) -> Option<ReachablePickup> {
    let bounce = ball.first_bounce_time?;
    let fence = ball.fence_impact_time?;
    search_reachable_pickup(ball, fielder, bounce, |t| t < fence, earliest_control_sec)
}

pub(crate) fn pickup_handling(
    catching: f64,
    moving_cushion: bool,
    draw: f64,
) -> (f64, Option<FieldError>) {
    let difficulty = if moving_cushion { 2.5 } else { 1.0 };
    let error_probability = (1.0 - catching).clamp(0.01, 0.40) * difficulty * 0.08;
    pickup_handling_with_probability(moving_cushion, draw, error_probability)
}

fn pickup_handling_with_probability(
    moving_cushion: bool,
    draw: f64,
    error_probability: f64,
) -> (f64, Option<FieldError>) {
    let base_delay = if moving_cushion { 0.65 } else { 0.40 };
    if draw < error_probability {
        (base_delay + 1.5 + (draw * 10.0) % 1.0, Some(FieldError::Fumble))
    } else {
        (base_delay, None)
    }
}

pub fn evaluate_final_pickup<'a>(
    rng: &mut dyn RandomProvider,
    ball: &'a BattedBall,
    fielder: &'a ActiveFielder,
) -> FielderInterception<'a> {
    evaluate_final_pickup_after(rng, ball, fielder, 0.0)
}

pub(crate) fn evaluate_final_pickup_after<'a>(
    rng: &mut dyn RandomProvider,
    ball: &'a BattedBall,
    fielder: &'a ActiveFielder,
    passed_at_sec: f64,
) -> FielderInterception<'a> {
    let start_time = ball
        .fence_impact_time
        .or(ball.first_bounce_time)
        .unwrap_or(0.0)
        .max(passed_at_sec);
    let max_search_time = ball.total_time + 10.0;
    let early = if PRE_FENCE_PICKUP_TRIAL.get() && fielder.position.is_outfielder() {
        pre_fence_pickup(ball, fielder, passed_at_sec)
    } else {
        None
    };
    let reachable = early.or_else(|| {
        search_reachable_pickup(
            ball,
            fielder,
            start_time,
            |t| t <= max_search_time,
            passed_at_sec,
        )
    });
    if let Some(point) = reachable {
        let t = point.time_sec;
        let waiting_time = (t - point.fielder_arrival_sec).max(0.0);
        let rng_value = rng.random();
        let moving_cushion =
            early.is_none() && ball.fence_impact_time.is_some() && t < ball.total_time;
        let (final_delay, error_type) =
            infield_ground_ball_misplay_probability(ball, fielder, t, waiting_time).map_or_else(
                || pickup_handling(fielder.info.catching, moving_cushion, rng_value),
                |probability| pickup_handling_with_probability(moving_cushion, rng_value, probability),
            );
        let ordinary_control = error_type.map(|_| {
            let (ordinary_delay, _) = pickup_handling(fielder.info.catching, moving_cushion, 1.0);
            (t + ordinary_delay, false)
        });
        return FielderInterception {
            fielder: fielder,
            catch_type: CatchType::FinalPickup,
            error_type,
            catch_time_sec: t + final_delay,
            catch_distance_m: point.position.distance,
            catch_spray_angle_deg: point.position.angle,
            catch_z_m: 0.0,
            waiting_time_sec: waiting_time,
            ball: ball,
            ordinary_control,
            pickup: Some(PickupTimingDiagnostics {
                fielder_id: fielder.id,
                initial_position: fielder.polar_position,
                prep_time_sec: fielder.info.prep_time,
                running_speed_ms: fielder.info.running_speed,
                catching: fielder.info.catching,
                search_start_sec: if early.is_some() {
                    ball.first_bounce_time.unwrap()
                } else {
                    start_time
                },
                search_step_sec: DT,
                pickup_time_sec: t,
                pickup_position: point.position,
                handling_delay_sec: final_delay,
                handling_random: Some(rng_value),
                safety_fallback: false,
                fallback_policy: PickupFallbackPolicy::ReachableArrival,
            }),
        };
    }

    // Fallback (return the final resting position as a safety measure)
    let f_rad = fielder.polar_position.angle.to_radians();
    let f_x0 = fielder.polar_position.distance * f_rad.sin();
    let f_y0 = fielder.polar_position.distance * f_rad.cos();
    let (final_r, final_theta, final_x, final_y, _z, _dir) =
        estimate_ball_state_at_time(ball.total_time, ball);
    let movement = ((final_x - f_x0).powi(2) + (final_y - f_y0).powi(2)).sqrt();
    let required_arrival = fielder.info.prep_time + movement / fielder.info.running_speed;
    // Exhausting the bounded search does not make a distant fielder arrive early.
    // Preserve the existing fallback handling delay, but start it only after arrival.
    let pickup_time = ball.total_time.max(required_arrival).max(passed_at_sec);
    FielderInterception {
        fielder: fielder,
        catch_type: CatchType::FinalPickup,
        error_type: None,
        catch_time_sec: pickup_time + 1.0,
        catch_distance_m: final_r,
        catch_spray_angle_deg: final_theta,
        catch_z_m: 0.0,
        waiting_time_sec: (pickup_time - required_arrival).max(0.0),
        ball: ball,
        ordinary_control: None,
        pickup: Some(PickupTimingDiagnostics {
            fielder_id: fielder.id,
            initial_position: fielder.polar_position,
            prep_time_sec: fielder.info.prep_time,
            running_speed_ms: fielder.info.running_speed,
            catching: fielder.info.catching,
            search_start_sec: start_time,
            search_step_sec: DT,
            pickup_time_sec: pickup_time,
            pickup_position: PolarPosition::new(final_r, final_theta),
            handling_delay_sec: 1.0,
            handling_random: None,
            safety_fallback: true,
            fallback_policy: PickupFallbackPolicy::ReachableArrival,
        }),
    }
}

#[cfg(test)]
mod candidate_diagnostics_tests {
    use super::*;
    use crate::domain::random_provider::{FixedRng, RealRng};
    use crate::domain::shared::player::Position;
    use crate::domain::test_support::active_fielder;

    fn short_fly() -> BattedBall {
        BattedBall {
            final_position: PolarPosition::new(1.0, 0.0),
            total_time: 0.5,
            first_bounce_time: Some(0.3),
            first_bounce_position: Some(PolarPosition::new(0.6, 0.0)),
            max_height: 10.0,
            ..BattedBall::default()
        }
    }

    fn nearby_fielder() -> ActiveFielder {
        let mut fielder = active_fielder(Position::CF, 0.0, 0.0);
        fielder.info.running_speed = 1e9;
        fielder.info.prep_time = 0.15;
        fielder.info.reach_height = 100.0;
        fielder
    }

    #[test]
    fn rushed_and_hard_hit_grounders_raise_infield_misplay_probability() {
        let mut fielder = nearby_fielder();
        fielder.position = Position::TB;
        fielder.info.catching = 0.995;
        let mut ball = short_fly();
        ball.launch_speed = 15.0;
        let routine = infield_ground_ball_misplay_probability(&ball, &fielder, 0.4, 0.3).unwrap();
        let rushed = infield_ground_ball_misplay_probability(&ball, &fielder, 0.4, 0.0).unwrap();
        ball.launch_speed = 45.0;
        let hard = infield_ground_ball_misplay_probability(&ball, &fielder, 0.4, 0.3).unwrap();
        let stopped = infield_ground_ball_misplay_probability(&ball, &fielder, 0.5, 0.0).unwrap();
        assert!(rushed > routine);
        assert!(hard > routine);
        assert_eq!(stopped, routine);
    }

    #[test]
    fn infield_ground_ball_misplays_distinguish_high_skill_fielders() {
        let mut ball = short_fly();
        ball.launch_speed = 40.0;
        let mut fielder = nearby_fielder();
        fielder.position = Position::SS;
        for (catching, interception_error, pickup_error) in [
            (0.997, None, None),
            (0.993, Some(FieldError::Passed), Some(FieldError::Fumble)),
        ] {
            fielder.info.catching = catching;
            let (interception, _) = evaluate_fielder_interception_with_margin(
                &mut FixedRng::new(0.04),
                &ball,
                &fielder,
                1.0,
            );
            assert_eq!(interception.unwrap().error_type, interception_error);
            let pickup =
                evaluate_final_pickup_after(&mut FixedRng::new(0.02), &ball, &fielder, 0.5);
            assert_eq!(pickup.error_type, pickup_error);
        }
    }

    #[test]
    fn infield_ground_ball_calibration_applies_after_the_first_fair_bounce() {
        let mut ball = short_fly();
        let mut fielder = nearby_fielder();
        assert!(infield_ground_ball_misplay_probability(&ball, &fielder, 0.4, 0.0).is_none());
        fielder.position = Position::TB;
        assert!(infield_ground_ball_misplay_probability(&ball, &fielder, 0.2, 0.0).is_none());
        assert!(infield_ground_ball_misplay_probability(&ball, &fielder, 0.4, 0.0).is_some());
        ball.outbound_result = OutboundResult::Foul;
        assert!(infield_ground_ball_misplay_probability(&ball, &fielder, 0.4, 0.0).is_none());
    }

    #[test]
    fn fast_line_drives_pressure_a_close_third_baseman_before_the_bounce() {
        let mut ball = BattedBall {
            launch_speed: 48.0,
            launch_angle: 15.0,
            first_bounce_time: Some(0.75),
            first_bounce_position: Some(PolarPosition::new(30.0, 0.0)),
            total_time: 1.0,
            final_position: PolarPosition::new(38.0, 0.0),
            max_height: 2.0,
            ..BattedBall::default()
        };
        let mut fielder = nearby_fielder();
        fielder.position = Position::TB;
        fielder.info.catching = 0.995;

        let close = third_base_liner_misplay_risk(&ball, &fielder, 25.0, 0.65, 0.08);
        assert!(close > third_base_liner_misplay_risk(&ball, &fielder, 37.0, 0.65, 0.08));
        assert!(close > third_base_liner_misplay_risk(&ball, &fielder, 25.0, 0.65, 0.25));
        assert_eq!(
            third_base_liner_misplay_risk(&ball, &fielder, 45.0, 1.35, 0.08),
            0.0
        );

        let fast =
            evaluate_fielder_interception(&mut FixedRng::new(0.02), &ball, &fielder).unwrap();
        assert_eq!(fast.catch_type, CatchType::DirectFly);
        assert_eq!(fast.error_type, Some(FieldError::Passed));

        fielder.position = Position::SS;
        let shortstop =
            evaluate_fielder_interception(&mut FixedRng::new(0.02), &ball, &fielder).unwrap();
        assert_eq!(shortstop.error_type, None);

        fielder.position = Position::TB;
        ball.launch_speed = 23.0;
        let slow =
            evaluate_fielder_interception(&mut FixedRng::new(0.02), &ball, &fielder).unwrap();
        assert_eq!(slow.error_type, None);
    }

    #[test]
    fn ordinary_and_fallback_pickups_cannot_precede_the_misplay() {
        let ball = short_fly();
        let fielder = nearby_fielder();
        let mut rng = FixedRng::new(0.5);
        let normal = evaluate_final_pickup(&mut rng, &ball, &fielder);
        let passed_at = normal.pickup.unwrap().pickup_time_sec + 0.3;
        let cover = evaluate_final_pickup_after(&mut rng, &ball, &fielder, passed_at);
        let pickup = cover.pickup.unwrap();
        assert!(!pickup.safety_fallback);
        assert!(pickup.pickup_time_sec >= passed_at);
        assert!(cover.catch_time_sec > passed_at);

        let late_pass = ball.total_time + 11.0;
        let cover = evaluate_final_pickup_after(&mut rng, &ball, &fielder, late_pass);
        let pickup = cover.pickup.unwrap();
        assert!(pickup.safety_fallback);
        assert_eq!(pickup.pickup_time_sec, late_pass);
        assert!(cover.catch_time_sec > late_pass);
    }

    #[test]
    fn pre_fence_search_finds_only_reachable_points_strictly_before_wall() {
        let mut ball = short_fly();
        ball.fence_impact_time = Some(0.45);
        ball.fence_impact_position = Some(PolarPosition::new(0.9, 0.0));
        let mut fielder = nearby_fielder();

        let early = pre_fence_pickup(&ball, &fielder, 0.0).unwrap();
        assert_eq!(early.time_sec, 0.3);
        assert!(early.fielder_arrival_sec <= early.time_sec);
        assert_eq!(early.position, ball.first_bounce_position.unwrap());
        let live = evaluate_final_pickup(&mut FixedRng::new(0.5), &ball, &fielder);
        assert_eq!(live.pickup.unwrap().pickup_time_sec, 0.45);
        let trial = with_pre_fence_pickup_trial(|| {
            evaluate_final_pickup(&mut FixedRng::new(0.5), &ball, &fielder)
        });
        let pickup = trial.pickup.unwrap();
        assert_eq!(pickup.pickup_time_sec, early.time_sec);
        assert_eq!(pickup.pickup_position, early.position);
        assert_eq!(pickup.handling_delay_sec, 0.40);
        let cover = with_pre_fence_pickup_trial(|| {
            evaluate_final_pickup_after(&mut FixedRng::new(0.5), &ball, &fielder, 0.36)
        });
        let cover_time = cover.pickup.unwrap().pickup_time_sec;
        assert!((0.36..0.45).contains(&cover_time));
        assert_eq!(
            evaluate_final_pickup(&mut FixedRng::new(0.5), &ball, &fielder)
                .pickup
                .unwrap()
                .pickup_time_sec,
            0.45
        );

        fielder.info.prep_time = 0.45;
        assert!(pre_fence_pickup(&ball, &fielder, 0.0).is_none());
        let baseline = evaluate_final_pickup(&mut FixedRng::new(0.5), &ball, &fielder);
        let trial = with_pre_fence_pickup_trial(|| {
            evaluate_final_pickup(&mut FixedRng::new(0.5), &ball, &fielder)
        });
        assert_eq!(
            trial.pickup.unwrap().pickup_time_sec,
            baseline.pickup.unwrap().pickup_time_sec
        );
        ball.first_bounce_time = Some(0.5);
        assert!(pre_fence_pickup(&ball, &fielder, 0.0).is_none());
    }

    #[test]
    fn height_failure_has_no_max_margin_but_records_air_samples() {
        let ball = short_fly();
        let mut fielder = nearby_fielder();
        fielder.info.reach_height = 0.0;
        let (result, diagnostics) = evaluate_fielder_interception_with_diagnostics(
            &mut FixedRng::new(0.5), &ball, &fielder,
        );
        assert_eq!(result.unwrap().catch_type, CatchType::BounceCatch);
        assert!(diagnostics.air_samples > 0);
        assert_eq!(diagnostics.height_ok_samples, 0);
        assert_eq!(diagnostics.max_air_margin_sec, None);
        assert_eq!(diagnostics.max_air_margin_time_sec, None);
        assert_eq!(diagnostics.max_air_margin_height_m, None);
        assert_eq!(diagnostics.end_reason, CandidateEndReason::BounceCatch);
    }

    #[test]
    fn unreachable_air_points_keep_negative_max_margin() {
        let ball = short_fly();
        let mut fielder = nearby_fielder();
        fielder.info.prep_time = 100.0;
        let (result, diagnostics) = evaluate_fielder_interception_with_diagnostics(
            &mut FixedRng::new(0.5), &ball, &fielder,
        );
        assert!(result.is_none());
        assert!(diagnostics.height_ok_samples > 0);
        assert_eq!(diagnostics.air_samples, diagnostics.height_ok_samples);
        assert_eq!(diagnostics.reachable_samples, 0);
        assert_eq!(diagnostics.risk_ok_samples, 0);
        assert!(diagnostics.max_air_margin_sec.unwrap() < 0.0);
        let t = diagnostics.max_air_margin_time_sec.unwrap();
        let (_, _, x, y, z, direct) = estimate_ball_state_at_time(t, &ball);
        assert!(direct);
        let expected = t - (100.0 + x.hypot(y) / fielder.info.running_speed);
        assert!((diagnostics.max_air_margin_sec.unwrap() - expected).abs() < 1e-9);
        assert_eq!(diagnostics.max_air_margin_height_m, Some(z));
    }

    #[test]
    fn risk_rejection_is_distinct_from_arriving_too_late() {
        let ball = short_fly();
        let mut fielder = nearby_fielder();
        fielder.info.prep_time = 0.23;
        let (result, diagnostics) = evaluate_fielder_interception_with_diagnostics(
            &mut FixedRng::new(0.5), &ball, &fielder,
        );
        assert_eq!(result.unwrap().catch_type, CatchType::BounceCatch);
        assert!(diagnostics.reachable_samples > 0);
        assert_eq!(diagnostics.risk_ok_samples, 0);
        assert!(diagnostics.max_air_margin_sec.unwrap() > 0.0);
        assert!(diagnostics.max_air_margin_sec.unwrap() < FielderRiskTolerance::Balanced.required_margin_sec());
        assert_eq!(diagnostics.end_reason, CandidateEndReason::BounceCatch);

        fielder.risk_tolerance = FielderRiskTolerance::Aggressive;
        let (result, aggressive) = evaluate_fielder_interception_with_diagnostics(
            &mut FixedRng::new(0.5), &ball, &fielder,
        );
        assert_eq!(result.unwrap().catch_type, CatchType::DirectFly);
        assert_eq!(aggressive.risk_ok_samples, 1);
        assert!(aggressive.air_samples < diagnostics.air_samples);
        assert_eq!(aggressive.end_reason, CandidateEndReason::DirectFly);
    }

    #[test]
    fn accepted_air_point_can_end_in_a_fielding_error() {
        let ball = short_fly();
        let mut fielder = nearby_fielder();
        fielder.risk_tolerance = FielderRiskTolerance::Aggressive;
        let (result, diagnostics) = evaluate_fielder_interception_with_diagnostics(
            &mut FixedRng::new(0.0), &ball, &fielder,
        );
        assert_eq!(result.unwrap().error_type, Some(FieldError::Passed));
        assert_eq!(diagnostics.risk_ok_samples, 1);
        assert_eq!(diagnostics.end_reason, CandidateEndReason::FieldingError);
    }

    #[test]
    fn instrumentation_does_not_add_random_draws() {
        let ball = short_fly();
        for can_reach in [false, true] {
            let mut fielder = nearby_fielder();
            if !can_reach {
                fielder.info.prep_time = 100.0;
            }
            let mut actual_rng = RealRng::from_seed(42);
            let mut expected_rng = RealRng::from_seed(42);
            let (result, _) = evaluate_fielder_interception_with_diagnostics(
                &mut actual_rng, &ball, &fielder,
            );
            assert_eq!(result.is_some(), can_reach);
            // The existing interception search draws once when it returns an interception.
            if can_reach {
                expected_rng.random();
            }
            assert_eq!(actual_rng.random(), expected_rng.random());
        }
    }
}

#[cfg(test)]
mod trajectory_tests {
    use super::*;
    use crate::domain::random_provider::FixedRng;
    use crate::domain::shared::player::Position;
    use crate::domain::test_support::active_fielder;

    fn observed_fly() -> BattedBall {
        BattedBall {
            launch_speed: 27.8212296937015,
            launch_angle: 42.7842008991087,
            total_time: 6.9,
            first_bounce_time: Some(3.9),
            first_bounce_position: Some(PolarPosition::new(75.8059723102372, 5.60276591880655)),
            final_position: PolarPosition::new(110.241980734776, 4.73367573653012),
            // Representative height; the DB row does not retain max_height.
            max_height: 18.7,
            ..BattedBall::default()
        }
    }

    fn assert_near(actual: f64, expected: f64) {
        assert!((actual - expected).abs() < 1e-8, "{actual} != {expected}");
    }

    fn assert_position(time: f64, ball: &BattedBall, expected: PolarPosition) {
        let (r, angle, x, y, _, _) = estimate_ball_state_at_time(time, ball);
        assert_near(r, expected.distance);
        assert_near(angle, expected.angle);
        assert_near(x, expected.x);
        assert_near(y, expected.y);
    }

    #[test]
    fn observed_fly_reaches_its_recorded_landing_point_and_descends_before_landing() {
        let ball = observed_fly();
        let landing = ball.first_bounce_position.unwrap();
        assert_position(3.9, &ball, landing);
        assert_position(6.9, &ball, ball.final_position);
        let (_, _, _, _, before_height, before_direct) =
            estimate_ball_state_at_time(3.8, &ball);
        assert!(before_direct);
        assert!(before_height > 0.0 && before_height < 2.5);
        let (_, _, _, _, landing_height, landing_direct) =
            estimate_ball_state_at_time(3.9, &ball);
        assert_eq!(landing_height, 0.0);
        assert!(!landing_direct);
        let (_, _, _, _, after_height, after_direct) =
            estimate_ball_state_at_time(4.0, &ball);
        assert_eq!(after_height, 0.0);
        assert!(!after_direct);

        // Before contact the ball follows the landing ray, not a turn from angle 0.
        let (r, angle, _, _, _, _) = estimate_ball_state_at_time(1.95, &ball);
        assert_near(r, landing.distance / 2.0);
        assert_near(angle, landing.angle);
    }

    #[test]
    fn position_and_height_are_continuous_at_first_bounce() {
        let ball = observed_fly();
        let at = estimate_ball_state_at_time(3.9, &ball);
        for time in [3.9 - 1e-8, 3.9 + 1e-8] {
            let state = estimate_ball_state_at_time(time, &ball);
            assert!((state.2 - at.2).abs() < 1e-5);
            assert!((state.3 - at.3).abs() < 1e-5);
            assert!((state.4 - at.4).abs() < 1e-5);
        }
        // The rolling interval joins the landing point to the stop position.
        let halfway = estimate_ball_state_at_time(5.4, &ball);
        let landing = ball.first_bounce_position.unwrap();
        assert_near(halfway.2, (landing.x + ball.final_position.x) / 2.0);
        assert_near(halfway.3, (landing.y + ball.final_position.y) / 2.0);
    }

    #[test]
    fn center_fielder_can_catch_the_observed_shape_before_it_bounces() {
        let ball = observed_fly();
        let fielder = active_fielder(Position::CF, 90.0, 0.0);
        let (interception, diagnostics) = evaluate_fielder_interception_with_diagnostics(
            &mut FixedRng::new(0.5), &ball, &fielder,
        );
        let interception = interception.expect("descending fly should be reachable");
        assert_eq!(interception.catch_type, CatchType::DirectFly);
        assert_eq!(interception.error_type, None);
        assert!(interception.catch_time_sec < 3.9);
        assert!(interception.catch_z_m <= fielder.info.reach_height);
        assert!(diagnostics.max_air_margin_sec.unwrap() >= 0.15);
        assert!(diagnostics.max_air_margin_time_sec.unwrap() > 3.0);
        assert_eq!(diagnostics.risk_ok_samples, 1);
    }

    #[test]
    fn fence_then_ground_uses_both_anchors_and_never_returns_direct_after_fence() {
        let ball = BattedBall {
            total_time: 6.0,
            max_height: 10.0,
            fence_impact_time: Some(2.0),
            fence_impact_position: Some(PolarPosition::new(100.0, 10.0)),
            first_bounce_time: Some(3.0),
            first_bounce_position: Some(PolarPosition::new(80.0, 8.0)),
            final_position: PolarPosition::new(70.0, 6.0),
            ..BattedBall::default()
        };
        assert_position(2.0, &ball, ball.fence_impact_position.unwrap());
        assert_position(3.0, &ball, ball.first_bounce_position.unwrap());
        assert_position(6.0, &ball, ball.final_position);
        assert!(estimate_ball_state_at_time(1.99, &ball).5);
        let at_fence = estimate_ball_state_at_time(2.0, &ball);
        assert!(!at_fence.5);
        assert!(at_fence.4 > 0.0); // It may still be airborne after striking the wall.
        assert!(!estimate_ball_state_at_time(2.5, &ball).5);
        for time in [2.0 - 1e-8, 2.0 + 1e-8] {
            let nearby = estimate_ball_state_at_time(time, &ball);
            assert!((nearby.2 - at_fence.2).abs() < 1e-5);
            assert!((nearby.3 - at_fence.3).abs() < 1e-5);
            assert!((nearby.4 - at_fence.4).abs() < 1e-5);
        }
    }

    #[test]
    fn ground_then_fence_is_interpolated_in_chronological_order() {
        let ball = BattedBall {
            total_time: 6.0,
            max_height: 10.0,
            first_bounce_time: Some(2.0),
            first_bounce_position: Some(PolarPosition::new(60.0, 0.0)),
            fence_impact_time: Some(4.0),
            fence_impact_position: Some(PolarPosition::new(100.0, 0.0)),
            final_position: PolarPosition::new(90.0, 0.0),
            ..BattedBall::default()
        };
        for (time, distance) in [(1.0, 30.0), (2.0, 60.0), (3.0, 80.0), (4.0, 100.0), (5.0, 95.0)] {
            assert_position(time, &ball, PolarPosition::new(distance, 0.0));
        }
        assert!(estimate_ball_state_at_time(1.0, &ball).5);
        for time in [2.0, 3.0, 4.0, 5.0] {
            let state = estimate_ball_state_at_time(time, &ball);
            assert!(!state.5);
            assert_eq!(state.4, 0.0);
        }
    }

    #[test]
    fn zero_time_grounders_stopped_balls_and_out_of_range_queries_are_finite() {
        let grounder = BattedBall {
            total_time: 2.0,
            first_bounce_time: Some(0.0),
            first_bounce_position: Some(PolarPosition::new(0.0, 15.0)),
            final_position: PolarPosition::new(40.0, 15.0),
            ..BattedBall::default()
        };
        assert_position(1.0, &grounder, PolarPosition::new(20.0, 15.0));
        for time in [-1.0, 0.0, 1.0, 2.0, 10.0] {
            let state = estimate_ball_state_at_time(time, &grounder);
            assert!([state.0, state.1, state.2, state.3, state.4].iter().all(|n| n.is_finite()));
            assert_eq!(state.4, 0.0);
            assert!(!state.5);
        }
        assert_position(10.0, &grounder, grounder.final_position);
        let stopped = BattedBall {
            final_position: PolarPosition::new(10.0, -20.0),
            ..BattedBall::default()
        };
        assert_position(1.0, &stopped, stopped.final_position);
        assert!(!estimate_ball_state_at_time(1.0, &stopped).5);
    }

    #[test]
    fn sparse_and_simultaneous_event_metadata_has_safe_boundaries() {
        let mut ball = BattedBall {
            total_time: 4.0,
            max_height: 10.0,
            final_position: PolarPosition::new(80.0, 20.0),
            first_bounce_time: Some(2.0),
            ..BattedBall::default()
        };
        // Missing position: preserve the time boundary using a point on the final ray.
        assert_position(2.0, &ball, PolarPosition::new(40.0, 20.0));
        assert!(!estimate_ball_state_at_time(2.0, &ball).5);
        ball.fence_impact_time = Some(2.0);
        ball.fence_impact_position = Some(PolarPosition::new(40.0, 20.0));
        assert_position(2.0, &ball, ball.fence_impact_position.unwrap());
        ball.first_bounce_time = None;
        assert!(!estimate_ball_state_at_time(2.0, &ball).5);
        assert_eq!(estimate_ball_state_at_time(2.0, &ball).4, 0.0);
        ball.fence_impact_time = None;
        assert!(estimate_ball_state_at_time(3.0, &ball).5);
        assert_eq!(estimate_ball_state_at_time(4.0, &ball).4, 0.0);
    }

    #[test]
    fn cartesian_segments_do_not_rotate_through_zero_when_angles_wrap() {
        let ball = BattedBall {
            total_time: 4.0,
            first_bounce_time: Some(2.0),
            first_bounce_position: Some(PolarPosition::new(100.0, 179.0)),
            final_position: PolarPosition::new(100.0, -179.0),
            ..BattedBall::default()
        };
        let state = estimate_ball_state_at_time(3.0, &ball);
        assert!(state.0 > 99.9);
        assert!(state.1.abs() > 179.0);
        assert_near(state.2, 0.0);
        assert!(state.3 < 0.0);
    }
}

#[cfg(test)]
mod air_probe_tests {
    use super::*;
    use crate::domain::random_provider::FixedRng;
    use crate::domain::shared::player::Position;
    use crate::domain::test_support::{active_fielder, default_fielders};

    fn left_field_example() -> (BattedBall, ActiveFielder) {
        let ball = BattedBall {
            launch_speed: 30.0,
            launch_angle: 40.0,
            total_time: 6.0,
            // Match the integrator's 305 additions of 0.01 rather than rounded SQL output.
            first_bounce_time: Some(3.049999999999979),
            first_bounce_position: Some(PolarPosition::new(70.833, -13.867)),
            final_position: PolarPosition::new(100.0, -13.775),
            // Representative height: the historical row does not store this value.
            max_height: 20.0,
            ..BattedBall::default()
        };
        let mut fielder = active_fielder(Position::LF, 80.0, -26.0);
        fielder.id = 6755;
        fielder.info.running_speed = 8.4353393605285;
        fielder.info.prep_time = 0.637923851954722;
        fielder.info.reach_height = 2.49425091521223;
        (ball, fielder)
    }

    #[test]
    fn normal_fine_search_finds_the_first_point_missed_by_the_coarse_probe() {
        with_direct_catch_margin_scale(1.0, check_normal_fine_search);
    }

    fn check_normal_fine_search() {
        let (ball, fielder) = left_field_example();
        let (interception, normal) = evaluate_fielder_interception_with_diagnostics(
            &mut FixedRng::new(0.5), &ball, &fielder,
        );
        assert_eq!(normal.risk_ok_samples, 1);
        let interception = interception.unwrap();
        assert_eq!(interception.catch_type, CatchType::DirectFly);
        assert!((interception.catch_time_sec - 3.02).abs() < 1e-9);
        let coarse = probe_airborne_catches_coarse(&ball, &[fielder.clone()])[0];
        assert_eq!(coarse.step_sec, 0.05);
        assert_eq!(coarse.air_samples, 59);
        assert_eq!(coarse.risk_ok_samples, 0);
        let probe = probe_airborne_catches(&ball, &[fielder])[0];
        assert_eq!(probe.step_sec, 0.01);
        assert_eq!(probe.air_samples, 295);
        assert_eq!(probe.risk_ok_samples, 3); // Scan continues after the first success.
        assert!((probe.first_catch_time_sec.unwrap() - 3.02).abs() < 1e-9);
        assert!((probe.max_margin_time_sec.unwrap() - 3.04).abs() < 1e-9);
        assert!(probe.first_catch_margin_sec.unwrap() > 0.17);
        assert!(probe.first_catch_height_m.unwrap() < 2.4943);
    }

    #[test]
    fn event_boundary_tolerance_is_shared_by_normal_and_both_probes() {
        let mut ball = BattedBall {
            total_time: 2.2,
            first_bounce_time: Some(2.05),
            first_bounce_position: Some(PolarPosition::new(0.0, 0.0)),
            final_position: PolarPosition::new(0.0, 0.0),
            max_height: 1.0,
            ..BattedBall::default()
        };
        let mut fielder = active_fielder(Position::CF, 0.0, 0.0);
        fielder.info.prep_time = 2.05 - FielderRiskTolerance::Balanced.required_margin_sec();
        fielder.info.reach_height = 3.0;
        for end in [2.05 - 1e-13, 2.05, 2.05 + 1e-13] {
            ball.first_bounce_time = Some(end);
            for t in [2.05 - 1e-13, 2.05, 2.05 + 1e-13] {
                assert!(!estimate_ball_state_at_time(t, &ball).5);
            }
            assert!(estimate_ball_state_at_time(end - 1e-6, &ball).5);
            let fine = probe_airborne_catches(&ball, &[fielder.clone()])[0];
            let coarse = probe_airborne_catches_coarse(&ball, &[fielder.clone()])[0];
            assert_eq!(fine.risk_ok_samples, 0);
            assert_eq!(coarse.risk_ok_samples, 0);
            let (catch, normal) = evaluate_fielder_interception_with_diagnostics(
                &mut FixedRng::new(0.5), &ball, &fielder,
            );
            assert_eq!(normal.risk_ok_samples, 0);
            assert_eq!(catch.unwrap().catch_type, CatchType::BounceCatch);
        }
        // An earlier fence, rather than the later bounce, ends direct-flight eligibility.
        ball.first_bounce_time = Some(2.15);
        ball.fence_impact_time = Some(2.05 + 1e-13);
        assert!(!estimate_ball_state_at_time(2.05, &ball).5);
        assert!(estimate_ball_state_at_time(2.05 - 1e-6, &ball).5);
        assert_eq!(probe_airborne_catches(&ball, &[fielder.clone()])[0].risk_ok_samples, 0);
        assert_eq!(probe_airborne_catches_coarse(&ball, &[fielder])[0].risk_ok_samples, 0);
    }

    #[test]
    fn missed_air_window_resumes_on_the_coarse_ground_grid() {
        let ball = BattedBall {
            total_time: 3.0,
            first_bounce_time: Some(2.03),
            first_bounce_position: Some(PolarPosition::new(0.0, 0.0)),
            final_position: PolarPosition::new(0.0, 0.0),
            max_height: 1.0,
            ..BattedBall::default()
        };
        let mut fielder = active_fielder(Position::CF, 0.0, 0.0);
        fielder.info.prep_time = 2.035;
        fielder.info.reach_height = 3.0;
        let (catch, normal) = evaluate_fielder_interception_with_diagnostics(
            &mut FixedRng::new(0.5), &ball, &fielder,
        );
        let catch = catch.unwrap();
        assert_eq!(catch.catch_type, CatchType::BounceCatch);
        assert!((catch.catch_time_sec - 2.05).abs() < 1e-9);
        assert_eq!(normal.risk_ok_samples, 0);
    }

    #[test]
    fn coarse_control_uses_the_same_height_and_margin_at_common_ticks() {
        let ball = BattedBall {
            total_time: 0.41,
            first_bounce_time: Some(0.40),
            first_bounce_position: Some(PolarPosition::new(1.0, 0.0)),
            final_position: PolarPosition::new(2.0, 0.0),
            max_height: 0.1,
            ..BattedBall::default()
        };
        let mut fielder = active_fielder(Position::CF, 1.0, 0.0);
        fielder.info.prep_time = 0.0;
        fielder.info.running_speed = 100.0;
        fielder.info.reach_height = 3.0;
        fielder.risk_tolerance = FielderRiskTolerance::Aggressive;
        let fine = probe_airborne_catches(&ball, &[fielder.clone()])[0];
        let coarse = probe_airborne_catches_coarse(&ball, &[fielder])[0];
        assert!(coarse.risk_ok_samples > 0);
        assert!(fine.risk_ok_samples >= coarse.risk_ok_samples);
        assert_eq!(fine.first_catch_time_sec, coarse.first_catch_time_sec);
        assert_eq!(fine.first_catch_height_m, coarse.first_catch_height_m);
        assert_eq!(fine.first_catch_margin_sec, coarse.first_catch_margin_sec);
        assert!(coarse.max_margin_time_sec.unwrap() < 0.40);
        assert!(fine.max_margin_time_sec.unwrap() < 0.40);
    }

    #[test]
    fn fine_probe_applies_height_conditions_not_just_arrival_time() {
        let (mut ball, fielder) = left_field_example();
        ball.max_height = 500.0;
        let probe = probe_airborne_catches(&ball, &[fielder])[0];
        assert!(probe.air_samples > 0);
        assert_eq!(probe.height_ok_samples, 0);
        assert_eq!(probe.risk_ok_samples, 0);
        assert_eq!(probe.max_margin_sec, None);
        assert_eq!(probe.first_catch_time_sec, None);
    }

    #[test]
    fn fine_probe_keeps_negative_margins_and_rejects_invalid_movement_speed() {
        let (ball, mut fielder) = left_field_example();
        fielder.info.prep_time = 100.0;
        let probe = probe_airborne_catches(&ball, &[fielder.clone()])[0];
        assert!(probe.height_ok_samples > 0);
        assert!(probe.max_margin_sec.unwrap() < 0.0);
        assert_eq!(probe.reachable_samples, 0);
        assert_eq!(probe.first_catch_time_sec, None);

        fielder.info.running_speed = 0.0;
        let invalid = probe_airborne_catches(&ball, &[fielder])[0];
        assert!(invalid.height_ok_samples > 0);
        assert_eq!(invalid.max_margin_sec, None);
        assert_eq!(invalid.risk_ok_samples, 0);
    }

    #[test]
    fn fine_probe_checks_risk_tolerance_and_stops_at_fence_impact() {
        let ball = BattedBall {
            total_time: 0.5,
            first_bounce_time: Some(0.3),
            first_bounce_position: Some(PolarPosition::new(0.6, 0.0)),
            final_position: PolarPosition::new(1.0, 0.0),
            max_height: 10.0,
            ..BattedBall::default()
        };
        let mut fielder = active_fielder(Position::CF, 0.0, 0.0);
        fielder.info.running_speed = 1e9;
        fielder.info.prep_time = 0.15;
        fielder.info.reach_height = 100.0;
        let balanced = with_direct_catch_margin_scale(1.0, || {
            probe_airborne_catches(&ball, &[fielder.clone()])[0]
        });
        assert!(balanced.reachable_samples > 0);
        assert_eq!(balanced.risk_ok_samples, 0);
        fielder.risk_tolerance = FielderRiskTolerance::Aggressive;
        let aggressive = probe_airborne_catches(&ball, &[fielder.clone()])[0];
        assert!(aggressive.risk_ok_samples > 0);

        let mut wall_ball = ball;
        wall_ball.fence_impact_time = Some(0.2);
        wall_ball.fence_impact_position = Some(PolarPosition::new(0.4, 0.0));
        let wall = probe_airborne_catches(&wall_ball, &[fielder])[0];
        assert!(wall.air_samples < aggressive.air_samples);
        assert!(wall.max_margin_time_sec.unwrap() < 0.2);
        assert!(wall.first_catch_time_sec.unwrap() < 0.2);
    }

    #[test]
    fn ground_balls_have_a_recorded_zero_probe_for_every_fielder() {
        let grounder = BattedBall {
            total_time: 3.0,
            first_bounce_time: Some(0.0),
            first_bounce_position: Some(PolarPosition::new(0.0, 0.0)),
            final_position: PolarPosition::new(50.0, 0.0),
            ..BattedBall::default()
        };
        let fielders = default_fielders();
        let before = fielders.clone();
        let probes = probe_airborne_catches(&grounder, &fielders);
        assert_eq!(fielders, before);
        assert_eq!(probes.len(), 9);
        assert!(probes.iter().all(|p| p.step_sec == 0.01 && p.air_samples == 0
            && p.risk_ok_samples == 0 && p.max_margin_sec.is_none()
            && p.first_catch_time_sec.is_none()));
        assert!(probe_airborne_catches(&grounder, &[]).is_empty());
    }
}

#[cfg(test)]
mod reachable_pickup_fallback_tests {
    use super::*;
    use crate::domain::{
        random_provider::{RandomProvider, RealRng},
        resolver::fielding_resolver::process_fielding,
        shared::player::Position,
        test_support::active_fielder,
    };
    fn grounder() -> BattedBall {
        BattedBall {
            total_time: 3.6,
            final_position: PolarPosition::new(110.0, 0.0),
            first_bounce_time: Some(1.0),
            first_bounce_position: Some(PolarPosition::new(60.0, 0.0)),
            max_height: 0.1,
            ..BattedBall::default()
        }
    }
    #[test]
    fn exhausted_search_waits_for_arrival_then_preserves_one_second_delay_without_rng() {
        let ball = grounder();
        let fielder = active_fielder(Position::C, 0.0, 0.0);
        let mut rng = RealRng::from_seed(7);
        let mut expected = RealRng::from_seed(7);
        let caught = evaluate_final_pickup(&mut rng, &ball, &fielder);
        let p = caught.pickup.unwrap();
        let needed = fielder.info.prep_time + 110.0 / fielder.info.running_speed;
        assert!(p.safety_fallback);
        assert_eq!(p.fallback_policy, PickupFallbackPolicy::ReachableArrival);
        assert_eq!(p.pickup_time_sec, needed);
        assert_eq!(caught.catch_time_sec, needed + 1.0);
        assert!(caught.catch_time_sec > ball.total_time + 10.0);
        assert_eq!(p.handling_delay_sec, 1.0);
        assert_eq!(p.pickup_position, ball.final_position);
        assert_eq!(rng.random(), expected.random());
    }
    #[test]
    fn unreachable_catcher_does_not_beat_reachable_covering_outfielder() {
        let ball = grounder();
        let mut catcher = active_fielder(Position::C, 0.0, 0.0);
        catcher.id = 1;
        let mut center = active_fielder(Position::CF, 150.0, 0.0);
        center.id = 2;
        let fielders = [catcher, center];
        let mut rng = RealRng::from_seed(7);
        let mut expected = RealRng::from_seed(7);
        let result = process_fielding(&mut rng, &fielders, &ball).unwrap();
        assert_eq!(result.selection_path, FieldingSelectionPath::FinalPickup);
        assert_eq!(result.result().fielder.id, 2);
        let p = result.diagnostics().pickup.unwrap();
        assert!(!p.safety_fallback);
        assert_eq!(p.handling_delay_sec, 0.4);
        assert!(result.result().catch_time_sec > ball.total_time + 1.0); // Legacy catcher used to win at 4.6s.
        assert!(
            result.result().catch_time_sec
                < fielders[0].info.prep_time + 110.0 / fielders[0].info.running_speed + 1.0
        );
        expected.random();
        assert_eq!(rng.random(), expected.random());
    }
}
