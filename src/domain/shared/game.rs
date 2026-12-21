use super::game_state::{ActiveFielder, ActivePlayer};
use super::game_stats::{
    PlayerGameBatting, PlayerGameBattingMetrics, PlayerGameBattingView, PlayerGameEntry,
    PlayerGameEntryView, PlayerGameFielding, PlayerGameFieldingCandidate, PlayerGameHomeRunView,
    PlayerGamePitching, PlayerGamePitchingDecisionView, PlayerGamePitchingView, PlayerGameRunning,
    PlayerGameRunningView,
};
use super::pitcher_fatigue::PitcherFatigue;
use super::team::Team;
use crate::domain::resolver::fielding_physics::FieldingCatchDiagnostics;
use crate::domain::resolver::fielding_resolver::{
    DefensePlayResult, DoublePlayDefensePlayResult, PlayType,
};
use crate::domain::resolver::pitching_resolver::{LocationBias, PitchDisplacement};
use crate::domain::resolver::running_resolver::{
    DoublePlayRunnerAdvanceResult, RunnerAdvanceResult, RunnersUnsaved, RunningEvent,
    StealRunnerAdvanceResult,
};
use crate::domain::shared::ball::{BallMovement, BattedBall, PitchedBall};
use crate::domain::shared::player::Position;
use crate::domain::shared::stadium::{Base, Stadium};
use crate::t;
use chrono::NaiveDate;
use std::collections::BTreeMap;
use serde::{Deserialize, Serialize};
use std::fmt;
use strum_macros::{AsRefStr, EnumString};
use validator::Validate;

pub const BASE_DISTANCE: f64 = 27.431;

/// A decision made once before a scheduled game. Rain ends an outdoor fixture
/// without a first pitch. Indoor games are independent of outdoor conditions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, EnumString, AsRefStr)]
pub enum Weather {
    Sunny,
    Cloudy,
    Rain,
    Indoor,
}

impl Weather {
    pub fn pregame(is_dome: bool, roll: f64) -> Self {
        if is_dome {
            Self::Indoor
        } else if roll < 0.05 {
            Self::Rain
        } else if roll < 0.40 {
            Self::Cloudy
        } else {
            Self::Sunny
        }
    }
}

#[derive(Clone, Serialize, Deserialize, Debug, EnumString, AsRefStr)]
#[strum(ascii_case_insensitive)]
pub enum GameType {
    Exhibition,
    Regular,
    Postseason,
}
impl fmt::Display for GameType {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match *self {
            GameType::Exhibition => write!(f, "{}", t!("exhibition")),
            GameType::Regular => write!(f, "{}", t!("regular")),
            GameType::Postseason => write!(f, "{}", t!("postseason")),
        }
    }
}

#[derive(Copy, Clone, PartialEq, Eq, Hash, EnumString, Serialize, Deserialize, Debug, AsRefStr)]
#[strum(ascii_case_insensitive)]
pub enum TB {
    Top,
    Bottom,
}
impl std::fmt::Display for TB {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            TB::Top => write!(f, "{}", t!("inning_top")),
            TB::Bottom => write!(f, "{}", t!("inning_bottom")),
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Validate)]
pub struct GameSeason {
    pub start_date: NaiveDate,
    pub season: u16,
}

#[derive(Clone, Serialize, Deserialize, Debug, Validate)]
pub struct GameSchedule {
    pub id: u32,
    pub season: u16,
    pub round_seq: u16,
    pub seq: u16,
    pub planned_date: NaiveDate,
    pub away_team: Team,
    pub home_team: Team,
    pub game_type: GameType,
    pub stadium: Stadium,
    pub max_inning: u8,
    pub base_four_seam_speed: f64,
}

#[derive(Clone, Serialize, Deserialize, Debug, Validate)]
pub struct TeamGameScheduleView {
    #[serde(default)]
    pub stadium_name: Option<String>,
    #[serde(default)]
    pub winning_pitcher: Option<String>,
    #[serde(default)]
    pub losing_pitcher: Option<String>,
    #[serde(default)]
    pub saving_pitcher: Option<String>,
    #[serde(default)]
    pub weather: Option<Weather>,
    #[serde(default)]
    pub makeup_date: Option<NaiveDate>,
    pub id: u32,
    pub planned_date: NaiveDate,
    pub actual_date: Option<NaiveDate>,
    pub away_team: Team,
    pub home_team: Team,
    pub game_type: GameType,
    pub away_points: Option<u8>,
    pub home_points: Option<u8>,
}

#[derive(Clone, Serialize, Deserialize, Debug, Validate)]
pub struct GameHeader {
    #[serde(default)]
    pub weather: Option<Weather>,
    #[serde(default)]
    pub makeup_date: Option<NaiveDate>,
    pub id: u32,
    pub actual_date: NaiveDate,
    pub away_team: Team,
    pub home_team: Team,
    pub game_type: GameType,
    pub away_points: Option<u8>,
    pub home_points: Option<u8>,
    #[serde(default)]
    pub stadium_name: Option<String>,
    #[serde(default)]
    pub winning_pitcher: Option<String>,
    #[serde(default)]
    pub saving_pitcher: Option<String>,
    #[serde(default)]
    pub losing_pitcher: Option<String>,
}

#[derive(Clone, Serialize, Deserialize, Debug, Validate)]
pub struct GameResult {
    pub id: u32,
    pub actual_date: NaiveDate,
    pub innings: Vec<Inning>,
    pub away_total_point: u8,
    pub home_total_point: u8,
    /// All selected players, including unused reserves, keyed by player ID.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub game_roster: BTreeMap<i64, (u16, Position)>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub bullpen: BTreeMap<i64, crate::domain::strategy::bullpen::Usage>,
    pub player_entries: Vec<PlayerGameEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub injuries: Vec<super::injury::PlayerInjury>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub position_player_workloads:
        BTreeMap<i64, crate::domain::strategy::position_player_usage::PositionPlayerWorkload>,
    pub player_pitchings: Vec<PlayerGamePitching>,
    pub player_battings: Vec<PlayerGameBatting>,
    #[serde(default)]
    pub player_contact_states: Vec<super::contact_state::ContactStateRecord>,
    pub player_fieldings: Vec<PlayerGameFielding>,
    #[serde(default)]
    pub player_fielding_candidates: Vec<PlayerGameFieldingCandidate>,
    pub player_runnings: Vec<PlayerGameRunning>,
}
impl GameResult {
    pub fn new(
        id: u32,
        actual_date: NaiveDate,
        away_players: &[ActivePlayer],
        home_players: &[ActivePlayer],
    ) -> Self {
        let player_entries = Self::init_player_game_entries(away_players, home_players);
        Self {
            id: id,
            actual_date: actual_date,
            innings: Vec::new(),
            away_total_point: 0,
            home_total_point: 0,
            game_roster: BTreeMap::new(),
            bullpen: BTreeMap::new(),
            player_entries,
            injuries: Vec::new(),
            position_player_workloads: BTreeMap::new(),
            player_pitchings: Vec::new(),
            player_battings: Vec::new(),
            player_contact_states: Vec::new(),
            player_fieldings: Vec::new(),
            player_fielding_candidates: Vec::new(),
            player_runnings: Vec::new(),
        }
    }

    fn init_player_game_entries(
        away_players: &[ActivePlayer],
        home_players: &[ActivePlayer],
    ) -> Vec<PlayerGameEntry> {
        let mut fielder_records = Vec::new();

        for away_player in away_players {
            fielder_records.push(Self::add_player_game_entry(1, None, away_player));
        }
        for home_player in home_players {
            fielder_records.push(Self::add_player_game_entry(1, None, home_player));
        }

        fielder_records
    }

    fn add_player_game_entry(
        start_count_seq: u16,
        end_count_seq: Option<u16>,
        active_player: &ActivePlayer,
    ) -> PlayerGameEntry {
        PlayerGameEntry::new(
            start_count_seq,
            end_count_seq,
            active_player.fielding_position.unwrap_or(Position::DH),
            active_player.batting_order.unwrap_or(0),
            active_player.id,
        )
    }

    pub(crate) fn record_pitcher_change(&mut self, outgoing: i64, incoming: i64, count_seq: u16) {
        self.record_lineup_change(outgoing, incoming, Position::P, 0, count_seq);
    }

    pub(crate) fn record_lineup_change(
        &mut self,
        outgoing: i64,
        incoming: i64,
        position: Position,
        order: u8,
        count_seq: u16,
    ) {
        if let Some(entry) = self
            .player_entries
            .iter_mut()
            .find(|entry| entry.player_id == outgoing && entry.end_count_seq.is_none())
        {
            entry.end_count_seq = Some(count_seq - 1);
        }
        self.player_entries.push(PlayerGameEntry::new(
            count_seq, None, position, order, incoming,
        ));
    }

    pub fn update_player_game_entry_at_game_end(&mut self, end_count_seq: u16) {
        for player_entry in &mut self.player_entries {
            if player_entry.end_count_seq.is_none() {
                player_entry.end_count_seq = Some(end_count_seq);
            }
        }
    }

    pub fn add_player_pitching(
        &mut self,
        count_seq: u16,
        pitcher_id: i64,
        ball: PitchedBall,
        ball_movement: BallMovement,
        location_bias: LocationBias,
        pitch_displacement: PitchDisplacement,
    ) {
        let player_pitching = PlayerGamePitching {
            count_seq,
            pitcher_id,
            ball,
            ball_movement,
            location_bias,
            pitch_displacement,
        };
        self.player_pitchings.push(player_pitching);
    }

    pub fn add_player_batting(
        &mut self,
        count_seq: u16,
        pitcher_id: i64,
        batter_id: i64,
        metrics: PlayerGameBattingMetrics,
        ball: BattedBall,
        fielder_position: Option<Position>,
        batting_result: BattingResult,
    ) {
        let player_batting = PlayerGameBatting {
            fielding_misplays: None,
            hbp_avoided: metrics.hbp_avoided,
            catcher_blocked: metrics.catcher_blocked,
            catcher_passed_ball: metrics.catcher_passed_ball,
            signed_length_offset_m: metrics.signed_length_offset_m,
            signed_thickness_offset_m: metrics.signed_thickness_offset_m,
            hla_model_version: metrics.hla_model_version,

            hla_handedness_sign: metrics.hla_handedness_sign,
            timing_position_scale: metrics.timing_position_scale,
            actual_bat_angle_deg: metrics.actual_bat_angle_deg,
            swing_decision: None,
            count_seq: count_seq,
            pitcher_id: pitcher_id,
            batter_id: batter_id,
            timing_error: metrics.timing_error,
            bat_speed: metrics.bat_speed,
            angular_velocity: metrics.angular_velocity,
            approach_variation_deg: metrics.approach_variation_deg,
            pull_bias_deg: metrics.pull_bias_deg,
            timing_angle_error: metrics.timing_angle_error,
            final_hla_deg: metrics.final_hla_deg,
            adapted_horizontal_offset_m: metrics.adapted_horizontal_offset_m,
            adapted_vertical_offset_m: metrics.adapted_vertical_offset_m,
            adapted_timing_offset_sec: metrics.adapted_timing_offset_sec,
            timing_impact_x_m: metrics.timing_impact_x_m,
            swing_error_x_m: metrics.swing_error_x_m,
            swing_error_z_m: metrics.swing_error_z_m,
            contact_offset_x_m: metrics.contact_offset_x_m,
            contact_offset_z_m: metrics.contact_offset_z_m,
            thickness_offset_m: metrics.thickness_offset_m,
            length_offset_m: metrics.length_offset_m,
            original_contact_type: metrics.original_contact_type,
            adjusted_contact_type: metrics.adjusted_contact_type,
            ball: ball,
            fielder_position: fielder_position,
            result: batting_result,
        };
        self.player_battings.push(player_batting);
    }

    pub fn add_player_fielding_from_double_play(
        &mut self,
        count_seq: u16,
        result: &DoublePlayDefensePlayResult,
        play_type: PlayType,
    ) {
        let player_fielding = PlayerGameFielding {
            count_seq: count_seq,
            seq: 2,
            catch_diagnostics: None,
            catch_fielder_id: result.thrower_fielder_id,
            catch_fielder_position: result.thrower_fielder_position,
            cutoff_fielder_id: None,
            cutoff_fielder_position: None,
            final_fielder_id: Some(result.final_fielder_id),
            final_fielder_position: Some(result.final_fielder_position),
            time_to_field: 0.0,
            play_type,
        };

        self.player_fieldings.push(player_fielding);
    }

    pub fn add_player_fielding(
        &mut self,
        count_seq: u16,
        catch_fielder_position: Position,
        result: &DefensePlayResult,
        catch_diagnostics: FieldingCatchDiagnostics,
    ) {
        let player_fielding = PlayerGameFielding {
            count_seq: count_seq,
            seq: 1,
            catch_diagnostics: Some(catch_diagnostics),
            catch_fielder_id: result.final_fielder_id,
            catch_fielder_position: catch_fielder_position,
            cutoff_fielder_id: result.cutoff_fielder_id,
            cutoff_fielder_position: result.cutoff_fielder_position,
            final_fielder_id: Some(result.final_fielder_id),
            final_fielder_position: Some(result.final_fielder_position),
            time_to_field: result.time_to_field,
            play_type: result.play_type,
        };

        self.player_fieldings.push(player_fielding);
    }

    pub fn add_player_fielding_from_fly_catch(
        &mut self,
        count_seq: u16,
        fielder_id: i64,
        fielder_position: Position,
        time_to_field: f64,
        play_type: PlayType,
        catch_diagnostics: FieldingCatchDiagnostics,
        second_out: Option<&DefensePlayResult>,
    ) {
        let player_fielding = PlayerGameFielding {
            count_seq: count_seq,
            seq: 1,
            catch_diagnostics: Some(catch_diagnostics),
            catch_fielder_id: fielder_id,
            catch_fielder_position: fielder_position,
            cutoff_fielder_id: second_out.and_then(|play| play.cutoff_fielder_id),
            cutoff_fielder_position: second_out.and_then(|play| play.cutoff_fielder_position),
            final_fielder_id: second_out.map(|play| play.final_fielder_id),
            final_fielder_position: second_out.map(|play| play.final_fielder_position),
            time_to_field: time_to_field,
            play_type: play_type,
        };

        self.player_fieldings.push(player_fielding);
    }

    pub(crate) fn add_player_fielding_from_caught_stealing(
        &mut self,
        count_seq: u16,
        catcher_id: i64,
        covering_fielder: &ActiveFielder,
        relay_fielder: Option<&ActiveFielder>,
    ) {
        self.player_fieldings.push(PlayerGameFielding {
            count_seq,
            // A steal precedes any batted-ball fielding legs on the same count.
            seq: 0,
            catch_diagnostics: None,
            catch_fielder_id: catcher_id,
            catch_fielder_position: Position::C,
            cutoff_fielder_id: relay_fielder.map(|fielder| fielder.id),
            cutoff_fielder_position: relay_fielder.map(|fielder| fielder.position),
            final_fielder_id: Some(covering_fielder.id),
            final_fielder_position: Some(covering_fielder.position),
            time_to_field: 0.0,
            play_type: PlayType::TouchPlay,
        });
    }

    pub fn add_player_running_from_double_play(
        &mut self,
        count_seq: u16,
        seq: u8,
        result: &DoublePlayRunnerAdvanceResult,
    ) {
        let target_runner_id = if let Some(target_runner) = result.target_runner {
            Some(target_runner.id)
        } else {
            None
        };

        let player_running = PlayerGameRunning {
            count_seq: count_seq,
            seq: seq,
            defense_time: result.defense_time,
            runner_time: result.runner_time,
            throw_target_base: result.throw_target_base,
            target_runner_id: target_runner_id,
            event: RunningEvent::DoublePlay,
            play_type: result.play_type,
            ruling: result.ruling,
            runs_scored: result.runs_scored,
            runner_1st_id: result.unsaved_runners.runner_id_on(Base::First),
            runner_2nd_id: result.unsaved_runners.runner_id_on(Base::Second),
            runner_3rd_id: result.unsaved_runners.runner_id_on(Base::Third),
        };
        self.player_runnings.push(player_running);
    }

    pub fn add_player_running_from_stolen_base(
        &mut self,
        count_seq: u16,
        runners: RunnersUnsaved,
        result: &StealRunnerAdvanceResult,
    ) {
        let target_runner_id = if let Some(target_runner) = result.target_runner {
            Some(target_runner.id)
        } else {
            None
        };

        let seq = self
            .player_runnings
            .last()
            .filter(|running| running.count_seq == count_seq)
            .map_or(1, |running| running.seq + 1);
        let player_running = PlayerGameRunning {
            count_seq: count_seq,
            seq,
            defense_time: result.defense_time,
            runner_time: result.runner_time,
            throw_target_base: result.throw_target_base,
            target_runner_id: target_runner_id,
            event: RunningEvent::BaseSteal,
            play_type: PlayType::TouchPlay,
            ruling: result.ruling,
            runs_scored: result.runs_scored(),
            runner_1st_id: runners.runner_id_on(Base::First),
            runner_2nd_id: runners.runner_id_on(Base::Second),
            runner_3rd_id: runners.runner_id_on(Base::Third),
        };
        self.player_runnings.push(player_running);
    }

    pub fn add_player_running(
        &mut self,
        count_seq: u16,
        seq: u8,
        event: RunningEvent,
        result: &RunnerAdvanceResult,
    ) {
        let target_runner_id = if let Some(target_runner) = result.target_runner {
            Some(target_runner.id)
        } else {
            None
        };

        let player_running = PlayerGameRunning {
            count_seq: count_seq,
            seq: seq,
            defense_time: result.defense_time,
            runner_time: result.runner_time,
            throw_target_base: result.throw_target_base,
            target_runner_id: target_runner_id,
            event: event,
            play_type: result.play_type,
            ruling: result.ruling,
            runs_scored: result.runs_scored,
            runner_1st_id: result.unsaved_runners.runner_id_on(Base::First),
            runner_2nd_id: result.unsaved_runners.runner_id_on(Base::Second),
            runner_3rd_id: result.unsaved_runners.runner_id_on(Base::Third),
        };
        self.player_runnings.push(player_running);
    }
}

/// Run attribution from the completed-game pitching statistics.
#[derive(Clone, Copy, Serialize, Deserialize, Debug)]
pub struct GamePitcherRuns {
    pub runs: u16,
    pub earned_runs: Option<u16>,
}

#[derive(Clone, Serialize, Deserialize, Debug, Validate)]
pub struct GameDetail {
    #[serde(default)]
    pub weather: Option<Weather>,
    pub id: u32,
    pub actual_date: NaiveDate,
    pub away_team: Team,
    pub home_team: Team,
    pub game_type: GameType,
    #[serde(default)]
    pub stadium: Stadium,
    pub innings: Vec<Inning>,
    pub away_points: u8,
    pub home_points: u8,
    pub player_entries: Vec<PlayerGameEntryView>,
    pub player_pitchings: Vec<PlayerGamePitchingView>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pitcher_fatigue: BTreeMap<i64, PitcherFatigue>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pitcher_runs: BTreeMap<i64, GamePitcherRuns>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fielding_errors_by_count: BTreeMap<u16, u32>,
    pub player_pitching_decisions: Vec<PlayerGamePitchingDecisionView>,
    pub player_home_runs: Vec<PlayerGameHomeRunView>,
    pub player_battings: Vec<PlayerGameBattingView>,
    pub player_runnings: Vec<PlayerGameRunningView>,
}

#[derive(Clone, Serialize, Deserialize, Debug, Validate)]
pub struct Inning {
    pub seq: u8,
    pub tb: TB,
    pub counts: Vec<Count>,
}
impl Inning {
    pub fn new() -> Self {
        Self {
            seq: 0,
            tb: TB::Bottom,
            counts: Vec::new(),
        }
    }

    pub fn is(&self, seq: u8, tb: TB) -> bool {
        self.seq == seq && self.tb == tb
    }

    pub fn add_count(&mut self, count: Count) {
        self.counts.push(count);
    }
}

#[derive(Clone, Copy, Serialize, Deserialize, Debug, Validate)]
pub struct Count {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fielding_positions: Option<super::stadium::FieldingPositions>,
    pub seq: u16,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hit_and_run: bool,
    pub point: u8,
    pub ball: u8,
    pub strike: u8,
    pub out: u8,
}

#[derive(Clone, Copy, PartialEq, Eq, EnumString, Serialize, Deserialize, Debug, AsRefStr)]
#[strum(ascii_case_insensitive)]
pub enum BattingResult {
    StrikeSwung,
    Take,
    Strikeout,
    Walk,
    WildPitch,
    BalkNoStop,
    BalkInterruptedDelivery,
    HitByPitch,
    Single,
    Double,
    Triple,
    HomeRun,
    Foul,
    FieldersChoice,
    ReachedOnError,
    Out,
    DoublePlay,
    SacrificeBunt,
}
impl std::fmt::Display for BattingResult {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            BattingResult::StrikeSwung => write!(f, "{}", t!("strike_swung")),
            BattingResult::Take => write!(f, "{}", t!("take")),
            BattingResult::Strikeout => write!(f, "{}", t!("strikeout")),
            BattingResult::Walk => write!(f, "{}", t!("walk")),
            BattingResult::WildPitch => write!(f, "{}", t!("wild_pitch")),
            BattingResult::BalkNoStop => write!(f, "{}", t!("balk_no_stop")),
            BattingResult::BalkInterruptedDelivery => write!(f, "{}", t!("balk_interrupted_delivery")),
            BattingResult::HitByPitch => write!(f, "{}", t!("hit_by_pitch")),
            BattingResult::Single => write!(f, "{}", t!("single")),
            BattingResult::Double => write!(f, "{}", t!("double")),
            BattingResult::Triple => write!(f, "{}", t!("triple")),
            BattingResult::HomeRun => write!(f, "{}", t!("homerun")),
            BattingResult::Foul => write!(f, "{}", t!("foul")),
            BattingResult::FieldersChoice => write!(f, "{}", t!("fielders_choice")),
            BattingResult::ReachedOnError => write!(f, "{}", t!("reached_on_error")),
            BattingResult::Out => write!(f, "{}", t!("out")),
            BattingResult::SacrificeBunt => write!(f, "{}", t!("sacrifice_bunt")),
            BattingResult::DoublePlay => write!(f, "{}", t!("double_play")),
        }
    }
}
impl BattingResult {
    pub fn completes_plate_appearance(self) -> bool {
        !matches!(self, Self::Take | Self::StrikeSwung | Self::Foul | Self::WildPitch)
            && !self.is_balk()
    }

    pub fn is_balk(self) -> bool {
        matches!(self, Self::BalkNoStop | Self::BalkInterruptedDelivery)
    }

    pub fn is_out(&self) -> bool {
        matches!(self, BattingResult::Out | BattingResult::Strikeout | BattingResult::SacrificeBunt)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BaseCode {
    First = 0,
    Second = 1,
    Third = 2,
}

#[derive(Clone, Copy, PartialEq, Eq, EnumString, Serialize, Deserialize, Debug, AsRefStr)]
#[strum(ascii_case_insensitive)]
pub enum FieldingResult {
    Success,
    FieldersChoice,
    Error,
}

#[derive(Clone, Copy, PartialEq, Eq, EnumString, Serialize, Deserialize, Debug, AsRefStr)]
#[strum(ascii_case_insensitive)]
pub enum PitchResult {
    Strike,
    Ball,
    HitByPitch,
    WildPitch,
}
