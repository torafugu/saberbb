use super::batting_timing_or::{SeasonBattingReference, TimingCorrection};
use super::game::{BattingResult, Count, Inning, PitchResult, TB};
use super::player::{
    BatterInfo, CatcherInfo, FielderInfo, PitcherInfo, Position, RL, RunningSkills,
};
use super::team::Lineup;
use crate::domain::random_provider::RandomProvider;
use crate::domain::resolver::batting_resolver::{
    BattingFactor, CountStatus, SwingContactResult, SwingContactType, adapt_to_pitch_at_count,
    calculate_batted_ball_with_metrics, calculate_batting_factor, calculate_swing_execution_error,
    calculate_swing_decision, evaluate_swing_contact_at_pitch, pre_trial_exit_speed_ms,
    individual_swing_timing_rating, select_swing_execution, with_swing_timing_execution_compression,
};
use crate::domain::resolver::fielding_physics::{
    CatchType, FieldPlayPlayResult, FielderRiskTolerance, FieldingCatchDiagnostics,
    FieldingSelectionPath, RightFieldFirstBaseSnapshot,
};
use crate::domain::resolver::fielding_resolver::{
    DefensePlayResult, PlayContext, PlayType, ThrowLeg, ThrowPlan, evaluate_defense_play_from,
    find_fielder_by_position, plan_double_play, plan_infield_grounder, plan_retouch_after_catch,
    plan_outfield_hit, process_fielding,
};
use crate::domain::resolver::fielding_timing::DefenseTimeCalculator;
use crate::domain::resolver::pitching_resolver::{
    MatchupContext, PitchDisplacement, PitchLocationSettings, PitchTimingEyeCompression,
    PitchTimingObservation, StrikeZoneDimensions,
    calculate_ball_movement, calculate_hanging_pitch_effect,
    calculate_location_bias, calculate_pitch_offset_with_timing, create_expected_pitch,
    create_pitch_for_call_with_execution, low_pitch_block_probability,
};
use crate::domain::resolver::running_resolver::{
    DoublePlayRunnerAdvanceResult, OutfieldRunningPlan, RunnerAdvanceResult, RunnersOnBase,
    RunnersUnsaved, RunningEvent, loose_pitch_advances_runner,
};
use crate::domain::shared::batter_pitch_history::{BatterPitchHistory, PitchAdaptationMode};
use crate::domain::shared::ball::{BallLocation, BattedBall, FieldedBall, OutboundResult, PitchedBall, TrajectoryType};
use crate::domain::shared::game::{GameResult, GameSchedule};
use crate::domain::shared::game_stats::{PlayerGameBattingMetrics, PlayerGameFieldingCandidate};
use crate::domain::shared::pitcher_fatigue::PitchExecutionFatigue;
use crate::domain::shared::stadium::{Base, FieldingPositions, Stadium};
use crate::domain::strategy::baserunning_strategy::{ExtraBaseTendency, HIT_AND_RUN_STEAL, plan_steal};
use crate::domain::strategy::batting_strategy::{BattedBallIntent, BattingStrategy, BattingStrategySettings, SwingExecution, decide_batting_intent};
use crate::domain::strategy::pitching_strategy::pitchout::PitchoutPolicy;
use crate::domain::strategy::pitching_strategy::{
    PitchCall, PitchEvaluationContext, catcher_preferences, negotiate_pitch_call,
    pitcher_preferences, scale_pitch_around_zero_two_edge, select_pitching_strategy,
};
use crate::domain::util::{PolarPosition, calculate_polar_distance, sigmoid};
use crate::error::AppError;
use crate::t;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::sync::Arc;
use strum_macros::{AsRefStr, EnumString};
use tracing::info;

mod balk;
mod bunt;
mod pickoff;
mod position_player_fatigue;
pub use position_player_fatigue::{PositionFatiguePitch, with_position_fatigue_audit};
mod steal;
mod contact_first_ev_audit;
pub use contact_first_ev_audit::{
    ContactFirstEvPlay, ContactFirstEvSwing, ContactFirstLaunch, with_contact_first_ev_audit,
    with_contact_first_launch_audit,
};
mod count_intent_audit;
pub use count_intent_audit::{CountIntentSwing, with_count_intent_audit};
mod fielding_scoring;
use fielding_scoring::{DefenseMisplay, PlayOutcome};
mod airborne_lift_audit;
pub use airborne_lift_audit::{
    LiftOutcome, LiftPlay, with_airborne_lift_audit, with_airborne_lift_line_drive_trace,
};
mod lift_line_drive_trace;
pub use lift_line_drive_trace::{LineDriveArm, LineDriveTrace};
mod outfield_depth_audit;
mod candidate_audit;
pub use candidate_audit::{CandidatePlay, with_candidate_audit};
mod infield_position_audit;
pub use infield_position_audit::{
    GrounderOutcome, INFIELD_SHIFT_ANGLE_DEG, INFIELD_SHIFT_ARMS, InfieldPositionPlay,
    with_infield_position_audit,
};
pub use outfield_depth_audit::{
    ALIGNMENT_BASE_DEPTH_M, ALIGNMENT_DEEP_DEPTH_M, ALIGNMENT_PULL_SHADE_DEG,
    CENTER_FIELD_DEPTH_DELTAS_M, CenterFieldDepthPlay, OUTFIELD_ALIGNMENT_ARMS,
    OUTFIELD_DEPTH_OFFSETS_M, OutfieldAlignmentPlay, OutfieldBatterAlignment, OutfieldDepthPlay,
    with_center_field_depth_audit, with_outfield_alignment_audit, with_outfield_depth_audit,
};
pub use outfield_depth_audit::{CenterFieldDepthPolicyPlay, with_center_field_depth_policy};
mod fence_play_audit;
pub use fence_play_audit::{
    FencePlayAudit, FencePlayFlight, NEAR_FENCE_BOUNCE_GAP_M, UPPER_ANGLE_MAX_DEG,
    UPPER_ANGLE_MIN_DEG, with_fence_play_audit,
};
mod intent_aim_audit;
pub use intent_aim_audit::{
    BatControlAxesTrial, with_bat_control_axes_audit,
    BattingEyeTimingReplay, IntentAimOffsets, IntentAimPlay, IntentAimSwing, LineDriveAttackTimingTrial,
    PitchBatTimingTrial, PitchTimingTrial, SwingTimingCompressionTrial, TwoStrikePitch,
    with_attack_angle_audit, with_bat_control_audit,
    with_contact_approach_audit, with_contact_first_speed_audit, with_contact_length_audit,
    with_downward_timing_height_audit, with_intent_aim_audit, with_line_drive_attack_timing_audit,
    with_pitch_bat_timing_audit, with_pitch_timing_audit, with_predicted_contact_correction_audit,
    with_swing_timing_compression_audit, with_two_strike_bat_control_correction_audit,
};
mod batter_ability_audit;
pub use batter_ability_audit::{
    ABILITY_NAMES, BatterAbilityPitch, BatterAbilityReplay, JointAbilityOutcome, JointAbilityReference,
    batting_ability_values, outstanding_ability_subsets, with_batter_ability_audit,
    with_joint_ability_audit,
};
mod paired_contact;
use paired_contact::PairedSwing;
pub use paired_contact::{FenceAudit, PairedContactPlay, with_paired_contact_fielding};
mod popup_zone_audit;
pub use popup_zone_audit::{
    FixedHorizontalScan, LIVE_POPUP_HLA_RETENTION_PCT, LIVE_POPUP_Z_SHIFTS_MM, POPUP_FIXED_X_STEP_M,
    POPUP_HLA_RETENTION_PCT, POPUP_SCAN_INFIELD_M, POPUP_SCAN_VLA_DEG, POPUP_SCAN_X_MM,
    POPUP_SCAN_Z_MM, POPUP_VLA_TRIALS, POPUP_ZERO_SPEED_TOLERANCE_MS, PopupHlaTrial, PopupVlaTrial,
    PopupZoneLaunch, PopupZonePlay, PopupZoneSwing, with_fixed_horizontal_popup_audit,
    with_live_popup_hla_sweep_audit, with_live_popup_vla_deflection_audit,
    with_live_popup_z_sweep_audit, with_popup_hla_sweep_audit, with_popup_zone_audit,
};
mod swing_speed_audit;
pub use swing_speed_audit::{
    DoubleFenceObservation, SwingLengthOffsetTerms, SwingReplay, SwingReplay as SwingSpeedPlay,
    SwingReplayLaunchGeometry,
    with_swing_speed_audit,
};

pub const MAX_OUT: u8 = 3;
pub const MAX_BALL: u8 = 4;
pub const MAX_STRIKE: u8 = 3;

const RIGHT_FIELD_FIRST_MIN_MARGIN_SEC: f64 = 0.25;

/// World-vertical contact displacement for the selected LineDrive intent.
pub const DEFAULT_LINE_DRIVE_LIFT_OFFSET_MM: u16 = 20;

thread_local! {
    static RIGHT_FIELD_FIRST_OUTS: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// Enable the experimental rule in a synchronous simulation and count the applied outs.
pub fn with_right_field_first_trial<T>(run: impl FnOnce() -> T) -> (T, u64) {
    struct Restore(Option<u64>);
    impl Drop for Restore {
        fn drop(&mut self) {
            RIGHT_FIELD_FIRST_OUTS.set(self.0);
        }
    }
    let _restore = Restore(RIGHT_FIELD_FIRST_OUTS.replace(Some(0)));
    let result = run();
    (result, RIGHT_FIELD_FIRST_OUTS.get().unwrap())
}

pub const DEFAULT_GROUND_RULE_DOUBLE_CATCH_ENABLED: bool = true;

thread_local! {
    static GROUND_RULE_DOUBLE_CATCH_ENABLED: std::cell::Cell<bool> =
        const { std::cell::Cell::new(DEFAULT_GROUND_RULE_DOUBLE_CATCH_ENABLED) };
}

/// Override the catch rule during a synchronous diagnostic run on this thread.
pub fn with_ground_rule_double_catch_trial<T>(enabled: bool, run: impl FnOnce() -> T) -> T {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            GROUND_RULE_DOUBLE_CATCH_ENABLED.set(self.0);
        }
    }
    let _restore = Restore(GROUND_RULE_DOUBLE_CATCH_ENABLED.replace(enabled));
    run()
}

pub const SCHEDULED_OUTFIELD_DEPTH_OFFSET_M: i8 = 6;
pub const SCHEDULED_OUTFIELD_PREP_REDUCTION_SEC: f64 = 0.10;

#[derive(Clone, Copy, Default)]
struct OutfieldSetup {
    depth_offset_m: Option<i8>,
    prep_reduction_sec: Option<f64>,
}

thread_local! {
    static OUTFIELD_SETUP: std::cell::Cell<OutfieldSetup> =
        const { std::cell::Cell::new(OutfieldSetup { depth_offset_m: None, prep_reduction_sec: None }) };
    static TRIAL_DEEP_BATTERS: std::cell::RefCell<Option<Arc<BTreeSet<i64>>>> =
        const { std::cell::RefCell::new(None) };
    static TRIAL_MIDDLE_INFIELD_ANGLES: std::cell::Cell<[f64; 2]> =
        const { std::cell::Cell::new([0.0; 2]) };
}

fn with_outfield_setup<T>(setup: OutfieldSetup, run: impl FnOnce() -> T) -> T {
    struct Restore(OutfieldSetup);
    impl Drop for Restore {
        fn drop(&mut self) {
            OUTFIELD_SETUP.set(self.0);
        }
    }
    let _restore = Restore(OUTFIELD_SETUP.replace(setup));
    run()
}

/// Preserve an explicit diagnostic depth while applying scheduled-game defaults.
pub(crate) fn with_scheduled_outfield_setup<T>(run: impl FnOnce() -> T) -> T {
    let mut setup = OUTFIELD_SETUP.get();
    setup.depth_offset_m.get_or_insert(SCHEDULED_OUTFIELD_DEPTH_OFFSET_M);
    setup.prep_reduction_sec.get_or_insert(SCHEDULED_OUTFIELD_PREP_REDUCTION_SEC);
    with_outfield_setup(setup, run)
}

/// Suppress only the scheduled preparation bonus for a synchronous diagnostic.
pub fn without_outfield_prep_reduction<T>(run: impl FnOnce() -> T) -> T {
    let mut setup = OUTFIELD_SETUP.get();
    setup.prep_reduction_sec = Some(0.0);
    with_outfield_setup(setup, run)
}

/// Set the radial depth offset for games created during a synchronous diagnostic run.
pub fn with_outfield_depth_trial<T>(offset_m: i8, run: impl FnOnce() -> T) -> T {
    let mut setup = OUTFIELD_SETUP.get();
    setup.depth_offset_m = Some(offset_m);
    with_outfield_setup(setup, run)
}

/// Play a diagnostic game at the scouted depths, selecting the depth by active batter.
pub fn with_batter_outfield_depth_trial<T>(
    deep_batters: Arc<BTreeSet<i64>>,
    run: impl FnOnce() -> T,
) -> T {
    struct Restore(Option<Arc<BTreeSet<i64>>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            TRIAL_DEEP_BATTERS.replace(self.0.take());
        }
    }
    let _restore = Restore(TRIAL_DEEP_BATTERS.replace(Some(deep_batters)));
    with_outfield_depth_trial(ALIGNMENT_BASE_DEPTH_M, run)
}

/// Select the middle-infield starting angles for diagnostic games created during `run`.
pub fn with_middle_infield_shift_trial<T>(toward_second: bool, run: impl FnOnce() -> T) -> T {
    struct Restore([f64; 2]);
    impl Drop for Restore {
        fn drop(&mut self) {
            TRIAL_MIDDLE_INFIELD_ANGLES.set(self.0);
        }
    }
    let angles = if toward_second {
        infield_position_audit::TOWARD_SECOND_BASE_OFFSETS_DEG
    } else {
        [0.0; 2]
    };
    let _restore = Restore(TRIAL_MIDDLE_INFIELD_ANGLES.replace(angles));
    run()
}

#[derive(Clone, Copy, Default, Serialize)]
pub struct LineDriveLiftStats {
    pub swings: u64,
    pub whiffs: u64,
    pub line_drive_swings: u64,
    pub line_drive_whiffs: u64,
}

pub const VERTICAL_CONTACT_WINDOW_MM: std::ops::Range<f64> = 10.0..30.0;
pub const VERTICAL_CONTACT_WINDOW_EV_SPLIT_MS: f64 = 47.5;

#[derive(Clone, Copy)]
enum VerticalContactPolicy {
    Uniform(f64),
    Windowed(f64),
    WindowedByExitSpeed,
}

thread_local! {
    static LINE_DRIVE_LIFT: std::cell::Cell<Option<(IntentAimOffsets, LineDriveLiftStats)>> =
        const { std::cell::Cell::new(None) };
    static VERTICAL_CONTACT_POLICY: std::cell::Cell<VerticalContactPolicy> =
        const { std::cell::Cell::new(VerticalContactPolicy::WindowedByExitSpeed) };
}

/// Add a world-vertical contact offset to every swing in a synchronous diagnostic run.
pub fn with_vertical_contact_trial<T>(offset_mm: i16, run: impl FnOnce() -> T) -> T {
    with_vertical_contact_policy(
        VerticalContactPolicy::Uniform(f64::from(offset_mm) / 1000.0),
        run,
    )
}

/// Add a world-vertical offset only when the pre-trial contact is in [10, 30) mm.
pub fn with_vertical_contact_window_trial<T>(offset_mm: i16, run: impl FnOnce() -> T) -> T {
    with_vertical_contact_policy(
        VerticalContactPolicy::Windowed(f64::from(offset_mm) / 1000.0),
        run,
    )
}

/// Select the standard exit-speed-dependent contact policy for a diagnostic run.
pub fn with_vertical_contact_window_ev_trial<T>(run: impl FnOnce() -> T) -> T {
    with_vertical_contact_policy(VerticalContactPolicy::WindowedByExitSpeed, run)
}

/// Choose the shift for a swing already inside the contact window.
pub fn vertical_contact_window_ev_shift_mm(baseline_exit_speed_ms: Option<f64>) -> i32 {
    if baseline_exit_speed_ms.is_some_and(|speed| speed < VERTICAL_CONTACT_WINDOW_EV_SPLIT_MS) {
        2
    } else {
        4
    }
}

fn with_vertical_contact_policy<T>(policy: VerticalContactPolicy, run: impl FnOnce() -> T) -> T {
    struct Restore(VerticalContactPolicy);
    impl Drop for Restore {
        fn drop(&mut self) {
            VERTICAL_CONTACT_POLICY.set(self.0);
        }
    }
    let _restore = Restore(VERTICAL_CONTACT_POLICY.replace(policy));
    run()
}

fn vertical_contact_policy_offset_m(
    baseline_z_m: f64,
    baseline_exit_speed_ms: impl FnOnce() -> Option<f64>,
) -> f64 {
    let in_window = || VERTICAL_CONTACT_WINDOW_MM.contains(&(baseline_z_m * 1000.0));
    match VERTICAL_CONTACT_POLICY.get() {
        VerticalContactPolicy::Uniform(offset) => offset,
        VerticalContactPolicy::Windowed(offset) if in_window() => offset,
        VerticalContactPolicy::WindowedByExitSpeed if in_window() => {
            f64::from(vertical_contact_window_ev_shift_mm(baseline_exit_speed_ms())) / 1000.0
        }
        _ => 0.0,
    }
}

/// Scope the experimental line-drive contact offset to one synchronous simulation.
pub fn with_line_drive_lift_trial<T>(
    offset_mm: u16,
    run: impl FnOnce() -> T,
) -> (T, LineDriveLiftStats) {
    with_intent_aim_trial(
        IntentAimOffsets {
            line_drive_mm: i32::from(offset_mm),
            ..IntentAimOffsets::default()
        },
        run,
    )
}

/// Override the world-vertical contact offset for each selected intent on this thread.
pub fn with_intent_aim_trial<T>(
    offsets: IntentAimOffsets,
    run: impl FnOnce() -> T,
) -> (T, LineDriveLiftStats) {
    struct Restore(Option<(IntentAimOffsets, LineDriveLiftStats)>);
    impl Drop for Restore {
        fn drop(&mut self) {
            LINE_DRIVE_LIFT.set(self.0);
        }
    }
    let _restore = Restore(LINE_DRIVE_LIFT.replace(Some((offsets, LineDriveLiftStats::default()))));
    let result = run();
    (result, LINE_DRIVE_LIFT.get().unwrap().1)
}

thread_local! {
    static LINE_DRIVE_ATTACK_DELTA_DEG: std::cell::Cell<f64> = const { std::cell::Cell::new(0.0) };
}

/// Scope a LineDrive-only attack angle change to a synchronous game diagnostic.
pub fn with_line_drive_attack_angle_trial<T>(delta_deg: f64, run: impl FnOnce() -> T) -> T {
    struct Restore(f64);
    impl Drop for Restore {
        fn drop(&mut self) {
            LINE_DRIVE_ATTACK_DELTA_DEG.set(self.0);
        }
    }
    let _restore = Restore(LINE_DRIVE_ATTACK_DELTA_DEG.replace(delta_deg));
    run()
}

fn intent_aim_offset_m(intent: BattedBallIntent) -> f64 {
    LINE_DRIVE_LIFT
        .get()
        .map_or_else(IntentAimOffsets::default, |(offsets, _)| offsets)
        .offset_m(intent)
}

fn record_lift_swing(intent: BattedBallIntent, contact_type: SwingContactType) {
    if let Some((offset, mut stats)) = LINE_DRIVE_LIFT.get() {
        let whiff = contact_type == SwingContactType::SwungAndMiss;
        stats.swings += 1;
        stats.whiffs += u64::from(whiff);
        if intent == BattedBallIntent::LineDrive {
            stats.line_drive_swings += 1;
            stats.line_drive_whiffs += u64::from(whiff);
        }
        LINE_DRIVE_LIFT.set(Some((offset, stats)));
    }
}

// TODO: Move to running strategy

#[derive(thiserror::Error, Debug)]
pub enum GameError {
    #[error("Invalid batting strategy: {0}")]
    BattingStrategy(String),
    #[error("No players for position: {0}")]
    NoPlayerFor(String),

    #[error("Failed to retrieve BatterInfo")]
    BatterInfo,

    #[error("Failed to retrieve PitcherInfo")]
    PitcherInfo,

    #[error("Failed to retrieve FielderInfo")]
    FielderInfo,

    #[error("Failed to initialize lineup at {0}")]
    Lineup(String),

    #[error("Failed to retrieve current batter")]
    CurrentBatter,

    #[error("Failed to retrieve batter runner")]
    BatterRunner,

    #[error("Failed to retrieve first runner")]
    Runner1st,

    #[error("Failed to retrieve second runner")]
    Runner2nd,

    #[error("Failed to retrieve third runner")]
    Runner3rd,

    #[error("Batter runner target base should not be home base")]
    BatterRunnerTargetBase,

    #[error("Steal target base must be second or third base")]
    StealTargetBase,

    #[error("Double play target base must not be home base")]
    DoublePlayTargetBase,

    #[error("Same target bases are passed")]
    SameTargetBase,

    #[error("Path of from base and to base is not supported")]
    UnsupportedPath,

    #[error("Stadium has no fence intersection")]
    StadiumHasNoFenceIntersection,

    #[error("Too long process time of calculate_trajectory")]
    TimeOut,

    #[error("Paired contact fielding requires a forkable random provider")]
    PairedContactRng,

    #[error("Pitch–bat timing replay requires a finite incoming pitch velocity at the plate")]
    InvalidPitchTimingGeometry,

    #[error("Invalid trajectory diagnostic environment")]
    InvalidTrajectoryEnvironment,

    #[error("No fieldes to pick up the batted ball")]
    NoFieldersToPickUp,

    #[error("Invalid count: {balls} balls, {strikes} strikes")]
    InvalidCount { balls: u8, strikes: u8 },

    #[error("No valid pitch call proposals")]
    NoPitchCall,

    #[error("Failed to create pitch: {0}")]
    PitchCreation(#[from] AppError),
}

pub struct WindCondition {
    pub speed_m_per_s: f64, // NOTE: Wind speed (m/s)
    pub dir_deg: f64, // NOTE: Wind direction (0°: tailwind, 180°: headwind, 90°: crosswind toward first base)
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Deserialize, Serialize, EnumString, AsRefStr)]
pub enum Ruling {
    Safe,
    Out,
}
impl fmt::Display for Ruling {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match *self {
            Ruling::Safe => write!(f, "{}", t!("safe")),
            Ruling::Out => write!(f, "{}", t!("out")),
        }
    }
}

#[derive(Clone, Debug, Copy, PartialEq, Eq, EnumString, Serialize, Deserialize, AsRefStr)]
#[strum(ascii_case_insensitive)]
pub enum PitchOutcome {
    InPlay,
    Foul,
    StrikeSwung,
    StrikeLooking,
    Ball,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ActivePlayer {
    pub id: i64,
    pub batting_order: Option<u8>,
    pub batter: Option<BatterInfo>,
    pub runner: RunningSkills,
    pub fielding_position: Option<Position>,
    pub fielder: Option<FielderInfo>,
    pub polar_position: Option<PolarPosition>,
    pub pitcher: Option<PitcherInfo>,
    pub catcher: Option<CatcherInfo>,
}
impl ActivePlayer {
    pub fn is_batter(&self) -> bool {
        self.batting_order.is_some()
    }

    pub fn is_fielder(&self) -> bool {
        self.fielding_position.is_some()
    }

    pub fn active_batter(&self) -> Option<ActiveBatter> {
        Some(ActiveBatter {
            id: self.id,
            index: self.batting_order?,
            batter: self.batter.clone()?,
            runner: self.runner,
        })
    }

    pub fn active_fielder(&self, risk_tolerance: FielderRiskTolerance) -> Option<ActiveFielder> {
        Some(ActiveFielder {
            position: self.fielding_position?,
            id: self.id,
            info: self.fielder?,
            polar_position: self.polar_position?,
            risk_tolerance,
        })
    }

    pub fn active_pitcher(&self) -> Option<ActivePitcher> {
        Some(ActivePitcher {
            id: self.id,
            pitcher: self.pitcher.clone()?,
        })
    }

    pub fn active_catcher(&self) -> Option<ActiveCatcher> {
        Some(ActiveCatcher {
            id: self.id,
            catcher: self.catcher?,
        })
    }

    pub fn runner(&self) -> ActiveRunner {
        ActiveRunner {
            id: self.id,
            skills: self.runner,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ActiveBatter {
    pub id: i64,
    pub index: u8,
    pub batter: BatterInfo,
    pub runner: RunningSkills,
}
impl ActiveBatter {
    pub fn new(player_id: i64, batter: BatterInfo, runner: RunningSkills) -> Self {
        Self {
            id: player_id,
            index: 0,
            batter: batter,
            runner: runner,
        }
    }

    pub fn runner(&self) -> ActiveRunner {
        ActiveRunner {
            id: self.id,
            skills: self.runner,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ActiveRunner {
    pub id: i64,
    pub skills: RunningSkills,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ActivePitcher {
    pub id: i64,
    pub pitcher: PitcherInfo,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ActiveCatcher {
    pub id: i64,
    pub catcher: CatcherInfo,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ActiveFielder {
    pub position: Position,
    pub id: i64,
    pub info: FielderInfo,
    pub polar_position: PolarPosition,
    pub risk_tolerance: FielderRiskTolerance,
}
impl ActiveFielder {
    pub fn new(position: Position, player_id: i64, info: FielderInfo) -> Self {
        Self {
            position: position,
            id: player_id,
            info: info,
            polar_position: PolarPosition::default(),
            risk_tolerance: FielderRiskTolerance::Balanced,
        }
    }

    pub fn is(&self, position: Position) -> bool {
        self.position == position
    }

    pub fn distance(&self) -> f64 {
        self.polar_position.distance
    }

    pub fn angle(&self) -> f64 {
        self.polar_position.angle
    }

    pub fn x(&self) -> f64 {
        self.polar_position.x
    }

    pub fn y(&self) -> f64 {
        self.polar_position.y
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum GameProgress {
    Ongoing,
    WalkOff,
    GameSet,
    Postponed,
}

#[derive(Debug)]
pub struct GameState {
    replay_fielders: FieldingPositions,
    /// Collect detailed contact diagnostics only for analysis runs.
    pub record_contact_states: bool,
    pub(crate) track_position_player_workload: bool,
    entering_position_fatigue: Option<BTreeMap<i64, f64>>,
    // Shared by the full-game depth trial and isolated fielding replays.
    outfield_depth_offset_m: i8,
    outfield_prep_reduction_sec: f64,
    outfield_deep_batters: Option<Arc<BTreeSet<i64>>>,
    center_field_angle_offset_deg: f64,
    center_field_depth_offset_m: i8,
    // Diagnostic offsets from the usual starting angles, in shortstop / second-base order.
    middle_infield_angle_offsets_deg: [f64; 2],
    pub(crate) pitch_location_settings: PitchLocationSettings,
    pub(crate) pitch_border_1_2: bool,
    pub(crate) third_base_pitch_risk_weight: f64,
    pub(crate) catcher_blocking: bool,
    pub(crate) observe_pitch_timing: bool,
    pub(crate) pitch_timing_eye_compression: Option<PitchTimingEyeCompression>,
    pub(crate) batting_timing_or_reference: Option<(SeasonBattingReference, [bool; 2])>,
    pub(crate) batter_pitch_adaptation: PitchAdaptationMode,
    batter_pitch_history: HashMap<(i64, i64), BatterPitchHistory>,
    pub away_manager:Option<super::batting_personnel::Manager>,
    pub home_manager:Option<super::batting_personnel::Manager>,
    pub batter_characters:std::collections::BTreeMap<i64,super::batting_personnel::BatterCharacter>,
    /// Team objectives and per-player preferences, currently recorded in shadow only.
    pub batting_strategy_settings: BattingStrategySettings,
    rng: Box<dyn RandomProvider>,
    pub inning_seq: u8,
    pub inning_tb: TB,
    pub count_seq: u16,
    pub away_total_point: u8,
    pub home_total_point: u8,
    pub away_lineup: Lineup,
    pub home_lineup: Lineup,
    pub inning_state: InningState,
    pub inning: Inning,
    pub game_result: GameResult,
    pub stadium: Stadium,
    pub max_inning: u8,
    pub base_four_seam_speed: f64,
}
struct DoublePlayAttempt {
    ordinary: DoublePlayRunnerAdvanceResult,
    actual: DoublePlayRunnerAdvanceResult,
    misplay: Option<DefenseMisplay>,
}

impl GameState {
    const REGULATION_INNING: u8 = 9;

    pub fn new(
        rng: Box<dyn RandomProvider>,
        game_schedule: GameSchedule,
    ) -> Result<Self, GameError> {
        Self::with_lineup_policy(rng, &game_schedule, [None, None], None, [None, None])
    }

    pub(crate) fn with_lineup_policy(
        mut rng: Box<dyn RandomProvider>,
        game_schedule: &GameSchedule,
        starters: [Option<i64>; 2],
        pregame: Option<crate::domain::strategy::position_player_usage::PositionPlayerPregame<'_>>,
        orders: [Option<&crate::domain::strategy::manager_office::BattingOrder>; 2],
    ) -> Result<Self, GameError> {
        let away_lineup =
            game_schedule
                .away_team
                .select_lineup(rng.as_mut(), starters[0], pregame, orders[0])?;
        let home_lineup =
            game_schedule
                .home_team
                .select_lineup(rng.as_mut(), starters[1], pregame, orders[1])?;

        let outfield = OUTFIELD_SETUP.get();
        Ok(GameState {
            replay_fielders: FieldingPositions::default(),
            record_contact_states: false,
            track_position_player_workload: pregame.is_some(),
            entering_position_fatigue: None,
            outfield_depth_offset_m: outfield.depth_offset_m.unwrap_or_default(),
            outfield_prep_reduction_sec: outfield.prep_reduction_sec.unwrap_or_default(),
            outfield_deep_batters: TRIAL_DEEP_BATTERS.with_borrow(Clone::clone),
            center_field_angle_offset_deg: 0.0,
            center_field_depth_offset_m: 0,
            middle_infield_angle_offsets_deg: TRIAL_MIDDLE_INFIELD_ANGLES.get(),
            pitch_location_settings: PitchLocationSettings::default(),
            pitch_border_1_2: false,
            third_base_pitch_risk_weight: 0.0,
            catcher_blocking: false,
            observe_pitch_timing: false,
            pitch_timing_eye_compression: None,
            batting_timing_or_reference: None,
            batter_pitch_adaptation: PitchAdaptationMode::Off,
            batter_pitch_history: HashMap::new(),
            away_manager:game_schedule.away_team.manager.clone(),home_manager:game_schedule.home_team.manager.clone(),
            batter_characters:game_schedule.away_team.players.iter().chain(&game_schedule.home_team.players).map(|p|(p.info.id,p.batting_character)).collect(),
            batting_strategy_settings: BattingStrategySettings::player_driven(),
            rng: rng,
            inning_seq: 0, // CONSTRAINT: Initialization: 1 should be set at the beginning of the game
            inning_tb: TB::Bottom, // CONSTRAINT: Initialization: Top should be set at the beginning of the game
            count_seq: 1,
            away_total_point: 0,
            home_total_point: 0,
            inning_state: InningState::new(),
            inning: Inning::new(),
            game_result: GameResult::new(
                game_schedule.id,
                game_schedule.planned_date,
                &away_lineup.players,
                &home_lineup.players,
            ),
            away_lineup: away_lineup,
            home_lineup: home_lineup,
            stadium: game_schedule.stadium.clone(),
            max_inning: game_schedule.max_inning,
            base_four_seam_speed: game_schedule.base_four_seam_speed,
        })
    }

    fn is_top(&self) -> bool {
        self.inning_tb == TB::Top
    }

    fn is_bottom(&self) -> bool {
        self.inning_tb == TB::Bottom
    }

    pub fn progress(&self) -> GameProgress {
        if self.is_walk_off_condition() {
            return GameProgress::WalkOff;
        }

        if self.is_game_set_condition() {
            return GameProgress::GameSet;
        }

        if self.is_postponed() {
            return GameProgress::Postponed;
        }

        GameProgress::Ongoing
    }

    fn is_walk_off_condition(&self) -> bool {
        self.inning_seq >= Self::REGULATION_INNING
            && self.is_bottom()
            && self.home_total_point > self.away_total_point
    }

    fn is_game_set_condition(&self) -> bool {
        let score_is_decided = self.away_total_point != self.home_total_point;
        let reached_regulation = self.inning_seq >= Self::REGULATION_INNING;
        let reached_extra_inning_limit = self.inning_seq >= self.max_inning;

        (reached_regulation
            && ((self.is_top() && self.away_total_point < self.home_total_point)
                || (self.is_bottom() && score_is_decided)))
            || (self.is_bottom() && reached_extra_inning_limit)
    }

    fn is_postponed(&self) -> bool {
        // TODO: Check Rainout
        false
    }

    pub fn advance_half_inning(&mut self) -> Result<(), GameError> {
        self.inning_state = InningState::new();

        self.inning_state.active_pitcher = if self.inning_tb == TB::Top {
            Some(self.home_lineup.pitcher()?)
        } else {
            Some(self.away_lineup.pitcher()?)
        };

        self.inning_tb = match self.inning_tb {
            TB::Top => TB::Bottom,
            TB::Bottom => {
                self.inning_seq += 1;
                TB::Top
            }
        };

        self.inning = Inning {
            seq: self.inning_seq,
            tb: self.inning_tb,
            counts: Vec::new(),
        };
        Ok(())
    }

    pub fn finish_half_inning(&mut self) {
        self.game_result.innings.push(self.inning.clone());
    }

    pub fn current_pitcher(&self) -> Result<ActivePitcher, GameError> {
        if self.inning_tb == TB::Top {
            self.home_lineup.pitcher()
        } else {
            self.away_lineup.pitcher()
        }
    }

    pub(crate) fn change_pitcher(
        &mut self,
        replacement: &super::player::Player,
    ) -> Result<(), GameError> {
        let lineup = if self.inning_tb == TB::Top {
            &mut self.home_lineup
        } else {
            &mut self.away_lineup
        };
        let outgoing = lineup.replace_pitcher(replacement)?;
        self.game_result
            .record_pitcher_change(outgoing, replacement.info.id, self.count_seq);
        self.inning_state.active_pitcher = Some(lineup.pitcher()?);
        self.inning_state.previous_pitch_call = None;
        Ok(())
    }

    pub fn current_catcher(&self) -> Result<ActiveCatcher, GameError> {
        let mut active = if self.inning_tb == TB::Top {
            self.home_lineup.catcher()?
        } else {
            self.away_lineup.catcher()?
        };
        self.position_player_fatigue(active.id)
            .apply_catching(&mut active.catcher);
        Ok(active)
    }

    /// Convert an active PH/PR to a regular role without treating it as re-entry.
    pub(crate) fn resolve_pinch_role(
        &mut self,
        home: bool,
        outgoing: i64,
        defender: &super::player::Player,
        role: Position,
    ) -> Result<(), GameError> {
        if outgoing != defender.info.id {
            return self.change_position_player(home, outgoing, defender, role);
        }
        let lineup = if home {
            &mut self.home_lineup
        } else {
            &mut self.away_lineup
        };
        let order = lineup.replace_position_player(outgoing, defender, role)?;
        self.game_result
            .record_lineup_change(outgoing, outgoing, role, order, self.count_seq);
        Ok(())
    }

    pub(crate) fn change_position_player(
        &mut self,
        home: bool,
        outgoing: i64,
        replacement: &super::player::Player,
        role: Position,
    ) -> Result<(), GameError> {
        if self
            .game_result
            .player_entries
            .iter()
            .any(|entry| entry.player_id == replacement.info.id)
        {
            return Err(GameError::Lineup(format!(
                "Player {} has already appeared",
                replacement.info.id
            )));
        }
        let lineup = if home {
            &mut self.home_lineup
        } else {
            &mut self.away_lineup
        };
        let order = lineup.replace_position_player(outgoing, replacement, role)?;
        self.game_result.record_lineup_change(
            outgoing,
            replacement.info.id,
            role,
            order,
            self.count_seq,
        );
        Ok(())
    }

    pub fn current_batter(&mut self) -> Result<ActiveBatter, GameError> {
        if self.inning_tb == TB::Top {
            self.away_lineup.next()
        } else {
            self.home_lineup.next()
        }
    }

    fn current_outfield_depth_offset_m(&self) -> i8 {
        if let Some(deep_batters) = &self.outfield_deep_batters
            && let Some(batter) = &self.inning_state.active_batter
            && deep_batters.contains(&batter.id)
        {
            ALIGNMENT_DEEP_DEPTH_M
        } else {
            self.outfield_depth_offset_m
        }
    }

    pub fn current_fielders(&self) -> Vec<ActiveFielder> {
        let mut fielders = if self.inning_tb == TB::Top {
            self.home_lineup.fielders()
        } else {
            self.away_lineup.fielders()
        };
        let runners = &self.inning_state.runners;
        if runners.runner_1st.is_some()
            && runners.runner_2nd.is_none()
            && let Some(first_baseman) = fielders.iter_mut().find(|f| f.position == Position::FB)
        {
            let first = Base::First.polar_position();
            // Stand about one meter inside the foul line, within reach of the bag.
            first_baseman.polar_position = PolarPosition::new(first.distance, first.angle - 2.0);
        }
        let depth_offset_m = self.current_outfield_depth_offset_m();
        let center_depth_offset_m = self.center_field_depth_offset_m
            + self.inning_state.active_batter.as_ref()
                .map_or(0, |batter| outfield_depth_audit::policy_depth_delta_m(batter.id));
        if depth_offset_m != 0
            || self.center_field_angle_offset_deg != 0.0
            || center_depth_offset_m != 0
        {
            for fielder in fielders.iter_mut().filter(|f| f.position.is_outfielder()) {
                let (extra_depth_m, angle) = if fielder.position == Position::CF {
                    (
                        center_depth_offset_m,
                        fielder.angle() + self.center_field_angle_offset_deg,
                    )
                } else {
                    (0, fielder.angle())
                };
                fielder.polar_position = PolarPosition::new(
                    fielder.distance() + f64::from(depth_offset_m) + f64::from(extra_depth_m),
                    angle,
                );
            }
        }
        if self.middle_infield_angle_offsets_deg != [0.0; 2] {
            for fielder in fielders.iter_mut().filter(|f| f.position.is_middle_infielder()) {
                let index = usize::from(fielder.position == Position::SB);
                fielder.polar_position = PolarPosition::new(
                    fielder.distance(),
                    fielder.angle() + self.middle_infield_angle_offsets_deg[index],
                );
            }
        }
        for fielder in &mut fielders {
            if fielder.position != Position::P {
                self.position_player_fatigue(fielder.id)
                    .apply_fielding(&mut fielder.info);
            }
            if fielder.position.is_outfielder() && self.outfield_prep_reduction_sec > 0.0 {
                fielder.info.prep_time =
                    (fielder.info.prep_time - self.outfield_prep_reduction_sec).max(0.0);
            }
        }
        fielders
    }

    pub fn change_risk_tolerance(&mut self, risk_tolerance: FielderRiskTolerance) {
        if self.inning_tb == TB::Top {
            self.home_lineup.change_risk_tolerance(risk_tolerance);
        } else {
            self.away_lineup.change_risk_tolerance(risk_tolerance);
        }
    }

    fn prepare_plate_appearance(&mut self, batter_runner: ActiveRunner) {
        self.inning_state.runners.batter_runner = Some(batter_runner);
    }

    fn active_batter_for_count(&mut self) -> Result<ActiveBatter, GameError> {
        if let Some(active_batter) = &self.inning_state.active_batter {
            return Ok(active_batter.clone());
        }

        let active_batter = self.current_batter()?;
        self.inning_state.active_batter = Some(active_batter.clone());

        Ok(active_batter)
    }

    fn finish_plate_appearance(&mut self) {
        self.inning_state.ball = 0;
        self.inning_state.strike = 0;
        self.inning_state.previous_pitch_call = None;
        self.inning_state.active_batter = None;
        self.inning_state.runners.batter_runner = None;
    }

    fn finish_plate_appearance_after_runner_out(&mut self) {
        if self.inning_state.out == MAX_OUT
            && let Some(batter) = self.inning_state.active_batter.as_ref()
        {
            let lineup = if self.inning_tb == TB::Top {
                &mut self.away_lineup
            } else {
                &mut self.home_lineup
            };
            lineup.current_index = usize::from(batter.index.saturating_sub(1));
            self.finish_plate_appearance();
        }
    }

    fn resolve_foul(
        &mut self,
        pitcher_id: i64,
        batter_id: i64,
        metrics: PlayerGameBattingMetrics,
        ball: &BattedBall,
    ) {
        info!("Foul");

        self.game_result.add_player_batting(
            self.count_seq,
            pitcher_id,
            batter_id,
            metrics,
            *ball,
            None,
            BattingResult::Foul,
        );

        if self.inning_state.strike < 2 {
            self.add_strike();
        };

        self.add_count(0);
    }

    fn resolve_homerun(
        &mut self,
        pitcher_id: i64,
        batter_id: i64,
        metrics: PlayerGameBattingMetrics,
        ball: &BattedBall,
    ) {
        info!("Homerun");

        let point = self.inning_state.runners.after_homerun();
        self.game_result.add_player_batting(
            self.count_seq,
            pitcher_id,
            batter_id,
            metrics,
            *ball,
            None,
            BattingResult::HomeRun,
        );
        self.finish_plate_appearance();
        self.add_count(point);
    }

    fn resolve_ground_rule_double(
        &mut self,
        pitcher_id: i64,
        batter_id: i64,
        metrics: PlayerGameBattingMetrics,
        ball: &BattedBall,
    ) {
        info!("Ground Rule Double");

        let point = self.inning_state.runners.after_ground_rule_double();
        self.game_result.add_player_batting(
            self.count_seq,
            pitcher_id,
            batter_id,
            metrics,
            *ball,
            None,
            BattingResult::Double,
        );
        self.finish_plate_appearance();
        self.add_count(point);
    }

    fn resolve_wild_pitch(&mut self) -> u8 {
        if self.inning_state.ball < MAX_BALL {
            self.inning_state.ball += 1;
        }

        let walk = self.inning_state.ball >= MAX_BALL;
        let point = self.inning_state.runners.after_wild_pitch(walk);

        if walk {
            self.finish_plate_appearance();
        }

        point
    }

    fn resolve_walk(&mut self) -> u8 {
        let point = self.inning_state.runners.after_walk();

        self.finish_plate_appearance();

        point
    }

    fn record_throw_positions(
        positions: &mut FieldingPositions,
        defense: &DefensePlayResult,
        throws: ThrowPlan,
        miss: Option<DefenseMisplay>,
    ) {
        if throws.iter().all(Option::is_none) {
            positions.set(
                defense.final_fielder_position,
                defense.throw_target_base.polar_position(),
            );
        }
        for leg in throws.into_iter().flatten() {
            positions.set(leg.thrower.position, leg.from);
            positions.set(leg.receiver.position, leg.to);
            if miss.and_then(DefenseMisplay::failed_thrower) == Some(leg.thrower) {
                break;
            }
        }
    }

    fn resolve_fly_catch(
        &mut self,
        pitcher_id: i64,
        batter_id: i64,
        metrics: PlayerGameBattingMetrics,
        ctx: &PlayContext,
        catch_diagnostics: FieldingCatchDiagnostics,
    ) -> Result<(), GameError> {
        self.inning_state.add_out();

        // Preserve the existing fly-catch draw order for seeded simulations.
        let (mut defense_play_result, throws) =
            evaluate_defense_play_from(ctx, self.rng.as_mut(), None, None)?;
        info!("Defense Play Result: {:#?}", defense_play_result);

        let mut point = 0;
        let mut second_out = None;
        let mut followup_misplay = None;

        if ctx.fielded_ball.fielded_by.is_outfielder() && self.inning_state.allows_tagup() {
            info!("Fly catch out, Tag-up.");

            let before = &self.inning_state.runners;
            let ordinary = before.after_tagup(&defense_play_result)?;
            let mut runner_advance_result = ordinary;
            let miss = DefenseMisplay::sample(
                throws,
                ordinary.ruling,
                defense_play_result.play_type,
                defense_play_result.putout_fielder(),
                ordinary
                    .target_runner
                    .map(|_| ordinary.runner_time - ordinary.defense_time),
                self.rng.as_mut(),
            );
            Self::record_throw_positions(
                &mut self.replay_fielders,
                &defense_play_result,
                throws,
                miss,
            );
            if let Some(misplay) = miss {
                defense_play_result.defense_time += misplay.delay_sec();
                runner_advance_result = before.after_tagup(&defense_play_result)?;
                if misplay.ball_is_loose()
                    && self.inning_state.out + u8::from(runner_advance_result.ruling == Ruling::Out) < MAX_OUT
                {
                    runner_advance_result.runs_scored += before.advance_on_loose_throw(
                        &mut runner_advance_result.unsaved_runners,
                        ordinary.unsaved_runners,
                        defense_play_result.defense_time,
                        ctx.fielded_ball.time_to_field,
                        RL::Right, // The batter is already out.
                    )?;
                }
                followup_misplay = Some(misplay.score(
                    before,
                    self.inning_state.out,
                    PlayOutcome::in_play(&ordinary, None),
                    PlayOutcome::in_play(&runner_advance_result, None),
                    defense_play_result.throw_target_base,
                    false,
                ));
                self.inning_state
                    .runners
                    .commit_unsaved_runners(runner_advance_result.unsaved_runners);
            }

            if self.track_position_player_workload {
                let work = &mut self.game_result.position_player_workloads;
                work.entry(ctx.try_catch_fielder.id).or_default().fielding += 0.012;
                if let Some(cutoff) = defense_play_result.cutoff_fielder_id {
                    work.entry(cutoff).or_default().fielding += 0.012;
                }
                if let Some(runner) = runner_advance_result.target_runner {
                    work.entry(runner.id).or_default().running += 0.012;
                }
            }

            self.game_result.add_player_running(
                self.count_seq,
                1,
                RunningEvent::TagUp,
                &runner_advance_result,
            );

            if runner_advance_result.ruling == Ruling::Out {
                self.inning_state.add_out();
                second_out = Some(defense_play_result);
            }
            if runner_advance_result.ruling == Ruling::Safe
                || (followup_misplay.is_some() && self.inning_state.out < MAX_OUT)
            {
                point += runner_advance_result.runs_scored;
            }
        } else if self.inning_state.out < MAX_OUT
            && let Some((mut defense, ordinary, throws)) = plan_retouch_after_catch(ctx)?
        {
            let runners = &self.inning_state.runners;
            let mut actual = ordinary;
            let miss = DefenseMisplay::sample(
                throws,
                ordinary.ruling,
                defense.play_type,
                defense.putout_fielder(),
                Some(-ordinary.time_difference),
                self.rng.as_mut(),
            );
            Self::record_throw_positions(&mut self.replay_fielders, &defense, throws, miss);
            if let Some(misplay) = miss {
                defense.defense_time += misplay.delay_sec();
                actual = runners.after_liner_retouch(&defense, ordinary.runner_time)?;
                followup_misplay = Some(misplay.score(
                    runners,
                    self.inning_state.out,
                    PlayOutcome::in_play(&ordinary, None),
                    PlayOutcome::in_play(&actual, None),
                    defense.throw_target_base,
                    false,
                ));
            }

            self.inning_state
                .runners
                .commit_unsaved_runners(actual.unsaved_runners);
            if self.track_position_player_workload {
                let work = &mut self.game_result.position_player_workloads;
                work.entry(ctx.try_catch_fielder.id).or_default().fielding += 0.012;
                if let Some(runner) = actual.target_runner {
                    work.entry(runner.id).or_default().running += 0.012;
                }
            }
            self.game_result.add_player_running(self.count_seq, 1, RunningEvent::Retouch, &actual);
            if actual.ruling == Ruling::Out {
                self.inning_state.add_out();
                second_out = Some(defense);
            }
        }

        self.game_result.add_player_fielding_from_fly_catch(
            self.count_seq,
            ctx.try_catch_fielder.id,
            ctx.try_catch_fielder.position,
            ctx.fielded_ball.time_to_field,
            PlayType::CatchPlay,
            catch_diagnostics,
            second_out.as_ref(),
        );

        self.game_result.add_player_batting(
            self.count_seq,
            pitcher_id,
            batter_id,
            metrics,
            ctx.fielded_ball.ball,
            Some(ctx.fielded_ball.fielded_by),
            BattingResult::Out,
        );

        self.game_result
            .player_battings
            .last_mut()
            .unwrap()
            .fielding_misplays = followup_misplay.map(|misplay| vec![misplay]);
        self.finish_plate_appearance();
        self.add_count(point);

        Ok(())
    }

    fn offense_extra_base_policy(&self) -> ExtraBaseTendency {
        let manager = if self.is_top() {
            &self.away_manager
        } else {
            &self.home_manager
        };
        manager
            .as_ref()
            .map_or(ExtraBaseTendency::Balanced, |manager| {
                manager.extra_base_policy
            })
    }

    fn resolve_ball_in_play(
        rng: &mut dyn RandomProvider,
        ctx: &PlayContext,
        batting_side: RL,
        outs_before: u8,
        catch_diagnostics: FieldingCatchDiagnostics,
        extra_base_policy: ExtraBaseTendency,
        audit_count: Option<u16>,
    ) -> Result<
        (
            DefensePlayResult,
            RunnerAdvanceResult,
            ThrowPlan,
            Option<OutfieldRunningPlan>,
        ),
        GameError,
    > {
        let pickup_position = catch_diagnostics.pre_fence_pickup_position(&ctx.fielded_ball.ball);
        if ctx.fielded_ball.fielded_by.is_infielder()
            && !ctx.fielded_ball.is_fly_catch
            && pickup_position.is_none()
        {
            let (defense, advance, throws) =
                plan_infield_grounder(ctx, outs_before, batting_side, rng)?;
            return Ok((defense, advance, throws, None));
        }
        let recovery_position = (catch_diagnostics.selection_path
            == FieldingSelectionPath::Covering)
            .then_some(ctx.fielded_ball.catch_position);
        let outfield = ctx.fielded_ball.fielded_by.is_outfielder();
        let _turn = crate::domain::resolver::outfield_turn::recovery(catch_diagnostics.waiting_time_sec);
        let (defense, advance, throws, plan) = if outfield && ctx.runners.base_mask() != 0 {
            let (defense, throws, running) = plan_outfield_hit(
                ctx,
                rng,
                batting_side,
                outs_before,
                extra_base_policy,
                audit_count,
            )?;
            let advance = running.resolve(&defense);
            (defense, advance, throws, Some(running))
        } else {
            let (defense, throws) =
                evaluate_defense_play_from(ctx, rng, pickup_position, recovery_position)?;
            let advance = Self::advance_batted_ball(ctx, ctx.runners, &defense, batting_side)?;
            if outfield {
                super::double_audit::record(
                    audit_count,
                    ctx,
                    batting_side,
                    &defense,
                    defense.defense_time,
                    throws,
                    &defense,
                );
            }
            (defense, advance, throws, None)
        };
        if outfield && !ctx.fielded_ball.is_fly_catch
            && let Some(attempt) = crate::domain::resolver::secondary_advance::try_third(
                ctx, &defense, &advance, throws, batting_side, catch_diagnostics.waiting_time_sec,
                extra_base_policy,
            )?
        {
            let running = OutfieldRunningPlan::continue_to_third(
                plan, attempt.batter, attempt.arrival, outs_before,
            );
            let result = running.resolve(&attempt.defense);
            return Ok((attempt.defense, result, attempt.throws, Some(running)));
        }
        Ok((defense, advance, throws, plan))
    }

    fn advance_batted_ball(
        ctx: &PlayContext,
        runners: &RunnersOnBase,
        defense: &DefensePlayResult,
        batting_side: RL,
    ) -> Result<RunnerAdvanceResult, GameError> {
        if ctx.fielded_ball.fielded_by.is_outfielder() {
            runners.after_outfield_hit(defense, batting_side)
        } else {
            runners.after_infield_grounder(defense, batting_side)
        }
    }

    fn try_right_field_first(
        &self,
        ctx: &PlayContext,
        batting_side: RL,
        diagnostics: FieldingCatchDiagnostics,
        original: &RunnerAdvanceResult,
    ) -> Result<Option<(DefensePlayResult, RunnerAdvanceResult)>, GameError> {
        let result = Self::right_field_first_outcome(
            ctx, batting_side, diagnostics, original, self.inning_state.out,
        )?;
        if result.is_some() {
            RIGHT_FIELD_FIRST_OUTS.set(RIGHT_FIELD_FIRST_OUTS.get().map(|outs| outs + 1));
        }
        Ok(result)
    }

    fn right_field_first_outcome(
        ctx: &PlayContext,
        batting_side: RL,
        diagnostics: FieldingCatchDiagnostics,
        original: &RunnerAdvanceResult,
        outs_before: u8,
    ) -> Result<Option<(DefensePlayResult, RunnerAdvanceResult)>, GameError> {
        if RIGHT_FIELD_FIRST_OUTS.get().is_none() {
            return Ok(None);
        }
        let ball = &ctx.fielded_ball.ball;
        if original.batting_result != BattingResult::Single
            || original.target_runner.is_some()
            || diagnostics.fielder_position != Position::RF
            || diagnostics.catch_type != CatchType::BounceCatch
            || diagnostics.error_type.is_some()
            || !(45.0..50.0).contains(&ball.launch_speed)
            || !(0.0..10.0).contains(&ball.launch_angle)
            || ball.trajectory() != TrajectoryType::Grounder
        {
            return Ok(None);
        }
        let Some(snapshot) = diagnostics.right_field_first_base else {
            return Ok(None);
        };
        let Some(first_baseman) = ctx.fielders.iter().find(|f| f.position == Position::FB) else {
            return Ok(None);
        };
        let ready = ctx.fielded_ball.time_to_field;
        let Some((ball_arrival, cover_duration)) = DefenseTimeCalculator::default()
            .right_field_first_clocks(ctx.try_catch_fielder, snapshot, ready)
        else {
            return Ok(None);
        };
        let runners = ctx.runners;
        let runner = runners.batter_runner_time_to(Base::First, true, batting_side)?;
        let defense_time = ball_arrival.max(ready + cover_duration);
        if !runner.is_finite() || defense_time > runner - RIGHT_FIELD_FIRST_MIN_MARGIN_SEC {
            return Ok(None);
        }
        let defense = DefensePlayResult {
            time_to_field: ready,
            throw_target_base: Base::First,
            play_type: PlayType::ForcePlay,
            final_fielder_id: first_baseman.id,
            final_fielder_position: Position::FB,
            cutoff_fielder_id: None,
            cutoff_fielder_position: None,
            defense_time,
        };
        let mut advance = runners.after_infield_grounder(&defense, batting_side)?;
        // A batter-runner putout at first for the third out cancels scoring.
        if outs_before + 1 >= MAX_OUT {
            advance.runs_scored = 0;
            advance.unsaved_runners = RunnersUnsaved::default();
        }
        Ok(Some((defense, advance)))
    }

    fn try_double_play(
        &mut self,
        ctx: &PlayContext,
        defense_play_result: &DefensePlayResult,
        runner_advance_result: &RunnerAdvanceResult,
        batting_side: RL,
    ) -> Result<Option<DoublePlayAttempt>, GameError> {
        if let Some((mut double_play_defense_play_result, ordinary)) = plan_double_play(
            ctx,
            defense_play_result,
            runner_advance_result,
            batting_side,
            self.rng.as_mut(),
        )? {
            if self.track_position_player_workload
                && double_play_defense_play_result.thrower_fielder_position != Position::P
            {
                self.game_result
                    .position_player_workloads
                    .entry(double_play_defense_play_result.thrower_fielder_id)
                    .or_default()
                    .fielding += 0.012;
            }
            info!("{:#?}", double_play_defense_play_result);

            let runners = &self.inning_state.runners;
            let thrower = find_fielder_by_position(
                ctx.fielders,
                double_play_defense_play_result.thrower_fielder_position,
            )?;
            let receiver = find_fielder_by_position(
                ctx.fielders,
                double_play_defense_play_result.final_fielder_position,
            )?;
            let leg = ThrowLeg::new(
                thrower,
                receiver,
                &defense_play_result.throw_target_base.polar_position(),
                &double_play_defense_play_result
                    .throw_target_base
                    .polar_position(),
            );
            self.replay_fielders.set(leg.thrower.position, leg.from);
            self.replay_fielders.set(leg.receiver.position, leg.to);
            let misplay = DefenseMisplay::sample(
                [Some(leg), None, None],
                ordinary.ruling,
                ordinary.play_type,
                leg.receiver,
                ordinary.target_runner.map(|_| -ordinary.time_difference),
                self.rng.as_mut(),
            );
            let mut actual = ordinary.clone();
            if let Some(misplay) = misplay {
                double_play_defense_play_result.defense_time += misplay.delay_sec();
                actual = runners.after_double_play(
                    &double_play_defense_play_result,
                    runner_advance_result,
                    batting_side,
                )?;
                if misplay.ball_is_loose()
                    && self.inning_state.out + u8::from(actual.ruling == Ruling::Out) < MAX_OUT
                {
                    actual.runs_scored = runners.advance_on_loose_throw(
                        &mut actual.unsaved_runners,
                        ordinary.unsaved_runners,
                        actual.defense_time,
                        0.0,
                        batting_side,
                    )?;
                }
            }
            info!("{:#?}", actual);

            self.game_result.add_player_fielding_from_double_play(
                self.count_seq,
                &double_play_defense_play_result,
                actual.play_type,
            );

            Ok(Some(DoublePlayAttempt {
                ordinary,
                actual,
                misplay,
            }))
        } else {
            Ok(None)
        }
    }

    fn commit_count_result(
        &mut self,
        pitcher_id: i64,
        batter_id: i64,
        ctx: &PlayContext,
        metrics: PlayerGameBattingMetrics,
        batting_result: BattingResult,
        point: u8,
        unsaved_runners: RunnersUnsaved,
    ) -> Result<(), GameError> {
        if self.track_position_player_workload {
            let bases = [Base::First, Base::Second, Base::Third];
            let before = self.inning_state.runners.current_runners();
            let after = bases.map(|base| unsaved_runners.runner_id_on(base));
            let work = &mut self.game_result.position_player_workloads;
            let mut scorers_left = point;
            for (index, base) in bases.into_iter().enumerate().rev() {
                if let Some(id) = before.runner_id_on(base) {
                    let advanced =
                        if let Some(next) = after.iter().position(|runner| *runner == Some(id)) {
                            next.saturating_sub(index)
                        } else if scorers_left > 0 {
                            scorers_left -= 1;
                            3 - index
                        } else {
                            1 // A retired runner still ran toward the next base.
                        };
                    if advanced > 0 {
                        work.entry(id).or_default().running += 0.012 * advanced as f64;
                    }
                }
            }
            let bases_run = after
                .iter()
                .position(|runner| *runner == Some(batter_id))
                .map_or(1, |base| base + 1);
            work.entry(batter_id).or_default().running += 0.012 * bases_run as f64;
        }
        self.inning_state
            .runners
            .commit_unsaved_runners(unsaved_runners);

        self.game_result.add_player_batting(
            self.count_seq,
            pitcher_id,
            batter_id,
            metrics,
            ctx.fielded_ball.ball,
            Some(ctx.fielded_ball.fielded_by),
            batting_result,
        );

        self.finish_plate_appearance();
        self.add_count(point);

        Ok(())
    }

    pub fn process_count(&mut self) -> Result<(), GameError> {
        self.process_count_with_execution_fatigue(PitchExecutionFatigue::default())
    }

    pub(crate) fn process_count_with_execution_fatigue(
        &mut self,
        fatigue: PitchExecutionFatigue,
    ) -> Result<(), GameError> {
        info!("new count started");

        let active_pitcher = self.current_pitcher()?;
        let pitcher_id = active_pitcher.id;
        let pitcher = active_pitcher.pitcher.clone();
        let mut active_batter = self.active_batter_for_count()?;
        self.apply_batter_fatigue(&mut active_batter);
        self.prepare_plate_appearance(active_batter.runner());
        self.update_baserunner_fatigue();
        self.inning_state.active_pitcher = Some(active_pitcher);

        for fielder in self.current_fielders() {
            self.replay_fielders
                .set(fielder.position, fielder.polar_position);
        }
        let pitches_before = self.game_result.player_pitchings.len();
        let result = match balk::sample(&pitcher, &self.inning_state.runners, self.rng.as_mut()) {
            Some(balk::Balk::InterruptedDelivery) => {
                self.record_balk(pitcher_id, active_batter.id, balk::Balk::InterruptedDelivery);
                Ok(())
            }
            Some(balk::Balk::NoStop) => {
                self.resolve_pending_balk(pitcher_id, active_batter.id, |game| {
                    game.deliver_pitch(pitcher_id, &pitcher, active_batter, fatigue)
                })
            }
            None => {
                if self.try_pickoff(pitcher_id, &pitcher)? {
                    return Ok(());
                }
                self.deliver_pitch(pitcher_id, &pitcher, active_batter, fatigue)
            }
        };
        self.inning_state.pickoffs_since_pitch = 0;
        if self.game_result.player_pitchings.len() > pitches_before {
            self.inning_state.runners.relax_pickoff_pressure();
        }
        result
    }

    fn deliver_pitch(
        &mut self,
        pitcher_id: i64,
        pitcher: &PitcherInfo,
        active_batter: ActiveBatter,
        fatigue: PitchExecutionFatigue,
    ) -> Result<(), GameError> {
        let batter_id = active_batter.id;
        let batter = active_batter.batter;

        let mut batting_selection=if self.batting_strategy_settings.decision_source==crate::domain::strategy::batting_strategy::BattingDecisionSource::PlayerAndManager {
            let situation=super::batting_personnel::BattingSituation {balls:self.inning_state.ball,strikes:self.inning_state.strike,outs:self.inning_state.out,
                runners:[Base::First,Base::Second,Base::Third].map(|base|self.inning_state.runners.has_runner_on(base))};
            let character=self.batter_characters.get(&batter_id).copied().ok_or_else(||GameError::BattingStrategy("missing player batting character".into()))?;
            let manager=if self.is_top(){self.away_manager.as_ref()}else{self.home_manager.as_ref()};
            Some(super::batting_personnel::select_batting_intent(batter_id,character,situation,manager).map_err(|s|GameError::BattingStrategy(s.into()))?)
        }else{None};

        let catcher = self.current_catcher()?.catcher;
        let (offense, defense) = if self.is_top() {
            (&self.away_manager, &self.home_manager)
        } else {
            (&self.home_manager, &self.away_manager)
        };
        let count = self.count_status()?;
        let previous_call = self.inning_state.previous_pitch_call;
        let pitchout_call = defense
            .as_ref()
            .map_or(PitchoutPolicy::default(), |manager| manager.pitchout_policy)
            .call(
                &self.inning_state.runners,
                count,
                previous_call,
                pitcher,
                batter.batting_side,
                self.rng.as_mut(),
            );
        let hit_and_run = offense.as_ref().is_some_and(|manager| {
            manager.hit_and_run_policy.calls_play(
                &self.inning_state.runners,
                self.inning_state.out,
                count,
                batter.bat_control,
                self.rng.as_mut(),
            )
        });
        let bunt_probability = self.offense_extra_base_policy().bunt_probability(
            self.inning_state.runners.base_mask(),
            self.inning_state.out,
            self.inning_state.strike,
        );
        let bunt = !hit_and_run && bunt_probability > 0.0 && self.rng.random() < bunt_probability;
        let steal = if bunt {
            None
        } else if hit_and_run {
            Some(HIT_AND_RUN_STEAL)
        } else {
            plan_steal(
                &self.inning_state.runners,
                self.inning_state.out,
                offense.as_ref().map(|manager| manager.steal_policy).unwrap_or_default(),
                pitcher,
                &catcher,
                self.rng.as_mut(),
            )
        };
        if hit_and_run
            && let Some(selection) = batting_selection.as_mut()
        {
            selection.instruction = super::batting_personnel::ManagerInstruction {
                strategy: BattingStrategy::PutBallInPlay,
                reason: super::batting_personnel::ManagerInstructionReason::HitAndRun,
            };
            selection.decision = decide_batting_intent(
                selection.instruction.strategy,
                selection.decision.preferences,
            );
        }
        let previous_call = previous_call.filter(|call| !call.target_zone.is_pitchout());
        let matchup_key = (batter_id, pitcher_id);
        let history = self.batter_pitch_history.get(&matchup_key);
        let empty_history = BatterPitchHistory::default();
        let prediction = self
            .batter_pitch_adaptation
            .learns_prediction()
            .then_some(history.unwrap_or(&empty_history));
        let score_diff = if self.is_top() {
            i16::from(self.home_total_point) - i16::from(self.away_total_point)
        } else {
            i16::from(self.away_total_point) - i16::from(self.home_total_point)
        };
        let strategy = select_pitching_strategy(&self.inning_state, self.inning_seq, score_diff);
        let pitch_call = if let Some(call) = pitchout_call {
            call
        } else {
            let mut pitcher_preferences =
                pitcher_preferences(pitcher.pitcher_character, &batter, count, previous_call);
            let mut catcher_preferences =
                catcher_preferences(catcher.calling_style, &batter, count, previous_call);
            scale_pitch_around_zero_two_edge(
                strategy,
                count,
                [&mut pitcher_preferences, &mut catcher_preferences],
            );
            let context = PitchEvaluationContext::new(pitcher, &batter, strategy, previous_call)
                .with_one_two_border_aims(self.pitch_border_1_2, count)
                .with_third_base_risk(
                    self.inning_state.runners.has_runner_on(Base::Third),
                    self.third_base_pitch_risk_weight,
                    self.pitch_location_settings.error_std_dev(pitcher.control)
                        * fatigue.location_error_scale(),
                );
            let context = if let Some(history) = prediction {
                context.with_batter_prediction(history, count)
            } else {
                context
            };
            let pitcher_proposals =
                context.pitcher_proposals(&pitcher_preferences, pitcher.pitch_skills.len(), 2);
            let catcher_proposals = context.catcher_proposals(&catcher_preferences, 4);
            let decision = negotiate_pitch_call(
                [&pitcher_proposals, &catcher_proposals],
                [&pitcher_preferences, &catcher_preferences],
                &context,
                0.5,
                Some(self.rng.as_mut()),
            )
            .ok_or(GameError::NoPitchCall)?;
            crate::domain::strategy::pitching_strategy::audit::record(
                pitcher_id,
                count,
                &context,
                [&pitcher_preferences, &catcher_preferences],
                [&pitcher_proposals, &catcher_proposals],
                decision,
            );
            decision.pitch_call
        };

        let hanging_pitch_effect = calculate_hanging_pitch_effect(self.rng.as_mut(), pitcher);

        let pitched_ball = create_pitch_for_call_with_execution(
            self.rng.as_mut(),
            pitcher,
            pitch_call,
            hanging_pitch_effect,
            self.base_four_seam_speed,
            self.pitch_location_settings,
            fatigue,
        )?;
        let expected_ball = create_expected_pitch(
            self.rng.as_mut(),
            pitcher,
            hanging_pitch_effect,
            self.base_four_seam_speed,
            prediction,
            previous_call.map(|call| call.pitch_type),
        )?;
        let pitch_familiarity = if self.batter_pitch_adaptation.learns_familiarity() {
            history.map_or(0.0, |history| history.familiarity(pitched_ball.pitch_type))
        } else {
            0.0
        };

        self.inning_state.previous_pitch_call = Some(pitch_call);

        let ball_movement = calculate_ball_movement(&pitched_ball);

        let matchup = MatchupContext {
            throw_side: pitcher.throw_side,
            batting_side: batter.batting_side,
        };

        let location_bias = calculate_location_bias(pitched_ball.actual_location);

        let observation = PitchTimingObservation {
            batting_eye_override: self.pitch_timing_eye_compression
                .map(|compression| compression.apply(batter.batting_eye)),
            pitch_familiarity,
            ..PitchTimingObservation::for_game(self.observe_pitch_timing)
        };
        let timing_correction = self
            .batting_timing_or_reference
            .and_then(|(reference, axes)| {
                let timing = batter.swing_timing();
                reference.select(
                    batter.batting_eye,
                    timing,
                    observation,
                    individual_swing_timing_rating(timing),
                    axes,
                )
            });
        let observation = match timing_correction {
            Some(TimingCorrection::Eye(eye)) => PitchTimingObservation {
                batting_eye_override: Some(eye),
                ..observation
            },
            _ => observation,
        };
        // Fork before either timing draw to reuse the same observation-noise samples.
        let trial_timings = intent_aim_audit::replay_pitch_timing(|trial| {
            let mut rng = self.rng.fork().ok_or(GameError::PairedContactRng)?;
            let observation = match trial {
                PitchTimingTrial::MedianEye(eye) => PitchTimingObservation {
                    batting_eye_override: Some(eye),
                    ..observation
                },
                PitchTimingTrial::CenteredEye { scale, rating_offset } => PitchTimingObservation {
                    batting_eye_override: Some(
                        PitchTimingEyeCompression { scale, rating_offset }.apply(batter.batting_eye)
                    ),
                    ..observation
                },
                PitchTimingTrial::ObservationNoiseFloorM(floor) => PitchTimingObservation {
                    position_noise_floor_m: floor,
                    ..observation
                },
            };
            Ok(calculate_pitch_offset_with_timing(
                rng.as_mut(),
                &pitched_ball,
                &expected_ball,
                &matchup,
                &location_bias,
                batter.batting_eye,
                self.base_four_seam_speed,
                observation,
            ).timing_offset_sec)
        })?;
        let joint_ability = batter_ability_audit::replay_joint_displacements(
            batter_id,
            &batter,
            observation,
            self.pitch_timing_eye_compression,
            |eye, observation| {
                let mut rng = self.rng.fork().ok_or(GameError::PairedContactRng)?;
                Ok(calculate_pitch_offset_with_timing(
                    rng.as_mut(), &pitched_ball, &expected_ball, &matchup, &location_bias,
                    eye, self.base_four_seam_speed, observation,
                ))
            },
        )?;
        let pitch_displacement = calculate_pitch_offset_with_timing(
            self.rng.as_mut(),
            &pitched_ball,
            &expected_ball,
            &matchup,
            &location_bias,
            batter.batting_eye,
            self.base_four_seam_speed,
            observation,
        );

        self.game_result.add_player_pitching(
            self.count_seq,
            pitcher_id,
            pitched_ball,
            ball_movement,
            location_bias,
            pitch_displacement,
        );

        let batting_factor = calculate_batting_factor(
            pitcher,
            &batter,
            pitched_ball.pitch_type,
            expected_ball.pitch_type,
            &pitched_ball.actual_location,
            &expected_ball.actual_location,
        );

        let mut swing_decision = calculate_swing_decision(
            batter.sample_plate_approach(self.rng.as_mut())?,
            self.count_status()?,
            pitched_ball.pitch_type,
            &batting_factor,
        );

        swing_decision.location_x = pitched_ball.actual_location.x;
        swing_decision.location_y = pitched_ball.actual_location.y;
        let decision_count_seq = self.count_seq;
        self.record_position_fatigue_pitch(batter_id, batter.swing_speed);
        let location_call = pitched_ball.actual_location.call(batter.batting_side);
        let swing_execution = if location_call == PitchResult::HitByPitch
            || (hit_and_run && location_call == PitchResult::WildPitch)
        {
            // Self-protection takes priority over an offensive sign.
            swing_decision.probability = 0.0;
            SwingExecution::Take
        } else if bunt {
            // Pull the bat back on pitches outside the zone.
            if location_call == PitchResult::Strike {
                swing_decision.probability = 1.0;
                SwingExecution::Swing
            } else {
                swing_decision.probability = 0.0;
                SwingExecution::Take
            }
        } else {
            if hit_and_run {
                // Let the batter protect the runner by expanding the offering zone.
                let contact_signal =
                    4.0 * (-0.75 * batting_factor.distance_from_zone_edge.max(0.0)).exp();
                swing_decision.approach_factor += contact_signal;
                swing_decision.score += contact_signal;
                swing_decision.probability = sigmoid(swing_decision.score);
            }
            select_swing_execution(self.rng.as_mut(), swing_decision.score)
        };
        swing_decision.swung = swing_execution == SwingExecution::Swing;
        if self.track_position_player_workload {
            let defense = if self.is_top() {
                &self.home_lineup
            } else {
                &self.away_lineup
            };
            let work = &mut self.game_result.position_player_workloads;
            for fielder in &defense.players {
                match fielder.fielding_position {
                    Some(Position::C) => work.entry(fielder.id).or_default().fielding += 0.0045,
                    Some(role) if role != Position::P => {
                        work.entry(fielder.id).or_default().fielding += 0.0018
                    }
                    _ => {}
                }
            }
            if swing_decision.swung {
                work.entry(batter_id).or_default().batting += 0.002;
            }
        }

        if swing_decision.swung && !bunt
            && let Some(selection) = batting_selection.as_mut()
        {
            count_intent_audit::select(decision_count_seq, selection);
        }
        let batting_intent_decision = || {
            batting_selection
                .as_ref()
                .map(|s| s.decision)
                .unwrap_or_else(|| {
                    let decision = self.batting_strategy_settings.decision(self.is_top(), batter_id);
                    if hit_and_run {
                        decide_batting_intent(BattingStrategy::PutBallInPlay, decision.preferences)
                    } else {
                        decision
                    }
                })
        };
        if swing_decision.count_status.is_strike_two() {
            intent_aim_audit::record_two_strike_pitch(
                decision_count_seq,
                batting_factor.distance_from_zone_edge,
                swing_decision.swung,
                || batting_intent_decision().selected_intent,
            );
        }

        if swing_execution == SwingExecution::Take {
            self.resolve_take(
                pitcher_id,
                batter_id,
                &pitched_ball,
                &batter,
                &catcher,
            );
        } else if bunt {
            self.resolve_bunt(pitcher_id, batter_id, &batter, &pitched_ball)?;
        } else {
            let batting_intent_decision = batting_intent_decision();
            let intent = batting_intent_decision.selected_intent;
            self.record_batter_ability_trials(
                &active_batter,
                pitched_ball,
                (&pitch_displacement, joint_ability.as_ref()),
                &batting_factor,
                intent,
                hit_and_run,
            )?;
            let mut swing_batter = batter;
            let mut evaluate = |batter: &BatterInfo| {
                self.evaluate_swing_contact(
                    batter,
                    (&pitched_ball, &expected_ball),
                    (&pitch_displacement, &trial_timings),
                    &batting_factor,
                    intent,
                )
            };
            let (swing_contact, paired_swing) = if let Some(TimingCorrection::SwingTiming(timing)) =
                timing_correction
            {
                swing_batter.swing_timing = Some(timing);
                with_swing_timing_execution_compression(None, || evaluate(&swing_batter))?
            } else {
                evaluate(&swing_batter)?
            };
            record_lift_swing(intent, swing_contact.adjusted_contact_type);

            if self.record_contact_states {
                let mut contact_state = crate::domain::shared::contact_state::build_contact_state(
                    decision_count_seq, &swing_batter, &pitched_ball, &swing_contact,
                );
                if let Some(state)=contact_state.state.as_mut() {
                    state.intent_batter=Some(crate::domain::shared::contact_state::IntentBatterContext {batter_id,is_top:self.is_top()});
                    state.batting_selection=batting_selection.clone();
                }
                crate::domain::shared::swing_prediction::attach_prediction(
                    &mut contact_state, &swing_batter, &pitched_ball, &expected_ball,
                );
                crate::domain::shared::observation_update::attach_observed_intent_plans(
                    &mut contact_state, self.game_result.id, batting_intent_decision,
                );
                crate::domain::shared::intent_execution_contact::attach_execution_contacts(&mut contact_state);
                crate::domain::shared::intent_collision_response::attach_collision_responses(&mut contact_state, &pitched_ball);
                self.game_result.player_contact_states.push(contact_state);
            }

            if hit_and_run {
                self.prepare_hit_and_run_head_start(pitched_ball.flight_time);
            }
            let swing_result = self.resolve_swing(
                pitcher_id,
                batter_id,
                &batter,
                pitched_ball,
                &swing_contact,
                paired_swing,
                intent,
            );
            self.inning_state.runners.hit_and_run_head_start = 0.0;
            swing_result?;
        };

        if hit_and_run
            && let Some(record) = self.inning.counts.last_mut()
            && record.seq == decision_count_seq
        {
            record.hit_and_run = true;
        }
        if let Some(attempt) = steal {
            self.resolve_steal(
                decision_count_seq,
                attempt,
                pitcher,
                &pitched_ball,
            )?;
        }

        if let Some(record) = self.game_result.player_battings.iter_mut()
            .rev().find(|record| record.count_seq == decision_count_seq) {
            if pitchout_call.is_none() {
                crate::domain::strategy::pitching_strategy::audit::record_outcome(
                    count,
                    strategy,
                    pitch_call.margin,
                    pitched_ball.actual_location,
                    swing_decision.swung,
                    record,
                );
            }
            record.swing_decision = Some(swing_decision);
        }

        if self.batter_pitch_adaptation != PitchAdaptationMode::Off
            && !pitched_ball.aim_zone.is_pitchout()
        {
            self.batter_pitch_history
                .entry(matchup_key)
                .or_default()
                .record(
                    pitched_ball.pitch_type,
                    previous_call.map(|call| call.pitch_type),
                );
        }
        Ok(())
    }

    fn resolve_take(
        &mut self,
        pitcher_id: i64,
        batter_id: i64,
        pitched_ball: &PitchedBall,
        batter: &BatterInfo,
        catcher: &CatcherInfo,
    ) {
        info!("Take");

        let location = pitched_ball.actual_location;
        let mut pitch_result = location.call(batter.batting_side);
        let hbp_avoided = (pitch_result == PitchResult::HitByPitch).then(|| {
            let probability = avoidance_probability(
                pitched_ball.flight_time,
                batter.batting_eye,
                location.x.abs() - BallLocation::BODY_EDGE_X,
            );
            self.rng.random() < probability
        });
        if hbp_avoided == Some(true) {
            pitch_result = PitchResult::Ball;
        }
        let catcher_blocked = if self.catcher_blocking
            && pitch_result == PitchResult::WildPitch
            && location.y < BallLocation::WILD_PITCH_LOW_Y
        {
            let blocked = self.rng.random()
                < low_pitch_block_probability(location, catcher.pitch_blocking);
            if blocked {
                pitch_result = PitchResult::Ball;
            }
            Some(blocked)
        } else {
            None
        };

        // A failure on a pitch an average catcher would usually stop is charged
        // to the catcher only when it caused additional runner advancement.
        let ball_four = self.inning_state.ball + 1 >= MAX_BALL;
        let catcher_passed_ball = catcher_blocked == Some(false)
            && low_pitch_block_probability(location, CatcherInfo::standard_pitch_blocking()) >= 0.5
            && loose_pitch_advances_runner(
                [Base::First, Base::Second, Base::Third]
                    .map(|base| self.inning_state.runners.has_runner_on(base)),
                ball_four,
            );

        let batting_result = match pitch_result {
            PitchResult::Ball if self.inning_state.ball + 1 >= MAX_BALL => BattingResult::Walk,
            PitchResult::WildPitch if self.inning_state.ball + 1 >= MAX_BALL => BattingResult::Walk,
            PitchResult::Strike if self.inning_state.strike + 1 >= MAX_STRIKE => {
                BattingResult::Strikeout
            }
            PitchResult::HitByPitch => BattingResult::HitByPitch,
            PitchResult::WildPitch => BattingResult::WildPitch,
            _ => BattingResult::Take,
        };

        self.game_result.add_player_batting(
            self.count_seq,
            pitcher_id,
            batter_id,
            PlayerGameBattingMetrics {
                hbp_avoided,
                catcher_blocked,
                catcher_passed_ball: catcher_passed_ball.then_some(true),
                ..Default::default()
            },
            BattedBall::default(),
            None,
            batting_result,
        );

        let point = match pitch_result {
            PitchResult::HitByPitch => self.resolve_walk(),
            PitchResult::WildPitch => self.resolve_wild_pitch(),
            PitchResult::Ball => self.add_ball(),
            PitchResult::Strike => {
                self.add_strike();
                0
            }
        };
        self.add_count(point);
    }

    fn prepare_hit_and_run_head_start(&mut self, flight_time: f64) {
        if let Some(runner) = self.inning_state.runners.runner_1st {
            self.inning_state.runners.hit_and_run_head_start =
                (flight_time + 0.30 - runner.skills.start_reaction.max(0.0)).clamp(0.0, 0.90);
        }
    }

    fn sample_swing_error(
        rng: &mut dyn RandomProvider,
        batter: &BatterInfo,
        location: &BallLocation,
        intent: BattedBallIntent,
    ) -> crate::domain::resolver::batting_resolver::SwingExecutionError {
        let mut error = calculate_swing_execution_error(rng, batter, location);
        let attack_delta_deg = LINE_DRIVE_ATTACK_DELTA_DEG.get();
        if intent == BattedBallIntent::LineDrive && attack_delta_deg != 0.0 {
            error.actual_attack_angle_deg += attack_delta_deg;
        }
        error
    }

    fn evaluate_swing_contact(
        &mut self,
        batter: &BatterInfo,
        (pitched_ball, expected_ball): (&PitchedBall, &PitchedBall),
        (pitch_displacement, trial_timings): (&PitchDisplacement, &[f64]),
        batting_factor: &BattingFactor,
        intent: BattedBallIntent,
    ) -> Result<(SwingContactResult, Option<PairedSwing>), GameError> {
        let displacement = adapt_to_pitch_at_count(
            pitch_displacement,
            batter,
            batting_factor,
            self.inning_state.strike,
        );

        let mut swing_error = Self::sample_swing_error(
            self.rng.as_mut(),
            batter,
            &pitched_ball.actual_location,
            intent,
        );

        self.record_intent_aim_trials(
            intent,
            batter,
            (*pitched_ball, *expected_ball),
            (pitch_displacement, trial_timings),
            batting_factor,
            &swing_error,
        )?;
        let vertical_contact_offset_m = intent_aim_offset_m(intent);
        if vertical_contact_offset_m != 0.0 {
            swing_error.additional_z_m += vertical_contact_offset_m;
        }
        // Use the same Z coordinate the baseline resolver records, including the intent offset.
        let baseline_z_m = displacement.vertical_offset_m + swing_error.additional_z_m;
        self.record_swing_speed_trials(batter, *pitched_ball, &displacement, &swing_error)?;
        let contact_policy_offset_m = vertical_contact_policy_offset_m(baseline_z_m, || {
            pre_trial_exit_speed_ms(batter, pitched_ball.speed, &displacement, &swing_error)
        });
        let paired_swing = PairedSwing::prepare(
            self.rng.as_ref(),
            batter,
            pitched_ball,
            &displacement,
            swing_error,
            baseline_z_m,
        )?;
        if contact_policy_offset_m != 0.0 {
            swing_error.additional_z_m += contact_policy_offset_m;
        }
        self.record_popup_zone(batter, *pitched_ball, &displacement, swing_error, intent)?;
        let contact = evaluate_swing_contact_at_pitch(
            self.rng.as_mut(),
            batter,
            pitched_ball.actual_location,
            &displacement,
            swing_error,
        );
        Ok((contact, paired_swing))
    }

    fn resolve_swing_miss(
        &mut self,
        pitcher_id: i64,
        batter_id: i64,
        contact: &SwingContactResult,
    ) {
        info!("SwungAndMiss");

        let batting_result = if self.inning_state.strike + 1 >= MAX_STRIKE {
            BattingResult::Strikeout
        } else {
            BattingResult::StrikeSwung
        };

        self.game_result.add_player_batting(
            self.count_seq,
            pitcher_id,
            batter_id,
            PlayerGameBattingMetrics::from_contact(contact),
            BattedBall::default(),
            None,
            batting_result,
        );
        self.add_strike();
        self.add_count(0);
    }

    fn resolve_swing(
        &mut self,
        pitcher_id: i64,
        batter_id: i64,
        batter: &BatterInfo,
        pitched_ball: PitchedBall,
        swing_contact: &SwingContactResult,
        paired_swing: Option<PairedSwing>,
        intent: BattedBallIntent,
    ) -> Result<(), GameError> {
        let alternative_flight = paired_swing
            .as_ref()
            .map(|pair| pair.launch(self.rng.as_ref(), batter, pitched_ball, &self.stadium))
            .transpose()?
            .flatten();
        let flight = launch_swing(
            self.rng.as_mut(),
            batter,
            pitched_ball,
            swing_contact,
            &self.stadium,
        )?;
        super::timing_scale_audit::record(
            batter,
            pitched_ball,
            swing_contact,
            &self.stadium,
            flight.as_ref().map(|(ball, metrics)| (ball, metrics)),
        );
        if intent == BattedBallIntent::ContactFirst {
            if let Some((ball, _)) = flight {
                contact_first_ev_audit::record_launch(self.count_seq, pitched_ball.speed, batter, swing_contact, &ball);
            }
            self.record_contact_first_ev_trials(pitcher_id, batter_id, batter.batting_side, swing_contact, flight)?;
        }

        let pair = paired_swing
            .filter(|_| {
                paired_contact::is_target(flight.as_ref().map(|(ball, _)| ball))
                    || paired_contact::is_target(alternative_flight.as_ref().map(|(ball, _)| ball))
            })
            .map(|pair| {
                pair.resolve_alternative(
                    self,
                    pitcher_id,
                    batter_id,
                    batter.batting_side,
                    [flight, alternative_flight],
                )
            })
            .transpose()?;

        if let Some((ball, metrics)) = flight.as_ref() {
            fence_play_audit::record(self, batter_id, ball, metrics);
        }
        let lift_play = airborne_lift_audit::prepare(
            self,
            pitcher_id,
            batter_id,
            batter.batting_side,
            swing_contact,
            flight,
        );
        let candidate_play = candidate_audit::prepare(
            self, pitcher_id, batter_id, batter.batting_side, swing_contact, flight,
        );
        let depth_play = outfield_depth_audit::prepare(
            self,
            pitcher_id,
            batter_id,
            batter.batting_side,
            swing_contact,
            flight,
        );
        let alignment_play = outfield_depth_audit::prepare_alignment(
            self,
            pitcher_id,
            batter_id,
            batter.batting_side,
            swing_contact,
            flight,
        );
        let center_depth_play = outfield_depth_audit::prepare_center_field_depth(
            self,
            pitcher_id,
            batter_id,
            batter.batting_side,
            swing_contact,
            flight,
        );
        let infield_play = infield_position_audit::prepare(
            self,
            pitcher_id,
            batter_id,
            batter.batting_side,
            swing_contact,
            flight,
        );
        let center_policy_play = flight
            .and_then(|_| CenterFieldDepthPolicyPlay::prepare(self, batter_id));
        let count_seq = self.count_seq;
        self.commit_swing(
            pitcher_id,
            batter_id,
            batter.batting_side,
            swing_contact,
            flight,
        )?;
        if let Some(pair) = pair {
            pair.record(self, count_seq, flight);
        }
        if let Some(play) = lift_play {
            play.record(self, count_seq);
        }
        if let Some(play) = candidate_play {
            play.record(self, count_seq);
        }
        if let Some(play) = depth_play {
            play.record(self, count_seq);
        }
        if let Some(play) = alignment_play {
            play.record(self, count_seq);
        }
        if let Some(play) = center_depth_play {
            play.record(self);
        }
        if let Some(play) = center_policy_play {
            play.record(self);
        }
        if let Some(play) = infield_play {
            play.record(self, count_seq);
        }
        Ok(())
    }

    fn commit_swing(
        &mut self,
        pitcher_id: i64,
        batter_id: i64,
        batting_side: RL,
        swing_contact: &SwingContactResult,
        flight: Option<(BattedBall, PlayerGameBattingMetrics)>,
    ) -> Result<(), GameError> {
        let Some((batted_ball, metrics)) = flight else {
            self.resolve_swing_miss(pitcher_id, batter_id, swing_contact);
            return Ok(());
        };

        info!("Batted Ball: {:#?}", batted_ball);

        match batted_ball.outbound_result {
            OutboundResult::Foul => {
                self.resolve_foul(pitcher_id, batter_id, metrics, &batted_ball);
                return Ok(());
            }
            OutboundResult::HomeRun => {
                self.resolve_homerun(pitcher_id, batter_id, metrics, &batted_ball);
                return Ok(());
            }
            OutboundResult::GroundRuleDouble => {
                if !self.try_ground_rule_double_catch(
                    pitcher_id,
                    batter_id,
                    metrics,
                    &batted_ball,
                )? {
                    self.resolve_ground_rule_double(pitcher_id, batter_id, metrics, &batted_ball);
                }
                return Ok(());
            }
            OutboundResult::InField => {}
        }

        self.resolve_ball_fielded(pitcher_id, batter_id, batting_side, metrics, batted_ball)
    }

    fn try_ground_rule_double_catch(
        &mut self,
        pitcher_id: i64,
        batter_id: i64,
        metrics: PlayerGameBattingMetrics,
        ball: &BattedBall,
    ) -> Result<bool, GameError> {
        let Some(first_bounce) = ball
            .first_bounce_time
            .filter(|_| GROUND_RULE_DOUBLE_CATCH_ENABLED.get())
        else {
            return Ok(false);
        };
        let Some(mut fielding_rng) = self.rng.fork() else {
            return Ok(false);
        };
        let fielders = self.current_fielders();
        let play = process_fielding(fielding_rng.as_mut(), &fielders, ball)?;
        let catch = play.diagnostics();
        if catch.catch_type != CatchType::DirectFly
            || catch.error_type.is_some()
            || catch.catch_time_sec >= first_bounce
        {
            return Ok(false);
        }

        // Commit fielding draws only when the catch takes effect.
        self.rng = fielding_rng;
        self.record_fielding_candidates(&play);
        let runners = self.inning_state.runners.clone();
        let fielded_ball = play.result().ball();
        let ctx = PlayContext {
            runners: &runners,
            fielders: &fielders,
            try_catch_fielder: play.result().fielder,
            fielded_ball: &fielded_ball,
        };
        self.resolve_fly_catch(pitcher_id, batter_id, metrics, &ctx, catch)?;
        Ok(true)
    }

    fn record_fielding_candidates(&mut self, play: &FieldPlayPlayResult<'_>) {
        for attempt in
            std::iter::once(&play.primary_interception).chain(play.covering_interception.iter())
        {
            self.replay_fielders.set(
                attempt.fielder.position,
                PolarPosition::new(attempt.catch_distance_m, attempt.catch_spray_angle_deg),
            );
        }
        if self.track_position_player_workload {
            let work = &mut self.game_result.position_player_workloads;
            for attempt in
                std::iter::once(&play.primary_interception).chain(play.covering_interception.iter())
            {
                if attempt.fielder.position != Position::P {
                    let target =
                        PolarPosition::new(attempt.catch_distance_m, attempt.catch_spray_angle_deg);
                    let distance =
                        calculate_polar_distance(&attempt.fielder.polar_position, &target);
                    work.entry(attempt.fielder.id).or_default().fielding += 0.0005 * distance;
                }
            }
        }
        let count_seq = self.count_seq;
        self.game_result
            .player_fielding_candidates
            .extend(play.candidate_diagnostics.iter().map(|diagnostics| {
                PlayerGameFieldingCandidate {
                    count_seq,
                    diagnostics: *diagnostics,
                }
            }));
    }

    fn resolve_ball_fielded(
        &mut self,
        pitcher_id: i64,
        batter_id: i64,
        batting_side: RL,
        metrics: PlayerGameBattingMetrics,
        batted_ball: BattedBall,
    ) -> Result<(), GameError> {
        let fielders = self.current_fielders();
        let field_play_result = process_fielding(self.rng.as_mut(), &fielders, &batted_ball)?;
        intent_aim_audit::record_infield(&batted_ball, &fielders, &field_play_result);
        // Save before any fly/foul early return can advance count_seq.
        self.record_fielding_candidates(&field_play_result);
        let mut catch_diagnostics = field_play_result.diagnostics();
        let fielder = field_play_result.result().fielder;
        let fielded_ball = field_play_result.result().ball();
        if fielder.position == Position::RF
            && catch_diagnostics.catch_type == CatchType::BounceCatch
            && catch_diagnostics.error_type.is_none()
        {
            catch_diagnostics.right_field_first_base =
                right_field_first_snapshot(&fielders, &fielded_ball);
        }


        info!("Fielded Ball: {:#?}", fielded_ball);

        let ctx = PlayContext {
            runners: &self.inning_state.runners.clone(),
            fielders: &fielders,
            try_catch_fielder: fielder,
            fielded_ball: &fielded_ball,
        };

        if fielded_ball.is_fly_catch {
            self.resolve_fly_catch(pitcher_id, batter_id, metrics, &ctx, catch_diagnostics)?;
            return Ok(());
        }

        if batted_ball.is_foul() {
            self.resolve_foul(pitcher_id, batter_id, metrics, &batted_ball);
            self.game_result.player_battings.last_mut().unwrap().fielding_misplays =
                fielding_scoring::dropped_foul(&field_play_result);
            return Ok(());
        }

        let replay_rng = if field_play_result.primary_interception.is_error()
            || field_play_result.result().is_error()
        {
            self.rng.fork()
        } else {
            None
        };
        let outs_before = self.inning_state.out;
        let extra_base_policy = self.offense_extra_base_policy();
        let _forecast = crate::domain::resolver::second_decision::for_count(
            self.count_seq,
            extra_base_policy,
            ctx.runners.batter_runner.map_or(ExtraBaseTendency::Balanced, |b| {
                b.skills.extra_base_tendency
            }),
        );
        let (mut defense_play_result, mut ordinary_first, mut throws, running_plan) =
            Self::resolve_ball_in_play(
                self.rng.as_mut(),
                &ctx,
                batting_side,
                outs_before,
                catch_diagnostics,
                extra_base_policy,
                Some(self.count_seq),
            )?;
        let right_field_first =
            self.try_right_field_first(&ctx, batting_side, catch_diagnostics, &ordinary_first)?;
        let was_right_field_first = right_field_first.is_some();
        if let Some((defense, advance)) = right_field_first {
            throws = [
                Some(ThrowLeg::new(
                    fielder,
                    find_fielder_by_position(ctx.fielders, defense.final_fielder_position)?,
                    &fielded_ball.catch_position,
                    &Base::First.polar_position(),
                )),
                None,
                None,
            ];
            defense_play_result = defense;
            ordinary_first = advance;
        }
        let first_misplay = DefenseMisplay::sample(
            throws,
            ordinary_first.ruling,
            defense_play_result.play_type,
            defense_play_result.putout_fielder(),
            ordinary_first
                .target_runner
                .map(|_| ordinary_first.runner_time - ordinary_first.defense_time),
            self.rng.as_mut(),
        );
        Self::record_throw_positions(
            &mut self.replay_fielders,
            &defense_play_result,
            throws,
            first_misplay,
        );
        let mut runner_advance_result = ordinary_first;
        if let Some(misplay) = first_misplay {
            let clean_defense_time = defense_play_result.defense_time;
            defense_play_result.defense_time += misplay.delay_sec();
            runner_advance_result = if was_right_field_first {
                ctx.runners
                    .after_infield_grounder(&defense_play_result, batting_side)?
            } else if let Some(plan) = running_plan {
                plan.resolve(&defense_play_result)
            } else if !misplay.ball_is_loose() && ctx.fielded_ball.fielded_by.is_outfielder() {
                ctx.runners.after_outfield_hit_with_plan_time(
                    &defense_play_result,
                    batting_side,
                    clean_defense_time,
                )?
            } else {
                Self::advance_batted_ball(&ctx, ctx.runners, &defense_play_result, batting_side)?
            };
            if misplay.ball_is_loose()
                && outs_before + u8::from(runner_advance_result.ruling == Ruling::Out) < MAX_OUT
            {
                runner_advance_result.runs_scored += ctx.runners.advance_on_loose_throw(
                    &mut runner_advance_result.unsaved_runners,
                    ordinary_first.unsaved_runners,
                    defense_play_result.defense_time,
                    0.0,
                    batting_side,
                )?;
            }
        }
        // A three-leg return has two different infield relays. The normal
        // fielding row has room for only the last one.
        let extra_relay = throws[1].filter(|_| {
            throws[2].is_some()
                && first_misplay.and_then(DefenseMisplay::failed_thrower)
                    != throws[0].map(|leg| leg.thrower)
        });
        if self.track_position_player_workload
            && defense_play_result.play_type != PlayType::CatchPlay
        {
            let work = &mut self.game_result.position_player_workloads;
            if fielder.position != Position::P {
                work.entry(fielder.id).or_default().fielding += 0.012;
            }
            if let Some(cutoff) = defense_play_result.cutoff_fielder_id {
                work.entry(cutoff).or_default().fielding += 0.012;
            }
            if let Some(leg) = extra_relay {
                work.entry(leg.thrower.fielder_id).or_default().fielding += 0.012;
            }
        }
        super::outfield_advance_audit::record(
            &ctx,
            self.game_result.id,
            self.count_seq,
            batting_side,
            &defense_play_result,
            &field_play_result,
            &runner_advance_result,
            running_plan,
        );
        let record_single_fielding = || {
            super::no_bounce_catch_audit::record(
                &fielders,
                &batted_ball,
                &field_play_result,
                runner_advance_result.batting_result,
            );
            super::low_line_drive_fielding_audit::record(
                &ctx,
                &field_play_result,
                batting_side,
                &runner_advance_result,
            );
        };
        super::infield_opportunity_audit::record(
            &ctx,
            &self.stadium,
            (self.game_result.id, self.count_seq),
            &defense_play_result,
            batting_side,
            catch_diagnostics,
            &field_play_result.candidate_diagnostics,
            runner_advance_result.batting_result,
            (metrics.hla_model_version == Some(2)).then_some(metrics.final_hla_deg),
        );
        self.game_result.add_player_fielding(
            self.count_seq,
            ctx.try_catch_fielder.position,
            &defense_play_result,
            catch_diagnostics,
        );
        if let Some(leg) = extra_relay {
            self.game_result.player_fieldings.push(super::game_stats::PlayerGameFielding {
                count_seq: self.count_seq,
                seq: 3,
                catch_diagnostics: None,
                catch_fielder_id: leg.thrower.fielder_id,
                catch_fielder_position: leg.thrower.position,
                cutoff_fielder_id: None,
                cutoff_fielder_position: None,
                final_fielder_id: Some(leg.receiver.fielder_id),
                final_fielder_position: Some(leg.receiver.position),
                time_to_field: defense_play_result.time_to_field,
                play_type: PlayType::CutOffPlay,
            });
        }
        let can_attempt_double_play = ctx.fielded_ball.fielded_by.is_infielder()
            && self.inning_state.can_double_play()
            && first_misplay.is_none();
        if runner_advance_result.ruling == Ruling::Out {
            self.inning_state.add_out();
        }
        let second_play = if can_attempt_double_play {
            self.try_double_play(
                &ctx,
                &defense_play_result,
                &runner_advance_result,
                batting_side,
            )?
        } else {
            None
        };
        if second_play.is_none() {
            record_single_fielding();
        };
        let ordinary = PlayOutcome::ground_ball(
            &ordinary_first,
            second_play.as_ref().map(|play| &play.ordinary),
            outs_before,
            ctx.runners,
        )?;
        let actual = PlayOutcome::ground_ball(
            &runner_advance_result,
            second_play.as_ref().map(|play| &play.actual),
            outs_before,
            ctx.runners,
        )?;
        // A third-out ruling can erase a run initially recorded on the first leg.
        runner_advance_result.runs_scored = actual.runs
            - second_play
                .as_ref()
                .map_or(0, |play| play.actual.runs_scored);
        self.game_result.add_player_running(
            self.count_seq,
            1,
            RunningEvent::GrounderPlay,
            &runner_advance_result,
        );
        if let Some(play) = &second_play {
            self.game_result.add_player_running_from_double_play(
                self.count_seq,
                2,
                &play.actual,
            );
            if play.actual.ruling == Ruling::Out {
                self.inning_state.add_out();
            }
        }
        let (graded_ordinary, mut misplays) = self.score_fielding_misplays(
            &field_play_result,
            &ctx,
            batting_side,
            outs_before,
            replay_rng.as_deref(),
            ordinary,
        );
        let defense_misplay = if let Some(misplay) = first_misplay {
            Some(misplay.score(
                ctx.runners,
                outs_before,
                ordinary,
                actual,
                defense_play_result.throw_target_base,
                false,
            ))
        } else {
            second_play.as_ref().and_then(|play| {
                play.misplay.map(|misplay| {
                    misplay.score(
                        ctx.runners,
                        outs_before,
                        ordinary,
                        actual,
                        play.actual.throw_target_base,
                        ordinary_first.ruling == Ruling::Out,
                    )
                })
            })
        };
        let mut batting_result = if graded_ordinary == ordinary.batting_result {
            actual.batting_result
        } else {
            graded_ordinary
        };
        if let Some(misplay) = defense_misplay {
            if graded_ordinary == ordinary.batting_result
                && let Some(effect) = &misplay.error
                && !effect.prevented_double_play
            {
                batting_result = fielding_scoring::score_batting_result(
                    ordinary.batting_result,
                    actual.batting_result,
                    !effect.missed_outs.is_empty(),
                );
            }
            misplays.get_or_insert_with(Vec::new).push(misplay);
        }
        self.commit_count_result(
            pitcher_id,
            batter_id,
            &ctx,
            metrics,
            batting_result,
            actual.runs,
            actual.runners,
        )?;
        self.game_result.player_battings.last_mut().unwrap().fielding_misplays = misplays;
        Ok(())
    }

    fn count_status(&self) -> Result<CountStatus, GameError> {
        let status = match (self.inning_state.ball, self.inning_state.strike) {
            (0, 0) => CountStatus::C00,
            (1, 0) => CountStatus::C10,
            (2, 0) => CountStatus::C20,
            (3, 0) => CountStatus::C30,
            (0, 1) => CountStatus::C01,
            (1, 1) => CountStatus::C11,
            (2, 1) => CountStatus::C21,
            (3, 1) => CountStatus::C31,
            (0, 2) => CountStatus::C02,
            (1, 2) => CountStatus::C12,
            (2, 2) => CountStatus::C22,
            (3, 2) => CountStatus::C32,
            _ => {
                return Err(GameError::InvalidCount {
                    balls: self.inning_state.ball,
                    strikes: self.inning_state.strike,
                });
            }
        };

        Ok(status)
    }

    fn add_ball(&mut self) -> u8 {
        if self.inning_state.ball < MAX_BALL {
            self.inning_state.ball += 1;
        }

        if self.inning_state.ball < MAX_BALL {
            return 0;
        }

        self.resolve_walk()
    }

    fn add_strike(&mut self) {
        if self.inning_state.strike < MAX_STRIKE {
            self.inning_state.strike += 1;
        }

        if self.inning_state.strike >= MAX_STRIKE {
            self.inning_state.add_out();
            self.finish_plate_appearance();
        }
    }

    fn add_count(&mut self, point: u8) {
        match self.inning_tb {
            TB::Top => self.away_total_point += point,
            TB::Bottom => self.home_total_point += point,
        };

        self.inning.add_count(Count {
            fielding_positions: Some(self.replay_fielders),
            hit_and_run: false,
            seq: self.count_seq,
            ball: self.inning_state.ball,
            strike: self.inning_state.strike,
            out: self.inning_state.out,
            point: point,
        });

        self.count_seq += 1;
    }

    pub fn finish_game(&mut self) {
        self.game_result.away_total_point = self.away_total_point;
        self.game_result.home_total_point = self.home_total_point;
        self.game_result
            .update_player_game_entry_at_game_end(self.count_seq);
    }
}

fn right_field_first_snapshot(
    fielders: &[ActiveFielder],
    ball: &FieldedBall,
) -> Option<RightFieldFirstBaseSnapshot> {
    fielders
        .iter()
        .find(|fielder| fielder.position == Position::FB)
        .map(|cover| RightFieldFirstBaseSnapshot {
            catch_position: ball.catch_position,
            cover_start: cover.polar_position,
            cover_prep_sec: cover.info.prep_time,
            cover_speed_ms: cover.info.running_speed,
        })
}

fn launch_swing(
    rng: &mut dyn RandomProvider,
    batter: &BatterInfo,
    pitched_ball: PitchedBall,
    contact: &SwingContactResult,
    stadium: &Stadium,
) -> Result<Option<(BattedBall, PlayerGameBattingMetrics)>, GameError> {
    if contact.adjusted_contact_type == SwingContactType::SwungAndMiss {
        Ok(None)
    } else {
        calculate_batted_ball_with_metrics(rng, batter, pitched_ball, contact, stadium).map(Some)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InningProgress {
    Ongoing,
    Over,
}

#[derive(Debug, Clone)]
pub struct InningState {
    pub runners: RunnersOnBase,
    pub ball: u8,
    pub strike: u8,
    pub out: u8,
    pub active_batter: Option<ActiveBatter>,
    pub active_pitcher: Option<ActivePitcher>,
    pub previous_pitch_call: Option<PitchCall>,
    pickoffs_since_pitch: u8,
}
impl InningState {
    pub fn new() -> InningState {
        InningState {
            runners: RunnersOnBase::default(),
            ball: 0,
            strike: 0,
            out: 0,
            active_batter: None,
            active_pitcher: None,
            previous_pitch_call: None,
            pickoffs_since_pitch: 0,
        }
    }

    pub fn inning_progress(&self) -> InningProgress {
        if self.out >= MAX_OUT {
            return InningProgress::Over;
        }

        InningProgress::Ongoing
    }

    pub fn allows_tagup(&self) -> bool {
        self.out <= 2
            && (self.runners.has_runner_on(Base::Third) || self.runners.has_runner_on(Base::Second))
    }

    pub fn can_double_play(&self) -> bool {
        self.out < 2 && self.runners.has_runner_on(Base::First)
    }

    pub fn in_play_score_chance(&self) -> bool {
        self.out < 2 && self.runners.has_runner_on(Base::Third)
    }

    pub fn add_out(&mut self) {
        self.out += 1;
    }
}

/// Lateral clearance for a pitch already inside the batter's standing area.
/// Initial tuning in seconds and metres. Eye affects recognition, not movement.
fn avoidance_probability(flight_s: f64, eye: f64, penetration: f64) -> f64 {
    const REACTION_S: f64 = 0.12;
    const ACCELERATION_M_S2: f64 = 6.0;
    const CLEARANCE_SPREAD_M: f64 = 0.035;
    let recognition_s = 0.23 - 0.025 * eye.tanh();
    let available_s = flight_s - recognition_s - REACTION_S;
    if available_s <= 0.0 {
        return 0.0;
    }
    let movement_m = 0.5 * ACCELERATION_M_S2 * available_s.powi(2);
    let required_m = penetration * StrikeZoneDimensions::default().half_width_m;
    sigmoid((movement_m - required_m) / CLEARANCE_SPREAD_M)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::resolver::pitching_resolver::create_pitch;
    use crate::domain::strategy::baserunning_strategy::{StealAttempt, StealKind};
    use crate::domain::test_support::{active_runner as runner, game_state};

    #[test]
    fn the_delivered_pitch_is_remembered_only_by_its_own_batter_and_pitcher_pair() {
        use crate::domain::random_provider::RealRng;
        let mut game = game_state();
        game.advance_half_inning().unwrap();
        game.rng = Box::new(RealRng::from_seed(42));
        game.batter_pitch_adaptation = PitchAdaptationMode::Both;
        let batter = game.active_batter_for_count().unwrap();
        let batter_id = batter.id;
        game.prepare_plate_appearance(batter.runner());
        let pitcher = game.current_pitcher().unwrap();

        assert!(game.batter_pitch_history.is_empty());
        game.deliver_pitch(pitcher.id, &pitcher.pitcher, batter, Default::default())
            .unwrap();
        let pitch = game.game_result.player_pitchings.last().unwrap().ball.pitch_type;
        let history = game.batter_pitch_history.get(&(batter_id, pitcher.id)).unwrap();
        assert_eq!(history.prediction_weight(pitch, 0.0), 1.0);
        assert_eq!(game.batter_pitch_history.len(), 1);
        game.advance_half_inning().unwrap();
        assert!(game.batter_pitch_history.contains_key(&(batter_id, pitcher.id)));
    }

    #[test]
    fn manager_calls_hit_and_run_on_a_live_pitch_and_resets_the_head_start() {
        use crate::domain::random_provider::RealRng;
        use crate::domain::shared::batting_personnel::{Manager, ManagerBattingPolicy};
        use crate::domain::strategy::baserunning_strategy::{HitAndRunPolicy, ManagerStealPolicy};
        let mut called = 0;
        let mut attempted_contact = 0;
        for seed in 1..=160 {
            let mut game = game_state();
            game.advance_half_inning().unwrap();
            game.rng = Box::new(RealRng::from_seed(seed));
            game.away_manager = Some(Manager {
                id: 1,
                name: "Manager".into(),
                batting_policy: ManagerBattingPolicy::SeekLineDrive,
                lineup_strategy: Default::default(),
                steal_policy: ManagerStealPolicy::Hold,
                extra_base_policy: Default::default(),
                hit_and_run_policy: HitAndRunPolicy::Selective,
                pitchout_policy: PitchoutPolicy::Off,
            });
            let mut active = game.active_batter_for_count().unwrap();
            active.batter.swing_speed = 32.0;
            active.batter.bat_control = 1.0;
            game.prepare_plate_appearance(active.runner());
            game.inning_state.ball = 1;
            game.inning_state.strike = 1;
            game.inning_state.runners.runner_1st = Some(runner(999));
            let pitcher = game.current_pitcher().unwrap();
            game.deliver_pitch(pitcher.id, &pitcher.pitcher, active, Default::default()).unwrap();
            let played = game.inning.counts.last().unwrap().hit_and_run;
            assert_eq!(game.inning_state.runners.hit_and_run_head_start, 0.0);
            let batting = game.game_result.player_battings.last().unwrap();
            if played {
                called += 1;
                attempted_contact += usize::from(batting.swing_decision.unwrap().swung);
                let stolen = game.game_result.player_runnings.iter().any(|running| {
                    running.event == RunningEvent::BaseSteal
                });
                assert_eq!(
                    stolen,
                    matches!(batting.result, BattingResult::Take | BattingResult::StrikeSwung),
                );
            }
        }
        assert!(called > 0 && attempted_contact > 0);
    }

    #[test]
    fn liner_retouch_uses_the_original_base_and_preserves_the_batting_out() {
        use crate::domain::random_provider::FixedRng;
        use crate::domain::shared::ball::FieldedBall;
        use crate::domain::test_support::default_fielders;

        for (outs, fielder, lead, draw, retouch_ruling) in [
            (0, Position::FB, 4.0, 0.5, Some(Ruling::Out)),
            (1, Position::SS, 8.0, 0.5, Some(Ruling::Out)),
            (0, Position::SS, 0.0, 0.5, None),
            (2, Position::FB, 4.0, 0.5, None),
            (0, Position::FB, 1.3, 0.0, Some(Ruling::Safe)),
        ] {
            let mut game = game_state();
            game.rng = Box::new(FixedRng::new(draw));
            game.advance_half_inning().unwrap();
            game.inning_state.out = outs;
            let mut first_runner = runner(20);
            first_runner.skills.lead_distance = lead;
            game.inning_state.runners.runner_1st = Some(first_runner);
            game.inning_state.runners.runner_3rd = Some(runner(30));
            game.prepare_plate_appearance(runner(2));

            let mut fielders = default_fielders();
            let first_base = Base::First.polar_position();
            let first_baseman = fielders
                .iter_mut()
                .find(|f| f.position == Position::FB)
                .unwrap();
            first_baseman.polar_position = first_base;
            let catch_position = if fielder == Position::FB {
                PolarPosition::new(first_base.distance + 1.4, first_base.angle)
            } else {
                Base::Second.polar_position()
            };
            let mut ball = BattedBall::default();
            ball.launch_angle = 15.0;
            let fielded_ball = FieldedBall {
                ball,
                fielded_by: fielder,
                catch_position,
                time_to_field: 0.5,
                is_fly_catch: true,
            };
            let runners = game.inning_state.runners.clone();
            let ctx = PlayContext {
                runners: &runners,
                fielders: &fielders,
                try_catch_fielder: find_fielder_by_position(&fielders, fielder).unwrap(),
                fielded_ball: &fielded_ball,
            };
            let catch = FieldingCatchDiagnostics {
                selection_path: FieldingSelectionPath::Interception,
                fielder_position: fielder,
                catch_type: CatchType::DirectFly,
                error_type: None,
                catch_time_sec: fielded_ball.time_to_field,
                catch_z_m: 1.0,
                catch_position: Some(catch_position),
                waiting_time_sec: 0.0,
                first_bounce_time: None,
                pickup: None,
                right_field_first_base: None,
            };
            let metrics = PlayerGameBattingMetrics::from_contact(&SwingContactResult::default());
            game.resolve_fly_catch(101, 2, metrics, &ctx, catch).unwrap();

            let second_out = retouch_ruling == Some(Ruling::Out);
            assert_eq!(game.inning.counts[0].out, outs + 1 + u8::from(second_out));
            assert_eq!(game.inning.counts[0].point, 0);
            assert_eq!(game.game_result.player_battings[0].result, BattingResult::Out);
            assert_eq!(
                game.inning_state.runners.current_runners().runner_id_on(Base::First),
                (!second_out).then_some(20),
            );
            assert_eq!(
                game.inning_state.runners.current_runners().runner_id_on(Base::Third),
                Some(30),
            );

            let running = &game.game_result.player_runnings;
            assert_eq!(running.len(), usize::from(retouch_ruling.is_some()));
            if let Some(ruling) = retouch_ruling {
                assert_eq!(running[0].event, RunningEvent::Retouch);
                assert_eq!(running[0].play_type, PlayType::RetouchPlay);
                assert_eq!(running[0].throw_target_base, Base::First);
                assert_eq!(running[0].ruling, ruling);
            }
            let fielding = &game.game_result.player_fieldings[0];
            assert_eq!(fielding.catch_fielder_position, fielder);
            assert_eq!(
                fielding.final_fielder_position,
                second_out.then_some(Position::FB),
            );
            if retouch_ruling == Some(Ruling::Safe) {
                let misplays = game.game_result.player_battings[0]
                    .fielding_misplays
                    .as_ref()
                    .unwrap();
                let effect = misplays[0].error.as_ref().unwrap();
                assert_eq!(effect.missed_outs, [20]);
                assert!(!effect.prevented_double_play);
            }
        }
    }

    #[test]
    fn grounder_double_play_can_end_the_inning_and_cancel_a_run() {
        for (outs_before, expected_outs, expected_runs, second_leg) in
            [(0, 2, 1, true), (1, 3, 0, true), (2, 3, 0, false)]
        {
            let mut game = game_state();
            game.advance_half_inning().unwrap();
            game.inning_state.out = outs_before;
            let mut lead = runner(20);
            lead.skills.speed = 6.0;
            game.inning_state.runners.runner_1st = Some(lead);
            game.inning_state.runners.runner_3rd = Some(runner(30));
            let mut batter = runner(2);
            batter.skills.speed = 5.0;
            game.prepare_plate_appearance(batter);
            let ball = BattedBall::new(
                47.3,
                0.75,
                37.7,
                -13.6,
                1.18,
                Some(PolarPosition::new(22.3, -13.6)),
                Some(0.50),
                None,
                None,
                OutboundResult::InField,
            );
            let metrics = PlayerGameBattingMetrics::from_contact(&SwingContactResult::default());
            game.resolve_ball_fielded(101, 2, RL::Left, metrics, ball)
                .unwrap();
            assert_eq!(
                game.inning.counts[0].out, expected_outs,
                "{:?}",
                game.game_result.player_runnings
            );
            assert_eq!(game.inning.counts[0].point, expected_runs);
            assert_eq!(
                game.game_result.player_runnings.len(),
                if second_leg { 2 } else { 1 }
            );
            assert_eq!(
                game.game_result.player_battings[0].result == BattingResult::DoublePlay,
                second_leg,
            );
            if second_leg {
                let plays = &game.game_result.player_runnings;
                assert_eq!(plays[0].runs_scored, expected_runs);
                assert_eq!(plays[1].throw_target_base, Base::First);
                assert_eq!(plays[1].ruling, Ruling::Out);
            }
        }
    }

    fn resolve_batted_ball_for_trial(ball: BattedBall, rng: Box<dyn RandomProvider>) -> GameState {
        let mut game = game_state();
        game.rng = rng;
        game.advance_half_inning().unwrap();
        game.inning_state.out = 2;
        game.inning_state.runners.runner_3rd = Some(runner(30));
        game.prepare_plate_appearance(runner(2));
        let contact = SwingContactResult::default();
        let metrics = PlayerGameBattingMetrics::from_contact(&contact);
        game.commit_swing(101, 2, RL::Right, &contact, Some((ball, metrics)))
            .unwrap();
        game
    }

    fn ground_rule_double_for_trial() -> BattedBall {
        let mut ball = BattedBall::new(
            46.0,
            20.0,
            120.0,
            0.0,
            4.0,
            Some(PolarPosition::new(95.0, 0.0)),
            Some(3.3),
            None,
            None,
            OutboundResult::GroundRuleDouble,
        );
        ball.max_height = 12.0;
        ball
    }

    #[test]
    fn ground_rule_double_prioritizes_a_clean_catch_on_the_third_out_by_default() {
        use crate::domain::random_provider::FixedRng;

        let ball = ground_rule_double_for_trial();
        let off = with_ground_rule_double_catch_trial(false, || {
            resolve_batted_ball_for_trial(ball, Box::new(FixedRng::new(0.5)))
        });
        assert_eq!(
            off.game_result.player_battings[0].result,
            BattingResult::Double
        );
        assert_eq!(off.away_total_point, 1);
        assert!(off.inning_state.runners.has_runner_on(Base::Second));

        let on = resolve_batted_ball_for_trial(ball, Box::new(FixedRng::new(0.5)));
        assert_eq!(on.game_result.player_battings[0].result, BattingResult::Out);
        assert_eq!(
            on.game_result.player_battings[0].ball.outbound_result,
            OutboundResult::GroundRuleDouble
        );
        assert_eq!(on.inning_state.out, 3);
        assert_eq!(on.away_total_point, 0);
        assert!(!on.inning_state.runners.has_runner_on(Base::Second));
        let fielding = &on.game_result.player_fieldings[0];
        let catch = fielding.catch_diagnostics.unwrap();
        assert_eq!(catch.catch_type, CatchType::DirectFly);
        assert!(catch.error_type.is_none());
        assert!(catch.catch_time_sec < ball.first_bounce_time.unwrap());
        assert!(
            on.game_result
                .player_fielding_candidates
                .iter()
                .any(|row| row.diagnostics.selected)
        );
        assert!(on.game_result.player_runnings.is_empty());
    }

    #[test]
    fn ground_rule_double_trial_preserves_awards_and_rng_without_a_clean_catch() {
        use crate::domain::random_provider::{FixedRng, RealRng};

        let ball = ground_rule_double_for_trial();
        let error = resolve_batted_ball_for_trial(ball, Box::new(FixedRng::new(0.0)));
        assert_eq!(
            error.game_result.player_battings[0].result,
            BattingResult::Double
        );
        assert!(error.game_result.player_fieldings.is_empty());

        let mut early_bounce = ball;
        early_bounce.first_bounce_time = Some(0.05);
        let mut off = with_ground_rule_double_catch_trial(false, || {
            resolve_batted_ball_for_trial(early_bounce, Box::new(RealRng::from_seed(113)))
        });
        let mut on = resolve_batted_ball_for_trial(early_bounce, Box::new(RealRng::from_seed(113)));
        assert_eq!(
            on.game_result.player_battings[0].result,
            BattingResult::Double
        );
        assert_eq!(
            serde_json::to_value(&off.game_result).unwrap(),
            serde_json::to_value(&on.game_result).unwrap()
        );
        assert_eq!(off.rng.random(), on.rng.random());

        let mut home_run = ball;
        home_run.first_bounce_time = None;
        home_run.first_bounce_position = None;
        home_run.outbound_result = OutboundResult::HomeRun;
        let home_run = resolve_batted_ball_for_trial(home_run, Box::new(FixedRng::new(0.5)));
        assert_eq!(
            home_run.game_result.player_battings[0].result,
            BattingResult::HomeRun
        );
        assert_eq!(home_run.away_total_point, 2);
    }

    #[test]
    fn vertical_contact_trial_shifts_the_first_swing_and_restores_seeded_games() {
        use crate::domain::{
            game_service::simulate_game, random_provider::RealRng, test_support::game_schedule,
        };
        let mut schedule = game_schedule();
        schedule.max_inning = 3;
        for player in schedule
            .away_team
            .players
            .iter_mut()
            .chain(&mut schedule.home_team.players)
        {
            if let Some(batter) = player.offense_skills.batter.as_mut() {
                batter.swing_speed = 32.0;
            }
            if let Some(pitcher) = player.defense_skills.pitcher.as_mut() {
                for (index, pitch) in pitcher.pitch_skills.iter_mut().enumerate() {
                    pitch.velocity = if index == 0 { 1.0 } else { 0.92 };
                    pitch.spin_rate = 1.0;
                }
            }
        }
        let run = || {
            simulate_game(
                schedule.clone(),
                Box::new(RealRng::from_seed(7)),
                BattingStrategySettings::player_driven(),
                Some(10_000),
                false,
            )
            .unwrap()
        };
        let ordinary = run();
        let (control, lifted) = with_vertical_contact_trial(4, || {
            (with_vertical_contact_trial(0, run), run())
        });
        let first_swing = |game: &GameResult| {
            game.player_battings
                .iter()
                .find_map(|b| Some((b.count_seq, b.contact_offset_x_m?, b.contact_offset_z_m?)))
                .expect("seeded game should contain a swing")
        };
        let (count, x, z) = first_swing(&control);
        let (lifted_count, lifted_x, lifted_z) = first_swing(&lifted);
        assert_eq!(count, lifted_count);
        assert_eq!(x, lifted_x);
        assert!((lifted_z - z - 0.004).abs() < 1e-12);
        let ordinary = serde_json::to_vec(&ordinary).unwrap();
        let explicitly_enabled = with_vertical_contact_window_ev_trial(run);
        assert!(ordinary == serde_json::to_vec(&explicitly_enabled).unwrap());
        assert!(ordinary != serde_json::to_vec(&control).unwrap());
        assert!(ordinary == serde_json::to_vec(&run()).unwrap());
    }

    #[test]
    fn vertical_contact_window_is_half_open_and_scoped() {
        let unused_speed = || panic!("unexpected pre-trial exit-speed calculation");
        with_vertical_contact_trial(4, || {
            with_vertical_contact_window_trial(4, || {
                for outside in [0.00999, 0.030, 0.031, f64::NAN] {
                    assert_eq!(vertical_contact_policy_offset_m(outside, unused_speed), 0.0);
                }
                for inside in [0.010, 0.020, 0.02999] {
                    assert_eq!(vertical_contact_policy_offset_m(inside, unused_speed), 0.004);
                }
            });
            with_vertical_contact_window_ev_trial(|| {
                assert_eq!(vertical_contact_policy_offset_m(0.030, unused_speed), 0.0);
                assert_eq!(vertical_contact_policy_offset_m(0.010, || Some(47.49)), 0.002);
                assert_eq!(vertical_contact_policy_offset_m(0.020, || Some(47.5)), 0.004);
                assert_eq!(vertical_contact_policy_offset_m(0.020, || None), 0.004);
            });
            assert_eq!(vertical_contact_policy_offset_m(0.030, unused_speed), 0.004);
        });
        assert_eq!(vertical_contact_policy_offset_m(0.030, unused_speed), 0.0);
        assert_eq!(vertical_contact_policy_offset_m(0.010, || Some(47.49)), 0.002);
        assert_eq!(vertical_contact_policy_offset_m(0.020, || Some(47.5)), 0.004);
        assert_eq!(vertical_contact_policy_offset_m(0.020, || None), 0.004);
        with_vertical_contact_trial(0, || {
            assert_eq!(vertical_contact_policy_offset_m(0.020, unused_speed), 0.0);
        });
    }

    #[test]
    fn line_drive_lift_defaults_to_twenty_mm_and_restores_scope() {
        use BattedBallIntent::{ContactFirst, LineDrive};
        assert_eq!(intent_aim_offset_m(LineDrive), 0.020);
        assert_eq!(intent_aim_offset_m(ContactFirst), 0.0);
        let (_, stats) = with_line_drive_lift_trial(15, || {
            assert_eq!(intent_aim_offset_m(LineDrive), 0.015);
            assert_eq!(intent_aim_offset_m(ContactFirst), 0.0);
            record_lift_swing(LineDrive, SwingContactType::SwungAndMiss);
            record_lift_swing(ContactFirst, SwingContactType::SolidContact);
            let (_, control) = with_line_drive_lift_trial(0, || {
                assert_eq!(intent_aim_offset_m(LineDrive), 0.0);
                record_lift_swing(LineDrive, SwingContactType::SolidContact);
            });
            assert_eq!(
                (control.swings, control.line_drive_swings, control.whiffs),
                (1, 1, 0)
            );
            assert_eq!(intent_aim_offset_m(LineDrive), 0.015);
        });
        assert_eq!((stats.swings, stats.whiffs), (2, 1));
        assert_eq!((stats.line_drive_swings, stats.line_drive_whiffs), (1, 1));
        assert_eq!(intent_aim_offset_m(LineDrive), 0.020);
    }

    fn assert_no_runners(inning_state: &InningState) {
        assert!(inning_state.runners.batter_runner.is_none());
        assert!(inning_state.active_batter.is_none());
        assert!(!inning_state.runners.has_runner_on(Base::First));
        assert!(!inning_state.runners.has_runner_on(Base::Second));
        assert!(!inning_state.runners.has_runner_on(Base::Third));
    }

    #[test]
    fn right_field_first_trial_uses_cover_margin_and_cancels_third_out_run() {
        use crate::domain::resolver::fielding_physics::FieldingSelectionPath;
        use crate::domain::shared::ball::FieldedBall;
        use crate::domain::test_support::active_fielder;

        let mut game = game_state();
        game.inning_state.out = 2;
        game.inning_state.runners.batter_runner = Some(runner(99));
        game.inning_state.runners.runner_3rd = Some(runner(30));
        let fielders = [
            active_fielder(Position::RF, 70.0, 30.0),
            active_fielder(Position::FB, 35.0, 33.0),
        ];
        let catch_position = Base::First.polar_position();
        let mut ball = BattedBall::default();
        ball.launch_speed = 47.0;
        ball.launch_angle = 5.0;
        let fielded_ball = FieldedBall {
            ball,
            fielded_by: Position::RF,
            catch_position,
            time_to_field: 1.0,
            is_fly_catch: false,
        };
        let ctx = PlayContext {
            runners: &game.inning_state.runners,
            fielders: &fielders,
            try_catch_fielder: &fielders[0],
            fielded_ball: &fielded_ball,
        };
        let mut diagnostics = FieldingCatchDiagnostics {
            selection_path: FieldingSelectionPath::Interception,
            fielder_position: Position::RF,
            catch_type: CatchType::BounceCatch,
            error_type: None,
            catch_time_sec: 1.0,
            catch_z_m: 0.0,
            catch_position: None,
            waiting_time_sec: 0.0,
            first_bounce_time: Some(0.5),
            pickup: None,
            right_field_first_base: Some(RightFieldFirstBaseSnapshot {
                catch_position,
                cover_start: catch_position,
                cover_prep_sec: 0.5,
                cover_speed_ms: 7.0,
            }),
        };
        let mut original = RunnerAdvanceResult {
            defense_time: 4.0,
            runner_time: 0.0,
            time_difference: 4.0,
            throw_target_base: Base::Second,
            target_runner: None,
            play_type: PlayType::TouchPlay,
            ruling: Ruling::Safe,
            batting_result: BattingResult::Single,
            runs_scored: 1,
            unsaved_runners: RunnersUnsaved::default(),
        };
        let trial = |d, r: RunnerAdvanceResult| {
            game.try_right_field_first(&ctx, RL::Right, d, &r).unwrap()
        };
        assert!(trial(diagnostics, original).is_none());
        let (result, count) = with_right_field_first_trial(|| trial(diagnostics, original));
        let (defense, advance) = result.unwrap();
        assert_eq!(count, 1);
        let (replay, count) = with_right_field_first_trial(|| {
            GameState::right_field_first_outcome(&ctx, RL::Right, diagnostics, &original, 2)
                .unwrap()
        });
        assert_eq!(replay.unwrap().1.ruling, Ruling::Out);
        assert_eq!(count, 0);
        assert_eq!(defense.throw_target_base, Base::First);
        assert_eq!(defense.final_fielder_id, fielders[1].id);
        assert_eq!(advance.target_runner.unwrap().id, 99);
        assert_eq!(advance.ruling, Ruling::Out);
        assert_eq!(advance.batting_result, BattingResult::Out);
        assert_eq!(advance.runs_scored, 0);
        assert!(advance.unsaved_runners.runner_1st.is_none());
        assert!(trial(diagnostics, original).is_none());

        original.target_runner = Some(runner(30));
        assert!(with_right_field_first_trial(|| trial(diagnostics, original)).0.is_none());
        original.target_runner = None;
        diagnostics.right_field_first_base.as_mut().unwrap().cover_prep_sec =
            advance.runner_time - fielded_ball.time_to_field - 0.125;
        assert!(with_right_field_first_trial(|| trial(diagnostics, original)).0.is_none());
    }

    #[test]
    fn new_initializes_game_before_first_inning() {
        let game = game_state();

        assert_eq!(game.inning_seq, 0);
        assert_eq!(game.inning_tb, TB::Bottom);
        assert_eq!(game.away_total_point, 0);
        assert_eq!(game.home_total_point, 0);
        assert_eq!(game.away_lineup.players.len(), 10);
        assert_eq!(game.home_lineup.players.len(), 10);
        assert_eq!(game.away_lineup.batters().len(), 9);
        assert_eq!(game.home_lineup.batters().len(), 9);
        assert_eq!(game.away_lineup.fielders().len(), 9);
        assert_eq!(game.home_lineup.fielders().len(), 9);
        assert_eq!(game.away_lineup.current_index, 0);
        assert_eq!(game.home_lineup.current_index, 0);
    }

    #[test]
    fn advance_half_inning_cycles_top_and_bottom() {
        let mut game = game_state();

        game.advance_half_inning().unwrap();
        assert_eq!(game.inning.seq, 1);
        assert_eq!(game.inning.tb, TB::Top);
        assert!(game.inning.counts.is_empty());
        assert_no_runners(&game.inning_state);
        assert_eq!(game.inning_state.out, 0);

        game.inning_state.add_out();
        game.advance_half_inning().unwrap();
        assert_eq!(game.inning.seq, 1);
        assert_eq!(game.inning.tb, TB::Bottom);
        assert_no_runners(&game.inning_state);
        assert_eq!(game.inning_state.out, 0);

        game.advance_half_inning().unwrap();
        assert_eq!(game.inning.seq, 2);
        assert_eq!(game.inning.tb, TB::Top);
    }

    #[test]
    fn process_count_records_count_for_current_batting_team() {
        let mut game = game_state();

        game.advance_half_inning().unwrap();
        let away_batter_id = game.away_lineup.batters()[0].id;
        game.process_count().unwrap();

        assert_eq!(game.count_seq, 2);
        assert_eq!(game.inning.counts.len(), 1);
        assert_eq!(game.inning.counts[0].seq, 1);
        assert_eq!(game.away_lineup.current_index, 1);
        assert_eq!(game.home_lineup.current_index, 0);
        assert_eq!(
            game.game_result.player_battings.last().unwrap().batter_id,
            away_batter_id
        );
        if let Some(active_batter) = &game.inning_state.active_batter {
            assert_eq!(active_batter.id, away_batter_id);
        }

        game.advance_half_inning().unwrap();
        let home_batter_id = game.home_lineup.batters()[0].id;
        game.process_count().unwrap();

        assert_eq!(game.count_seq, 3);
        assert_eq!(game.inning.counts.len(), 1);
        assert_eq!(game.inning.counts[0].seq, 2);
        assert_eq!(game.away_lineup.current_index, 1);
        assert_eq!(game.home_lineup.current_index, 1);
        assert_eq!(
            game.game_result.player_battings.last().unwrap().batter_id,
            home_batter_id
        );
        if let Some(active_batter) = &game.inning_state.active_batter {
            assert_eq!(active_batter.id, home_batter_id);
        }
    }

    #[test]
    fn current_batter_uses_correct_lineup_and_wraps_after_nine_batters() {
        let mut game = game_state();

        game.advance_half_inning().unwrap();
        for expected_id in 2..=10 {
            assert_eq!(game.current_batter().unwrap().id, expected_id as i64);
        }
        assert_eq!(game.current_batter().unwrap().id, 2);

        game.advance_half_inning().unwrap();
        assert_eq!(game.current_batter().unwrap().id, 102);
    }

    #[test]
    fn active_batter_for_count_reuses_batter_until_plate_appearance_finishes() {
        let mut game = game_state();

        game.advance_half_inning().unwrap();

        let first_batter = game.active_batter_for_count().unwrap();
        assert_eq!(first_batter.id, 2);
        assert_eq!(game.away_lineup.current_index, 1);

        let same_batter = game.active_batter_for_count().unwrap();
        assert_eq!(same_batter.id, 2);
        assert_eq!(game.away_lineup.current_index, 1);

        game.finish_plate_appearance();

        let next_batter = game.active_batter_for_count().unwrap();
        assert_eq!(next_batter.id, 3);
        assert_eq!(game.away_lineup.current_index, 2);
    }

    #[test]
    fn full_count_in_play_does_not_give_next_batter_a_one_pitch_strikeout_or_walk() {
        for strike in [true, false] {
            let mut game = game_state();
            game.advance_half_inning().unwrap();
            let batter = game.active_batter_for_count().unwrap();
            game.inning_state.ball = 3;
            game.inning_state.strike = 2;
            game.resolve_ground_rule_double(
                1,
                batter.id,
                Default::default(),
                &ground_rule_double_for_trial(),
            );

            let next = game.active_batter_for_count().unwrap();
            if strike {
                game.add_strike();
            } else {
                game.add_ball();
            }
            assert_eq!(game.inning_state.out, 0);
            assert_eq!(game.inning_state.active_batter.as_ref().unwrap().id, next.id);
            assert_eq!(game.inning_state.ball, u8::from(!strike));
            assert_eq!(game.inning_state.strike, u8::from(strike));
            let recorded = game.inning.counts.last().unwrap();
            assert_eq!((recorded.ball, recorded.strike), (0, 0));
        }
    }

    #[test]
    fn add_strike_increments_strike_without_finishing_plate_appearance() {
        let mut game = game_state();
        game.advance_half_inning().unwrap();
        let batter = game.active_batter_for_count().unwrap();
        game.prepare_plate_appearance(batter.runner());
        game.inning_state.ball = 2;

        game.add_strike();

        assert_eq!(game.inning_state.ball, 2);
        assert_eq!(game.inning_state.strike, 1);
        assert_eq!(game.inning_state.out, 0);
        assert_eq!(game.inning_state.active_batter.unwrap().id, batter.id);
        assert!(game.inning_state.runners.batter_runner.is_some());
    }

    #[test]
    fn add_strike_records_out_and_resets_plate_appearance_on_third_strike() {
        let mut game = game_state();
        game.advance_half_inning().unwrap();
        let batter = game.active_batter_for_count().unwrap();
        game.prepare_plate_appearance(batter.runner());
        game.inning_state.ball = 3;
        game.inning_state.strike = MAX_STRIKE - 1;

        game.add_strike();

        assert_eq!(game.inning_state.ball, 0);
        assert_eq!(game.inning_state.strike, 0);
        assert_eq!(game.inning_state.out, 1);
        assert_no_runners(&game.inning_state);
    }

    #[test]
    fn add_ball_increments_ball_without_finishing_plate_appearance() {
        let mut game = game_state();
        game.advance_half_inning().unwrap();
        let batter = game.active_batter_for_count().unwrap();
        game.prepare_plate_appearance(batter.runner());
        game.inning_state.ball = 2;
        game.inning_state.strike = 2;

        let point = game.add_ball();

        assert_eq!(point, 0);
        assert_eq!(game.inning_state.ball, 3);
        assert_eq!(game.inning_state.strike, 2);
        assert_eq!(game.inning_state.out, 0);
        assert_eq!(game.inning_state.active_batter.unwrap().id, batter.id);
        assert!(game.inning_state.runners.batter_runner.is_some());
    }

    #[test]
    fn add_ball_walks_batter_and_resets_plate_appearance_on_fourth_ball() {
        let mut game = game_state();
        game.advance_half_inning().unwrap();
        let batter = game.active_batter_for_count().unwrap();
        game.prepare_plate_appearance(batter.runner());
        game.inning_state.ball = MAX_BALL - 1;
        game.inning_state.strike = 2;
        game.inning_state.runners.runner_2nd = Some(runner(20));

        let point = game.add_ball();

        assert_eq!(point, 0);
        assert_eq!(game.inning_state.ball, 0);
        assert_eq!(game.inning_state.strike, 0);
        assert_eq!(game.inning_state.out, 0);
        assert!(game.inning_state.active_batter.is_none());
        assert!(game.inning_state.runners.batter_runner.is_none());
        assert_eq!(game.inning_state.runners.runner_1st.unwrap().id, batter.id);
        assert_eq!(game.inning_state.runners.runner_2nd.unwrap().id, 20);
        assert!(game.inning_state.runners.runner_3rd.is_none());
    }

    #[test]
    fn add_ball_forces_runners_and_scores_when_bases_are_loaded() {
        let mut game = game_state();
        game.advance_half_inning().unwrap();
        let batter = game.active_batter_for_count().unwrap();
        game.prepare_plate_appearance(batter.runner());
        game.inning_state.ball = MAX_BALL - 1;
        game.inning_state.runners.runner_1st = Some(runner(10));
        game.inning_state.runners.runner_2nd = Some(runner(20));
        game.inning_state.runners.runner_3rd = Some(runner(30));

        let point = game.add_ball();

        assert_eq!(point, 1);
        assert_eq!(game.inning_state.runners.runner_1st.unwrap().id, batter.id);
        assert_eq!(game.inning_state.runners.runner_2nd.unwrap().id, 10);
        assert_eq!(game.inning_state.runners.runner_3rd.unwrap().id, 20);
        assert!(game.inning_state.active_batter.is_none());
        assert!(game.inning_state.runners.batter_runner.is_none());
    }

    #[test]
    fn a_pitchout_can_be_called_without_an_offensive_steal_attempt() {
        use crate::domain::random_provider::FixedRng;
        use crate::domain::shared::batting_personnel::{Manager, ManagerBattingPolicy};
        use crate::domain::strategy::baserunning_strategy::ManagerStealPolicy;

        let mut game = game_state();
        game.advance_half_inning().unwrap();
        game.away_manager = Some(Manager {
            id: 1,
            name: "Hold runners".to_owned(),
            batting_policy: ManagerBattingPolicy::default(),
            lineup_strategy: Default::default(),
            steal_policy: ManagerStealPolicy::Hold,
            extra_base_policy: Default::default(),
            hit_and_run_policy: Default::default(),
            pitchout_policy: PitchoutPolicy::Off,
        });
        game.rng = Box::new(FixedRng::new(0.0));
        game.inning_state.strike = 1;
        let mut fast = runner(1001);
        fast.skills.speed = 10.0;
        game.inning_state.runners.runner_1st = Some(fast);
        let mut pitcher = game.current_pitcher().unwrap();
        for skill in &mut pitcher.pitcher.pitch_skills {
            skill.velocity = 1.0;
        }
        let batter = game.active_batter_for_count().unwrap();
        game.prepare_plate_appearance(batter.runner());
        game.deliver_pitch(
            pitcher.id,
            &pitcher.pitcher,
            batter,
            PitchExecutionFatigue::default(),
        )
        .unwrap();

        let pitch = &game.game_result.player_pitchings[0].ball;
        assert!(pitch.aim_zone.is_pitchout());
        assert!(pitch.actual_location.x.abs() > 1.0);
        assert!(!game.game_result.player_runnings.iter()
            .any(|play| play.event == RunningEvent::BaseSteal));
    }

    #[test]
    fn second_base_steal_shares_the_pitch_and_retains_an_unfinished_batter() {
        for (speed, safe) in [(11.0, true), (5.0, false)] {
            let mut game = game_state();
            game.advance_half_inning().unwrap();
            let batter = game.active_batter_for_count().unwrap();
            game.prepare_plate_appearance(batter.runner());
            game.inning_state.out = 2;
            let mut runner = runner(20);
            runner.skills.speed = speed;
            runner.skills.lead_distance = 4.0;
            game.inning_state.runners.runner_1st = Some(runner);
            let catcher = game.current_catcher().unwrap().catcher;
            let pitcher = game.current_pitcher().unwrap().pitcher;
            let mut pitch = create_pitch(game.rng.as_mut(), &pitcher, None, 40.833).unwrap();
            pitch.actual_location = BallLocation { x: 0.0, y: 1.2 };
            let seq = game.count_seq;

            game.resolve_take(101, batter.id, &pitch, &batter.batter, &catcher);
            game.resolve_steal(
                seq,
                StealAttempt {
                    kind: StealKind::Second,
                    defended_base: Base::Second,
                    jump_offsets_seconds: [0.0; 2],
                },
                &pitcher,
                &pitch,
            )
            .unwrap();

            let play = &game.game_result.player_runnings[0];
            assert_eq!(play.event, RunningEvent::BaseSteal);
            assert_eq!(
                play.count_seq,
                game.game_result.player_battings[0].count_seq
            );
            assert_eq!(play.ruling == Ruling::Safe, safe);
            assert_eq!(game.inning.counts.len(), 1);
            assert_eq!(game.inning.counts[0].ball, 1);
            assert_eq!(game.inning.counts[0].out, if safe { 2 } else { 3 });
            assert!(game.inning_state.runners.runner_1st.is_none());
            assert_eq!(
                game.inning_state.runners.runner_2nd.map(|r| r.id),
                safe.then_some(20)
            );
            if !safe {
                game.advance_half_inning().unwrap();
                game.advance_half_inning().unwrap();
                assert_eq!(game.active_batter_for_count().unwrap().id, batter.id);
            }
        }
    }

    #[test]
    fn second_base_steal_respects_awards_and_the_batters_third_out() {
        for (outs, ball_four, expected_outs) in [(2, true, 2), (1, false, 3), (2, false, 3)] {
            let mut game = game_state();
            game.advance_half_inning().unwrap();
            let batter = game.active_batter_for_count().unwrap();
            game.prepare_plate_appearance(batter.runner());
            game.inning_state.out = outs;
            game.inning_state.strike = 2;
            game.inning_state.ball = if ball_four { 3 } else { 0 };
            let mut runner = runner(20);
            runner.skills.speed = 5.0;
            game.inning_state.runners.runner_1st = Some(runner);
            let catcher = game.current_catcher().unwrap().catcher;
            let pitcher = game.current_pitcher().unwrap().pitcher;
            let mut pitch = create_pitch(game.rng.as_mut(), &pitcher, None, 40.833).unwrap();
            pitch.actual_location = BallLocation {
                x: 0.0,
                y: if ball_four { 1.2 } else { 0.0 },
            };
            let seq = game.count_seq;

            game.resolve_take(101, batter.id, &pitch, &batter.batter, &catcher);
            game.resolve_steal(
                seq,
                StealAttempt {
                    kind: StealKind::Second,
                    defended_base: Base::Second,
                    jump_offsets_seconds: [0.0; 2],
                },
                &pitcher,
                &pitch,
            )
            .unwrap();

            assert_eq!(game.inning.counts[0].out, expected_outs);
            assert_eq!(
                game.game_result.player_runnings.len(),
                usize::from(!ball_four && outs == 1)
            );
            assert_eq!(game.away_lineup.current_index, 1);
            if ball_four {
                assert_eq!(game.inning_state.runners.runner_2nd.unwrap().id, 20);
            }
        }
    }

    #[test]
    fn avoidance_depends_on_time_eye_and_required_clearance() {
        let p = avoidance_probability(0.42, 0.0, 0.6);
        assert!(p > 0.0 && p < 1.0);
        assert_eq!(avoidance_probability(0.2, 0.0, 0.1), 0.0);
        assert!(avoidance_probability(0.45, 0.0, 0.6) > p);
        assert!(avoidance_probability(0.42, 1.0, 0.6) > p);
        assert!(avoidance_probability(0.42, 0.0, 0.9) < p);
    }

    #[test]
    fn avoidance_preserves_counts_awards_and_wild_pitch_priority() {
        for (side, sign) in [(RL::Right, -1.0), (RL::Left, 1.0)] {
            for (x, flight, balls, avoided, outcome) in [
                (2.0, 0.50, 1, Some(true), BattingResult::Take),
                (2.0, 0.50, 3, Some(true), BattingResult::Walk),
                (2.0, 0.20, 3, Some(false), BattingResult::HitByPitch),
                (1.8, 0.20, 1, None, BattingResult::Take),
                (-2.0, 0.20, 1, None, BattingResult::Take),
                (3.3, 0.50, 1, None, BattingResult::WildPitch),
            ] {
                let mut game = game_state();
                game.advance_half_inning().unwrap();
                let mut batter = game.active_batter_for_count().unwrap();
                batter.batter.batting_side = side;
                game.prepare_plate_appearance(batter.runner());
                game.inning_state.ball = balls;
                let catcher = game.current_catcher().unwrap().catcher;
                let pitcher = crate::domain::test_support::pitcher_info();
                let mut pitch = create_pitch(game.rng.as_mut(), &pitcher, None, 40.833).unwrap();
                pitch.actual_location = BallLocation { x: sign * x, y: 0.0 };
                pitch.flight_time = flight;
                game.resolve_take(101, batter.id, &pitch, &batter.batter, &catcher);
                let record = &game.game_result.player_battings[0];
                assert_eq!(record.hbp_avoided, avoided);
                assert_eq!(record.result, outcome);
                if outcome == BattingResult::Take {
                    assert_eq!(game.inning_state.ball, balls + 1);
                    assert_eq!(game.inning_state.active_batter.unwrap().id, batter.id);
                } else if matches!(outcome, BattingResult::Walk | BattingResult::HitByPitch) {
                    assert_eq!(game.inning_state.runners.runner_1st.unwrap().id, batter.id);
                }
            }
        }
    }

    #[test]
    fn catcher_block_trial_preserves_ordinary_ball_four() {
        let play = |x, y, enabled, skill| {
            let mut game = game_state();
            game.advance_half_inning().unwrap();
            let batter = game.active_batter_for_count().unwrap();
            game.prepare_plate_appearance(batter.runner());
            game.inning_state.ball = MAX_BALL - 1;
            game.inning_state.runners.runner_2nd = Some(runner(20));
            game.catcher_blocking = enabled;
            let mut catcher = game.current_catcher().unwrap().catcher;
            catcher.pitch_blocking = skill;
            let pitcher = crate::domain::test_support::pitcher_info();
            let mut pitch = create_pitch(game.rng.as_mut(), &pitcher, None, 40.833).unwrap();
            pitch.actual_location = BallLocation { x, y };
            game.resolve_take(101, batter.id, &pitch, &batter.batter, &catcher);
            assert_eq!(
                game.game_result.player_battings[0].result,
                BattingResult::Walk
            );
            assert_eq!(game.inning_state.runners.runner_1st.unwrap().id, batter.id);
            game
        };
        let blocked = play(0.0, -2.25, true, 0.8);
        assert_eq!(
            blocked.game_result.player_battings[0].catcher_blocked,
            Some(true)
        );
        assert_eq!(blocked.inning_state.runners.runner_2nd.unwrap().id, 20);
        assert!(blocked.inning_state.runners.runner_3rd.is_none());

        for (miss, attempted) in [
            (play(2.0, -2.9, true, 0.8), Some(false)),
            (play(0.0, -2.25, false, 0.8), None),
        ] {
            assert_eq!(miss.game_result.player_battings[0].catcher_blocked, attempted);
            assert_eq!(miss.inning_state.runners.runner_3rd.unwrap().id, 20);
            assert_eq!(miss.game_result.player_battings[0].catcher_passed_ball, None);
        }
        let weak = play(0.0, -2.75, true, 0.3);
        assert_eq!(weak.game_result.player_battings[0].catcher_passed_ball, Some(true));
        assert_eq!(weak.inning_state.runners.runner_3rd.unwrap().id, 20);
        let strong = play(0.0, -2.75, true, 1.3);
        assert_eq!(strong.game_result.player_battings[0].catcher_blocked, Some(true));
        assert_eq!(strong.inning_state.runners.runner_2nd.unwrap().id, 20);

        let near = BallLocation { x: 0.5, y: -2.25 };
        assert!(low_pitch_block_probability(near, 1.0) > low_pitch_block_probability(near, 0.5));
    }

    #[test]
    fn resolve_wild_pitch_advances_base_runners_without_moving_batter_before_walk() {
        let mut game = game_state();
        game.advance_half_inning().unwrap();
        let batter = game.active_batter_for_count().unwrap();
        game.prepare_plate_appearance(batter.runner());
        game.inning_state.ball = 1;
        game.inning_state.strike = 2;
        game.inning_state.runners.runner_1st = Some(runner(10));
        game.inning_state.runners.runner_3rd = Some(runner(30));

        let point = game.resolve_wild_pitch();

        assert_eq!(point, 1);
        assert_eq!(game.inning_state.ball, 2);
        assert_eq!(game.inning_state.strike, 2);
        assert_eq!(game.inning_state.active_batter.unwrap().id, batter.id);
        assert_eq!(
            game.inning_state.runners.batter_runner.unwrap().id,
            batter.id
        );
        assert!(game.inning_state.runners.runner_1st.is_none());
        assert_eq!(game.inning_state.runners.runner_2nd.unwrap().id, 10);
        assert!(game.inning_state.runners.runner_3rd.is_none());
    }

    #[test]
    fn resolve_wild_pitch_on_ball_four_advances_runners_and_walks_batter() {
        let mut game = game_state();
        game.advance_half_inning().unwrap();
        let batter = game.active_batter_for_count().unwrap();
        game.prepare_plate_appearance(batter.runner());
        game.inning_state.ball = MAX_BALL - 1;
        game.inning_state.strike = 2;
        game.inning_state.runners.runner_1st = Some(runner(10));
        game.inning_state.runners.runner_2nd = Some(runner(20));
        game.inning_state.runners.runner_3rd = Some(runner(30));

        let point = game.resolve_wild_pitch();

        assert_eq!(point, 1);
        assert_eq!(game.inning_state.ball, 0);
        assert_eq!(game.inning_state.strike, 0);
        assert!(game.inning_state.active_batter.is_none());
        assert!(game.inning_state.runners.batter_runner.is_none());
        assert_eq!(game.inning_state.runners.runner_1st.unwrap().id, batter.id);
        assert_eq!(game.inning_state.runners.runner_2nd.unwrap().id, 10);
        assert_eq!(game.inning_state.runners.runner_3rd.unwrap().id, 20);
    }

    #[test]
    fn current_pitcher_returns_fielding_teams_pitcher() -> Result<(), GameError> {
        let mut game = game_state();

        game.advance_half_inning().unwrap();
        assert_eq!(game.current_pitcher()?.id, 101);

        game.advance_half_inning().unwrap();
        assert_eq!(game.current_pitcher()?.id, 1);

        Ok(())
    }

    #[test]
    fn first_baseman_holds_the_runner_when_second_is_open() {
        let mut game = game_state();
        for half in [TB::Top, TB::Bottom] {
            game.inning_tb = half;
            game.inning_state.runners = RunnersOnBase::default();
            let standard = game.current_fielders();
            let second_baseman = standard
                .iter()
                .find(|fielder| fielder.position == Position::SB)
                .unwrap();
            for mask in 0..8 {
                game.inning_state.runners.runner_1st = (mask & 1 != 0).then(|| runner(10));
                game.inning_state.runners.runner_2nd = (mask & 2 != 0).then(|| runner(20));
                game.inning_state.runners.runner_3rd = (mask & 4 != 0).then(|| runner(30));
                let actual = game.current_fielders();
                assert_eq!(actual.len(), standard.len());
                for (fielder, usual) in actual.iter().zip(&standard) {
                    if matches!(mask, 1 | 5) && usual.position == Position::FB {
                        let first = Base::First.polar_position();
                        let shifted = fielder.polar_position;
                        assert!(calculate_polar_distance(&shifted, &first) < 1.0);
                        assert!(shifted.angle > usual.angle() && shifted.angle < first.angle);
                        assert!(shifted.distance < usual.distance());
                        assert!(
                            calculate_polar_distance(&shifted, &second_baseman.polar_position)
                                > calculate_polar_distance(
                                    &usual.polar_position,
                                    &second_baseman.polar_position,
                                )
                        );
                    } else {
                        assert_eq!(fielder, usual);
                    }
                }
                let replay = game.swing_replay_state(game.rng.fork().unwrap());
                assert_eq!(replay.current_fielders(), actual);
            }
        }
    }

    #[test]
    fn outfield_depth_trial_applies_to_both_defending_teams_and_restores_the_default() {
        let mut baseline = game_state();
        for offset_m in [3, 6, 0] {
            let mut trial = with_outfield_depth_trial(offset_m, game_state);
            for half in [TB::Top, TB::Bottom] {
                trial.inning_tb = half;
                baseline.inning_tb = half;
                let mut expected = baseline.current_fielders();
                for fielder in expected.iter_mut().filter(|f| f.position.is_outfielder()) {
                    fielder.polar_position = PolarPosition::new(
                        fielder.distance() + f64::from(offset_m),
                        fielder.angle(),
                    );
                }
                assert_eq!(trial.current_fielders(), expected);
            }
            assert_eq!(game_state().current_fielders(), baseline.current_fielders());
        }
    }

    #[test]
    fn scheduled_outfield_setup_preserves_explicit_depth_and_replays() {
        let mut baseline = game_state();
        let mut scheduled = with_scheduled_outfield_setup(game_state);
        let mut explicit_depth =
            with_outfield_depth_trial(0, || with_scheduled_outfield_setup(game_state));

        for half in [TB::Top, TB::Bottom] {
            baseline.inning_tb = half;
            scheduled.inning_tb = half;
            explicit_depth.inning_tb = half;
            let mut expected = baseline.current_fielders();
            for fielder in expected.iter_mut().filter(|f| f.position.is_outfielder()) {
                fielder.info.prep_time = (fielder.info.prep_time - 0.10).max(0.0);
            }
            assert_eq!(explicit_depth.current_fielders(), expected);
            for fielder in expected.iter_mut().filter(|f| f.position.is_outfielder()) {
                fielder.polar_position =
                    PolarPosition::new(fielder.distance() + 6.0, fielder.angle());
            }
            assert_eq!(scheduled.current_fielders(), expected);
            let replay = scheduled.swing_replay_state(scheduled.rng.fork().unwrap());
            assert_eq!(replay.current_fielders(), expected);
        }
        assert_eq!(game_state().current_outfield_depth_offset_m(), 0);
    }

    #[test]
    fn scheduled_prep_override_is_independent_of_depth_and_scoped() {
        let standard = with_scheduled_outfield_setup(game_state);
        for depth in [0, 3, 6] {
            let trial = without_outfield_prep_reduction(|| {
                with_outfield_depth_trial(depth, || with_scheduled_outfield_setup(game_state))
            });
            assert_eq!(trial.current_outfield_depth_offset_m(), depth);
            assert_eq!(trial.outfield_prep_reduction_sec, 0.0);
            let restored = with_scheduled_outfield_setup(game_state);
            assert_eq!(restored.outfield_prep_reduction_sec, SCHEDULED_OUTFIELD_PREP_REDUCTION_SEC);
            assert_eq!(restored.current_fielders(), standard.current_fielders());
        }
    }

    #[test]
    fn center_field_depth_trials_move_only_center_field_in_both_halves() {
        let mut game = with_outfield_depth_trial(ALIGNMENT_BASE_DEPTH_M, || {
            with_middle_infield_shift_trial(true, game_state)
        });
        for half in [TB::Top, TB::Bottom] {
            game.inning_tb = half;
            let baseline = game.current_fielders();
            for delta in CENTER_FIELD_DEPTH_DELTAS_M {
                let mut trial = game.swing_replay_state(game.rng.fork().unwrap());
                trial.center_field_depth_offset_m = delta;
                let mut expected = baseline.clone();
                let center = expected
                    .iter_mut()
                    .find(|f| f.position == Position::CF)
                    .unwrap();
                center.polar_position = PolarPosition::new(
                    center.distance() + f64::from(delta),
                    center.angle(),
                );
                assert_eq!(trial.current_fielders(), expected);
            }
            assert_eq!(game.current_fielders(), baseline);
        }
    }

    #[test]
    fn center_field_depth_policy_follows_the_active_batter() {
        let mut game = with_outfield_depth_trial(ALIGNMENT_BASE_DEPTH_M, game_state);
        for _ in 0..2 {
            game.advance_half_inning().unwrap();
            let batter = game.active_batter_for_count().unwrap().id;
            let standard = game.current_fielders();
            with_center_field_depth_policy(Arc::new(BTreeSet::from([batter])), -3, || {
                let mut expected = standard.clone();
                let center = expected
                    .iter_mut()
                    .find(|fielder| fielder.position == Position::CF)
                    .unwrap();
                center.polar_position = PolarPosition::new(center.distance() - 3.0, center.angle());
                assert_eq!(game.current_fielders(), expected);
                let replay = game.swing_replay_state(game.rng.fork().unwrap());
                assert_eq!(replay.current_fielders(), expected);
                game.finish_plate_appearance();
                assert_ne!(game.active_batter_for_count().unwrap().id, batter);
                assert_eq!(game.current_fielders(), standard);
            });
            assert_eq!(game.current_fielders(), standard);
        }
    }

    #[test]
    fn scouted_outfield_depth_follows_the_active_batter_in_both_half_innings() {
        let mut lineup_check = game_state();
        let mut deep_batters = BTreeSet::new();
        for _ in 0..2 {
            lineup_check.advance_half_inning().unwrap();
            deep_batters.insert(lineup_check.active_batter_for_count().unwrap().id);
        }
        let mut game = with_batter_outfield_depth_trial(Arc::new(deep_batters), game_state);
        for _ in 0..2 {
            game.advance_half_inning().unwrap();
            let baseline_fielders = game.current_fielders();
            assert_eq!(game.current_outfield_depth_offset_m(), ALIGNMENT_BASE_DEPTH_M);
            let first = game.active_batter_for_count().unwrap();
            assert_eq!(game.current_outfield_depth_offset_m(), ALIGNMENT_DEEP_DEPTH_M);
            for (fielder, baseline) in game.current_fielders().into_iter().zip(&baseline_fielders) {
                let extra = if fielder.position.is_outfielder() { 3.0 } else { 0.0 };
                assert_eq!(fielder.distance(), baseline.distance() + extra);
                assert_eq!(fielder.angle(), baseline.angle());
            }
            assert_eq!(game.active_batter_for_count().unwrap().id, first.id);
            let replay = game.swing_replay_state(game.rng.fork().unwrap());
            assert_eq!(replay.current_fielders(), game.current_fielders());
            game.finish_plate_appearance();
            assert_ne!(game.active_batter_for_count().unwrap().id, first.id);
            assert_eq!(game.current_fielders(), baseline_fielders);
        }
        assert_eq!(game_state().current_outfield_depth_offset_m(), 0);
    }

    #[test]
    fn change_risk_tolerance_updates_current_fielding_lineup() {
        let mut game = game_state();

        game.change_risk_tolerance(FielderRiskTolerance::Conservative);
        assert!(
            game.away_lineup
                .fielders()
                .iter()
                .all(|fielder| fielder.risk_tolerance == FielderRiskTolerance::Conservative)
        );
        assert!(
            game.home_lineup
                .fielders()
                .iter()
                .all(|fielder| fielder.risk_tolerance == FielderRiskTolerance::Balanced)
        );

        game.advance_half_inning().unwrap();
        game.change_risk_tolerance(FielderRiskTolerance::Aggressive);
        assert!(
            game.home_lineup
                .fielders()
                .iter()
                .all(|fielder| fielder.risk_tolerance == FielderRiskTolerance::Aggressive)
        );
        assert!(
            game.current_fielders()
                .iter()
                .all(|fielder| fielder.risk_tolerance == FielderRiskTolerance::Aggressive)
        );
    }

    #[test]
    fn progress_is_ongoing_before_ninth_inning_regardless_of_score() {
        let mut game = game_state();
        game.inning_seq = 8;
        game.inning_tb = TB::Bottom;
        game.home_total_point = 10;

        assert_eq!(game.progress(), GameProgress::Ongoing);
    }

    #[test]
    fn progress_is_game_set_at_top_of_ninth_when_home_leads() {
        let mut game = game_state();
        game.inning_seq = 9;
        game.inning_tb = TB::Top;
        game.home_total_point = 1;

        assert_eq!(game.progress(), GameProgress::GameSet);
    }

    #[test]
    fn progress_is_ongoing_at_top_of_ninth_when_home_does_not_lead() {
        let mut game = game_state();
        game.inning_seq = 9;
        game.inning_tb = TB::Top;

        assert_eq!(game.progress(), GameProgress::Ongoing);

        game.away_total_point = 1;
        assert_eq!(game.progress(), GameProgress::Ongoing);
    }

    #[test]
    fn progress_is_walk_off_at_bottom_of_ninth_when_home_takes_lead() {
        let mut game = game_state();
        game.inning_seq = 9;
        game.inning_tb = TB::Bottom;
        game.home_total_point = 1;

        assert_eq!(game.progress(), GameProgress::WalkOff);
    }

    #[test]
    fn progress_is_game_set_at_bottom_of_ninth_when_score_is_decided() {
        let mut game = game_state();
        game.inning_seq = 9;
        game.inning_tb = TB::Bottom;
        game.away_total_point = 1;

        assert_eq!(game.progress(), GameProgress::GameSet);
    }

    #[test]
    fn progress_continues_after_ninth_when_score_is_tied() {
        let mut game = game_state();
        game.inning_seq = 9;
        game.inning_tb = TB::Bottom;

        assert_eq!(game.progress(), GameProgress::Ongoing);
    }

    #[test]
    fn progress_uses_schedule_max_inning_for_tied_extra_innings() {
        let mut game = game_state();

        game.inning_seq = game.max_inning - 1;
        game.inning_tb = TB::Bottom;

        assert_eq!(game.progress(), GameProgress::Ongoing);

        game.inning_seq = game.max_inning;
        game.inning_tb = TB::Bottom;

        assert_eq!(game.progress(), GameProgress::GameSet);
    }

    #[test]
    fn inning_state_initializes_empty_and_tracks_counts_and_outs() {
        let mut inning = InningState::new();

        assert_no_runners(&inning);
        assert_eq!(inning.ball, 0);
        assert_eq!(inning.strike, 0);
        assert_eq!(inning.out, 0);
        assert_eq!(inning.inning_progress(), InningProgress::Ongoing);

        inning.add_out();
        inning.add_out();
        assert_eq!(inning.out, 2);
        assert_eq!(inning.inning_progress(), InningProgress::Ongoing);

        inning.add_out();
        assert_eq!(inning.inning_progress(), InningProgress::Over);

        inning.add_out();
        assert_eq!(inning.inning_progress(), InningProgress::Over);
    }

    #[test]
    fn runner_dependent_inning_state_rules_follow_current_runners() {
        let runner = ActiveRunner {
            id: 1,
            skills: RunningSkills {
                extra_base_tendency: Default::default(),
                speed: 7.7,
                lead_distance: 4.0,
                start_reaction: 0.1,
            },
        };
        let mut inning = InningState::new();

        assert!(!inning.allows_tagup());
        assert!(!inning.can_double_play());

        inning.runners.runner_1st = Some(runner);
        assert!(!inning.allows_tagup());
        assert!(inning.can_double_play());

        inning.runners.runner_2nd = Some(runner);
        assert!(inning.allows_tagup());
        assert!(inning.can_double_play());

        inning.out = 2;
        assert!(inning.allows_tagup());
        assert!(!inning.can_double_play());

        inning.out = MAX_OUT;
        assert!(!inning.allows_tagup());
    }
}
