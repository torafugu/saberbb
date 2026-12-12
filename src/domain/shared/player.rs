use crate::I18nManager;
use crate::domain::random_provider::{RandomProvider, choose_item_weighted};
use crate::domain::resolver::batting_resolver::PlateApproach;
use crate::domain::shared::ball::BallLocation;
use crate::domain::shared::game_state::GameError;
use crate::domain::shared::prob::ItemWeighted;
use crate::domain::shared::stadium::MOUND_DISTANCE;
use crate::domain::strategy::baserunning_strategy::ExtraBaseTendency;
use crate::domain::strategy::batting_strategy::{default_plate_approach, zone_aptitude_peaks};
use crate::domain::strategy::pitching_strategy::{
    Margin, PitchCall, TargetZone, default_location_distribution,
};
use crate::domain::util::{Vector3D, sigmoid, softmax};
use crate::error::AppError;
use crate::t;
use serde::{Deserialize, Serialize};
use std::fmt;
use strum_macros::{AsRefStr, EnumIter, EnumString};
use validator::Validate;

pub const PITCH_EXTENSION_MIN: f64 = 1.2;
pub const PITCH_EXTENSION_MAX: f64 = 2.3;
// TODO: SWING_SPEED_AVG should be retrieved from DB.
pub const SWING_SPEED_AVG: f64 = 38.5;

#[derive(Clone, Copy, Hash, PartialEq, Eq, EnumString, Serialize, Deserialize, Debug, AsRefStr)]
#[strum(ascii_case_insensitive)]
pub enum Position {
    P,
    C,
    FB,
    SB,
    TB,
    SS,
    LF,
    CF,
    RF,
    DH,
    PH,
    PR,
}
impl Position {
    pub const ALL: [Position; 10] = [
        Position::P,
        Position::C,
        Position::FB,
        Position::SB,
        Position::TB,
        Position::SS,
        Position::LF,
        Position::CF,
        Position::RF,
        Position::DH,
    ];

    pub fn is_outfielder(self) -> bool {
        matches!(self, Position::LF | Position::CF | Position::RF)
    }

    pub fn is_infielder(self) -> bool {
        matches!(
            self,
            Position::P | Position::C | Position::FB | Position::SB | Position::TB | Position::SS
        )
    }

    pub fn is_middle_infielder(self) -> bool {
        matches!(self, Position::SB | Position::SS)
    }

    pub fn is_corner_infielder(self) -> bool {
        matches!(self, Position::FB | Position::TB)
    }

    pub fn long(&self) -> LongPositionFormatter<'_> {
        LongPositionFormatter(self)
    }
}

impl std::fmt::Display for Position {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Position::P => write!(f, "{}", t!("p")),
            Position::C => write!(f, "{}", t!("c")),
            Position::FB => write!(f, "{}", t!("fb")),
            Position::SB => write!(f, "{}", t!("sb")),
            Position::TB => write!(f, "{}", t!("tb")),
            Position::SS => write!(f, "{}", t!("ss")),
            Position::LF => write!(f, "{}", t!("lf")),
            Position::CF => write!(f, "{}", t!("cf")),
            Position::RF => write!(f, "{}", t!("rf")),
            Position::DH => write!(f, "{}", t!("dh")),
            Position::PH => write!(f, "{}", t!("ph")),
            Position::PR => write!(f, "{}", t!("pr")),
        }
    }
}

pub struct LongPositionFormatter<'a>(&'a Position);

impl<'a> std::fmt::Display for LongPositionFormatter<'a> {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self.0 {
            Position::P => write!(f, "{}", t!("pitcher")),
            Position::C => write!(f, "{}", t!("catcher")),
            Position::FB => write!(f, "{}", t!("first_baseman")),
            Position::SB => write!(f, "{}", t!("second_baseman")),
            Position::TB => write!(f, "{}", t!("third_baseman")),
            Position::SS => write!(f, "{}", t!("shortstop")),
            Position::LF => write!(f, "{}", t!("left_fielder")),
            Position::CF => write!(f, "{}", t!("center_fielder")),
            Position::RF => write!(f, "{}", t!("right_fielder")),
            Position::DH => write!(f, "{}", t!("dh")),
            Position::PH => write!(f, "{}", t!("ph")),
            Position::PR => write!(f, "{}", t!("pr")),
        }
    }
}

/// Fielding statistics can be scoped to one infield position or to the
/// outfield group. The three outfield positions share one skill group, so the
/// filter offers them as a single `Outfielder` choice.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum FieldingPosition {
    Position(Position),
    Outfielder,
}
impl FieldingPosition {
    pub const ALL: [FieldingPosition; 7] = [
        FieldingPosition::Position(Position::P),
        FieldingPosition::Position(Position::C),
        FieldingPosition::Position(Position::FB),
        FieldingPosition::Position(Position::SB),
        FieldingPosition::Position(Position::TB),
        FieldingPosition::Position(Position::SS),
        FieldingPosition::Outfielder,
    ];

    pub fn code(&self) -> &'static str {
        match self {
            FieldingPosition::Position(Position::P) => "P",
            FieldingPosition::Position(Position::C) => "C",
            FieldingPosition::Position(Position::FB) => "FB",
            FieldingPosition::Position(Position::SB) => "SB",
            FieldingPosition::Position(Position::TB) => "TB",
            FieldingPosition::Position(Position::SS) => "SS",
            FieldingPosition::Position(Position::LF) => "LF",
            FieldingPosition::Position(Position::CF) => "CF",
            FieldingPosition::Position(Position::RF) => "RF",
            FieldingPosition::Position(Position::DH) => "DH",
            FieldingPosition::Position(Position::PH) => "PH",
            FieldingPosition::Position(Position::PR) => "PR",
            FieldingPosition::Outfielder => "Outfielder",
        }
    }

    pub fn label(&self) -> String {
        match self {
            FieldingPosition::Position(position) => position.long().to_string(),
            FieldingPosition::Outfielder => t!("outfielder").to_string(),
        }
    }
}

impl std::str::FromStr for FieldingPosition {
    type Err = strum::ParseError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if value.eq_ignore_ascii_case("Outfielder") {
            return Ok(FieldingPosition::Outfielder);
        }
        Position::from_str(value).map(FieldingPosition::Position)
    }
}

// CONSTRAINT: DH is not a FielderType
#[derive(
    Clone, Copy, PartialEq, Serialize, Deserialize, EnumString, EnumIter, Eq, Hash, Debug, AsRefStr,
)]
#[strum(ascii_case_insensitive)]
pub enum FielderType {
    Outfielder,
    MiddleInfielder,
    CornerInfielder,
    Pitcher,
    Catcher,
}
impl std::fmt::Display for FielderType {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            FielderType::Outfielder => write!(f, "{}", t!("outfielder")),
            FielderType::MiddleInfielder => write!(f, "{}", t!("middle_infielder")),
            FielderType::CornerInfielder => write!(f, "{}", t!("corner_infielder")),
            FielderType::Pitcher => write!(f, "{}", t!("pitcher")),
            FielderType::Catcher => write!(f, "{}", t!("catcher")),
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Serialize, Deserialize, EnumString, Debug, AsRefStr)]
#[strum(ascii_case_insensitive)]
pub enum RL {
    #[default]
    Right,
    Left,
}
impl RL {
    pub fn handedness_sign(&self) -> f64 {
        match *self {
            RL::Right => 1.0,
            RL::Left => -1.0,
        }
    }
}
impl fmt::Display for RL {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match *self {
            RL::Right => write!(f, "{}", t!("right")),
            RL::Left => write!(f, "{}", t!("left")),
        }
    }
}

#[derive(Clone, Serialize, Deserialize, Debug, Validate)]
pub struct FullName {
    pub first: String,
    pub last: String,
}

#[derive(Clone, Serialize, Deserialize, Debug, Validate)]
pub struct PlayerInfo {
    pub id: i64, // CONSTRAINT: rusqlite does not support u64 and usize
    pub first_name: String,
    pub last_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bio: Option<super::player_bio::PlayerBio>,
    #[serde(default)]
    pub throw_side: RL,
    #[serde(default)]
    pub batting_side: RL,
    pub uniform_number: u8,
    /// Innate recovery, with 1.0 representing the league baseline.
    #[serde(default = "PlayerInfo::standard_base_recovery", skip_serializing_if = "PlayerInfo::has_standard_base_recovery")]
    #[validate(range(min = 0.5, max = 1.5))]
    pub base_recovery: f64,
}
impl PlayerInfo {
    pub const DEFAULT_BASE_RECOVERY: f64 = 1.0;

    fn standard_base_recovery() -> f64 {
        Self::DEFAULT_BASE_RECOVERY
    }

    fn has_standard_base_recovery(value: &f64) -> bool {
        *value == Self::DEFAULT_BASE_RECOVERY
    }

    pub fn new_unsaved(first_name: String, last_name: String, age: u8, uniform_number: u8) -> Self {
        Self::new(0, first_name, last_name, age, uniform_number)
    }

    pub fn new(
        id: i64,
        first_name: String,
        last_name: String,
        age: u8,
        uniform_number: u8,
    ) -> Self {
        Self {
            id: id,
            first_name: first_name,
            last_name: last_name,
            bio: Some(super::player_bio::PlayerBio::generate(
                age,
                chrono::Local::now().date_naive(),
                &mut crate::domain::random_provider::RealRng::new(),
            )),
            throw_side: RL::Right,
            batting_side: RL::Right,
            uniform_number: uniform_number,
            base_recovery: Self::DEFAULT_BASE_RECOVERY,
        }
    }

    pub fn new_min(id: i64, first_name: String, last_name: String) -> Self {
        Self {
            id: id,
            first_name: first_name,
            last_name: last_name,
            bio: None,
            throw_side: RL::Right,
            batting_side: RL::Right,
            uniform_number: 0,
            base_recovery: Self::DEFAULT_BASE_RECOVERY,
        }
    }

    pub fn age_on(&self, date: chrono::NaiveDate) -> Option<u32> {
        date.years_since(self.bio.as_ref()?.birth_date)
    }

    pub fn full_name(&self) -> String {
        I18nManager::global().full_name(&self.first_name, &self.last_name)
    }
}

#[derive(Clone, Serialize, Deserialize, Debug, Validate)]
pub struct OffenseSkills {
    pub batter: Option<BatterInfo>,
    pub running: RunningSkills,
}

#[derive(Clone, Serialize, Deserialize, Debug, Validate)]
pub struct DefenseSkills {
    pub position: Position,
    pub pitcher: Option<PitcherInfo>,
    pub catcher: Option<CatcherInfo>,
    pub middle_infielder: Option<FielderInfo>,
    pub corner_infielder: Option<FielderInfo>,
    pub outfielder: Option<FielderInfo>,
}
impl DefenseSkills {
    pub fn new(position: Position) -> Self {
        Self {
            position,
            pitcher: None,
            catcher: None,
            middle_infielder: None,
            corner_infielder: None,
            outfielder: None,
        }
    }
}

#[derive(Clone, Serialize, Deserialize, Debug, Validate)]
pub struct Player {
    /// Persistent batting personality, separate from offense skill values.
    #[serde(default)]
    pub batting_character:super::batting_personnel::BatterCharacter,
    pub info: PlayerInfo,
    pub offense_skills: OffenseSkills,
    pub defense_skills: DefenseSkills,
}
impl Player {
    pub fn from_player_info(info: PlayerInfo) -> Self {
        Self {
            batting_character:Default::default(),
            info,
            offense_skills: OffenseSkills {
                batter: None,
                running: RunningSkills {
                    extra_base_tendency: Default::default(),
                    speed: 0.0,
                    lead_distance: 0.0,
                    start_reaction: 0.0,
                },
            },
            defense_skills: DefenseSkills::new(Position::DH),
        }
    }

    pub fn is(&self, id: i64) -> bool {
        self.info.id == id
    }

    pub fn full_name(&self) -> String {
        self.info.full_name()
    }

    pub fn batter(&self) -> Result<BatterInfo, GameError> {
        if let Some(batter) = self.offense_skills.batter {
            Ok(batter)
        } else {
            return Err(GameError::BatterInfo);
        }
    }

    pub fn runner(&self) -> RunningSkills {
        self.offense_skills.running
    }

    pub fn pitcher(&self) -> Result<PitcherInfo, GameError> {
        if let Some(pitcher) = &self.defense_skills.pitcher {
            Ok(pitcher.clone())
        } else {
            return Err(GameError::PitcherInfo);
        }
    }

    pub fn catcher(&self) -> Result<CatcherInfo, GameError> {
        if let Some(catcher) = self.defense_skills.catcher {
            Ok(catcher)
        } else {
            return Err(GameError::PitcherInfo);
        }
    }

    pub fn fielder(&self) -> Result<FielderInfo, GameError> {
        if self.defense_skills.position == Position::P {
            if let Some(pitcher) = &self.defense_skills.pitcher {
                Ok(pitcher.fielder_info)
            } else {
                return Err(GameError::FielderInfo);
            }
        } else if self.defense_skills.position == Position::C {
            if let Some(catcher) = self.defense_skills.catcher {
                Ok(catcher.fielder_info)
            } else {
                return Err(GameError::FielderInfo);
            }
        } else if self.defense_skills.position.is_middle_infielder() {
            if let Some(middle_infielder) = self.defense_skills.middle_infielder {
                Ok(middle_infielder)
            } else {
                return Err(GameError::FielderInfo);
            }
        } else if self.defense_skills.position.is_corner_infielder() {
            if let Some(corner_infielder) = self.defense_skills.corner_infielder {
                Ok(corner_infielder)
            } else {
                return Err(GameError::FielderInfo);
            }
        } else if self.defense_skills.position.is_outfielder() {
            if let Some(outfielder) = self.defense_skills.outfielder {
                Ok(outfielder)
            } else {
                return Err(GameError::FielderInfo);
            }
        } else {
            return Err(GameError::FielderInfo);
        }
    }
}
#[derive(
    Clone, Copy, PartialEq, Eq, Serialize, Deserialize, EnumString, EnumIter, Hash, Debug, AsRefStr,
)]
#[strum(ascii_case_insensitive)]
pub enum HitterTendency {
    Normal,
    Pull,
    Spray,
}
impl fmt::Display for HitterTendency {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match *self {
            HitterTendency::Normal => write!(f, "{}", t!("normal")),
            HitterTendency::Pull => write!(f, "{}", t!("pull")),
            HitterTendency::Spray => write!(f, "{}", t!("spray")),
        }
    }
}

#[derive(
    Clone, Copy, PartialEq, Eq, Serialize, Deserialize, EnumString, EnumIter, Hash, Debug, AsRefStr,
)]
#[strum(ascii_case_insensitive)]
pub enum BatterType {
    AggressiveFreeSwinger, // NOTE: Aggressive, feel-driven hitter
    ClassicAnalyst,        // NOTE: Cautious, analytical approach
    GameManager,           // NOTE: Adapts to the game situation
    ClutchHunter,          // NOTE: Swings for the fences; a gambler
}
impl fmt::Display for BatterType {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match *self {
            BatterType::AggressiveFreeSwinger => write!(f, "{}", t!("aggressive_free_swinger")),
            BatterType::ClassicAnalyst => write!(f, "{}", t!("classic_analyst")),
            BatterType::GameManager => write!(f, "{}", t!("game_manager")),
            BatterType::ClutchHunter => write!(f, "{}", t!("clutch_hunter")),
        }
    }
}

// Batter's strengths and weaknesses by pitch location (zone aptitude)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Hash, AsRefStr, EnumString)]
#[strum(ascii_case_insensitive)]
pub enum ZoneAptitude {
    Balanced,        // NOTE: Even type (no particular bias)
    InsideDominant,  // NOTE: Good at inside pitches (pull-hitter tendency)
    OutsideDominant, // NOTE: Good at outside pitches (opposite-field / cover type)
    LowBaller,       // NOTE: Good at low pitches (low-ball hitter)
    HighBaller,      // NOTE: Good at high pitches (high-ball hitter)
    DiagonalCross, // NOTE: Diagonal type (good at specific lines such as inside-high & outside-low)
}
impl fmt::Display for ZoneAptitude {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match *self {
            ZoneAptitude::Balanced => write!(f, "{}", t!("zone_balanced")),
            ZoneAptitude::InsideDominant => write!(f, "{}", t!("inside_dominant")),
            ZoneAptitude::OutsideDominant => write!(f, "{}", t!("outside_dominant")),
            ZoneAptitude::LowBaller => write!(f, "{}", t!("low_baller")),
            ZoneAptitude::HighBaller => write!(f, "{}", t!("high_baller")),
            ZoneAptitude::DiagonalCross => write!(f, "{}", t!("diagonal_cross")),
        }
    }
}

#[derive(Clone, Copy, Serialize, Deserialize, Debug, Validate)]
pub struct BatterInfo {
    pub batting_side: RL,
    pub batter_type: BatterType,
    pub zone_aptitude: ZoneAptitude,
    pub hot_zone_scale: f64, // NOTE: zone_aptitude modification strength
    pub batting_eye: f64,
    pub swing_speed: f64,
    pub swing_power: f64,
    pub attack_angle: f64, // Ex. 28.0 deg
    pub bat_control: f64,
    /// Ability to adjust swing timing and execute it precisely.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swing_timing: Option<f64>,
    pub consistency: f64, // Ex. 0.03
}
impl BatterInfo {
    pub fn swing_timing(&self) -> f64 {
        self.swing_timing.unwrap_or(self.bat_control)
    }

    pub(crate) fn sample_swing_timing(rng: &mut dyn RandomProvider) -> f64 {
        rng.normal_random(0.0, 1.0, 0.05, 1.0, 0.0)
    }

    /// Give existing database players stable values without consuming game RNG.
    pub(crate) fn initial_swing_timing(player_id: i64) -> f64 {
        use crate::domain::random_provider::RealRng;

        let mut rng = RealRng::from_seed((player_id as u64) ^ 0x7e43_d50b_16af_392c);
        Self::sample_swing_timing(&mut rng)
    }

    pub fn sample_plate_approach(
        &self,
        rng: &mut dyn RandomProvider,
    ) -> Result<PlateApproach, AppError> {
        Ok(choose_item_weighted(rng, &default_plate_approach(self.batter_type))?.clone())
    }

    pub fn zone_modifier(&self, location: &BallLocation) -> f64 {
        let peaks = zone_aptitude_peaks(self.zone_aptitude);
        peaks
            .iter()
            .map(|p| p.evaluate(location.x, location.y))
            .sum::<f64>()
            * (1.0 + self.hot_zone_scale)
    }

    // TODO: Refine the slugger_option based on batting simulation result.
    pub fn slugger_option(&self) -> f64 {
        sigmoid(self.swing_speed / SWING_SPEED_AVG * 0.5 + self.swing_power * 0.5)
    }

    // TODO: Refine the score based on batting simulation result.
    pub fn score(&self) -> f64 {
        sigmoid(
            self.swing_speed / SWING_SPEED_AVG * 0.3
                + self.swing_power * 0.3
                + self.batting_eye * 0.2
                + self.bat_control * 0.2,
        )
    }
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Debug, Validate)]
pub struct RunningSkills {
    #[serde(default, skip_serializing_if = "ExtraBaseTendency::is_balanced")]
    pub extra_base_tendency: ExtraBaseTendency,
    pub speed: f64,          // NOTE: Base running speed (m/s) e.g. 7.7
    pub lead_distance: f64,  // NOTE: Current lead distance (m), valid when current_base > 0
    pub start_reaction: f64, // TODO: judge mechanism should be implemented.
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Debug, Validate)]
pub struct FielderInfo {
    pub fielder_type: FielderType,
    pub throw_speed: f64,   // NOTE: Throw speed (m/s) e.g. 35.0 – 42.0 m/s
    pub running_speed: f64, // NOTE: Running speed (m/s) e.g. 6.5 – 8.0 m/s
    pub reaction: f64,      // NOTE: Reaction time (seconds) e.g. 0.3 – 0.7 s (lower is better)
    pub prep_time: f64, // NOTE: Pitch preparation / transfer time (seconds) e.g. 0.5 – 0.8 s (lower is better)
    pub catching: f64,
    pub reach_height: f64,
    pub reach_range: f64,
}
impl FielderInfo {
    pub fn new_pitcher() -> Self {
        Self {
            fielder_type: FielderType::Pitcher,
            throw_speed: 0.0,
            running_speed: 0.0,
            reaction: 0.0,
            prep_time: 0.0,
            catching: 0.0,
            reach_height: 0.0,
            reach_range: 0.0,
        }
    }

    pub fn coverage_angle(&self) -> f64 {
        // TODO: Move to player factory pameters.
        const CATCHER_LATERAL_RANGE: f64 = 3.0; // Catcher has narrow lateral range
        const PITCHER_LATERAL_RANGE: f64 = 4.0; // Pitcher has narrow lateral range
        const CORNER_INFIELDER_LATERAL_RANGE: f64 = 6.0;
        const MIDDLE_INFIELDER_LATERAL_RANGE: f64 = 8.0; // Middle infield has wider range
        const OUTFIELDER_LATERAL_RANGE: f64 = 8.0; // Outfielders have widest range

        // Set lateral coverage angle width by position
        let coverage_angle = match self.fielder_type {
            FielderType::Pitcher => PITCHER_LATERAL_RANGE,
            FielderType::Catcher => CATCHER_LATERAL_RANGE,
            FielderType::CornerInfielder => CORNER_INFIELDER_LATERAL_RANGE,
            FielderType::MiddleInfielder => MIDDLE_INFIELDER_LATERAL_RANGE,
            FielderType::Outfielder => OUTFIELDER_LATERAL_RANGE,
        };

        coverage_angle * (1.0 + self.reach_range * 0.05)
    }
}

/// Calling style supplied by the caller, independent of the pitcher's character.
#[derive(
    Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq, EnumString, EnumIter, AsRefStr,
)]
#[strum(ascii_case_insensitive)]
pub enum CatcherCallingStyle {
    #[default]
    Balanced,
    Aggressive,
    Cautious,
    Adaptive,
}

// TODO: Consider calling pitches skill
#[derive(Clone, Copy, Serialize, Deserialize, Debug, Validate)]
pub struct CatcherInfo {
    pub fielder_info: FielderInfo,
    #[serde(default)]
    pub calling_style: CatcherCallingStyle,
    #[serde(default = "CatcherInfo::standard_pitch_blocking")]
    pub pitch_blocking: f64,
}
impl CatcherInfo {
    pub const fn standard_pitch_blocking() -> f64 {
        0.8
    }

    pub fn from_fielder_info(fielder_info: FielderInfo) -> Self {
        Self {
            fielder_info,
            calling_style: CatcherCallingStyle::default(),
            pitch_blocking: Self::standard_pitch_blocking(),
        }
    }
}

#[derive(
    Clone, Copy, Serialize, Deserialize, EnumString, EnumIter, Debug, PartialEq, Eq, Hash, AsRefStr,
)]
#[strum(ascii_case_insensitive)]
pub enum PitchType {
    FourSeamFastball,
    Cutter,
    Curveball,
    Slider,
    Changeup,
    Splitter,
}
impl fmt::Display for PitchType {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match *self {
            PitchType::FourSeamFastball => write!(f, "{}", t!("four_seam_fastball")),
            PitchType::Cutter => write!(f, "{}", t!("cutter")),
            PitchType::Curveball => write!(f, "{}", t!("curveball")),
            PitchType::Slider => write!(f, "{}", t!("slider")),
            PitchType::Changeup => write!(f, "{}", t!("changeup")),
            PitchType::Splitter => write!(f, "{}", t!("splitter")),
        }
    }
}

#[derive(
    Clone, Copy, Serialize, Deserialize, EnumString, EnumIter, Debug, PartialEq, Eq, Hash, AsRefStr,
)]
#[strum(ascii_case_insensitive)]
pub enum ArmSlot {
    Overhand,     // 1:00 (30 deg)
    ThreeQuarter, // 2:00 (60 deg)
    Sidearm,      // 3:00 (90 deg)
    Submarine,    // 4:00 (120 deg)
}
impl ArmSlot {
    /// Returns the base spin angle (deg) for each delivery form's fastball
    pub fn base_spin_angle(&self, throw_side: RL) -> f64 {
        let base_deg = match self {
            ArmSlot::Overhand => 25.0,
            ArmSlot::ThreeQuarter => 55.0,
            ArmSlot::Sidearm => 85.0,
            ArmSlot::Submarine => 115.0,
        };

        if throw_side == RL::Left {
            (360.0 - base_deg) % 360.0 // Left-handed pitcher mirrors horizontally (11, 10, 9 o'clock directions)
        } else {
            base_deg
        }
    }
}
impl fmt::Display for ArmSlot {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match *self {
            ArmSlot::Overhand => write!(f, "{}", t!("overhand")),
            ArmSlot::ThreeQuarter => write!(f, "{}", t!("three_quarter")),
            ArmSlot::Sidearm => write!(f, "{}", t!("sidearm")),
            ArmSlot::Submarine => write!(f, "{}", t!("submarine")),
        }
    }
}

#[derive(
    Clone, Copy, Serialize, Deserialize, EnumString, EnumIter, Debug, PartialEq, Eq, Hash, AsRefStr,
)]
#[strum(ascii_case_insensitive)]
pub enum PitcherStyle {
    PowerPitcher,
    FinessePitcher,
    BalancedPitcher,
}
impl fmt::Display for PitcherStyle {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match *self {
            PitcherStyle::PowerPitcher => write!(f, "{}", t!("power_pitcher")),
            PitcherStyle::FinessePitcher => write!(f, "{}", t!("finesse_pitcher")),
            PitcherStyle::BalancedPitcher => write!(f, "{}", t!("balanced_pitcher")),
        }
    }
}

pub struct PitcherTendencies {
    pub hard_contact_aversion: f64, // How strongly the pitcher avoids hard contact
    pub walk_aversion: f64,         // How strongly the pitcher avoids walks
    pub pitch_variety: f64,         // How much the pitcher prefers to vary pitch selection
                                    //pub catcher_trust: f64,         // How readily the pitcher accepts the catcher's suggestions
}

#[derive(
    Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, EnumString, EnumIter, AsRefStr,
)]
#[strum(ascii_case_insensitive)]
pub enum PitcherCharacter {
    Aggressive,
    Cautious,
    Flexible,
    Balanced,
}
impl fmt::Display for PitcherCharacter {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Aggressive => write!(f, "{}", t!("pitcher_character_aggressive")),
            Self::Cautious => write!(f, "{}", t!("pitcher_character_cautious")),
            Self::Flexible => write!(f, "{}", t!("pitcher_character_flexible")),
            Self::Balanced => write!(f, "{}", t!("pitcher_character_balanced")),
        }
    }
}

// TODO: Weights for the PitcherTendencies should be updated.
impl PitcherCharacter {
    pub fn tendencies(self) -> PitcherTendencies {
        match self {
            Self::Aggressive => PitcherTendencies {
                hard_contact_aversion: 0.3,
                walk_aversion: 0.8,
                pitch_variety: 0.4,
            },
            Self::Cautious => PitcherTendencies {
                hard_contact_aversion: 0.8,
                walk_aversion: 0.3,
                pitch_variety: 0.3,
            },
            Self::Flexible => PitcherTendencies {
                hard_contact_aversion: 0.5,
                walk_aversion: 0.5,
                pitch_variety: 0.8,
            },
            Self::Balanced => PitcherTendencies {
                hard_contact_aversion: 0.5,
                walk_aversion: 0.5,
                pitch_variety: 0.5,
            },
        }
    }
}

#[derive(Clone, Serialize, Deserialize, Debug, Validate)]
pub struct PitcherInfo {
    /// Profile height in metres for release physics and frozen game snapshots.
    pub height: f64,
    pub extension: f64,
    pub throw_side: RL,
    pub arm_slot: ArmSlot,
    pub pitcher_style: PitcherStyle,
    pub pitcher_character: PitcherCharacter,
    pub velocity: f64,
    pub spin_rate: f64,
    pub control: f64,
    pub stamina: f64,
    pub injury_proneness: f64,
    pub clutch: f64,
    pub hpp: f64, // NOTE: Home-Away Splitting
    pub platoon_splitting: f64,
    pub delivery_motion_time: f64,
    /// Set-position stability on a centered scale. Higher values reduce balk risk.
    #[serde(default)]
    pub set_position_stability: f64,
    pub consistency: f64, // Ex. 0.03
    pub pitch_skills: Vec<PitchSkill>,
    pub fielder_info: FielderInfo,
}
impl PitcherInfo {
    pub fn from_prob(
        height: f64,
        extension: f64, // TODO: extension should be correlate with height.
        throw_side: RL,
        arm_slot: ArmSlot,
        pitcher_style: PitcherStyle,
        pitcher_character: PitcherCharacter,
        velocity: f64,
        spin_rate: f64,
        control: f64,
        stamina: f64,
        injury_proneness: f64,
        clutch: f64,
        hpp: f64, // Home-Away Splitting
        platoon_splitting: f64,
        delivery_motion_time: f64,
        consistency: f64,
        pitch_skills: Vec<PitchSkill>,
        fielder_info: FielderInfo,
    ) -> Self {
        Self {
            height: height,
            extension,
            throw_side,
            arm_slot,
            pitcher_style,
            pitcher_character,
            velocity,
            spin_rate,
            control,
            stamina,
            injury_proneness,
            clutch,
            hpp,
            platoon_splitting,
            delivery_motion_time,
            set_position_stability: 0.0,
            consistency,
            pitch_skills,
            fielder_info,
        }
    }

    // Auto-generate physical release point (x, y, z) from body data and delivery form
    pub fn calculate_release_point(&self, rng: &mut dyn RandomProvider) -> Vector3D {
        // 1. Z-axis (height): multiply height by form factor
        let height_factor = match self.arm_slot {
            ArmSlot::Overhand => 1.05, // Near-upright high release
            ArmSlot::ThreeQuarter => 0.95,
            ArmSlot::Sidearm => 0.70,
            ArmSlot::Submarine => 0.40,
        };
        let release_z = self.height * height_factor;

        // 2. X-axis (lateral position): horizontal spread based on arm slot
        let side_distance = match self.arm_slot {
            ArmSlot::Overhand => 0.35,
            ArmSlot::ThreeQuarter => 0.55,
            ArmSlot::Sidearm => 0.85,
            ArmSlot::Submarine => 0.60,
        };
        // Left-handed pitcher flips the sign (-X)
        let release_x = if self.throw_side == RL::Left {
            -side_distance
        } else {
            side_distance
        };

        // 3. Y-axis (distance to batter): pitching rubber (18.44m) - extension
        let distance_to_home = MOUND_DISTANCE
            - (self.extension * rng.normal_factor_std_1_percent())
                .clamp(PITCH_EXTENSION_MIN, PITCH_EXTENSION_MAX);

        Vector3D {
            x: release_x,
            y: distance_to_home,
            z: release_z,
        }
    }

    pub fn base_spin_angle(&self) -> f64 {
        self.arm_slot.base_spin_angle(self.throw_side)
    }

    pub fn pitch_skill_distribution(&self) -> Vec<ItemWeighted<PitchSkill>> {
        let usages: Vec<f64> = self
            .pitch_skills
            .iter()
            .map(|pitch_skill| pitch_skill.usage)
            .collect();
        let weights = softmax(&usages);

        let mut items = Vec::new();
        for (pitch_skill, weight) in self.pitch_skills.iter().zip(weights) {
            items.push(ItemWeighted {
                name: pitch_skill.clone(),
                weight,
            });
        }

        items
    }

    pub fn pitch_skill_usage(&self, pitch_skill: &PitchSkill) -> f64 {
        self.pitch_skill_distribution()
            .into_iter()
            .find(|item| item.name.pitch_type == pitch_skill.pitch_type)
            .map(|item| item.weight * 100.0)
            .unwrap_or(0.0)
    }

    // TODO: pitch_skill_distribution should be replaced by a fixed pitch_skill.
    // TODO: location_distribution should be replaced by a fixed target_location.
    // TODO: margin must be set separately.
    pub fn pitch_calling_distribution(
        &self,
        pitch_skill_distribution: Vec<ItemWeighted<PitchSkill>>,
        location_distribution: Vec<ItemWeighted<TargetZone>>,
    ) -> Vec<ItemWeighted<PitchCall>> {
        let mut items = Vec::new();

        for pitch_skill_prob in pitch_skill_distribution {
            for location_prob in &location_distribution {
                let pitch_call = PitchCall {
                    pitch_type: pitch_skill_prob.name.pitch_type,
                    target_zone: location_prob.name,
                    margin: Margin::Edge,
                };
                items.push(ItemWeighted {
                    name: pitch_call,
                    weight: pitch_skill_prob.weight * location_prob.weight,
                });
            }
        }

        items
    }

    pub fn sample_pitch_calling(
        &self,
        rng: &mut dyn RandomProvider,
    ) -> Result<PitchCall, AppError> {
        let pitch_skill_distribution = self.pitch_skill_distribution();
        // TODO: default_location_distribution must be replaced by pitching strategy.
        let location_distribution = default_location_distribution();
        Ok(choose_item_weighted(
            rng,
            &self.pitch_calling_distribution(pitch_skill_distribution, location_distribution),
        )?
        .clone())
    }

    pub fn sample_pitch_type(&self, rng: &mut dyn RandomProvider) -> Result<PitchSkill, AppError> {
        Ok(choose_item_weighted(rng, &self.pitch_skill_distribution())?.clone())
    }

    pub fn select_pitch_skill(&self, pitch_type: PitchType) -> PitchSkill {
        self.pitch_skills
            .iter()
            .find(|i| i.is(pitch_type))
            .expect("PitchType is not found")
            .clone()
    }

    // TODO: Refine the ground ball option based on pitch simulation result.
    pub fn ground_ball_option(&self) -> f64 {
        match self.pitcher_style {
            PitcherStyle::PowerPitcher => 0.4,
            PitcherStyle::FinessePitcher => 0.6,
            PitcherStyle::BalancedPitcher => 0.5,
        }
    }

    // TODO: Refine the whiff option based on pitch simulation result.
    pub fn whiff_option(&self) -> f64 {
        match self.pitcher_style {
            PitcherStyle::PowerPitcher => 0.6,
            PitcherStyle::FinessePitcher => 0.4,
            PitcherStyle::BalancedPitcher => 0.5,
        }
    }
}

#[derive(Clone, Copy, Serialize, Deserialize, Debug, Validate)]
pub struct PitchSkill {
    pub pitch_type: PitchType,
    pub velocity: f64,
    pub control: f64,
    pub stamina: f64,
    pub injury_proneness: f64,
    pub spin_rate: f64,
    pub spin_angle: f64,
    pub spin_efficiency: f64,
    pub usage: f64, // TODO: Should be over written by strategy
}

impl PitchSkill {
    pub fn from_prob(
        pitch_type: PitchType,
        velocity: f64,
        control: f64,
        stamina: f64,
        injury_proneness: f64,
        spin_rate: f64,
        spin_angle: f64,
        spin_efficiency: f64,
        usage: f64,
    ) -> Self {
        Self {
            pitch_type: pitch_type,
            velocity,
            control,
            stamina,
            injury_proneness,
            spin_rate,
            spin_angle,
            spin_efficiency,
            usage,
        }
    }

    pub fn is(&self, pitch_type: PitchType) -> bool {
        self.pitch_type == pitch_type
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fielding_position_groups_the_three_outfield_positions() {
        assert_eq!(FieldingPosition::ALL.len(), 7);
        assert_eq!(
            "Outfielder".parse::<FieldingPosition>().unwrap(),
            FieldingPosition::Outfielder
        );
        assert_eq!(
            "cf".parse::<FieldingPosition>().unwrap(),
            FieldingPosition::Position(Position::CF)
        );
        assert_eq!(FieldingPosition::Position(Position::LF).code(), "LF");
    }

    #[test]
    fn catcher_info_defaults_missing_calling_style_to_balanced() {
        let catcher = CatcherInfo::from_fielder_info(fielder_info(FielderType::Catcher, 0.0));
        assert_eq!(catcher.calling_style, CatcherCallingStyle::Balanced);

        let mut legacy = serde_json::to_value(catcher).unwrap();
        legacy.as_object_mut().unwrap().remove("calling_style");
        legacy.as_object_mut().unwrap().remove("pitch_blocking");
        let restored: CatcherInfo = serde_json::from_value(legacy).unwrap();
        assert_eq!(restored.calling_style, CatcherCallingStyle::Balanced);
        assert_eq!(restored.pitch_blocking, 0.8);
        assert_eq!(restored.fielder_info.fielder_type, FielderType::Catcher);
    }

    #[test]
    fn catcher_info_preserves_calling_style_when_serialized() {
        for calling_style in [
            CatcherCallingStyle::Balanced,
            CatcherCallingStyle::Aggressive,
            CatcherCallingStyle::Cautious,
            CatcherCallingStyle::Adaptive,
        ] {
            let catcher = CatcherInfo {
                calling_style,
                ..CatcherInfo::from_fielder_info(fielder_info(FielderType::Catcher, 0.0))
            };
            let json = serde_json::to_string(&catcher).unwrap();
            let restored: CatcherInfo = serde_json::from_str(&json).unwrap();
            assert_eq!(restored.calling_style, calling_style);
        }
    }

    fn pitch_skill(pitch_type: PitchType, usage: f64) -> PitchSkill {
        PitchSkill::from_prob(pitch_type, 41.67, 0.7, 0.8, 0.1, 2200.0, 180.0, 0.95, usage)
    }

    fn pitcher_info(pitch_skills: Vec<PitchSkill>) -> PitcherInfo {
        PitcherInfo::from_prob(
            1.85,
            1.8,
            RL::Right,
            ArmSlot::ThreeQuarter,
            PitcherStyle::BalancedPitcher,
            PitcherCharacter::Balanced,
            145.0,
            2200.0,
            0.7,
            90.0,
            0.1,
            0.6,
            0.5,
            0.2,
            1.4,
            0.03,
            pitch_skills,
            FielderInfo::new_pitcher(),
        )
    }

    fn fielder_info(fielder_type: FielderType, reach_range: f64) -> FielderInfo {
        FielderInfo {
            fielder_type,
            reach_range,
            ..FielderInfo::new_pitcher()
        }
    }

    #[test]
    fn pitch_skill_usage_returns_softmax_percentage() {
        let fastball = pitch_skill(PitchType::FourSeamFastball, 2.0);
        let curveball = pitch_skill(PitchType::Curveball, 1.0);
        let pitcher_info = pitcher_info(vec![fastball, curveball]);

        let usage = pitcher_info.pitch_skill_usage(&fastball);

        assert!((usage - 73.10585786300048).abs() < 1e-10);
    }

    #[test]
    fn pitch_skill_usage_matches_by_pitch_type() {
        let fastball = pitch_skill(PitchType::FourSeamFastball, 2.0);
        let curveball = pitch_skill(PitchType::Curveball, 1.0);
        let pitcher_info = pitcher_info(vec![fastball, curveball]);
        let same_pitch_type_with_different_values = pitch_skill(PitchType::FourSeamFastball, -3.0);

        let usage = pitcher_info.pitch_skill_usage(&same_pitch_type_with_different_values);

        assert!((usage - 73.10585786300048).abs() < 1e-10);
    }

    #[test]
    fn pitch_skill_usage_returns_zero_when_pitch_skill_is_missing() {
        let pitcher_info = pitcher_info(vec![pitch_skill(PitchType::FourSeamFastball, 2.0)]);
        let missing_pitch_skill = pitch_skill(PitchType::Curveball, 1.0);

        assert_eq!(pitcher_info.pitch_skill_usage(&missing_pitch_skill), 0.0);
    }

    #[test]
    fn coverage_angle_uses_fielder_type_and_reach_range() {
        let cases = [
            (FielderType::Catcher, 3.0),
            (FielderType::Pitcher, 4.0),
            (FielderType::CornerInfielder, 6.0),
            (FielderType::MiddleInfielder, 8.0),
            (FielderType::Outfielder, 8.0),
        ];

        for (fielder_type, base_angle) in cases {
            assert_eq!(fielder_info(fielder_type, 0.0).coverage_angle(), base_angle);
            assert_eq!(
                fielder_info(fielder_type, 2.0).coverage_angle(),
                base_angle * 1.1
            );
        }
    }
}
