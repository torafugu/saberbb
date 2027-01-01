use crate::domain::shared::batting_timing_or::{AbilityUpperTail, SeasonBattingReference};
use crate::repositories::db::FromRow;
use crate::domain::shared::injury::InjuryHistory;
use crate::config::SimulationConfig;
use crate::domain::shared::game::{
    Count, GameDetail, GameHeader, GamePitcherRuns, GameResult, GameSchedule, GameType, Inning,
    TB, TeamGameScheduleView, Weather,
};
use crate::domain::shared::game_stats::{
    PlayerGameBattingView, PlayerGameEntryView, PlayerGameHomeRunView,
    PlayerGamePitchingDecisionView, PlayerGamePitchingView, PlayerGameRunningView,
};
use crate::domain::shared::player::{
    BatterInfo, CatcherInfo, DefenseSkills, FielderInfo, FielderType, PitchSkill, PitcherInfo,
    Player, PlayerInfo, Position, RunningSkills,
};
use crate::domain::shared::stats::SeasonPitchingStats;
use crate::domain::strategy::pitching_usage::PitcherRole;
use crate::domain::strategy::bullpen::History as BullpenHistory;
use crate::error::AppError;
use crate::repositories::db::{DbClient, SqlDb};
use crate::repositories::sql_helper::game_helper::{
    insert_inning_with_counts, update_game_result_header,
};
use crate::repositories::sql_helper::game_stat_helper::{
    insert_player_game_batting, insert_player_game_entry, insert_player_game_fielding,
    insert_player_game_fielding_candidate,
    insert_player_game_pitching, insert_player_game_running,
    refresh_player_game_pitching_decisions,
};
use anyhow::Result;
use chrono::NaiveDate;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::BTreeMap;
use tracing::info;

pub use crate::domain::registration::automatic::Registration;

pub trait GameResultWriter {
    fn save_round_batch(&mut self, games: &[(&GameResult, &[Registration])]) -> Result<(), AppError> {
        for &(game, plans) in games {
            self.save_round_game(game, plans)?;
        }
        Ok(())
    }

    fn save_round_game(&mut self, game: &GameResult, plans: &[Registration]) -> Result<(), AppError> {
        if !plans.is_empty() {
            return Err(AppError::Internal(anyhow::anyhow!(
                "Registration changes require transactional storage"
            )));
        }
        self.update_game_result(game)
    }

    fn update_game_result(&mut self, game: &GameResult) -> Result<(), AppError>;
}

pub trait GameRoundWriter {
    fn record_pregame_weather(&mut self, id: u32, weather: Weather) -> Result<Weather>;

    fn record_weather_batch(&mut self, forecasts: &[(u32, Weather)]) -> Result<Vec<Weather>> {
        forecasts.iter().map(|&(id, w)| self.record_pregame_weather(id, w)).collect()
    }


    fn load_simulation_settings(&self) -> Result<SimulationConfig> {
        Ok(SimulationConfig::default())
    }

    fn update_current_round_seq(&mut self) -> Result<usize, AppError>;
}

pub trait GameScheduleReader {
    /// Unlike previews and read-only replays, a round may call up reserves.
    fn load_round_candidates(&self) -> Result<Vec<GameSchedule>, AppError> {
        self.load_game_schedules_to_process()
    }

    fn registration_before_game(
        &self,
        _team: &crate::domain::shared::team::Team,
        _date: NaiveDate,
    ) -> Result<Option<Registration>> {
        Ok(None)
    }

    fn registration_for_fixture(
        &self,
        team: &crate::domain::shared::team::Team,
        game: &GameSchedule,
    ) -> Result<Option<Registration>, AppError> {
        Ok(self.registration_before_game(team, game.planned_date)?)
    }

    fn load_game_schedules_to_process(&self) -> Result<Vec<GameSchedule>, AppError>;
    fn load_season_roster_swing_powers(&self, season: u16) -> Result<Vec<f64>, AppError>;
    fn freeze_batting_timing_or_reference(&self, _season: u16) -> Result<(), AppError> {
        Ok(())
    }

    fn load_batting_timing_or_reference(
        &self,
        _season: u16,
    ) -> Result<Option<SeasonBattingReference>, AppError> {
        Ok(None)
    }

    fn load_player_injury_history(&self, _game: &GameSchedule) -> Result<InjuryHistory, AppError> {
        Ok(Default::default())
    }
    fn bullpen_history(&self, _game: &GameSchedule) -> Result<BullpenHistory> {
        Ok(Default::default())
    }
    fn pitcher_roles(&self, _game: &GameSchedule) -> Result<BTreeMap<i64, PitcherRole>> {
        Ok(BTreeMap::new())
    }

    fn load_manager_office(&self, _game: &GameSchedule, _pregame: &mut ReplayPregame) -> Result<()> {
        Ok(())
    }

    fn load_pitcher_workload(&self, _game: &GameSchedule) -> Result<BTreeMap<i64, f64>, AppError> {
        Ok(Default::default())
    }
    fn load_position_player_fatigue(
        &self,
        _game: &GameSchedule,
    ) -> Result<BTreeMap<i64, f64>, AppError> {
        Ok(Default::default())
    }
    fn load_recent_batting_form(
        &self,
        _game: &GameSchedule,
    ) -> Result<BTreeMap<i64, f64>, AppError> {
        Ok(BTreeMap::new())
    }
    fn load_pitcher_season_stats(&self, _game: &GameSchedule) -> Result<SeasonPitchingStats, AppError> {
        Ok(SeasonPitchingStats::default())
    }
    fn load_team_game_schedules(
        &self,
        team_id: u16,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> Result<Vec<TeamGameScheduleView>, AppError>;
}

pub trait ProcessedGameReader {
    fn load_processed_seasons(&self) -> Result<Vec<u16>, AppError>;
    fn load_processed_game_headers(&self, season: u16) -> Result<Vec<GameHeader>, AppError>;
}

pub trait GameDetailReader {
    fn load_game_detail(&self, game_id: u32) -> Result<GameDetail, AppError>;
}

pub trait GamePlayByPlayReader {
    fn load_innings(&self, game_id: u32) -> Result<Vec<Inning>, AppError>;
    fn load_player_game_entry_views(
        &self,
        game_id: u32,
    ) -> Result<Vec<PlayerGameEntryView>, AppError>;
    fn load_player_game_batting_views(
        &self,
        game_id: u32,
    ) -> Result<Vec<PlayerGameBattingView>, AppError>;
    fn load_player_game_home_run_views(
        &self,
        game_id: u32,
    ) -> Result<Vec<PlayerGameHomeRunView>, AppError>;
    fn load_player_game_pitching_views(
        &self,
        game_id: u32,
    ) -> Result<Vec<PlayerGamePitchingView>, AppError>;
    fn load_player_game_pitching_decision_views(
        &self,
        game_id: u32,
    ) -> Result<Vec<PlayerGamePitchingDecisionView>, AppError>;
    fn load_player_game_running_views(
        &self,
        game_id: u32,
    ) -> Result<Vec<PlayerGameRunningView>, AppError>;
    fn load_counts(
        &self,
        game_id: u32,
        inning_seq: u8,
        inning_tb: TB,
    ) -> Result<Vec<Count>, AppError>;
}

pub trait GamePlayerReader {
    fn load_team_players(&self, team_id: u16) -> Result<Vec<Player>, AppError>;
    fn load_running_skills(&self, player_id: i64) -> Result<RunningSkills, AppError>;
    fn load_batter_info(&self, player_id: i64) -> Result<BatterInfo, AppError>;
    fn load_fielder_info(
        &self,
        player_id: i64,
        fielder_type: FielderType,
    ) -> Result<FielderInfo, AppError>;
    fn load_catcher_info(&self, player_id: i64) -> Result<CatcherInfo, AppError>;
    fn load_pitcher_info(&self, player_id: i64) -> Result<PitcherInfo, AppError>;
    fn load_pitch_skill(&self, player_id: i64) -> Result<Vec<PitchSkill>, AppError>;
    fn load_defense_skills(&self, player_id: i64) -> Result<DefenseSkills, AppError>;
}

pub trait GameRoundRepository: GameScheduleReader + GameResultWriter + GameRoundWriter {}
impl<T> GameRoundRepository for T where T: GameScheduleReader + GameResultWriter + GameRoundWriter {}

pub trait GameRepository:
    GameRoundRepository
    + ProcessedGameReader
    + GameDetailReader
    + GamePlayByPlayReader
    + GamePlayerReader
{
}
impl<T> GameRepository for T where
    T: GameRoundRepository
        + ProcessedGameReader
        + GameDetailReader
        + GamePlayByPlayReader
        + GamePlayerReader
{
}

#[derive(Clone, Debug)]
pub struct SqlGameRepository {
    db_client: DbClient,
    workload: Option<std::sync::Arc<super::season_workload::Cache>>,
}

#[derive(Clone, Default)]
pub struct ReplayPregame {
    pub(crate) manager_office: Option<crate::domain::strategy::manager_office::GamePlan>,
    pub bullpen: BullpenHistory,
    pub pitcher_roles: BTreeMap<i64, PitcherRole>,
    pub pitcher_loads: BTreeMap<i64, f64>,
    pub position_fatigue: BTreeMap<i64, f64>,
    pub batting_form: BTreeMap<i64, f64>,
    pub(crate) farm_windows: BTreeMap<i64, crate::domain::registration::farm::Window>,
    pub opportunities: std::collections::BTreeSet<i64>,
    pub pitching_stats: SeasonPitchingStats,
    pub batting_timing_or_reference: Option<SeasonBattingReference>,
}

const SEASON_BATTER_ROSTER_SQL: &str = "
    WITH season_games AS (
        SELECT away_team_id, home_team_id, game_type FROM game WHERE season = ?1
    ), roster_games AS (
        SELECT away_team_id, home_team_id FROM season_games
        WHERE game_type = 'Regular'
           OR NOT EXISTS (SELECT 1 FROM season_games WHERE game_type = 'Regular')
    ), roster_teams AS (
        SELECT away_team_id AS team_id FROM roster_games
        UNION
        SELECT home_team_id FROM roster_games
    )
    SELECT {projection}
    FROM roster_teams r
    JOIN player_info p ON p.team_id = r.team_id
    JOIN defense_skills d ON d.player_id = p.id
    JOIN batter_info b ON b.player_id = p.id
    WHERE d.position <> 'P' COLLATE NOCASE";

pub fn clear_batting_timing_references(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch("DROP TABLE IF EXISTS season_batting_timing_reference")
}

fn roster_batting_timing_reference(
    conn: &Connection,
    season: u16,
) -> Result<Option<SeasonBattingReference>, AppError> {
    let mut statement = conn.prepare(&SEASON_BATTER_ROSTER_SQL.replace("{projection}", "p.batting_side, b.*"))?;
    let mut rows = statement.query([season])?;
    let mut batters = Vec::new();
    while let Some(row) = rows.next()? {
        batters.push(BatterInfo::from_row(row)?);
    }
    Ok(SeasonBattingReference::from_batters(batters))
}

fn saved_batting_timing_reference(
    conn: &Connection,
    season: u16,
) -> Result<Option<SeasonBattingReference>, AppError> {
    let table_exists: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_schema WHERE type='table'
                        AND name='season_batting_timing_reference')",
        [],
        |row| row.get(0),
    )?;
    if !table_exists {
        return Ok(None);
    }

    let upper_p80 = if super::fielding_scoring::has_column(
        conn,
        "season_batting_timing_reference",
        "speed_power_angle_p80",
    )? {
        "speed_power_angle_p80"
    } else {
        "NULL"
    };
    let (mut reference, json) = match conn
        .query_row(
            &format!(
                "SELECT eye_median, eye_p80, timing_median, timing_p80, {upper_p80}
             FROM season_batting_timing_reference WHERE season = ?1"
            ),
            [season],
            |row| {
                Ok((
                    SeasonBattingReference {
                        eye: AbilityUpperTail {
                            median: row.get(0)?,
                            p80: row.get(1)?,
                        },
                        timing: AbilityUpperTail {
                            median: row.get(2)?,
                            p80: row.get(3)?,
                        },
                        speed_power_angle_p80: None,
                    },
                    row.get::<_, Option<String>>(4)?,
                ))
            },
        )
        .optional()?
    {
        Some(row) => row,
        None => return Ok(None),
    };
    if let Some(json) = json {
        reference.speed_power_angle_p80 =
            Some(serde_json::from_str(&json).map_err(anyhow::Error::from)?);
    }
    Ok(Some(reference))
}

fn batting_timing_reference(
    conn: &Connection,
    season: u16,
) -> Result<Option<SeasonBattingReference>, AppError> {
    match saved_batting_timing_reference(conn, season)? {
        Some(mut reference) => {
            if reference.speed_power_angle_p80.is_none() {
                reference.speed_power_angle_p80 = roster_batting_timing_reference(conn, season)?
                    .and_then(|roster| roster.speed_power_angle_p80);
            }
            Ok(Some(reference))
        }
        None => roster_batting_timing_reference(conn, season),
    }
}

impl SqlGameRepository {
    /// Read-only access for full-game diagnostic simulations.
    pub fn read_only(path: &std::path::Path) -> Result<Self> {
        Ok(Self { db_client:DbClient {db:SqlDb::read_only(path)?}, workload: None })
    }

    pub(crate) fn save_simulation_settings(&self, settings: &SimulationConfig) -> Result<()> {
        let conn = self.db_client.get_conn()?;
        super::simulation_settings::save(&conn, settings)
    }

    pub fn replay_simulation_settings(&self) -> Result<SimulationConfig> {
        let conn = self.db_client.get_conn()?;
        super::simulation_settings::read_for_replay(&conn)
    }

    /// Load one batting-eye rating per batter on the season rosters.
    pub fn load_season_roster_batting_eyes(&self, season: u16) -> Result<Vec<f64>, AppError> {
        self.load_season_roster_batter_attribute(season, "batting_eye")
    }

    fn load_season_roster_batter_attribute(
        &self,
        season: u16,
        attribute: &str,
    ) -> Result<Vec<f64>, AppError> {
        let conn = self.db_client.get_conn()?;
        let mut stmt = conn.prepare(&SEASON_BATTER_ROSTER_SQL.replace("{projection}", &format!("b.{attribute}")))?;
        let values = stmt.query_map(params![season], |row| row.get(0))?;
        Ok(values.collect::<Result<Vec<_>, _>>()?)
    }

    /// Load frozen pregame inputs from the diagnostic's read-only snapshot.
    pub fn replay_pregame(
        conn: &rusqlite::Connection,
        games: &[GameSchedule],
    ) -> Result<Vec<ReplayPregame>> {
        Self::replay_pregame_with_recovery(conn, games, true)
    }

    /// Keep the original uniform fatigue model for controlled catcher comparisons.
    pub fn replay_pregame_with_uniform_recovery(
        conn: &rusqlite::Connection,
        games: &[GameSchedule],
    ) -> Result<Vec<ReplayPregame>> {
        Self::replay_pregame_with_recovery(conn, games, false)
    }

    fn replay_pregame_with_recovery(
        conn: &rusqlite::Connection,
        games: &[GameSchedule],
        personalized: bool,
    ) -> Result<Vec<ReplayPregame>> {
        let has_history: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM game WHERE actual_date IS NOT NULL)",
            [],
            |row| row.get(0),
        )?;
        let mut references = BTreeMap::new();
        let settings = super::simulation_settings::read_for_replay(conn)?;
        if settings.batting_timing_or_correction || settings.uses_roster_batting_correction() {
            for game in games {
                if let std::collections::btree_map::Entry::Vacant(entry) =
                    references.entry(game.season)
                {
                    entry.insert(batting_timing_reference(conn, game.season)?);
                }
            }
        }
        if !has_history {
            return Ok(games.iter().map(|game| ReplayPregame {
                batting_timing_or_reference: references.get(&game.season).copied().flatten(),
                ..Default::default()
            }).collect());
        }
        anyhow::ensure!(
            super::stat_cache::is_ready(conn)?,
            "saved statistics need a current cache; build it with --rebuild-stats before rerunning the diagnostic"
        );
        games
            .iter()
            .map(|game| {
                let mut farm_windows = BTreeMap::new();
                if matches!(game.game_type, GameType::Regular) && settings.player_form {
                    for team in [&game.away_team, &game.home_team] {
                        farm_windows.extend(super::registration::farm::windows(
                            conn, team.id, game.season, game.planned_date, &team.players, |_| true,
                        )?);
                    }
                }
                Ok(ReplayPregame {
                    farm_windows,
                    batting_timing_or_reference: references.get(&game.season).copied().flatten(),
                    bullpen: super::bullpen::history(conn, game)?,
                    pitcher_roles: super::pitcher_roles::read(conn, game.away_team.id, game.home_team.id)?,
                    pitcher_loads: super::pitcher_workload::load_before_game(conn, game)?,
                    position_fatigue: if personalized {
                        super::position_player_workload::load_before_game(conn, game)?
                    } else {
                        super::position_player_workload::load_before_game_uniform(conn, game)?
                    },
                    opportunities: Default::default(),
                    batting_form: super::batting_stat_cache::load_form_before_game(conn, game)?,
                    pitching_stats: super::pitching_stat_cache::load_season_before_game(
                        conn, game,
                    )?,
                    manager_office: None,
                })
            })
            .collect()
    }

    fn weather_column(&self) -> Result<&'static str, AppError> {
        let conn = self.db_client.get_conn()?;
        Ok(super::weather::column(&conn)?)
    }

    fn makeup_date_column(&self) -> Result<&'static str, AppError> {
        let conn = self.db_client.get_conn()?;
        Ok(if super::fielding_scoring::has_column(&conn, "game", "makeup_for")? {
            "(SELECT planned_date FROM game replacement WHERE replacement.makeup_for=g.id)"
        } else {
            "NULL"
        })
    }

    pub fn new() -> Result<Self> {
        let db_client = DbClient { db: SqlDb::new()? };
        let mut conn = db_client.get_conn()?;
        super::weather::upgrade(&mut conn)?;
        ensure_season_indexes(&conn)?;
        Ok(Self { db_client, workload: None })
    }
}
fn ensure_season_indexes(conn: &Connection) -> rusqlite::Result<()> {
    if conn.table_exists(None, "game")? {
        conn.execute_batch(include_str!("../../migrations/upgrades/season_indexes.sql"))?;
    }
    Ok(())
}

impl GameResultWriter for SqlGameRepository {
    fn update_game_result(&mut self, game: &GameResult) -> Result<(), AppError> {
        self.save_round_game(game, &[])
    }

    #[tracing::instrument(skip(self, game, plans), fields(game_id = %game.id), err)]
    fn save_round_game(&mut self, game: &GameResult, plans: &[Registration]) -> Result<(), AppError> {
        self.save_round_batch(&[(game, plans)])
    }

    fn save_round_batch(&mut self, games: &[(&GameResult, &[Registration])]) -> Result<(), AppError> {
        // Only independent teams share a batch. Finish roster reads before
        // taking the SQLite writer lock, including for career-ending injuries.
        let retirements = games.iter().map(|(game, _)| self.retirements(game))
            .collect::<Result<Vec<_>, _>>()?;
        self.db_client.transaction(|tx| {
            for (&(game, plans), retired) in games.iter().zip(&retirements) {
                self.write_game(tx, game, plans, retired)?;
            }
            Ok(())
        })
    }
}

impl SqlGameRepository {
    pub(crate) fn for_simulation(mut self) -> Self {
        self.workload = Some(Default::default());
        self
    }

    fn retirements(&self, game: &GameResult) -> Result<Vec<Registration>, AppError> {
        info!("save_game_result() started");
        // A retirement also closes a manually managed roster spot on the injury date.
        // Keep player_info and all historical contributions intact.
        let mut retirements = Vec::new();
        use crate::domain::shared::injury::InjurySeverity;
        for injury in game.injuries.iter().filter(|i| i.severity == InjurySeverity::CareerEnding) {
            let conn = self.db_client.get_conn()?;
            let team: u16 = conn.query_row(
                "SELECT team_id FROM player_info WHERE id=?1",
                [injury.player_id],
                |r| r.get(0),
            )?;
            drop(conn);
            let players = self.load_team_players(team)?;
            let conn = self.db_client.get_conn()?;
            let mut active = super::registration::active_ids(&conn, team, &players)?;
            active.remove(&injury.player_id);
            retirements.push(Registration {
                team,
                active,
                moves: vec![(injury.player_id, false, "retirement")],
                ..Default::default()
            });
        }
        Ok(retirements)
    }

    fn write_game(&self, tx: &rusqlite::Transaction, game: &GameResult,
                  plans: &[Registration], retirements: &[Registration]) -> Result<(), AppError> {
        let detail_timer = crate::perf::start("write_game");
        if !super::fielding_scoring::has_column(tx, "count", "fielding_positions")? {
            tx.execute_batch("ALTER TABLE count ADD COLUMN fielding_positions TEXT")?;
        }
        update_game_result_header(&self.db_client, tx, game)?;
        for plan in plans.iter().chain(retirements) {
            super::registration::save_plan(tx, game, plan).map_err(AppError::Internal)?;
        }
        if !tx.table_exists(None, "game_roster")? {
            tx.execute_batch(include_str!("../../migrations/ddl/game_roster_table.sql"))?;
        }
        tx.execute("DELETE FROM game_roster WHERE game_id=?1", [game.id])?;
        {
            let mut insert = tx.prepare(
                "INSERT INTO game_roster(game_id,team_id,player_id,position) VALUES(?1,?2,?3,?4)"
            )?;
            for (&id, &(team, position)) in &game.game_roster {
                insert.execute((game.id, team, id, position))?;
            }
        }
        super::batting_stat_cache::ensure_pitch_outcome_columns(tx)?;
        super::fielding_scoring::ensure_schema(tx)?;

        for inning in &game.innings {
            insert_inning_with_counts(&self.db_client, tx, game.id, inning)?;
        }

        for player_game_entry in &game.player_entries {
            insert_player_game_entry(&self.db_client, tx, game.id, player_game_entry)?;
        }

        for player_game_pitching in &game.player_pitchings {
            insert_player_game_pitching(&self.db_client, tx, game.id, player_game_pitching)?;
        }

        for player_game_batting in &game.player_battings {
            insert_player_game_batting(&self.db_client, tx, game.id, player_game_batting)?;
        }

        for state in &game.player_contact_states {
            crate::repositories::sql_helper::game_stat_helper::insert_contact_state(
                &self.db_client, tx, game.id, state,
            )?;
        }

        for player_game_fielding in &game.player_fieldings {
            insert_player_game_fielding(&self.db_client, tx, game.id, player_game_fielding)?;
        }

        for candidate in &game.player_fielding_candidates {
            insert_player_game_fielding_candidate(&self.db_client, tx, game.id, candidate)?;
        }

        for player_game_running in &game.player_runnings {
            insert_player_game_running(&self.db_client, tx, game.id, player_game_running)?;
        }

        drop(detail_timer);
        let _stats_timer = crate::perf::start("stats");
        crate::perf::measure("stats.pitcher_workload", || {
            super::pitcher_workload::record_game(tx, game.id)
        })?;
        crate::perf::measure("stats.bullpen", || {
            super::bullpen::record(tx, game)
        })?;
        crate::perf::measure("stats.position_workload", || {
            super::position_player_workload::record_game(tx, game)
        })?;
        crate::perf::measure("stats.injuries", || {
            super::player_injuries::record_game(tx, game)
        })?;
        crate::perf::measure("stats.decisions", || {
            refresh_player_game_pitching_decisions(&self.db_client, tx, game.id)
        })?;
        crate::repositories::stat_cache::refresh_game(tx,game.id).map_err(AppError::Internal)?;

        Ok(())
    }
}

impl GameRoundWriter for SqlGameRepository {
    fn record_pregame_weather(&mut self, id: u32, weather: Weather) -> Result<Weather> {
        let mut conn = self.db_client.get_conn()?;
        super::weather::record(&mut conn, id, weather)
    }

    fn record_weather_batch(&mut self, forecasts: &[(u32, Weather)]) -> Result<Vec<Weather>> {
        let mut conn = self.db_client.get_conn()?;
        super::weather::record_batch(&mut conn, forecasts)
    }


    fn load_simulation_settings(&self) -> Result<SimulationConfig> {
        let conn = self.db_client.get_conn()?;
        super::simulation_settings::load_or_import(&conn)
    }

    #[tracing::instrument(skip(self), err)]
    fn update_current_round_seq(&mut self) -> Result<usize, AppError> {
        info!("update_current_round_seq() started");
        let update_game_season_sql =
            "UPDATE game_season SET current_round_seq = current_round_seq + 1";
        self.db_client.execute(update_game_season_sql, params![])
    }
}

impl ProcessedGameReader for SqlGameRepository {
    #[tracing::instrument(skip(self), err)]
    fn load_processed_seasons(&self) -> Result<Vec<u16>, AppError> {
        let weather = self.weather_column()?;
        let query = format!("SELECT DISTINCT g.season FROM game g
            INNER JOIN game_season ON current_season >= g.season
            WHERE g.actual_date IS NOT NULL OR {weather}='Rain' ORDER BY g.season");
        self.db_client.query_rows::<u16>(&query, params![])
    }

    #[tracing::instrument(skip(self), fields(season = %season), err)]
    fn load_processed_game_headers(&self, season: u16) -> Result<Vec<GameHeader>, AppError> {
        let decisions = self.decision_source()?;
        let weather = self.weather_column()?;
        let makeup_date = self.makeup_date_column()?;
        let query = format!(
            "SELECT g.id, COALESCE(g.actual_date,g.planned_date) AS actual_date, {weather} AS weather, {makeup_date} AS makeup_date,
                    g.away_team_id, away.name AS away_team_name,
                    g.home_team_id, home.name AS home_team_name, g.game_type,
                    g.away_points, g.home_points, stadium.name AS stadium_name,
                    MAX(CASE d.decision WHEN 'Win' THEN p.last_name END) AS winning_pitcher,
                    MAX(CASE d.decision WHEN 'Save' THEN p.last_name END) AS saving_pitcher,
                    MAX(CASE d.decision WHEN 'Loss' THEN p.last_name END) AS losing_pitcher
             FROM game g
             LEFT JOIN team away ON away.id = g.away_team_id
             LEFT JOIN team home ON home.id = g.home_team_id
             LEFT JOIN stadium ON stadium.id = g.stadium_id
             LEFT JOIN {decisions} d ON d.game_id = g.id AND d.decision IN ('Win','Save','Loss')
             LEFT JOIN player_info p ON p.id = d.pitcher_id
             WHERE g.season = ?1 AND (g.actual_date IS NOT NULL OR {weather}='Rain')
               AND EXISTS (SELECT 1 FROM game_season s WHERE s.current_season > g.season
                   OR (s.current_season = g.season AND s.current_round_seq >= g.round_seq))
             GROUP BY g.id ORDER BY COALESCE(g.actual_date,g.planned_date), g.id"
        );
        self.db_client.query_rows::<GameHeader>(&query, params![season])
    }
}

impl SqlGameRepository {
    // A managed team's next fixture can be beyond the current round after a bye.
    pub(crate) fn pending_games(&self, fixture: Option<u32>) -> Result<Vec<GameSchedule>, AppError> {
        self.pending_rosters(fixture, true)
    }

    fn pending_rosters(&self, fixture: Option<u32>, active_only: bool) -> Result<Vec<GameSchedule>, AppError> {
        let weather = self.weather_column()?;
        let query = format!("SELECT
                            g.id AS game_id,
                            g.season,
                            g.round_seq,
                            g.seq,
                            planned_date,
                            g.away_team_id, 
                            t_away.name AS away_team_name,
                            g.home_team_id AS game_home_team_id,
                            t_home.name AS home_team_name,
                            g.stadium_id AS stadium_id,
                            st.*,
                            g.game_type,
                            COALESCE(l.max_inning, 12) AS max_inning,
                            COALESCE(l.base_four_seam_speed, 40.833) AS base_four_seam_speed
                            FROM game g
                            LEFT JOIN team t_away ON g.away_team_id = t_away.id
            		        LEFT JOIN 
                		        team t_home ON g.home_team_id = t_home.id
                            LEFT JOIN
                                stadium st ON g.stadium_id = st.id
                            LEFT JOIN
                                league l ON t_away.league_id = l.id
                            WHERE g.actual_date IS NULL AND {weather} IS NOT 'Rain'
                              AND (g.id = ?1 OR (?1 IS NULL AND EXISTS (
                                  SELECT 1 FROM game_season s WHERE s.current_season = g.season
                                  AND s.current_round_seq = g.round_seq)))
                            ORDER BY g.planned_date, g.seq, g.id");
        let mut game_schedules = self
            .db_client
            .query_rows::<GameSchedule>(&query, params![fixture])?;

        // Load each club once for this round. Each fixture owns its copy;
        // registration changes, workload and injuries are still read before play.
        let mut rosters = BTreeMap::new();
        for game in &mut game_schedules {
            for team in [&mut game.away_team, &mut game.home_team] {
                let roster = match rosters.entry(team.id) {
                    std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                    std::collections::btree_map::Entry::Vacant(entry) => {
                        let mut players = self.load_team_players(team.id)?;
                        let conn = self.db_client.get_conn().map_err(|e| AppError::Internal(e.into()))?;
                        if active_only {
                            let active = super::registration::active_ids(&conn, team.id, &players)
                                .map_err(AppError::Internal)?;
                            players.retain(|p| active.contains(&p.info.id));
                        }
                        let manager = super::batting_personnel_repository::load_team_manager(&conn, team.id)
                            .map_err(AppError::Internal)?;
                        entry.insert((players, manager))
                    }
                };
                (team.players, team.manager) = roster.clone();
            }
        }
        Ok(game_schedules)
    }
}

impl GameScheduleReader for SqlGameRepository {
    fn load_round_candidates(&self) -> Result<Vec<GameSchedule>, AppError> {
        self.pending_rosters(None, false)
    }

    fn registration_before_game(
        &self,
        team: &crate::domain::shared::team::Team,
        date: NaiveDate,
    ) -> Result<Option<Registration>> {
        let conn = self.db_client.get_conn()?;
        Ok(Some(super::registration::snapshot(&conn, team, date)?))
    }

    fn registration_for_fixture(
        &self,
        team: &crate::domain::shared::team::Team,
        game: &GameSchedule,
    ) -> Result<Option<Registration>, AppError> {
        let conn = self.db_client.get_conn()?;
        let mut state = super::registration::snapshot(&conn, team, game.planned_date)?;
        super::registration::batting_sample(&conn, &mut state, game)?;
        if matches!(game.game_type, GameType::Regular) {
            state.title_decided = match &self.workload {
                Some(cache) => cache.race.decided(&conn, game.season, game.planned_date, team.id)?,
                None => super::development::race::decided(&conn, game.season, game.planned_date, team.id)?,
            };
            super::registration::recent_outings(&conn, &mut state, game)?;
            state.windows = super::registration::farm::windows(
                &conn, team.id, game.season, game.planned_date, &team.players,
                |id| state.active.contains(&id),
            )?;
        }
        Ok(Some(state))
    }

    #[tracing::instrument(skip(self), err)]
    fn load_game_schedules_to_process(&self) -> Result<Vec<GameSchedule>, AppError> {
        info!("load_game_schedules_to_process() started");
        self.pending_games(None)
    }

    fn load_season_roster_swing_powers(&self, season: u16) -> Result<Vec<f64>, AppError> {
        self.load_season_roster_batter_attribute(season, "swing_power")
    }

    fn freeze_batting_timing_or_reference(&self, season: u16) -> Result<(), AppError> {
        let mut conn = self.db_client.get_conn()?;
        let complete = |conn: &Connection| -> Result<bool, AppError> {
            Ok(saved_batting_timing_reference(conn, season)?
                .is_some_and(|reference| reference.speed_power_angle_p80.is_some()))
        };
        if complete(&conn)? {
            return Ok(());
        }
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if !complete(&tx)?
            && let Some(reference) = roster_batting_timing_reference(&tx, season)?
        {
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS season_batting_timing_reference (
                    season INTEGER PRIMARY KEY,
                    eye_median REAL NOT NULL,
                    eye_p80 REAL NOT NULL,
                    timing_median REAL NOT NULL,
                    timing_p80 REAL NOT NULL,
                    speed_power_angle_p80 TEXT
                )",
            )?;
            if !super::fielding_scoring::has_column(
                &tx,
                "season_batting_timing_reference",
                "speed_power_angle_p80",
            )? {
                tx.execute_batch(
                    "ALTER TABLE season_batting_timing_reference ADD COLUMN speed_power_angle_p80 TEXT",
                )?;
            }
            let upper_p80 = serde_json::to_string(&reference.speed_power_angle_p80)
                .map_err(anyhow::Error::from)?;
            tx.execute(
                "INSERT INTO season_batting_timing_reference
                    (season, eye_median, eye_p80, timing_median, timing_p80, speed_power_angle_p80)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT (season) DO UPDATE
                    SET speed_power_angle_p80 = excluded.speed_power_angle_p80
                    WHERE season_batting_timing_reference.speed_power_angle_p80 IS NULL",
                params![
                    season,
                    reference.eye.median,
                    reference.eye.p80,
                    reference.timing.median,
                    reference.timing.p80,
                    upper_p80
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    fn load_batting_timing_or_reference(
        &self,
        season: u16,
    ) -> Result<Option<SeasonBattingReference>, AppError> {
        let conn = self.db_client.get_conn()?;
        batting_timing_reference(&conn, season)
    }

    fn load_player_injury_history(&self, game: &GameSchedule) -> Result<InjuryHistory, AppError> {
        let conn = self.db_client.get_conn()?;
        Ok(super::player_injuries::load_before_game(&conn, game)?)
    }

    fn bullpen_history(&self, game: &GameSchedule) -> Result<BullpenHistory> {
        let conn = self.db_client.get_conn()?;
        super::bullpen::history(&conn, game)
    }
    fn pitcher_roles(&self, game: &GameSchedule) -> Result<BTreeMap<i64, PitcherRole>> {
        let conn = self.db_client.get_conn()?;
        super::pitcher_roles::read(&conn, game.away_team.id, game.home_team.id)
    }

    fn load_manager_office(&self, game: &GameSchedule, pregame: &mut ReplayPregame) -> Result<()> {
        let conn = self.db_client.get_conn()?;
        pregame.manager_office = super::manager_office::for_game(&conn, game)?;
        Ok(())
    }

    fn load_pitcher_workload(&self, game: &GameSchedule) -> Result<BTreeMap<i64, f64>, AppError> {
        let conn = self.db_client.get_conn()?;
        if let Some(cache) = &self.workload {
            return Ok(cache.pitchers(&conn, game)?);
        }
        Ok(super::pitcher_workload::load_before_game(&conn, game)?)
    }

    fn load_position_player_fatigue(
        &self,
        game: &GameSchedule,
    ) -> Result<BTreeMap<i64, f64>, AppError> {
        let conn = self.db_client.get_conn()?;
        if let Some(cache) = &self.workload {
            return Ok(cache.fielders(&conn, game)?);
        }
        Ok(super::position_player_workload::load_before_game(
            &conn, game,
        )?)
    }

    fn load_recent_batting_form(
        &self,
        game: &GameSchedule,
    ) -> Result<BTreeMap<i64, f64>, AppError> {
        if matches!(game.game_type, GameType::Exhibition) {
            return Ok(BTreeMap::new());
        }
        super::stat_cache::ensure_ready(&self.db_client).map_err(AppError::Internal)?;
        let conn = self.db_client.get_conn()?;
        Ok(super::batting_stat_cache::load_form_before_game(
            &conn, game,
        )?)
    }

    fn load_pitcher_season_stats(&self, game: &GameSchedule) -> Result<SeasonPitchingStats, AppError> {
        if matches!(game.game_type, GameType::Exhibition) {
            return Ok(SeasonPitchingStats::default());
        }
        super::stat_cache::ensure_ready(&self.db_client).map_err(AppError::Internal)?;
        let conn = self.db_client.get_conn()?;
        super::pitching_stat_cache::load_season_before_game(&conn, game).map_err(AppError::Internal)
    }

    #[tracing::instrument(skip(self), fields(team_id = %team_id, start_date = %start_date, end_date = %end_date), err)]
    fn load_team_game_schedules(
        &self,
        team_id: u16,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> Result<Vec<TeamGameScheduleView>, AppError> {
        self.team_fixtures(team_id, None, Some(start_date), Some(end_date))
    }
}

impl SqlGameRepository {
    fn decision_source(&self) -> Result<&'static str, AppError> {
        // Older databases may have completed scores without decision records.
        let has_decisions = self.db_client.query_row::<bool>(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='player_game_pitching_decision')",
            params![],
        )?;
        let decisions = if has_decisions {
            "player_game_pitching_decision"
        } else {
            "(SELECT NULL AS game_id, NULL AS pitcher_id, NULL AS decision WHERE 0)"
        };
        Ok(decisions)
    }

    pub fn team_seasons(&self, team: u16) -> Result<Vec<u16>, AppError> {
        self.db_client.query_rows(
            "SELECT DISTINCT season FROM game WHERE (away_team_id=?1 OR home_team_id=?1)
             AND season IS NOT NULL ORDER BY season DESC",
            params![team],
        )
    }

    pub fn team_season_games(&self, team: u16, season: u16) -> Result<Vec<TeamGameScheduleView>, AppError> {
        self.team_fixtures(team, Some(season), None, None)
    }

    fn team_fixtures(
        &self,
        team: u16,
        season: Option<u16>,
        start: Option<NaiveDate>,
        end: Option<NaiveDate>,
    ) -> Result<Vec<TeamGameScheduleView>, AppError> {
        let weather = self.weather_column()?;
        let makeup_date = self.makeup_date_column()?;
        let decisions = self.decision_source()?;
        let query = format!(
            "SELECT g.id, g.planned_date, g.actual_date, g.game_type, g.away_points, g.home_points,
                    g.away_team_id, away.name AS away_team_name,
                    g.home_team_id, home.name AS home_team_name,
                    {weather} AS weather, {makeup_date} AS makeup_date, st.name AS stadium_name,
                    MAX(CASE d.decision WHEN 'Win' THEN p.last_name END) AS winning_pitcher,
                    MAX(CASE d.decision WHEN 'Loss' THEN p.last_name END) AS losing_pitcher,
                    MAX(CASE d.decision WHEN 'Save' THEN p.last_name END) AS saving_pitcher
             FROM game g
             LEFT JOIN team away ON away.id=g.away_team_id
             LEFT JOIN team home ON home.id=g.home_team_id
             LEFT JOIN stadium st ON st.id=g.stadium_id
             LEFT JOIN {decisions} d ON d.game_id=g.id AND d.decision IN ('Win','Loss','Save')
             LEFT JOIN player_info p ON p.id=d.pitcher_id
             WHERE (g.away_team_id=?1 OR g.home_team_id=?1)
               AND ((?2 IS NOT NULL AND g.season=?2)
                 OR (?2 IS NULL AND g.planned_date>=?3 AND g.planned_date<?4))
             GROUP BY g.id ORDER BY g.planned_date, g.round_seq, g.seq, g.id"
        );
        self.db_client.query_rows(&query, params![team, season, start, end])
    }
}

impl GameDetailReader for SqlGameRepository {
    #[tracing::instrument(skip(self), fields(game_id = %game_id), err)]
    fn load_game_detail(&self, game_id: u32) -> Result<GameDetail, AppError> {
        info!("load_game_detail() started");
        let weather = self.weather_column()?;
        let query = format!("SELECT
                g.id AS game_id,
                g.actual_date,
                g.away_team_id, 
                t_away.name AS away_team_name,
                g.home_team_id AS game_home_team_id,
                t_home.name AS home_team_name,
                g.game_type, {weather} AS weather,
                g.away_points,
                g.home_points,
                g.stadium_id AS stadium_id,
                st.*
                FROM game g
                LEFT JOIN 
                    team t_away ON g.away_team_id = t_away.id
                LEFT JOIN 
                    team t_home ON g.home_team_id = t_home.id
                LEFT JOIN stadium st ON g.stadium_id = st.id
                WHERE g.id = ?1");
        let mut game = self
            .db_client
            .query_row::<GameDetail>(&query, params![game_id])?;

        game.innings = self.load_innings(game.id)?;
        for inning in &mut game.innings {
            inning.counts = self.load_counts(game.id, inning.seq, inning.tb)?;
        }

        game.player_entries = self.load_player_game_entry_views(game.id)?;
        let has_roster_table = self
            .db_client
            .get_conn()?
            .table_exists(None, "game_roster")?;
        game.away_team.players =
            self.load_game_team_players(&game, game.away_team.id, has_roster_table)?;
        game.home_team.players =
            self.load_game_team_players(&game, game.home_team.id, has_roster_table)?;
        game.player_pitchings = self.load_player_game_pitching_views(game.id)?;
        game.player_pitching_decisions = self.load_player_game_pitching_decision_views(game.id)?;
        game.player_home_runs = self.load_player_game_home_run_views(game.id)?;
        game.player_battings = self.load_player_game_batting_views(game.id)?;
        game.player_runnings = self.load_player_game_running_views(game.id)?;
        let conn = self.db_client.get_conn()?;
        restore_legacy_fielders(&conn, &mut game)?;
        game.pitcher_fatigue = super::pitcher_workload::load_game(&conn, game.id)?;

        let error_credits = super::fielding_scoring::error_credits_sql(&conn, "f.game_id=?1")?;
        game.fielding_errors_by_count = conn
            .prepare(&format!(
                "SELECT count_seq, COUNT(*) FROM ({error_credits}) WHERE game_id=?1 GROUP BY count_seq"
            ))?
            .query_map([game.id], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;

        // Workload and game statistics are saved together for recent games.
        if !game.pitcher_fatigue.is_empty() {
            let mut query = conn.prepare_cached(
                "SELECT player_id,runs,CASE WHEN unclassified_runs=0 THEN earned_runs END
                 FROM game_pitching_stat_cache WHERE game_id=?1",
            )?;
            game.pitcher_runs = query
                .query_map([game.id], |row| {
                    Ok((row.get(0)?, GamePitcherRuns { runs: row.get(1)?, earned_runs: row.get(2)? }))
                })?
                .collect::<rusqlite::Result<_>>()?;
        }

        Ok(game)
    }
}

fn restore_legacy_fielders(conn: &Connection, game: &mut GameDetail) -> Result<(), AppError> {
    use crate::domain::resolver::{
        fielding_physics::estimate_ball_state_at_time, running_resolver::RunningEvent,
    };
    use crate::domain::shared::stadium::FieldingPositions;
    use crate::domain::util::PolarPosition;

    if !game
        .innings
        .iter()
        .flat_map(|inning| &inning.counts)
        .any(|c| c.fielding_positions.is_none())
        || !super::fielding_scoring::has_column(
            conn,
            "player_game_fielding",
            "final_fielder_position",
        )?
    {
        return Ok(());
    }
    let battings: BTreeMap<_, _> = game
        .player_battings
        .iter()
        .filter(|b| b.ball.launch_speed > 0.0)
        .map(|b| (b.count_seq, b))
        .collect();
    let running: BTreeMap<_, _> = game
        .player_runnings
        .iter()
        .filter_map(|r| {
            let leg = match r.event {
                RunningEvent::GrounderPlay | RunningEvent::TagUp | RunningEvent::Retouch => 1,
                RunningEvent::DoublePlay => 2,
                _ => return None,
            };
            Some(((r.count_seq, leg), r))
        })
        .collect();
    let mut restored = BTreeMap::<u16, FieldingPositions>::new();
    let mut stmt = conn.prepare(
        "SELECT count_seq,seq,catch_fielder_position,final_fielder_position,time_to_field
        FROM player_game_fielding WHERE game_id=?1 AND seq>0 ORDER BY count_seq,seq",
    )?;
    let mut rows = stmt.query([game.id])?;
    while let Some(row) = rows.next()? {
        let seq = row.get::<_, u16>(0)?;
        let Some(batting) = battings.get(&seq) else {
            continue;
        };
        let leg = row.get::<_, u8>(1)?;
        let positions = restored.entry(seq).or_default();
        if leg == 1 {
            let role: Position = row.get(2)?;
            let (distance, angle, ..) = estimate_ball_state_at_time(row.get(4)?, &batting.ball);
            positions.set(role, PolarPosition::new(distance, angle));
        }
        if let Some(play) = running.get(&(seq, leg))
            && let Some(role) = row.get::<_, Option<Position>>(3)?
        {
            positions.set(role, play.throw_target_base.polar_position());
        }
    }
    for count in game
        .innings
        .iter_mut()
        .flat_map(|inning| &mut inning.counts)
    {
        if count.fielding_positions.is_none() {
            count.fielding_positions = restored.remove(&count.seq);
        }
    }
    Ok(())
}

impl SqlGameRepository {
    fn load_game_team_players(
        &self,
        game: &GameDetail,
        team: u16,
        has_roster_table: bool,
    ) -> Result<Vec<Player>, AppError> {
        let mut player_infos = Vec::new();
        if has_roster_table {
            player_infos = self.db_client.query_rows::<PlayerInfo>(
                "SELECT p.* FROM game_roster r JOIN player_info p ON p.id=r.player_id
                 WHERE r.game_id=?1 AND r.team_id=?2",
                params![game.id, team],
            )?;
        }
        if player_infos.is_empty() {
            player_infos = self.db_client.query_rows::<PlayerInfo>(
                "SELECT * FROM player_info WHERE team_id=?1",
                params![team],
            )?;
        }
        let mut players: BTreeMap<_, _> = player_infos
            .into_iter()
            .map(|player| (player.id, player))
            .collect();
        for entry in &game.player_entries {
            if entry.team_id == team {
                players
                    .entry(entry.player.id)
                    .or_insert_with(|| entry.player.clone());
            } else {
                players.remove(&entry.player.id);
            }
        }
        self.load_players(players.into_values().collect())
    }

    fn load_players(&self, player_infos: Vec<PlayerInfo>) -> Result<Vec<Player>, AppError> {
        let mut players = Vec::new();

        let personnel_conn = self
            .db_client
            .get_conn()
            .map_err(|e| AppError::Internal(e.into()))?;
        let mut fielders =
            personnel_conn.prepare("SELECT * FROM fielder_info WHERE player_id=?1")?;
        for player_info in player_infos {
            let mut player = Player::from_player_info(player_info.clone());
            player.batting_character =
                crate::repositories::batting_personnel_repository::load_character(
                    &personnel_conn,
                    player_info.id,
                )
                .map_err(AppError::Internal)?;
            player.offense_skills.running = self.load_running_skills(player_info.id)?;
            player.defense_skills = self.load_defense_skills(player_info.id)?;

            if player.defense_skills.position != Position::P {
                player.offense_skills.batter = Some(self.load_batter_info(player_info.id)?);
            }
            let mut rows = fielders.query([player_info.id])?;
            while let Some(row) = rows.next()? {
                let field = FielderInfo::from_row(row)?;
                let defense = &mut player.defense_skills;
                match field.fielder_type {
                    FielderType::Pitcher => {
                        defense.pitcher = Some(self.load_pitcher_info(player_info.id)?)
                    }
                    FielderType::Catcher => {
                        defense.catcher = Some(self.load_catcher_info(player_info.id)?)
                    }
                    FielderType::MiddleInfielder => defense.middle_infielder = Some(field),
                    FielderType::CornerInfielder => defense.corner_infielder = Some(field),
                    FielderType::Outfielder => defense.outfielder = Some(field),
                }
            }
            if player.defense_skills.position != Position::DH {
                player.fielder().map_err(|e| AppError::Internal(e.into()))?;
            }

            players.push(player);
        }
        Ok(players)
    }
}

impl GamePlayerReader for SqlGameRepository {
    #[tracing::instrument(skip(self), fields(team_id = %team_id), err)]
    fn load_team_players(&self, team_id: u16) -> Result<Vec<Player>, AppError> {
        info!("load_team_players() started");
        let player_infos = self.db_client.query_rows::<PlayerInfo>(
            "SELECT * FROM player_info WHERE team_id=?1",
            params![team_id],
        )?;
        self.load_players(player_infos)
    }

    #[tracing::instrument(skip(self), fields(player_id = %player_id), err)]
    fn load_running_skills(&self, player_id: i64) -> Result<RunningSkills, AppError> {
        info!("load_running_skills() started for {}", player_id);

        let query = "SELECT * FROM running_skills WHERE player_id = ?1";
        self.db_client
            .query_row::<RunningSkills>(query, params![player_id])
    }

    #[tracing::instrument(skip(self), fields(player_id = %player_id), err)]
    fn load_batter_info(&self, player_id: i64) -> Result<BatterInfo, AppError> {
        info!("load_batter_info() started for {}", player_id);

        let query = "SELECT p.batting_side, b.* FROM batter_info b JOIN player_info p ON p.id=b.player_id WHERE b.player_id = ?1";
        self.db_client
            .query_row::<BatterInfo>(query, params![player_id])
    }

    #[tracing::instrument(skip(self, fielder_type), fields(player_id = %player_id, fielder_type = %fielder_type.as_ref()), err)]
    fn load_fielder_info(
        &self,
        player_id: i64,
        fielder_type: FielderType,
    ) -> Result<FielderInfo, AppError> {
        info!("load_fielder_info() started");
        let query =
                "SELECT fielder_type, throw_speed, running_speed, reaction, prep_time, catching, reach_height, reach_range FROM fielder_info 
                WHERE player_id = ?1 AND fielder_type = ?2";
        self.db_client
            .query_row::<FielderInfo>(query, params![player_id, fielder_type.as_ref()])
    }

    #[tracing::instrument(skip(self), fields(player_id = %player_id), err)]
    fn load_catcher_info(&self, player_id: i64) -> Result<CatcherInfo, AppError> {
        self.db_client.query_row::<CatcherInfo>(
            "SELECT c.*, f.fielder_type, f.throw_speed, f.running_speed,
                    f.reaction, f.prep_time, f.catching, f.reach_height, f.reach_range
             FROM catcher_info c JOIN fielder_info f ON f.player_id = c.player_id
             WHERE c.player_id = ?1 AND f.fielder_type = ?2",
            params![player_id, FielderType::Catcher],
        )
    }

    #[tracing::instrument(skip(self), fields(player_id = %player_id), err)]
    fn load_pitcher_info(&self, player_id: i64) -> Result<PitcherInfo, AppError> {
        info!("load_pitcher_info() started");
        let query = "SELECT p.height_cm, p.throw_side, b.* FROM pitcher_info b JOIN player_info p ON p.id=b.player_id WHERE b.player_id = ?1";
        let mut pitcher_info = self
            .db_client
            .query_row::<PitcherInfo>(query, params![player_id])?;

        pitcher_info.pitch_skills = self.load_pitch_skill(player_id)?;
        pitcher_info.fielder_info = self.load_fielder_info(player_id, FielderType::Pitcher)?;
        Ok(pitcher_info)
    }

    #[tracing::instrument(skip(self), fields(player_id = %player_id), err)]
    fn load_pitch_skill(&self, player_id: i64) -> Result<Vec<PitchSkill>, AppError> {
        info!("load_pitch_skill() started");
        let query =
                "SELECT pitch_type, velocity, control, stamina, injury_proneness, spin_rate, spin_angle, spin_efficiency, usage 
                FROM pitch_skill WHERE player_id = ?1";
        self.db_client
            .query_rows::<PitchSkill>(query, params![player_id])
    }

    #[tracing::instrument(skip(self), fields(player_id = %player_id), err)]
    fn load_defense_skills(&self, player_id: i64) -> Result<DefenseSkills, AppError> {
        info!("load_defense_skills() started");
        let query = "SELECT position FROM defense_skills WHERE player_id = ?1";
        self.db_client
            .query_row::<DefenseSkills>(query, params![player_id])
    }
}

impl GamePlayByPlayReader for SqlGameRepository {
    #[tracing::instrument(skip(self), fields(game_id = %game_id), err)]
    fn load_innings(&self, game_id: u32) -> Result<Vec<Inning>, AppError> {
        info!("load_innings() started");
        let query =
            "SELECT seq, tb FROM inning WHERE game_id = ?1 ORDER BY game_id ASC, seq ASC, tb DESC";
        self.db_client.query_rows::<Inning>(query, params![game_id])
    }

    #[tracing::instrument(skip(self, inning_tb), fields(game_id = %game_id, inning_seq = %inning_seq, inning_tb = %inning_tb.as_ref()), err)]
    fn load_counts(
        &self,
        game_id: u32,
        inning_seq: u8,
        inning_tb: TB,
    ) -> Result<Vec<Count>, AppError> {
        info!("load_counts() started");
        let query = "SELECT *
                                FROM count
                                WHERE game_id = ?1 AND inning_seq = ?2 AND inning_tb = ?3";
        self.db_client
            .query_rows::<Count>(query, params![game_id, inning_seq, inning_tb.as_ref()])
    }

    #[tracing::instrument(skip(self), fields(game_id = %game_id), err)]
    fn load_player_game_entry_views(
        &self,
        game_id: u32,
    ) -> Result<Vec<PlayerGameEntryView>, AppError> {
        let conn = self.db_client.get_conn()?;
        let (roster_join, game_team) = if conn.table_exists(None, "game_roster")? {
            (
                "LEFT JOIN game_roster r ON r.game_id=pge.game_id AND r.player_id=pge.player_id",
                "r.team_id",
            )
        } else {
            ("", "NULL")
        };
        let historical_players = super::statistics_repository::historical_players(&conn)?;
        drop(conn);
        // Older games can lack a roster. Leave the entry unassigned if neither
        // the game roster nor the player's club history identifies a side.
        let query = format!(
            "SELECT
                pge.start_count_seq,
                pge.end_count_seq,
                COALESCE({game_team}, CASE WHEN h.team_id IN (g.away_team_id,g.home_team_id)
                    THEN h.team_id END, 0) AS team_id,
                pge.position,
                pge.batting_order,
                pge.player_id,
                pi.first_name AS first_name,
                pi.last_name AS last_name,
                pi.birth_date AS birth_date, pi.height_cm AS height_cm, pi.weight_kg AS weight_kg, pi.birthplace AS birthplace,
                pi.throw_side AS throw_side, pi.batting_side AS batting_side,
                pi.uniform_number AS uniform_number
            FROM player_game_entry pge
            JOIN game g ON g.id=pge.game_id
            JOIN player_info pi ON pi.id=pge.player_id
            LEFT JOIN {historical_players} h ON h.id=pge.player_id
            {roster_join}
            WHERE pge.game_id=?1"
        );
        self.db_client
            .query_rows::<PlayerGameEntryView>(&query, params![game_id])
    }

    #[tracing::instrument(skip(self), fields(game_id = %game_id), err)]
    fn load_player_game_batting_views(
        &self,
        game_id: u32,
    ) -> Result<Vec<PlayerGameBattingView>, AppError> {
        info!("load_batting_result_histories() started");
        let query = "SELECT pgb.*, bi.batting_side, fielding.time_to_field,
                bi.first_name AS batter_first_name,
                bi.last_name AS batter_last_name,
                bi.birth_date AS batter_birth_date, bi.height_cm AS batter_height_cm, bi.weight_kg AS batter_weight_kg, bi.birthplace AS batter_birthplace,
                bi.throw_side AS batter_throw_side, bi.batting_side AS batter_batting_side,
                bi.uniform_number AS batter_uniform_number
            FROM player_game_batting pgb
            LEFT JOIN 
                player_info bi ON pgb.batter_id = bi.id
            LEFT JOIN player_game_fielding fielding ON fielding.game_id = pgb.game_id
                AND fielding.count_seq = pgb.count_seq AND fielding.seq = 1
            WHERE pgb.game_id = ?1";
        self.db_client
            .query_rows::<PlayerGameBattingView>(query, params![game_id])
    }

    #[tracing::instrument(skip(self), fields(game_id = %game_id), err)]
    fn load_player_game_home_run_views(
        &self,
        game_id: u32,
    ) -> Result<Vec<PlayerGameHomeRunView>, AppError> {
        info!("load_player_game_home_run_views() started");
        let query = "SELECT
                pgb.count_seq,
                pgb.batter_id,
                bi.first_name AS batter_first_name,
                bi.last_name AS batter_last_name,
                bi.birth_date AS batter_birth_date, bi.height_cm AS batter_height_cm, bi.weight_kg AS batter_weight_kg, bi.birthplace AS batter_birthplace,
                bi.throw_side AS batter_throw_side, bi.batting_side AS batter_batting_side,
                bi.uniform_number AS batter_uniform_number,
                (
                    SELECT COUNT(*)
                    FROM player_game_batting season_pgb
                    INNER JOIN game season_g ON season_g.id = season_pgb.game_id
                    INNER JOIN game current_g ON current_g.id = pgb.game_id
                    WHERE season_pgb.batter_id = pgb.batter_id
                        AND season_pgb.result = 'HomeRun'
                        AND season_g.season = current_g.season
                        AND (
                            season_g.actual_date < current_g.actual_date
                            OR season_g.round_seq < current_g.round_seq
                            OR (
                                season_g.id = current_g.id
                                AND season_pgb.count_seq <= pgb.count_seq
                            )
                        )
                ) AS season_home_runs
            FROM player_game_batting pgb
            LEFT JOIN player_info bi ON pgb.batter_id = bi.id
            WHERE pgb.game_id = ?1
                AND pgb.result = 'HomeRun'
            ORDER BY pgb.count_seq";
        self.db_client
            .query_rows::<PlayerGameHomeRunView>(query, params![game_id])
    }

    #[tracing::instrument(skip(self), fields(game_id = %game_id), err)]
    fn load_player_game_pitching_views(
        &self,
        game_id: u32,
    ) -> Result<Vec<PlayerGamePitchingView>, AppError> {
        info!("load_player_game_pitching_views() started");
        let table_count = self.db_client.query_row::<i64>(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'player_game_pitching'",
            params![],
        )?;
        if table_count == 0 {
            return Ok(Vec::new());
        }

        let query = "SELECT
                count_seq,
                pitcher_id,
                pitch_type,
                speed,
                spin_rate,
                spin_angle,
                spin_efficiency,
                release_point_x,
                release_point_y,
                release_point_z,
                flight_time,
                aim_zone,
                aim_location_x,
                aim_location_y,
                actual_location_x,
                actual_location_y
            FROM player_game_pitching
            WHERE game_id = ?1
            ORDER BY count_seq";
        self.db_client
            .query_rows::<PlayerGamePitchingView>(query, params![game_id])
    }

    #[tracing::instrument(skip(self), fields(game_id = %game_id), err)]
    fn load_player_game_pitching_decision_views(
        &self,
        game_id: u32,
    ) -> Result<Vec<PlayerGamePitchingDecisionView>, AppError> {
        info!("load_player_game_pitching_decision_views() started");
        let table_count = self.db_client.query_row::<i64>(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'player_game_pitching_decision'",
            params![],
        )?;
        if table_count == 0 {
            return Ok(Vec::new());
        }

        let query = "SELECT
                pgpd.pitcher_id,
                pi.first_name AS pitcher_first_name,
                pi.last_name AS pitcher_last_name,
                pi.birth_date AS pitcher_birth_date, pi.height_cm AS pitcher_height_cm, pi.weight_kg AS pitcher_weight_kg, pi.birthplace AS pitcher_birthplace,
                pi.throw_side AS pitcher_throw_side, pi.batting_side AS pitcher_batting_side,
                pi.uniform_number AS pitcher_uniform_number,
                pgpd.decision
            FROM player_game_pitching_decision pgpd
            LEFT JOIN player_info pi ON pgpd.pitcher_id = pi.id
            WHERE pgpd.game_id = ?1
            ORDER BY
                CASE pgpd.decision
                    WHEN 'Win' THEN 1
                    WHEN 'Loss' THEN 2
                    WHEN 'Hold' THEN 3
                    WHEN 'Save' THEN 4
                    ELSE 5
                END,
                pgpd.pitcher_id";
        self.db_client
            .query_rows::<PlayerGamePitchingDecisionView>(query, params![game_id])
    }

    #[tracing::instrument(skip(self), fields(game_id = %game_id), err)]
    fn load_player_game_running_views(
        &self,
        game_id: u32,
    ) -> Result<Vec<PlayerGameRunningView>, AppError> {
        info!("load_player_game_running_views() started");
        let table_count = self.db_client.query_row::<i64>(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'player_game_running'",
            params![],
        )?;
        if table_count == 0 {
            return Ok(Vec::new());
        }

        let query = "SELECT
                pgr.count_seq,
                pgr.seq,
                pgr.defense_time,
                pgr.runner_time,
                pgr.throw_target_base,
                pgr.play_type,
                pgr.event,
                pgr.ruling,
                pgr.runs_scored,
                pgr.target_runner_id,
                tr.first_name AS target_runner_first_name,
                tr.last_name AS target_runner_last_name,
                tr.birth_date AS target_runner_birth_date, tr.height_cm AS target_runner_height_cm, tr.weight_kg AS target_runner_weight_kg, tr.birthplace AS target_runner_birthplace,
                tr.throw_side AS target_runner_throw_side, tr.batting_side AS target_runner_batting_side,
                tr.uniform_number AS target_runner_uniform_number,
                pgr.runner_1st_id,
                r1.first_name AS runner_1st_first_name,
                r1.last_name AS runner_1st_last_name,
                r1.birth_date AS runner_1st_birth_date, r1.height_cm AS runner_1st_height_cm, r1.weight_kg AS runner_1st_weight_kg, r1.birthplace AS runner_1st_birthplace,
                r1.throw_side AS runner_1st_throw_side, r1.batting_side AS runner_1st_batting_side,
                r1.uniform_number AS runner_1st_uniform_number,
                pgr.runner_2nd_id,
                r2.first_name AS runner_2nd_first_name,
                r2.last_name AS runner_2nd_last_name,
                r2.birth_date AS runner_2nd_birth_date, r2.height_cm AS runner_2nd_height_cm, r2.weight_kg AS runner_2nd_weight_kg, r2.birthplace AS runner_2nd_birthplace,
                r2.throw_side AS runner_2nd_throw_side, r2.batting_side AS runner_2nd_batting_side,
                r2.uniform_number AS runner_2nd_uniform_number,
                pgr.runner_3rd_id,
                r3.first_name AS runner_3rd_first_name,
                r3.last_name AS runner_3rd_last_name,
                r3.birth_date AS runner_3rd_birth_date, r3.height_cm AS runner_3rd_height_cm, r3.weight_kg AS runner_3rd_weight_kg, r3.birthplace AS runner_3rd_birthplace,
                r3.throw_side AS runner_3rd_throw_side, r3.batting_side AS runner_3rd_batting_side,
                r3.uniform_number AS runner_3rd_uniform_number
            FROM player_game_running pgr
            LEFT JOIN player_info tr ON pgr.target_runner_id = tr.id
            LEFT JOIN player_info r1 ON pgr.runner_1st_id = r1.id
            LEFT JOIN player_info r2 ON pgr.runner_2nd_id = r2.id
            LEFT JOIN player_info r3 ON pgr.runner_3rd_id = r3.id
            WHERE pgr.game_id = ?1
            ORDER BY pgr.count_seq, pgr.seq";
        self.db_client
            .query_rows::<PlayerGameRunningView>(query, params![game_id])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::shared::ball::{BattedBall, OutboundResult};
    use crate::domain::shared::game::{BattingResult, GameType, TB};
    use crate::domain::shared::game_stats::PlayerGameEntry;
    use crate::domain::shared::player::{FielderType, Position};
    use crate::domain::util::PolarPosition;
    use crate::repositories::db::{DbClient, SqliteManager};
    use deadpool::managed::Pool;
    use rusqlite::Connection;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static TEST_DB_SEQ: AtomicU64 = AtomicU64::new(0);

    pub type SqlitePool = Pool<SqliteManager>;

    fn test_db_path() -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let seq = TEST_DB_SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "saberbb-game-repository-{}-{nanos}-{seq}.db",
            std::process::id()
        ))
    }

    fn setup_repo() -> (SqlGameRepository, PathBuf) {
        let path = test_db_path();
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "
            CREATE TABLE game_season (
                season_start_date TEXT NOT NULL,
                scheduled_season INTEGER NOT NULL,
                current_season INTEGER NOT NULL,
                current_round_seq INTEGER NOT NULL
            );

            CREATE TABLE league (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                name TEXT NOT NULL,
                number_of_games INTEGER,
                max_inning INTEGER,
                base_four_seam_speed REAL
            );

            CREATE TABLE team (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                league_id INTEGER NOT NULL,
                name TEXT NOT NULL,
                UNIQUE(league_id, name)
            );

            CREATE TABLE player_info (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                team_id INTEGER,
                first_name TEXT NOT NULL,
                last_name TEXT NOT NULL,
                age INTEGER NOT NULL,
                uniform_number INTEGER NOT NULL
            );

            CREATE TABLE defense_skills (
                player_id INTEGER PRIMARY KEY,
                position TEXT NOT NULL
            );

            CREATE TABLE running_skills (
                player_id INTEGER PRIMARY KEY,
                speed REAL NOT NULL,
                lead_distance REAL NOT NULL,
                start_reaction REAL NOT NULL
            );

            CREATE TABLE batter_info (
                player_id INTEGER PRIMARY KEY,
                batting_side TEXT NOT NULL,
                batter_type TEXT NOT NULL,
                zone_aptitude TEXT NOT NULL,
                hot_zone_scale REAL NOT NULL,
                batting_eye REAL NOT NULL,
                swing_speed REAL NOT NULL,
                swing_power REAL NOT NULL,
                attack_angle REAL NOT NULL,
                bat_control REAL NOT NULL,
                consistency REAL NOT NULL
            );

            CREATE TABLE fielder_info (
                player_id INTEGER NOT NULL,
                fielder_type TEXT NOT NULL,
                throw_speed REAL NOT NULL,
                running_speed REAL NOT NULL,
                reaction REAL NOT NULL,
                prep_time REAL NOT NULL,
                catching REAL NOT NULL,
                reach_height REAL NOT NULL,
                reach_range REAL NOT NULL,
                PRIMARY KEY (player_id, fielder_type)
            );

            CREATE TABLE catcher_info (
                player_id INTEGER PRIMARY KEY,
                calling_style TEXT NOT NULL
            );

            CREATE TABLE pitcher_info (
                player_id INTEGER PRIMARY KEY,
                height REAL NOT NULL,
                extension REAL NOT NULL,
                throw_side TEXT NOT NULL,
                arm_slot TEXT NOT NULL,
                pitcher_style TEXT NOT NULL,
                pitcher_character TEXT NOT NULL,
                velocity REAL NOT NULL,
                spin_rate REAL NOT NULL,
                control REAL NOT NULL,
                stamina REAL NOT NULL,
                injury_proneness REAL NOT NULL,
                clutch REAL NOT NULL,
                hpp REAL NOT NULL,
                platoon_splitting REAL NOT NULL,
                delivery_motion_time REAL NOT NULL,
                consistency REAL NOT NULL
            );

            CREATE TABLE pitch_skill (
                player_id INTEGER NOT NULL,
                pitch_type TEXT NOT NULL,
                velocity REAL NOT NULL,
                control REAL NOT NULL,
                stamina REAL NOT NULL,
                injury_proneness REAL NOT NULL,
                spin_rate REAL NOT NULL,
                spin_angle REAL NOT NULL,
                spin_efficiency REAL NOT NULL,
                usage REAL NOT NULL,
                PRIMARY KEY (player_id, pitch_type)
            );

            CREATE TABLE game (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                season INTEGER,
                round_seq INTEGER,
                seq INTEGER,
                planned_date TEXT NOT NULL,
                actual_date TEXT,
                away_team_id INTEGER NOT NULL,
                home_team_id INTEGER NOT NULL,
                stadium_id INTEGER NOT NULL DEFAULT 1,
                game_type TEXT NOT NULL,
                away_points INTEGER,
                home_points INTEGER
            );

            CREATE TABLE stadium (
                id INTEGER PRIMARY KEY,
                name TEXT NOT NULL,
                foul_pole_distance REAL NOT NULL,
                center_fence_distance REAL NOT NULL,
                fence_line TEXT,
                fence_height REAL NOT NULL
            );

            CREATE TABLE inning (
                game_id INTEGER,
                seq INTEGER,
                tb TEXT,
                PRIMARY KEY (game_id, seq, tb)
            );

            CREATE TABLE count (
                game_id INTEGER,
                inning_seq INTEGER,
                inning_tb TEXT,
                seq INTEGER,
                point INTEGER NOT NULL,
                ball INTEGER NOT NULL,
                strike INTEGER NOT NULL,
                out INTEGER NOT NULL,
                PRIMARY KEY (game_id, inning_seq, inning_tb, seq)
            );

            CREATE TABLE player_game_entry (
                game_id INTEGER,
                start_count_seq INTEGER,
                end_count_seq INTEGER,
                position TEXT,
                batting_order INTEGER,
                player_id INTEGER,
                PRIMARY KEY (
                    game_id,
                    start_count_seq,
                    player_id
                )
            );

            CREATE TABLE player_game_batting (
                game_id INTEGER,
                count_seq INTEGER,
                team_id INTEGER,
                pitcher_id INTEGER,
                batter_id INTEGER,
                timing_error REAL NOT NULL DEFAULT 0.0,
                bat_speed REAL NOT NULL DEFAULT 0.0,
                angular_velocity REAL NOT NULL DEFAULT 0.0,
                approach_variation_deg REAL NOT NULL DEFAULT 0.0,
                pull_bias_deg REAL NOT NULL DEFAULT 0.0,
                timing_angle_error REAL NOT NULL DEFAULT 0.0,
                final_hla_deg REAL NOT NULL DEFAULT 0.0,
                adapted_horizontal_offset_m REAL,
                adapted_vertical_offset_m REAL,
                adapted_timing_offset_sec REAL,
                timing_impact_x_m REAL,
                swing_error_x_m REAL,
                swing_error_z_m REAL,
                contact_offset_x_m REAL,
                contact_offset_z_m REAL,
                thickness_offset_m REAL,
                length_offset_m REAL NOT NULL DEFAULT 0.0,
                original_contact_type TEXT NOT NULL DEFAULT 'Take',
                adjusted_contact_type TEXT NOT NULL DEFAULT 'Take',
                launch_speed REAL NOT NULL DEFAULT 0.0,
                launch_angle REAL NOT NULL DEFAULT 0.0,
                polar_distance REAL NOT NULL DEFAULT 0.0,
                polar_angle REAL NOT NULL DEFAULT 0.0,
                total_time REAL NOT NULL DEFAULT 0.0,
                first_bounce_distance REAL,
                first_bounce_angle REAL,
                first_bounce_time REAL,
                fence_impact_distance REAL,
                fence_impact_angle REAL,
                fence_impact_time REAL,
                outbound_result TEXT NOT NULL DEFAULT 'InField',
                fielder_position TEXT,
                result TEXT NOT NULL,
                PRIMARY KEY (
                    game_id,
                    count_seq,
                    batter_id
                )
            );

            CREATE TABLE player_game_pitching (
                game_id INTEGER,
                count_seq INTEGER,
                pitcher_id INTEGER NOT NULL,
                pitch_type TEXT NOT NULL,
                speed REAL NOT NULL,
                spin_rate REAL NOT NULL,
                spin_angle REAL NOT NULL,
                spin_efficiency REAL NOT NULL,
                release_point_x REAL NOT NULL,
                release_point_y REAL NOT NULL,
                release_point_z REAL NOT NULL,
                flight_time REAL NOT NULL,
                aim_zone TEXT NOT NULL,
                aim_location_x REAL NOT NULL,
                aim_location_y REAL NOT NULL,
                actual_location_x REAL NOT NULL,
                actual_location_y REAL NOT NULL,
                ball_movement_x_m REAL NOT NULL,
                ball_movement_z_m REAL NOT NULL,
                timing_bias_sec REAL NOT NULL,
                spatial_bias_x REAL NOT NULL,
                spatial_bias_y REAL NOT NULL,
                crossfire_multiplier REAL NOT NULL,
                release_x_factor REAL NOT NULL,
                horizontal_offset_m REAL NOT NULL,
                vertical_offset_m REAL NOT NULL,
                timing_offset_sec REAL NOT NULL,
                PRIMARY KEY (game_id, count_seq)
            );

            CREATE TABLE player_game_pitching_decision (
                game_id INTEGER NOT NULL,
                pitcher_id INTEGER NOT NULL,
                decision TEXT NOT NULL,
                PRIMARY KEY (game_id, pitcher_id, decision)
            );
            ",
        )
        .unwrap();
        conn.execute_batch(include_str!("../../migrations/ddl/player_game_running_table.sql")).unwrap();
        conn.execute_batch(
            &include_str!("../../migrations/ddl/player_game_fielding_table.sql")
                .replace("DROP TABLE player_game_fielding;", ""),
        ).unwrap();
        conn.execute_batch(include_str!(
            "../../migrations/ddl/player_game_fielding_candidate_table.sql"
        )).unwrap();
        conn.execute_batch(include_str!("../../migrations/ddl/player_game_contact_state_table.sql")).unwrap();
        // Preserve legacy fixture defaults while adding current writer diagnostics.
        conn.execute_batch(include_str!("../../migrations/upgrades/add_swing_decision_diagnostics.sql")).unwrap();
        conn.execute_batch("ALTER TABLE player_game_batting ADD COLUMN actual_bat_angle_deg REAL;
            ALTER TABLE player_game_batting ADD COLUMN timing_position_scale REAL;
            ALTER TABLE player_game_batting ADD COLUMN hla_handedness_sign REAL;
            ALTER TABLE player_game_batting ADD COLUMN signed_length_offset_m REAL;
            ALTER TABLE player_game_batting ADD COLUMN signed_thickness_offset_m REAL;
            ALTER TABLE player_game_batting ADD COLUMN hla_model_version INTEGER;").unwrap();
        drop(conn);

        let manager = SqliteManager::from_path(path.clone());
        let pool: SqlitePool = Pool::builder(manager).max_size(16).build().unwrap();
        (
            SqlGameRepository {
                workload: None,
                db_client: DbClient {
                    db: SqlDb::from_pool(pool),
                },
            },
            path,
        )
    }

    fn conn(repo: &SqlGameRepository) -> deadpool::managed::Object<SqliteManager> {
        repo.db_client.get_conn().unwrap()
    }

    fn seed_game_season(repo: &SqlGameRepository, current_season: u16, current_round_seq: u16) {
        conn(repo)
            .execute(
                "INSERT INTO game_season (
                    season_start_date, scheduled_season, current_season, current_round_seq
                ) VALUES ('2026-01-01', ?1, ?2, ?3)",
                params![current_season, current_season, current_round_seq],
            )
            .unwrap();
    }

    fn seed_teams(repo: &SqlGameRepository) {
        let conn = conn(repo);
        conn.execute(
            "INSERT INTO league (
                id, name, number_of_games, max_inning, base_four_seam_speed
            ) VALUES (1, 'League', 140, 12, 40.833)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO team (id, league_id, name) VALUES (1, 1, 'Away')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO team (id, league_id, name) VALUES (2, 1, 'Home')",
            [],
        )
        .unwrap();
    }

    fn seed_players(repo: &SqlGameRepository) {
        let conn = conn(repo);
        for id in 1..=18 {
            let team_id = if id <= 9 { 1 } else { 2 };
            conn.execute(
                "INSERT INTO player_info (
                    id, team_id, first_name, last_name, birth_date, height_cm, weight_kg, birthplace, uniform_number
                ) VALUES (?1, ?2, ?3, ?4, ?5, 181, 87, '東京都', ?6)",
                params![
                    id,
                    team_id,
                    format!("First{id}"),
                    format!("Last{id}"),
                    chrono::Local::now().date_naive().checked_sub_months(chrono::Months::new((20 + id)*12)).unwrap(),
                    id,
                ],
            )
            .unwrap();
        }
    }

    fn seed_defensive_skills(repo: &SqlGameRepository) {
        let positions = [
            Position::P,
            Position::C,
            Position::FB,
            Position::SB,
            Position::TB,
            Position::SS,
            Position::LF,
            Position::CF,
            Position::RF,
        ];
        let conn = conn(repo);
        for id in 1_u32..=18 {
            conn.execute(
                "INSERT INTO defense_skills (player_id, position)
                 VALUES (?1, ?2)",
                params![id, positions[((id - 1) as usize) % positions.len()]],
            )
            .unwrap();
        }
    }

    fn seed_player_skills(repo: &SqlGameRepository) {
        seed_defensive_skills(repo);

        let conn = conn(repo);
        let positions = [
            Position::P,
            Position::C,
            Position::FB,
            Position::SB,
            Position::TB,
            Position::SS,
            Position::LF,
            Position::CF,
            Position::RF,
        ];

        for id in 1_i64..=18 {
            conn.execute(
                "INSERT INTO running_skills (
                    player_id, speed, lead_distance, start_reaction
                ) VALUES (?1, 7.5, 2.0, 0.3)",
                params![id],
            )
            .unwrap();

            let position = positions[((id - 1) as usize) % positions.len()];
            if position == Position::P {
                conn.execute(
                    "INSERT INTO pitcher_info (
                        player_id, extension, arm_slot, pitcher_style, pitcher_character, velocity, spin_rate, control, stamina,
                        injury_proneness, clutch, hpp, platoon_splitting,
                        delivery_motion_time, consistency
                    ) VALUES (?1, 1.8, 'ThreeQuarter', 'BalancedPitcher', 'Cautious', 145.0, 2200.0, 0.7, 90.0, 0.1, 0.6, 0.5, 0.2, 1.4, 0.03)",
                    params![id],
                )
                .unwrap();
                conn.execute(
                    "INSERT INTO pitch_skill (
                        player_id, pitch_type, velocity, control, stamina,
                        injury_proneness, spin_rate, spin_angle, spin_efficiency, usage
                    ) VALUES (?1, 'FourSeamFastball', 145.0, 0.7, 90.0, 0.1, 2200.0, 0.0, 0.9, 1.0)",
                    params![id],
                )
                .unwrap();
                seed_fielder_info(&conn, id, FielderType::Pitcher);
            } else {
                conn.execute(
                    "INSERT INTO batter_info (
                        player_id, batter_type, zone_aptitude, hot_zone_scale, batting_eye, swing_speed, swing_power,
                        attack_angle, bat_control, consistency
                    ) VALUES (?1, 'ClassicAnalyst', 'Balanced', 0.1, 0.5, 30.0, 1.0, 28.0, 0.8, 0.03)",
                    params![id],
                )
                .unwrap();

                if position == Position::C {
                    seed_fielder_info(&conn, id, FielderType::Catcher);
                    conn.execute("INSERT INTO catcher_info (player_id, calling_style) VALUES (?1, 'Adaptive')", params![id]).unwrap();
                } else if position.is_corner_infielder() {
                    seed_fielder_info(&conn, id, FielderType::CornerInfielder);
                } else if position.is_middle_infielder() {
                    seed_fielder_info(&conn, id, FielderType::MiddleInfielder);
                } else if position.is_outfielder() {
                    seed_fielder_info(&conn, id, FielderType::Outfielder);
                }
            }
        }
    }

    fn seed_fielder_info(
        conn: &deadpool::managed::Object<SqliteManager>,
        player_id: i64,
        fielder_type: FielderType,
    ) {
        conn.execute(
            "INSERT INTO fielder_info (
                player_id, fielder_type, throw_speed, running_speed, reaction, prep_time, catching, reach_height, reach_range
            ) VALUES (?1, ?2, 38.0, 7.0, 0.5, 0.6, 0.8, 2.5, 1.0)",
            params![player_id, fielder_type],
        )
        .unwrap();
    }

    fn seed_game(
        repo: &SqlGameRepository,
        id: u32,
        season: u16,
        round_seq: u16,
        seq: u16,
        actual_date: Option<&str>,
    ) {
        conn(repo)
            .execute(
                "INSERT INTO game (
                    id, season, round_seq, seq, planned_date, actual_date,
                    away_team_id, home_team_id, game_type, away_points, home_points
                ) VALUES (?1, ?2, ?3, ?4, '2026-04-01', ?5, 1, 2, 'Regular', 3, 2)",
                params![id, season, round_seq, seq, actual_date],
            )
            .unwrap();
    }

    fn seed_game_with_planned_date(
        repo: &SqlGameRepository,
        id: u32,
        planned_date: &str,
        away_team_id: u16,
        home_team_id: u16,
    ) {
        conn(repo)
            .execute(
                "INSERT INTO game (
                    id, season, round_seq, seq, planned_date, actual_date,
                    away_team_id, home_team_id, game_type, away_points, home_points
                ) VALUES (?1, 2026, ?1, ?1, ?2, NULL, ?3, ?4, 'Regular', NULL, NULL)",
                params![id, planned_date, away_team_id, home_team_id],
            )
            .unwrap();
    }

    fn seed_inning(repo: &SqlGameRepository, game_id: u32, seq: u8, tb: &str) {
        conn(repo)
            .execute(
                "INSERT INTO inning (game_id, seq, tb) VALUES (?1, ?2, ?3)",
                params![game_id, seq, tb],
            )
            .unwrap();
    }

    fn seed_count(repo: &SqlGameRepository, game_id: u32, inning_seq: u8, inning_tb: &str) {
        conn(repo)
            .execute(
                "INSERT INTO count (
                    game_id, inning_seq, inning_tb, seq,
                    point, ball, strike, out
                ) VALUES (?1, ?2, ?3, 1, 2, 1, 2, 1)",
                params![game_id, inning_seq, inning_tb],
            )
            .unwrap();
    }

    fn seed_player_game_entry(
        repo: &SqlGameRepository,
        game_id: u32,
        position: Position,
        player_id: u32,
    ) {
        conn(repo)
            .execute(
                "INSERT INTO player_game_entry (
                    game_id, start_count_seq, end_count_seq, position, batting_order, player_id
                ) VALUES (?1, 1, 3, ?2, 0, ?3)",
                params![game_id, position, player_id],
            )
            .unwrap();
    }

    fn seed_player_game_batting(
        repo: &SqlGameRepository,
        game_id: u32,
        _inning_seq: u8,
        _inning_tb: &str,
        count_seq: u8,
        team_id: u16,
        pitcher_id: u32,
        batter_id: u32,
        result: &str,
    ) {
        conn(repo)
            .execute(
                "INSERT INTO player_game_batting (
                    game_id, count_seq, team_id, pitcher_id, batter_id,
                    launch_speed, launch_angle, polar_distance, polar_angle,
                    total_time, first_bounce_distance, first_bounce_angle, first_bounce_time,
                    fence_impact_distance, fence_impact_angle, fence_impact_time, outbound_result,
                    fielder_position, result
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
                params![
                    game_id,
                    count_seq,
                    team_id,
                    pitcher_id,
                    batter_id,
                    0.0,                  // launch_speed
                    0.0,                  // launch_angle
                    0.0,                  // polar_distance
                    0.0,                  // polar_angle
                    0.0,                  // total_time
                    Option::<f64>::None,  // first_bounce_distance
                    Option::<f64>::None,  // first_bounce_angle
                    Option::<f64>::None,  // first_bounce_time
                    Option::<f64>::None,  // fence_impact_distance
                    Option::<f64>::None,  // fence_impact_angle
                    Option::<f64>::None,  // fence_impact_time
                    "InField",            // outbound_result
                    Option::<&str>::None, // fielder_position
                    result,
                ],
            )
            .unwrap();
    }

    fn seed_player_game_pitching(
        repo: &SqlGameRepository,
        game_id: u32,
        count_seq: u8,
        pitcher_id: u32,
    ) {
        conn(repo)
            .execute(
                "INSERT INTO player_game_pitching (
                    game_id, count_seq, pitcher_id, pitch_type, speed, spin_rate, spin_angle,
                    spin_efficiency, release_point_x, release_point_y, release_point_z, flight_time,
                    aim_zone, aim_location_x, aim_location_y, actual_location_x, actual_location_y,
                    ball_movement_x_m, ball_movement_z_m, timing_bias_sec, spatial_bias_x,
                    spatial_bias_y, crossfire_multiplier, release_x_factor, horizontal_offset_m,
                    vertical_offset_m, timing_offset_sec
                ) VALUES (
                    ?1, ?2, ?3, 'FourSeamFastball', 42.0, 2200.0, 180.0,
                    1.0, 0.0, 18.0, 1.8, 0.45, 'Center', 0.0, 0.0, 0.1, -0.1,
                    0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 0.0
                )",
                params![game_id, count_seq, pitcher_id],
            )
            .unwrap();
    }

    fn seed_player_game_pitching_decision(
        repo: &SqlGameRepository,
        game_id: u32,
        pitcher_id: u32,
        decision: &str,
    ) {
        conn(repo)
            .execute(
                "INSERT INTO player_game_pitching_decision (game_id, pitcher_id, decision)
                 VALUES (?1, ?2, ?3)",
                params![game_id, pitcher_id, decision],
            )
            .unwrap();
    }

    fn batted_ball() -> BattedBall {
        BattedBall {
            launch_speed: 95.0,
            launch_angle: 4.0,
            spin_rate: 0.0,
            spin_angle: 0.0,
            final_position: PolarPosition::new(35.0, -25.0),
            max_height: 0.0,
            total_time: 1.0,
            first_bounce_position: Some(PolarPosition::new(0.0, -25.0)),
            first_bounce_time: Some(0.0),
            fence_impact_position: None,
            fence_impact_time: None,
            outbound_result: OutboundResult::InField,
        }
    }

    #[test]
    fn load_team_preserves_secondary_fielding_profiles() {
        let (repo, path) = setup_repo();
        seed_teams(&repo);
        seed_players(&repo);
        seed_player_skills(&repo);
        seed_fielder_info(&conn(&repo), 4, FielderType::Outfielder);
        let players = repo.load_team_players(1).unwrap();
        let p = players.iter().find(|p| p.info.id == 4).unwrap();
        assert_eq!(p.defense_skills.position, Position::SB);
        assert_eq!(
            p.fielder_at(Position::SS).unwrap().fielder_type,
            FielderType::MiddleInfielder
        );
        assert_eq!(
            p.fielder_at(Position::RF).unwrap().fielder_type,
            FielderType::Outfielder
        );
        assert!(!p.can_play(Position::C));
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn load_catcher_info_preserves_calling_style_and_fielding() {
        let (repo, path) = setup_repo();
        seed_players(&repo);
        seed_player_skills(&repo);
        let catcher = repo.load_catcher_info(2).unwrap();
        assert_eq!(catcher.pitch_blocking, CatcherInfo::standard_pitch_blocking());
        assert_eq!(
            catcher.calling_style,
            crate::domain::shared::player::CatcherCallingStyle::Adaptive
        );
        assert_eq!(catcher.fielder_info.fielder_type, FielderType::Catcher);
        assert_eq!(catcher.fielder_info.throw_speed, 38.0);
        assert!(repo.load_catcher_info(1).is_err());
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn load_pitcher_info_preserves_character() {
        let (repo, path) = setup_repo();
        seed_players(&repo);
        seed_player_skills(&repo);
        let pitcher = repo.load_pitcher_info(1).unwrap();
        assert_eq!(pitcher.height, 1.81);
        conn(&repo).execute("UPDATE player_info SET height_cm=193 WHERE id=1", []).unwrap();
        assert_eq!(repo.load_pitcher_info(1).unwrap().height, 1.93);
        assert_eq!(
            pitcher.pitcher_character,
            crate::domain::shared::player::PitcherCharacter::Cautious
        );
        assert_eq!(pitcher.set_position_stability, 0.0);
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn load_processed_seasons_returns_only_processed_seasons() {
        let (repo, path) = setup_repo();
        seed_game_season(&repo, 2026, 1);
        seed_teams(&repo);
        seed_game(&repo, 1, 2025, 1, 1, Some("2025-04-01"));
        seed_game(&repo, 2, 2026, 1, 1, Some("2026-04-01"));
        seed_game(&repo, 3, 2027, 1, 1, Some("2027-04-01"));

        let seasons = repo.load_processed_seasons().unwrap();

        assert_eq!(seasons, vec![2025, 2026]);
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn load_processed_seasons_excludes_scheduled_games_without_results() {
        let (repo, path) = setup_repo();
        seed_game_season(&repo, 2026, 1);
        seed_teams(&repo);
        seed_game(&repo, 1, 2026, 1, 1, None);

        let seasons = repo.load_processed_seasons().unwrap();

        assert!(seasons.is_empty());
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn rainouts_are_atomic_repeatable_and_rescheduled_after_the_regular_season() {
        use crate::domain::shared::game::Weather;
        use crate::repositories::weather;
        let (repo, path) = setup_repo();
        seed_game_season(&repo, 2026, 1);
        seed_teams(&repo);
        seed_game_with_planned_date(&repo, 1, "2026-04-01", 1, 2);
        seed_game_with_planned_date(&repo, 2, "2026-10-04", 2, 1);
        seed_game(&repo, 3, 2027, 1, 1, None);
        {
            let mut db = conn(&repo);
            weather::upgrade(&mut db).unwrap();
            weather::upgrade(&mut db).unwrap();
            super::ensure_season_indexes(&db).unwrap();
            super::ensure_season_indexes(&db).unwrap();
            assert_eq!(db.query_row("SELECT COUNT(*) FROM pragma_index_list('game') WHERE name IN ('game_season_date','game_pending_round')", [], |r| r.get::<_,i64>(0)).unwrap(), 2);
            assert!(weather::record_batch(&mut db, &[(1, Weather::Sunny), (9999, Weather::Rain)]).is_err());
            assert_eq!(weather::record(&mut db, 1, Weather::Rain).unwrap(), Weather::Rain);
            assert_eq!(weather::record(&mut db, 1, Weather::Sunny).unwrap(), Weather::Rain);
            // Sunday season finale, Monday off, Tuesday makeup, then another rainout.
            db.execute("UPDATE game_season SET current_round_seq=3", []).unwrap();
            weather::record(&mut db, 4, Weather::Rain).unwrap();
            let count: i64 = db.query_row(
                "SELECT count(*) FROM game WHERE season=2026 AND away_team_id=1 AND home_team_id=2
                 AND stadium_id=1 AND actual_date IS NULL AND game_type='Regular'
                 AND ((makeup_for=1 AND round_seq=3 AND planned_date='2026-10-06')
                   OR (makeup_for=4 AND round_seq=4 AND planned_date='2026-10-07'))",
                [], |row| row.get(0),
            ).unwrap();
            assert_eq!(count, 2);
            db.execute_batch("CREATE TRIGGER fail_makeup BEFORE INSERT ON game
                BEGIN SELECT RAISE(ABORT,'injected'); END;").unwrap();
            assert!(weather::record(&mut db, 5, Weather::Rain).is_err());
            let pending = crate::domain::holdout_schedule::inspect(&db).unwrap();
            let ids: Vec<_> = pending.pending_rounds.into_iter().flat_map(|r| r.game_ids).collect();
            assert_eq!(ids, vec![2, 5, 3]);
        }
        let games = repo.load_processed_game_headers(2026).unwrap();
        assert_eq!(games.len(), 2);
        assert_eq!(games[0].makeup_date.unwrap().to_string(), "2026-10-06");
        assert!(games.iter().all(|g| g.weather == Some(Weather::Rain)
            && g.home_points.is_none() && g.away_points.is_none()));
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn load_processed_game_headers_returns_completed_games_for_season() {
        let (repo, path) = setup_repo();
        seed_game_season(&repo, 2026, 1);
        seed_teams(&repo);
        seed_game(&repo, 1, 2026, 1, 2, Some("2026-04-01"));
        seed_game(&repo, 2, 2026, 1, 1, None);
        seed_game(&repo, 3, 2025, 1, 1, Some("2025-04-01"));

        seed_players(&repo);
        conn(&repo).execute_batch(include_str!("../../migrations/dml/stadium_sample.sql")).unwrap();
        seed_player_game_pitching_decision(&repo, 1, 1, "Win");
        seed_player_game_pitching_decision(&repo, 1, 2, "Save");
        seed_player_game_pitching_decision(&repo, 1, 3, "Hold");
        seed_player_game_pitching_decision(&repo, 1, 10, "Loss");
        let previous = repo.load_processed_game_headers(2025).unwrap();
        assert_eq!(previous.len(), 1);
        assert!(previous[0].winning_pitcher.is_none());
        let games = repo.load_processed_game_headers(2026).unwrap();

        assert_eq!(games.len(), 1);
        assert_eq!(games[0].stadium_name.as_deref(), Some("Stadium A"));
        assert_eq!(games[0].winning_pitcher.as_deref(), Some("Last1"));
        assert_eq!(games[0].saving_pitcher.as_deref(), Some("Last2"));
        assert_eq!(games[0].losing_pitcher.as_deref(), Some("Last10"));
        assert_eq!(games[0].id, 1);
        assert_eq!(games[0].actual_date.to_string(), "2026-04-01");
        assert_eq!(games[0].away_team.id, 1);
        assert_eq!(games[0].away_team.name.as_ref(), "Away");
        assert_eq!(games[0].home_team.id, 2);
        assert_eq!(games[0].home_team.name.as_ref(), "Home");
        assert!(matches!(games[0].game_type, GameType::Regular));
        assert_eq!(games[0].away_points, Some(3));
        assert_eq!(games[0].home_points, Some(2));
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn load_processed_game_headers_uses_matching_season_progress() {
        let (repo, path) = setup_repo();
        seed_game_season(&repo, 2025, 100);
        seed_game_season(&repo, 2026, 1);
        seed_teams(&repo);
        seed_game(&repo, 1, 2026, 1, 1, Some("2026-04-01"));
        seed_game(&repo, 2, 2026, 2, 1, Some("2026-04-02"));

        let games = repo.load_processed_game_headers(2026).unwrap();

        assert_eq!(games.len(), 1);
        assert_eq!(games[0].id, 1);
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn load_processed_game_headers_returns_empty_for_unknown_season() {
        let (repo, path) = setup_repo();
        seed_game_season(&repo, 2026, 1);
        seed_teams(&repo);
        seed_game(&repo, 1, 2026, 1, 1, Some("2026-04-01"));

        let games = repo.load_processed_game_headers(9999).unwrap();

        assert!(games.is_empty());
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn schedules_load_persistent_player_character_and_independent_manager() {
        use crate::domain::shared::batting_personnel::{BatterCharacter,Manager,ManagerBattingPolicy};
        use crate::domain::strategy::position_player_usage::ManagerLineupStrategy;
        use crate::repositories::batting_personnel_repository as personnel;
        let (repo, path) = setup_repo();
        seed_game_season(&repo, 2026, 1);
        seed_teams(&repo);
        seed_players(&repo);
        seed_player_skills(&repo);
        seed_game(&repo, 1, 2026, 1, 1, None);
        let mut connection = conn(&repo);
        personnel::migrate(&connection).unwrap();
        personnel::save_character(&connection, 2, BatterCharacter::Adaptive).unwrap();
        let manager = Manager {
            id: 91,
            name: "Independent".into(),
            batting_policy: ManagerBattingPolicy::Situational,
            lineup_strategy: ManagerLineupStrategy::ConditionFirst,
            steal_policy: Default::default(),
            extra_base_policy: Default::default(),
            hit_and_run_policy: Default::default(),
            pitchout_policy: Default::default(),
        };
        personnel::save_manager(&mut connection, &manager, Some(1)).unwrap();
        drop(connection);
        let schedules = repo.load_game_schedules_to_process().unwrap();
        assert_eq!(schedules[0].away_team.manager, Some(manager));
        assert_eq!(
            schedules[0]
                .away_team
                .players
                .iter()
                .find(|p| p.info.id == 2)
                .unwrap()
                .batting_character,
            BatterCharacter::Adaptive
        );
        assert!(schedules[0].home_team.manager.is_none());
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn batting_form_only_uses_eligible_results_before_the_current_game() {
        let connection = rusqlite::Connection::open_in_memory().unwrap();
        connection.execute_batch(
            "CREATE TABLE player_info(id INTEGER PRIMARY KEY,team_id INTEGER);
             INSERT INTO player_info VALUES(2,1),(3,2),(4,3);
             CREATE TABLE game(id INTEGER PRIMARY KEY,season INTEGER,seq INTEGER,actual_date TEXT,game_type TEXT);
             INSERT INTO game VALUES
                (1,2026,2,'2026-04-10','Regular'),
                (2,2026,1,'2026-04-10','Regular'),
                (3,2026,3,'2026-04-10','Regular'),
                (4,2026,1,'2026-03-26','Regular'),
                (5,2025,1,'2026-04-09','Regular'),
                (6,2026,1,'2026-04-09','Exhibition'),
                (7,2026,1,NULL,'Regular'),
                (8,2026,1,'2026-03-27','Regular');
             CREATE TABLE game_batting_stat_cache(game_id INTEGER,player_id INTEGER,pa INTEGER,ab INTEGER,
                single INTEGER,double INTEGER,triple INTEGER,homerun INTEGER,bb INTEGER,hbp INTEGER,sf INTEGER);
             INSERT INTO game_batting_stat_cache VALUES
                (1,2,40,40,0,0,0,40,0,0,0),
                (2,2,4,4,0,0,0,1,0,0,0),
                (2,3,20,0,0,0,0,0,20,0,0),
                (2,4,20,20,0,0,0,20,0,0,0),
                (3,2,40,40,0,0,0,40,0,0,0),
                (4,2,40,40,0,0,0,40,0,0,0),
                (5,2,40,40,0,0,0,40,0,0,0),
                (6,2,40,40,0,0,0,40,0,0,0),
                (7,2,40,40,0,0,0,40,0,0,0),
                (8,2,2,2,0,0,0,0,0,0,0);",
        ).unwrap();
        let mut game = crate::domain::test_support::game_schedule();
        game.planned_date = NaiveDate::from_ymd_opt(2026, 4, 10).unwrap();
        game.seq = 2;
        let form =
            crate::repositories::batting_stat_cache::load_form_before_game(&connection, &game)
                .unwrap();
        assert_eq!(form.len(), 2);
        assert!((form[&2] - ((1.0 + 9.6 + 4.0 + 11.4) / 36.0 - 0.700)).abs() < 1e-12);
        assert!((form[&3] - ((20.0 + 9.6) / 50.0 - 0.320)).abs() < 1e-12);
    }

    #[test]
    fn season_roster_batting_attributes_use_unique_regular_season_rosters() {
        let (repo, path) = setup_repo();
        seed_teams(&repo);
        seed_players(&repo);
        seed_player_skills(&repo);
        seed_game(&repo, 1, 2026, 1, 1, None);
        seed_game(&repo, 2, 2026, 2, 1, None);
        seed_game_with_planned_date(&repo, 3, "2026-04-03", 1, 3);
        seed_game_with_planned_date(&repo, 4, "2026-04-01", 1, 4);
        seed_game(&repo, 5, 2027, 1, 1, None);
        conn(&repo).execute_batch(
            "UPDATE player_info SET team_id = 3 WHERE id = 17;
             UPDATE player_info SET team_id = 4 WHERE id = 18;
             UPDATE batter_info SET swing_power = 3.0, batting_eye = 3.0 WHERE player_id = 17;
             UPDATE batter_info SET swing_power = 4.0, batting_eye = 4.0 WHERE player_id = 18;
             UPDATE game SET game_type = 'Exhibition' WHERE id = 4;
             UPDATE game SET game_type = 'Exhibition', home_team_id = 4 WHERE id = 5;",
        ).unwrap();

        let mut regular = repo.load_season_roster_swing_powers(2026).unwrap();
        regular.sort_by(f64::total_cmp);
        assert_eq!(&regular[..14], &[1.0; 14]);
        assert_eq!(&regular[14..], &[3.0]);
        let exhibition = repo.load_season_roster_swing_powers(2027).unwrap();
        assert_eq!(exhibition.len(), 9);
        assert!(exhibition.contains(&4.0));
        assert!(repo.load_season_roster_swing_powers(2028).unwrap().is_empty());
        let eyes = repo.load_season_roster_batting_eyes(2026).unwrap();
        assert_eq!(eyes.len(), regular.len());
        assert_eq!(eyes.iter().filter(|&&eye| eye == 3.0).count(), 1);
        assert!(!eyes.contains(&4.0));
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn home_stadium_upgrade_preserves_history_and_replays_the_scheduled_fence() {
        let (repo, path) = setup_repo();
        seed_game_season(&repo, 2026, 2);
        seed_teams(&repo);
        seed_players(&repo);
        seed_player_skills(&repo);
        seed_game(&repo, 1, 2026, 1, 1, Some("2026-04-01"));
        seed_game(&repo, 2, 2026, 2, 1, None);
        let mut db = conn(&repo);
        db.execute_batch(include_str!("../../migrations/dml/stadium_sample.sql")).unwrap();
        for _ in 0..2 {
            crate::repositories::home_stadiums::upgrade(&mut db).unwrap();
        }
        let parks = crate::repositories::home_stadiums::load(&db).unwrap();
        assert_eq!(parks.len(), 2);
        assert!(parks[&1].is_dome);
        assert!(!parks[&2].is_dome);
        drop(db);
        assert_eq!(repo.load_game_detail(1).unwrap().stadium.id, 1);
        let scheduled = repo.load_game_schedules_to_process().unwrap().remove(0);
        assert_eq!(scheduled.stadium.id, parks[&2].id);
        let distance = |angle| scheduled.stadium.fence_distance_at_angle(angle).unwrap();
        assert!((distance(-22.5) - distance(22.5)).abs() < 1e-6);
        conn(&repo).execute("UPDATE game SET actual_date='2026-04-02' WHERE id=2", []).unwrap();
        let replay = repo.load_game_detail(2).unwrap();
        assert_eq!(replay.stadium.fence_line, scheduled.stadium.fence_line);
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn load_game_schedules_to_process_returns_current_round_with_players() {
        let (repo, path) = setup_repo();
        seed_game_season(&repo, 2026, 2);
        seed_teams(&repo);
        seed_players(&repo);
        seed_player_skills(&repo);
        seed_game(&repo, 1, 2026, 1, 1, None);
        seed_game(&repo, 2, 2026, 2, 1, None);
        seed_game(&repo, 3, 2027, 2, 1, None);

        let schedules = repo.load_game_schedules_to_process().unwrap();

        assert_eq!(schedules.len(), 1);
        assert_eq!(schedules[0].id, 2);
        assert_eq!(schedules[0].season, 2026);
        assert_eq!(schedules[0].round_seq, 2);
        assert_eq!(schedules[0].max_inning, 12);
        assert_eq!(schedules[0].base_four_seam_speed, 40.833);
        assert_eq!(schedules[0].away_team.players.len(), 9);
        assert_eq!(schedules[0].home_team.players.len(), 9);
        assert_eq!(schedules[0].away_team.players[0].info.id, 1);
        assert_eq!(schedules[0].home_team.players[0].info.id, 10);
        assert!(matches!(
            schedules[0].away_team.players[0].defense_skills.position,
            Position::P
        ));
        assert!(matches!(
            schedules[0].home_team.players[0].defense_skills.position,
            Position::P
        ));
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn load_game_schedules_to_process_skips_completed_games_and_sorts_by_date() {
        let (repo, path) = setup_repo();
        seed_game_season(&repo, 2026, 1);
        seed_teams(&repo);
        seed_players(&repo);
        seed_player_skills(&repo);
        seed_game(&repo, 1, 2026, 1, 1, Some("2026-04-01"));
        seed_game(&repo, 2, 2026, 1, 2, None);
        seed_game(&repo, 3, 2026, 1, 3, None);
        seed_game(&repo, 4, 2026, 1, 2, None);
        conn(&repo).execute_batch(
            "UPDATE game SET planned_date='2026-04-02' WHERE id IN (2,4);
             UPDATE game SET planned_date='2026-04-03' WHERE id=3;"
        ).unwrap();

        let schedules = repo.load_game_schedules_to_process().unwrap();

        let ids: Vec<_> = schedules.iter().map(|game| game.id).collect();
        assert_eq!(ids, [2, 4, 3]);
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn team_calendar_separates_seasons_with_shared_dates_and_includes_pending_games() {
        let (repo, path) = setup_repo();
        seed_teams(&repo);
        seed_players(&repo);
        conn(&repo).execute_batch(include_str!("../../migrations/dml/stadium_sample.sql")).unwrap();
        seed_game(&repo, 1, 2026, 1, 1, Some("2026-04-01"));
        seed_game(&repo, 2, 2027, 1, 1, None);
        seed_game_with_planned_date(&repo, 3, "2026-09-30", 2, 1);
        seed_game_with_planned_date(&repo, 4, "2026-05-01", 2, 3);
        seed_player_game_pitching_decision(&repo, 1, 1, "Win");
        seed_player_game_pitching_decision(&repo, 1, 2, "Save");
        seed_player_game_pitching_decision(&repo, 1, 10, "Loss");
        assert_eq!(repo.team_seasons(1).unwrap(), vec![2027, 2026]);
        let games = repo.team_season_games(1, 2026).unwrap();
        assert_eq!(games.iter().map(|g| g.id).collect::<Vec<_>>(), vec![1, 3]);
        assert_eq!(games[0].stadium_name.as_deref(), Some("Stadium A"));
        assert_eq!(games[0].winning_pitcher.as_deref(), Some("Last1"));
        assert_eq!(games[0].saving_pitcher.as_deref(), Some("Last2"));
        assert_eq!(games[0].losing_pitcher.as_deref(), Some("Last10"));
        assert!(games[1].actual_date.is_none());
        assert_eq!(repo.team_season_games(1, 2027).unwrap()[0].id, 2);
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn load_team_game_schedules_filters_by_team_and_date_range() {
        let (repo, path) = setup_repo();
        seed_teams(&repo);
        seed_game_with_planned_date(&repo, 1, "2026-09-01", 1, 2);
        seed_game_with_planned_date(&repo, 2, "2026-09-30", 2, 1);
        seed_game_with_planned_date(&repo, 3, "2026-10-01", 1, 2);
        seed_game_with_planned_date(&repo, 4, "2026-09-15", 2, 2);
        conn(&repo)
            .execute(
                "UPDATE game SET actual_date = '2026-09-02', away_points = 3, home_points = 2
                 WHERE id = 1",
                [],
            )
            .unwrap();

        let schedules = repo
            .load_team_game_schedules(
                1,
                NaiveDate::from_ymd_opt(2026, 9, 1).unwrap(),
                NaiveDate::from_ymd_opt(2026, 10, 1).unwrap(),
            )
            .unwrap();

        assert_eq!(
            schedules
                .iter()
                .map(|schedule| schedule.id)
                .collect::<Vec<_>>(),
            vec![1, 2]
        );
        assert_eq!(schedules[0].away_team.name.as_ref(), "Away");
        assert_eq!(schedules[0].home_team.name.as_ref(), "Home");
        assert_eq!(
            schedules[0].actual_date,
            Some(NaiveDate::from_ymd_opt(2026, 9, 2).unwrap())
        );
        assert_eq!(schedules[0].away_points, Some(3));
        assert_eq!(schedules[0].home_points, Some(2));
        assert_eq!(schedules[1].actual_date, None);
        assert_eq!(schedules[1].away_points, None);
        assert_eq!(schedules[1].home_points, None);
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn load_game_detail_loads_game_innings_and_active_fielder_histories() {
        let (repo, path) = setup_repo();
        seed_teams(&repo);
        seed_players(&repo);
        seed_player_skills(&repo);
        seed_game(&repo, 1, 2026, 1, 1, Some("2026-04-01"));
        let conn = repo.db_client.get_conn().unwrap();
        conn.execute(
            "INSERT INTO stadium (id, name, foul_pole_distance, center_fence_distance, fence_height)
             VALUES (2, 'Replay Park', 104.0, 126.0, 3.0)",
            [],
        ).unwrap();
        conn.execute("UPDATE game SET stadium_id = 2 WHERE id = 1", []).unwrap();
        drop(conn);
        seed_inning(&repo, 1, 1, "Top");
        seed_count(&repo, 1, 1, "Top");
        seed_player_game_entry(&repo, 1, Position::P, 1);

        let game = repo.load_game_detail(1).unwrap();

        assert_eq!(game.id, 1);
        assert_eq!(game.stadium.id, 2);
        assert_eq!(game.stadium.name, "Replay Park");
        assert_eq!(game.stadium.center_fence_distance, 126.0);
        assert_eq!(game.actual_date.to_string(), "2026-04-01");
        assert_eq!(game.away_team.id, 1);
        assert_eq!(game.away_team.name.as_ref(), "Away");
        assert_eq!(game.home_team.id, 2);
        assert_eq!(game.home_team.name.as_ref(), "Home");
        assert!(matches!(game.game_type, GameType::Regular));
        assert_eq!(game.away_points, 3);
        assert_eq!(game.home_points, 2);
        assert_eq!(game.innings.len(), 1);
        assert_eq!(game.innings[0].seq, 1);
        assert!(matches!(game.innings[0].tb, TB::Top));
        assert_eq!(game.innings[0].counts.len(), 1);
        assert_eq!(game.player_entries.len(), 1);
        assert_eq!(game.player_entries[0].team_id, 1);
        assert!(matches!(game.player_entries[0].position, Position::P));
        assert_eq!(game.player_entries[0].player.id, 1);
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn load_game_detail_uses_the_saved_roster_after_a_departure_or_transfer() {
        let (repo, path) = setup_repo();
        seed_teams(&repo);
        seed_players(&repo);
        seed_player_skills(&repo);
        seed_game(&repo, 1, 2026, 1, 1, Some("2026-04-01"));
        seed_player_game_entry(&repo, 1, Position::P, 1);
        seed_player_game_entry(&repo, 1, Position::C, 2);
        let conn = conn(&repo);
        conn.execute_batch(include_str!("../../migrations/ddl/game_roster_table.sql"))
            .unwrap();
        conn.execute_batch(
            "INSERT INTO stadium (id, name, foul_pole_distance, center_fence_distance, fence_height)
             VALUES (1, 'Replay Park', 104.0, 126.0, 3.0);
             INSERT INTO game_roster VALUES (1,1,1,'P'),(1,1,2,'C'),(1,1,3,'FB'),(1,2,10,'P');
             UPDATE player_info SET team_id=NULL WHERE id IN (1,3);
             UPDATE player_info SET team_id=2 WHERE id=2;",
        )
        .unwrap();
        drop(conn);

        let game = repo.load_game_detail(1).unwrap();
        assert_eq!(game.player_entries.len(), 2);
        assert!(game.player_entries.iter().all(|entry| entry.team_id == 1));
        let ids = |team: &crate::domain::shared::team::Team| {
            team.players.iter().map(|p| p.info.id).collect::<Vec<_>>()
        };
        assert_eq!(ids(&game.away_team), [1, 2, 3]);
        assert_eq!(ids(&game.home_team), [10]);
        let current = repo.load_team_players(1).unwrap();
        assert!(current.iter().all(|p| p.info.id > 3));
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn load_legacy_game_entries_recovers_the_former_club_when_it_played() {
        let (repo, path) = setup_repo();
        seed_teams(&repo);
        seed_players(&repo);
        seed_game(&repo, 1, 2026, 1, 1, Some("2026-04-01"));
        seed_player_game_entry(&repo, 1, Position::P, 1);
        seed_player_game_entry(&repo, 1, Position::C, 2);
        seed_player_game_entry(&repo, 1, Position::P, 10);
        conn(&repo)
            .execute_batch(
                "CREATE TABLE season_turnover (outgoing INTEGER PRIMARY KEY, team_id INTEGER);
                 INSERT INTO season_turnover VALUES (1,1),(2,3);
                 UPDATE player_info SET team_id=NULL WHERE id IN (1,2);",
            )
            .unwrap();

        let teams: BTreeMap<_, _> = repo
            .load_player_game_entry_views(1)
            .unwrap()
            .into_iter()
            .map(|entry| (entry.player.id, entry.team_id))
            .collect();
        assert_eq!(teams, BTreeMap::from([(1, 1), (2, 0), (10, 2)]));
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn load_innings_orders_by_sequence_and_half() {
        let (repo, path) = setup_repo();
        seed_teams(&repo);
        seed_game(&repo, 1, 2026, 1, 1, Some("2026-04-01"));
        seed_inning(&repo, 1, 2, "Top");
        seed_inning(&repo, 1, 1, "Bottom");
        seed_inning(&repo, 1, 1, "Top");

        let innings = repo.load_innings(1).unwrap();

        assert_eq!(innings.len(), 3);
        assert_eq!(innings[0].seq, 1);
        assert!(matches!(innings[0].tb, TB::Top));
        assert_eq!(innings[1].seq, 1);
        assert!(matches!(innings[1].tb, TB::Bottom));
        assert_eq!(innings[2].seq, 2);
        assert!(matches!(innings[2].tb, TB::Top));
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn load_batting_order_histories_returns_active_fielder_histories_for_game() {
        let (repo, path) = setup_repo();
        seed_teams(&repo);
        seed_players(&repo);
        seed_game(&repo, 1, 2026, 1, 1, Some("2026-04-01"));
        seed_game(&repo, 2, 2026, 1, 2, Some("2026-04-02"));
        seed_player_game_entry(&repo, 1, Position::P, 1);
        seed_player_game_entry(&repo, 2, Position::C, 10);

        let histories = repo.load_player_game_entry_views(1).unwrap();

        assert_eq!(histories.len(), 1);
        let history = &histories[0];
        assert_eq!(history.start_count_seq, 1);
        assert_eq!(history.end_count_seq, 3);
        assert_eq!(history.team_id, 1);
        assert!(matches!(history.position, Position::P));
        assert_eq!(history.player.id, 1);
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn load_batting_result_histories_returns_histories_for_game() {
        let (repo, path) = setup_repo();
        seed_teams(&repo);
        seed_players(&repo);
        seed_game(&repo, 1, 2026, 1, 1, Some("2026-04-01"));
        seed_game(&repo, 2, 2026, 1, 2, Some("2026-04-02"));
        seed_player_game_batting(&repo, 1, 1, "Top", 1, 1, 10, 1, "Double");
        seed_player_game_batting(&repo, 2, 1, "Bottom", 1, 2, 1, 10, "Single");

        let histories = repo.load_player_game_batting_views(1).unwrap();

        assert_eq!(histories.len(), 1);
        let history = &histories[0];
        assert_eq!(history.count_seq, 1);
        assert_eq!(history.pitcher_id, 10);
        assert_eq!(history.batter.id, 1);
        assert!(matches!(history.result, BattingResult::Double));
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn load_player_game_home_run_views_returns_season_home_run_numbers() {
        let (repo, path) = setup_repo();
        seed_teams(&repo);
        seed_players(&repo);
        seed_game(&repo, 1, 2026, 1, 1, Some("2026-04-01"));
        seed_game(&repo, 2, 2026, 1, 2, Some("2026-04-02"));
        seed_game(&repo, 3, 2025, 1, 1, Some("2025-04-01"));
        seed_player_game_batting(&repo, 1, 1, "Top", 1, 1, 10, 1, "HomeRun");
        seed_player_game_batting(&repo, 2, 1, "Top", 1, 1, 10, 1, "HomeRun");
        seed_player_game_batting(&repo, 2, 1, "Top", 2, 1, 10, 1, "HomeRun");
        seed_player_game_batting(&repo, 3, 1, "Top", 1, 1, 10, 1, "HomeRun");

        let home_runs = repo.load_player_game_home_run_views(2).unwrap();

        assert_eq!(home_runs.len(), 2);
        assert_eq!(home_runs[0].count_seq, 1);
        assert_eq!(home_runs[0].batter.id, 1);
        assert_eq!(home_runs[0].batter.full_name(), "First1 Last1");
        assert_eq!(home_runs[0].season_home_runs, 2);
        assert_eq!(home_runs[1].count_seq, 2);
        assert_eq!(home_runs[1].season_home_runs, 3);
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn load_player_game_pitching_views_returns_pitchings_for_game() {
        let (repo, path) = setup_repo();
        seed_teams(&repo);
        seed_players(&repo);
        seed_game(&repo, 1, 2026, 1, 1, Some("2026-04-01"));
        seed_game(&repo, 2, 2026, 1, 2, Some("2026-04-02"));
        seed_player_game_pitching(&repo, 1, 1, 10);
        seed_player_game_pitching(&repo, 2, 1, 11);

        let histories = repo.load_player_game_pitching_views(1).unwrap();

        assert_eq!(histories.len(), 1);
        let history = &histories[0];
        assert_eq!(history.count_seq, 1);
        assert_eq!(history.pitcher_id, 10);
        assert!(matches!(
            history.ball.pitch_type,
            crate::domain::shared::player::PitchType::FourSeamFastball
        ));
        assert_eq!(history.ball.actual_location.x, 0.1);
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn load_player_game_pitching_decision_views_returns_decisions_for_game() {
        let (repo, path) = setup_repo();
        seed_teams(&repo);
        seed_players(&repo);
        seed_game(&repo, 1, 2026, 1, 1, Some("2026-04-01"));
        seed_game(&repo, 2, 2026, 1, 2, Some("2026-04-02"));
        seed_player_game_pitching_decision(&repo, 1, 1, "Win");
        seed_player_game_pitching_decision(&repo, 1, 2, "Save");
        seed_player_game_pitching_decision(&repo, 2, 10, "Loss");

        let decisions = repo.load_player_game_pitching_decision_views(1).unwrap();

        assert_eq!(decisions.len(), 2);
        assert_eq!(decisions[0].pitcher.id, 1);
        assert_eq!(decisions[0].pitcher.full_name(), "First1 Last1");
        assert_eq!(decisions[0].decision, "Win");
        assert_eq!(decisions[1].pitcher.id, 2);
        assert_eq!(decisions[1].decision, "Save");
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn career_ending_injury_retires_player_with_the_game_result() {
        use crate::domain::shared::injury::{InjuryRegion, InjurySeverity, PlayerInjury};
        let (mut repo, path) = setup_repo();
        seed_teams(&repo);
        seed_players(&repo);
        seed_player_skills(&repo);
        seed_game(&repo, 1, 2026, 1, 1, None);
        let date = "2026-04-01".parse().unwrap();
        let mut game = GameResult::new(1, date, &[], &[]);
        game.injuries.push(PlayerInjury {
            player_id: 10,
            region: InjuryRegion::Elbow,
            severity: InjurySeverity::CareerEnding,
            injured_on: date,
            eligible_on: PlayerInjury::NEVER,
        });
        repo.update_game_result(&game).unwrap();
        let mut team = crate::domain::shared::team::Team::min(2, "B");
        team.players = repo.load_team_players(2).unwrap();
        assert_eq!(team.players.len(), 9);
        let next = repo.registration_before_game(&team, "2028-04-01".parse().unwrap()).unwrap().unwrap();
        assert_eq!(next.active.len(), 8);
        assert!(next.locked.contains(&10));
        let db = conn(&repo);
        assert_eq!(db.query_row("SELECT reason FROM registration_history WHERE player_id=10 AND active=0 AND eligible_on IS NULL", [], |r| r.get::<_,String>(0)).unwrap(), "retirement");
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn save_game_result_updates_game_and_inserts_innings_counts() {
        let (mut repo, path) = setup_repo();
        seed_teams(&repo);
        seed_players(&repo);
        seed_game(&repo, 1, 2026, 1, 1, None);
        let mut positions = crate::domain::shared::stadium::FieldingPositions::default();
        positions.set(
            Position::SS,
            crate::domain::shared::stadium::Base::Second.polar_position(),
        );
        let game = GameResult {
            game_roster: Default::default(),
            bullpen: Default::default(),
            position_player_workloads: Default::default(),
            injuries: Vec::new(),
            id: 1,
            actual_date: "2026-04-01".parse().unwrap(),
            away_total_point: 4,
            home_total_point: 3,
            innings: vec![Inning {
                seq: 1,
                tb: TB::Top,
                counts: vec![Count {
                    fielding_positions: Some(positions),
                    hit_and_run: false,
                    seq: 1,
                    ball: 1,
                    strike: 1,
                    point: 1,
                    out: 0,
                }, Count {
                    seq: 2,
                    fielding_positions: None,
                    hit_and_run: true,
                    ball: 1,
                    strike: 2,
                    point: 0,
                    out: 0,
                }],
            }],
            player_entries: Vec::new(),
            player_pitchings: Vec::new(),
            player_battings: Vec::new(),
            player_fieldings: Vec::new(),
            player_contact_states: Vec::new(),
            player_fielding_candidates: Vec::new(),
            player_runnings: Vec::new(),
        };

        repo.update_game_result(&game).unwrap();

        let conn = conn(&repo);
        let (actual_date, away_points, home_points): (String, u8, u8) = conn
            .query_row(
                "SELECT actual_date, away_points, home_points FROM game WHERE id = 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(actual_date, "2026-04-01");
        assert_eq!(away_points, 4);
        assert_eq!(home_points, 3);

        let innings: u8 = conn
            .query_row("SELECT COUNT(*) FROM inning WHERE game_id = 1", [], |row| {
                row.get(0)
            })
            .unwrap();
        let counts: u8 = conn
            .query_row("SELECT COUNT(*) FROM count WHERE game_id = 1", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(innings, 1);
        assert_eq!(counts, 2);
        let mut counts = repo.load_counts(1, 1, TB::Top).unwrap();
        counts.sort_by_key(|count| count.seq);
        assert_eq!(counts[0].fielding_positions, Some(positions));
        assert_eq!(counts[1].fielding_positions, None);
        assert!(!counts[0].hit_and_run);
        assert!(counts[1].hit_and_run);
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn fielding_diagnostics_upgrade_preserves_legacy_records() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE player_game_fielding (
                game_id INTEGER, count_seq INTEGER, seq INTEGER,
                catch_fielder_id INTEGER NOT NULL, catch_fielder_position TEXT NOT NULL,
                cutoff_fielder_id INTEGER, cutoff_fielder_position TEXT,
                final_fielder_id INTEGER, final_fielder_position TEXT,
                time_to_field REAL NOT NULL, play_type TEXT NOT NULL,
                PRIMARY KEY (game_id, count_seq, seq)
            );
            INSERT INTO player_game_fielding
                (game_id, count_seq, seq, catch_fielder_id, catch_fielder_position,
                 time_to_field, play_type)
                VALUES (1, 160, 1, 10, 'CF', 2.2, 'CatchPlay');"
        ).unwrap();
        conn.execute_batch(include_str!(
            "../../migrations/upgrades/add_fielding_catch_diagnostics.sql"
        )).unwrap();
        let row = conn.query_row(
            "SELECT time_to_field, selection_path, catch_time_sec, first_bounce_time
             FROM player_game_fielding WHERE game_id = 1 AND count_seq = 160 AND seq = 1",
            [],
            |row| Ok((row.get::<_, f64>(0)?, row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<f64>>(2)?, row.get::<_, Option<f64>>(3)?)),
        ).unwrap();
        assert_eq!(row, (2.2, None, None, None));
    }

    #[test]
    fn save_game_result_persists_all_fielding_candidate_states() {
        use crate::domain::resolver::fielding_physics::{
            AirCatchProbeDiagnostics, AirSearchDiagnostics, CandidateEndReason, CatchType,
            FielderCandidateDiagnostics,
            FieldingSelectionPath,
        };
        use crate::domain::shared::game_stats::PlayerGameFieldingCandidate;

        let (mut repo, path) = setup_repo();
        seed_teams(&repo);
        seed_players(&repo);
        seed_game(&repo, 1, 2026, 1, 1, None);
        let filtered = FielderCandidateDiagnostics {
            fielder_id: 10,
            fielder_position: Position::LF,
            lane_eligible: false,
            distance_eligible: true,
            required_margin_sec: 0.15,
            search: None,
            air_probe: None,
            air_probe_coarse: None,
            interception_catch_type: None,
            interception_error_type: None,
            interception_time_sec: None,
            selected: false,
            selected_path: None,
        };
        let evaluated = FielderCandidateDiagnostics {
            fielder_position: Position::RF,
            lane_eligible: true,
            search: Some(AirSearchDiagnostics::default()),
            ..filtered
        };
        let negative = FielderCandidateDiagnostics {
            fielder_position: Position::SS,
            search: Some(AirSearchDiagnostics {
                air_samples: 20,
                height_ok_samples: 5,
                max_air_margin_sec: Some(-0.2),
                max_air_margin_time_sec: Some(1.5),
                max_air_margin_height_m: Some(2.0),
                last_evaluated_time_sec: Some(2.0),
                ..AirSearchDiagnostics::default()
            }),
            ..evaluated
        };
        let selected = FielderCandidateDiagnostics {
            fielder_position: Position::CF,
            search: Some(AirSearchDiagnostics {
                air_samples: 10,
                height_ok_samples: 2,
                reachable_samples: 1,
                risk_ok_samples: 1,
                max_air_margin_sec: Some(0.25),
                max_air_margin_time_sec: Some(0.55),
                max_air_margin_height_m: Some(1.8),
                last_evaluated_time_sec: Some(0.55),
                end_reason: CandidateEndReason::DirectFly,
                ..AirSearchDiagnostics::default()
            }),
            interception_catch_type: Some(CatchType::DirectFly),
            interception_time_sec: Some(0.55),
            selected: true,
            selected_path: Some(FieldingSelectionPath::Interception),
            ..evaluated
        };
        let probed = FielderCandidateDiagnostics {
            fielder_position: Position::TB,
            air_probe: Some(AirCatchProbeDiagnostics {
                step_sec: 0.01,
                air_samples: 295,
                height_ok_samples: 20,
                reachable_samples: 10,
                risk_ok_samples: 3,
                max_margin_sec: Some(0.214),
                max_margin_time_sec: Some(3.04),
                max_margin_height_m: Some(0.26),
                first_catch_time_sec: Some(3.02),
                first_catch_height_m: Some(0.78),
                first_catch_margin_sec: Some(0.171),
            }),
            air_probe_coarse: Some(AirCatchProbeDiagnostics {
                step_sec: 0.05,
                air_samples: 59,
                height_ok_samples: 4,
                reachable_samples: 2,
                risk_ok_samples: 0,
                max_margin_sec: Some(0.126),
                max_margin_time_sec: Some(3.0),
                max_margin_height_m: Some(1.29),
                ..AirCatchProbeDiagnostics::default()
            }),
            ..filtered
        };
        let mut game = GameResult {
            game_roster: Default::default(),
            bullpen: Default::default(),
            position_player_workloads: Default::default(),
            injuries: Vec::new(),
            id: 1,
            actual_date: "2026-04-01".parse().unwrap(),
            away_total_point: 1,
            home_total_point: 0,
            innings: Vec::new(),
            player_entries: Vec::new(),
            player_pitchings: Vec::new(),
            player_battings: Vec::new(),
            player_fieldings: Vec::new(),
            player_contact_states: Vec::new(),
            player_fielding_candidates: [filtered, evaluated, negative, selected, probed].into_iter()
                .map(|diagnostics| PlayerGameFieldingCandidate { count_seq: 160, diagnostics })
                .collect(),
            player_runnings: Vec::new(),
        };
        repo.update_game_result(&game).unwrap();
        {
            let conn = conn(&repo);
            let rows: i64 = conn.query_row(
                "SELECT COUNT(*) FROM player_game_fielding_candidate
                 WHERE game_id = 1 AND count_seq = 160", [], |r| r.get(0),
            ).unwrap();
            assert_eq!(rows, 5);
            let probe_values = conn.query_row(
                "SELECT air_probe_step_sec, air_probe_air_samples, air_probe_height_ok_samples,
                        air_probe_reachable_samples, air_probe_risk_ok_samples, air_probe_max_margin_sec,
                        air_probe_max_margin_time_sec, air_probe_max_margin_height_m,
                        air_probe_first_catch_time_sec, air_probe_first_catch_height_m,
                        air_probe_first_catch_margin_sec
                 FROM player_game_fielding_candidate WHERE fielder_position = 'TB'", [],
                |r| (0..11).map(|i| r.get::<_, f64>(i)).collect::<rusqlite::Result<Vec<_>>>(),
            ).unwrap();
            assert_eq!(probe_values, vec![0.01, 295.0, 20.0, 10.0, 3.0,
                0.214, 3.04, 0.26, 3.02, 0.78, 0.171]);
            let coarse_values = conn.query_row(
                "SELECT air_probe_coarse_step_sec, air_probe_coarse_air_samples,
                        air_probe_coarse_height_ok_samples, air_probe_coarse_reachable_samples,
                        air_probe_coarse_risk_ok_samples, air_probe_coarse_max_margin_sec,
                        air_probe_coarse_max_margin_time_sec, air_probe_coarse_max_margin_height_m,
                        air_probe_coarse_first_catch_time_sec, air_probe_coarse_first_catch_height_m,
                        air_probe_coarse_first_catch_margin_sec
                 FROM player_game_fielding_candidate WHERE fielder_position = 'TB'", [],
                |r| (0..11).map(|i| r.get::<_, Option<f64>>(i)).collect::<rusqlite::Result<Vec<_>>>(),
            ).unwrap();
            assert_eq!(coarse_values, vec![Some(0.05), Some(59.0), Some(4.0), Some(2.0),
                Some(0.0), Some(0.126), Some(3.0), Some(1.29), None, None, None]);
            let legacy_probe: Option<f64> = conn.query_row(
                "SELECT air_probe_step_sec FROM player_game_fielding_candidate
                 WHERE fielder_position = 'LF'", [], |r| r.get(0),
            ).unwrap();
            assert_eq!(legacy_probe, None);
            let filtered_row = conn.query_row(
                "SELECT evaluated, air_samples, max_air_margin_sec, end_reason
                 FROM player_game_fielding_candidate WHERE fielder_position = 'LF'", [],
                |r| Ok((r.get::<_, bool>(0)?, r.get::<_, Option<u32>>(1)?,
                    r.get::<_, Option<f64>>(2)?, r.get::<_, String>(3)?)),
            ).unwrap();
            assert_eq!(filtered_row, (false, None, None, "filtered_lane".into()));
            let evaluated_row = conn.query_row(
                "SELECT evaluated, air_samples, max_air_margin_sec FROM player_game_fielding_candidate
                 WHERE fielder_position = 'RF'", [],
                |r| Ok((r.get::<_, bool>(0)?, r.get::<_, u32>(1)?, r.get::<_, Option<f64>>(2)?)),
            ).unwrap();
            assert_eq!(evaluated_row, (true, 0, None));
            let margin: f64 = conn.query_row(
                "SELECT max_air_margin_sec FROM player_game_fielding_candidate
                 WHERE fielder_position = 'SS'", [], |r| r.get(0),
            ).unwrap();
            assert_eq!(margin, -0.2);
            let selected_row = conn.query_row(
                "SELECT risk_ok_samples, selected, selected_path, interception_catch_type,
                        max_air_margin_time_sec, max_air_margin_height_m
                 FROM player_game_fielding_candidate WHERE fielder_position = 'CF'", [],
                |r| Ok((r.get::<_, u32>(0)?, r.get::<_, bool>(1)?, r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?, r.get::<_, f64>(4)?, r.get::<_, f64>(5)?)),
            ).unwrap();
            assert_eq!(selected_row, (1, true, "interception".into(), "DirectFly".into(), 0.55, 1.8));
        }

        // A candidate insert failure must roll back the game header update as well.
        game.away_total_point = 9;
        assert!(repo.update_game_result(&game).is_err());
        let points: u8 = conn(&repo).query_row(
            "SELECT away_points FROM game WHERE id = 1", [], |r| r.get(0),
        ).unwrap();
        assert_eq!(points, 1);

        let mut old_candidate = serde_json::to_value(&filtered).unwrap();
        old_candidate.as_object_mut().unwrap().remove("air_probe");
        old_candidate.as_object_mut().unwrap().remove("air_probe_coarse");
        let legacy_candidate: FielderCandidateDiagnostics =
            serde_json::from_value(old_candidate).unwrap();
        assert!(legacy_candidate.air_probe.is_none());
        assert!(legacy_candidate.air_probe_coarse.is_none());

        // Old serialized GameResult values remain readable without this new collection.
        let mut json = serde_json::to_value(&game).unwrap();
        json.as_object_mut().unwrap().remove("player_fielding_candidates");
        json.as_object_mut().unwrap().remove("player_contact_states");
        let legacy: GameResult = serde_json::from_value(json).unwrap();
        assert!(legacy.player_fielding_candidates.is_empty());
        assert!(legacy.player_contact_states.is_empty());
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn contact_state_snapshot_and_invalid_row_round_trip() {
        use crate::domain::shared::contact_state::{ContactStateInput, ContactStateRecord, snapshot};
        let (repo, path) = setup_repo();
        let state = snapshot(ContactStateInput {
            reference_time_sec_since_release: 0.4,
            ball_position_world_m: [0.0, 0.0, 0.9],
            ball_velocity_world_ms: [1.0, -38.0, -2.0],
            bat_speed_ms: 35.0, bat_angle_deg: 30.0, attack_angle_deg: 10.0,
            handedness_sign: 1.0, aim_error_world_m: [0.003, 0.0, 0.001],
            timing_offset_sec: 0.003, legacy_timing_impact_x_m: 0.1,
            legacy_contact_offset_xz_m: [0.103, 0.001], legacy_timing_position_scale: Some(0.75),
        }).unwrap();
        let mut connection = conn(&repo);
        let tx = connection.transaction().unwrap();
        let valid = ContactStateRecord { count_seq: 1, state_version: 1,
            state_source: "test".into(), invalid_reason: None, state: Some(state) };
        let invalid = ContactStateRecord { count_seq: 2, state_version: 1,
            state_source: "test".into(), invalid_reason: Some("invalid_pitch_flight_time".into()), state: None };
        for record in [&valid, &invalid] {
            crate::repositories::sql_helper::game_stat_helper::insert_contact_state(
                &repo.db_client, &tx, 1, record,
            ).unwrap();
        }
        tx.commit().unwrap();
        let payload: String = connection.query_row(
            "SELECT state_json FROM player_game_contact_state WHERE count_seq=1", [], |r| r.get(0),
        ).unwrap();
        let restored: crate::domain::shared::contact_state::ContactStateSnapshot =
            serde_json::from_str(&payload).unwrap();
        assert_eq!(restored.relative_position_world_m[0], 0.003);
        assert!(restored.relative_position_world_m[1] > 0.0);
        let invalid_count: i64 = connection.query_row(
            "SELECT COUNT(*) FROM player_game_contact_state WHERE invalid_reason IS NOT NULL AND state_json IS NULL", [], |r| r.get(0),
        ).unwrap();
        assert_eq!(invalid_count, 1);
        drop(connection);
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn air_probe_upgrade_keeps_historical_candidates_without_inventing_probe_values() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(include_str!(
            "../../migrations/upgrades/add_fielding_candidate_diagnostics.sql"
        )).unwrap();
        conn.execute_batch(
            "INSERT INTO player_game_fielding_candidate (
                game_id, count_seq, fielder_position, fielder_id,
                lane_eligible, distance_eligible, evaluated, required_margin_sec,
                end_reason, selected, selected_path
             ) VALUES (16712, 22, 'LF', 6755, 0, 1, 0, 0.15,
                       'filtered_lane', 1, 'final_pickup');"
        ).unwrap();
        conn.execute_batch(include_str!(
            "../../migrations/upgrades/add_fielding_air_probe.sql"
        )).unwrap();
        let row = conn.query_row(
            "SELECT end_reason, selected, air_probe_step_sec,
                    air_probe_air_samples, air_probe_risk_ok_samples
             FROM player_game_fielding_candidate WHERE game_id = 16712 AND count_seq = 22",
            [], |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?,
                r.get::<_, Option<f64>>(2)?, r.get::<_, Option<u32>>(3)?,
                r.get::<_, Option<u32>>(4)?)),
        ).unwrap();
        assert_eq!(row, ("filtered_lane".into(), true, None, None, None));
    }

    #[test]
    fn coarse_probe_upgrade_preserves_fine_probe_and_leaves_control_unknown() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(include_str!(
            "../../migrations/upgrades/add_fielding_candidate_diagnostics.sql"
        )).unwrap();
        conn.execute_batch(include_str!(
            "../../migrations/upgrades/add_fielding_air_probe.sql"
        )).unwrap();
        conn.execute_batch(
            "INSERT INTO player_game_fielding_candidate (
                game_id, count_seq, fielder_position, fielder_id,
                lane_eligible, distance_eligible, evaluated, required_margin_sec,
                end_reason, selected, selected_path, air_probe_step_sec, air_probe_risk_ok_samples
             ) VALUES (16712, 22, 'LF', 6755, 0, 1, 0, 0.15,
                       'filtered_lane', 1, 'final_pickup', 0.01, 3);"
        ).unwrap();
        conn.execute_batch(include_str!(
            "../../migrations/upgrades/add_fielding_air_probe_comparison.sql"
        )).unwrap();
        let row = conn.query_row(
            "SELECT air_probe_step_sec, air_probe_risk_ok_samples,
                    air_probe_coarse_step_sec, air_probe_coarse_risk_ok_samples
             FROM player_game_fielding_candidate", [],
            |r| Ok((r.get::<_, f64>(0)?, r.get::<_, u32>(1)?,
                r.get::<_, Option<f64>>(2)?, r.get::<_, Option<u32>>(3)?)),
        ).unwrap();
        assert_eq!(row, (0.01, 3, None, None));
    }

    #[test]
    fn fielding_candidate_upgrade_is_additive_and_repeatable() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE legacy_marker (value TEXT); INSERT INTO legacy_marker VALUES ('keep');"
        ).unwrap();
        let migration = include_str!("../../migrations/upgrades/add_fielding_candidate_diagnostics.sql");
        conn.execute_batch(migration).unwrap();
        conn.execute_batch(migration).unwrap();
        let marker: String = conn.query_row("SELECT value FROM legacy_marker", [], |r| r.get(0)).unwrap();
        assert_eq!(marker, "keep");
    }

    #[test]
    fn save_game_result_persists_fielding_catch_diagnostics_and_nulls() {
        use crate::domain::resolver::fielding_physics::{
            CatchType, FieldError, FieldingCatchDiagnostics, FieldingSelectionPath,
        };
        use crate::domain::resolver::fielding_resolver::PlayType;
        use crate::domain::shared::game_stats::PlayerGameFielding;

        let (mut repo, path) = setup_repo();
        seed_teams(&repo);
        seed_players(&repo);
        seed_game(&repo, 1, 2026, 1, 1, None);
        let mut game = GameResult {
            game_roster: Default::default(),
            bullpen: Default::default(),
            position_player_workloads: Default::default(),
            injuries: Vec::new(),
            id: 1,
            actual_date: "2026-04-01".parse().unwrap(),
            away_total_point: 1,
            home_total_point: 0,
            innings: Vec::new(),
            player_entries: Vec::new(),
            player_pitchings: Vec::new(),
            player_battings: Vec::new(),
            player_fieldings: Vec::new(),
            player_contact_states: Vec::new(),
            player_fielding_candidates: Vec::new(),
            player_runnings: Vec::new(),
        };
        let cases = [
            (FieldingSelectionPath::Interception, CatchType::DirectFly, None, None),
            (FieldingSelectionPath::Covering, CatchType::FinalPickup,
                Some(FieldError::Fumble), Some(2.18)),
            (FieldingSelectionPath::FinalPickup, CatchType::FinalPickup, None, Some(3.0)),
        ];
        for (i, (selection_path, catch_type, error_type, first_bounce_time)) in
            cases.into_iter().enumerate()
        {
            game.player_fieldings.push(PlayerGameFielding {
                count_seq: i as u16 + 1,
                seq: 1,
                catch_fielder_id: 1,
                catch_fielder_position: Position::CF,
                cutoff_fielder_id: None,
                cutoff_fielder_position: None,
                final_fielder_id: None,
                final_fielder_position: None,
                time_to_field: 4.25,
                play_type: PlayType::CatchPlay,
                catch_diagnostics: Some(FieldingCatchDiagnostics {
                    selection_path,
                    fielder_position: Position::CF,
                    catch_type,
                    error_type,
                    catch_time_sec: 4.25,
                    catch_z_m: 1.75,
                    catch_position: None,
                    waiting_time_sec: 0.35,
                    first_bounce_time,
                    pickup: None,
                    right_field_first_base: None,
                }),
            });
        }
        let mut subsequent_throw = game.player_fieldings[0];
        subsequent_throw.seq = 2;
        subsequent_throw.catch_diagnostics = None;
        game.player_fieldings.push(subsequent_throw);
        repo.update_game_result(&game).unwrap();

        let conn = conn(&repo);
        for (i, (selection_path, catch_type, error_type, first_bounce_time)) in
            cases.into_iter().enumerate()
        {
            let row = conn.query_row(
                "SELECT selection_path, interception_fielder_position, catch_type, error_type,
                        catch_time_sec, catch_z_m, waiting_time_sec, first_bounce_time
                 FROM player_game_fielding WHERE game_id = 1 AND count_seq = ?1 AND seq = 1",
                [i as i64 + 1],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?, row.get::<_, Option<String>>(3)?,
                    row.get::<_, f64>(4)?, row.get::<_, f64>(5)?,
                    row.get::<_, f64>(6)?, row.get::<_, Option<f64>>(7)?)),
            ).unwrap();
            assert_eq!(row.0, selection_path.as_ref());
            assert_eq!(row.1, "CF");
            assert_eq!(row.2, catch_type.as_ref());
            assert_eq!(row.3.as_deref(), error_type.as_ref().map(|e| e.as_ref()));
            assert_eq!(row.4, 4.25);
            assert_eq!(row.5, 1.75);
            assert_eq!(row.6, 0.35);
            assert_eq!(row.7, first_bounce_time);
        }
        let null_columns = conn.query_row(
            "SELECT selection_path, interception_fielder_position, catch_type, error_type,
                    catch_time_sec, catch_z_m, waiting_time_sec, first_bounce_time
             FROM player_game_fielding WHERE game_id = 1 AND count_seq = 1 AND seq = 2",
            [],
            |row| (0..8).map(|i| row.get::<_, Option<String>>(i))
                .collect::<rusqlite::Result<Vec<_>>>(),
        ).unwrap();
        assert!(null_columns.iter().all(Option::is_none));
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn save_game_result_inserts_active_fielder_histories() {
        let (mut repo, path) = setup_repo();
        seed_teams(&repo);
        seed_game(&repo, 1, 2026, 1, 1, None);
        let ended_history = PlayerGameEntry::new(1, Some(3), Position::P, 0, 1);
        let game = GameResult {
            game_roster: Default::default(),
            bullpen: Default::default(),
            position_player_workloads: Default::default(),
            injuries: Vec::new(),
            id: 1,
            actual_date: "2026-04-01".parse().unwrap(),
            away_total_point: 0,
            home_total_point: 0,
            innings: Vec::new(),
            player_entries: vec![
                ended_history,
                PlayerGameEntry::new(1, Some(1), Position::C, 1, 10),
            ],
            player_pitchings: Vec::new(),
            player_battings: Vec::new(),
            player_fieldings: Vec::new(),
            player_contact_states: Vec::new(),
            player_fielding_candidates: Vec::new(),
            player_runnings: Vec::new(),
        };

        repo.update_game_result(&game).unwrap();

        let conn = conn(&repo);
        let mut stmt = conn
            .prepare(
                "SELECT
                    game_id, start_count_seq, end_count_seq, position, batting_order, player_id
                FROM player_game_entry
                ORDER BY player_id",
            )
            .unwrap();
        let histories = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, u32>(0)?,
                    row.get::<_, u8>(1)?,
                    row.get::<_, u8>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, u8>(4)?,
                    row.get::<_, u32>(5)?,
                ))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();

        assert_eq!(
            histories,
            vec![
                (1, 1, 3, "P".to_string(), 0, 1),
                (1, 1, 1, "C".to_string(), 1, 10),
            ]
        );
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn save_game_result_inserts_pitching_decisions() {
        let (mut repo, path) = setup_repo();
        seed_teams(&repo);
        seed_players(&repo);
        seed_game(&repo, 1, 2026, 1, 1, None);
        let game = GameResult {
            game_roster: Default::default(),
            bullpen: Default::default(),
            position_player_workloads: Default::default(),
            injuries: Vec::new(),
            id: 1,
            actual_date: "2026-04-01".parse().unwrap(),
            away_total_point: 3,
            home_total_point: 1,
            innings: vec![
                Inning {
                    seq: 1,
                    tb: TB::Top,
                    counts: vec![Count {
                        fielding_positions: None,
                        hit_and_run: false,
                        seq: 1,
                        ball: 0,
                        strike: 0,
                        point: 2,
                        out: 0,
                    }],
                },
                Inning {
                    seq: 1,
                    tb: TB::Bottom,
                    counts: vec![
                        Count {
                            fielding_positions: None,
                            hit_and_run: false,
                            seq: 2,
                            ball: 0,
                            strike: 0,
                            point: 0,
                            out: 1,
                        },
                        Count {
                            fielding_positions: None,
                            hit_and_run: false,
                            seq: 4,
                            ball: 0,
                            strike: 0,
                            point: 1,
                            out: 3,
                        },
                    ],
                },
                Inning {
                    seq: 2,
                    tb: TB::Top,
                    counts: vec![Count {
                        fielding_positions: None,
                        hit_and_run: false,
                        seq: 3,
                        ball: 0,
                        strike: 0,
                        point: 1,
                        out: 0,
                    }],
                },
            ],
            player_entries: vec![
                PlayerGameEntry::new(1, Some(2), Position::P, 0, 1),
                PlayerGameEntry::new(3, Some(4), Position::P, 0, 2),
                PlayerGameEntry::new(1, Some(4), Position::P, 0, 10),
            ],
            player_pitchings: Vec::new(),
            player_battings: vec![crate::domain::shared::game_stats::PlayerGameBatting {
                fielding_misplays: None,
                hbp_avoided: None,
                catcher_blocked: None,
                catcher_passed_ball: None,
                signed_length_offset_m: None,
                signed_thickness_offset_m: None,
                hla_model_version: None,

                hla_handedness_sign: None,
                timing_position_scale: None,
                actual_bat_angle_deg: None,
                swing_decision: None,
                count_seq: 1,
                pitcher_id: 10,
                batter_id: 1,
                timing_error: 0.0,
                bat_speed: 0.0,
                angular_velocity: 0.0,
                approach_variation_deg: 0.0,
                pull_bias_deg: 0.0,
                timing_angle_error: 0.0,
                final_hla_deg: 0.0,
                adapted_horizontal_offset_m: Some(0.01),
                adapted_vertical_offset_m: Some(0.02),
                adapted_timing_offset_sec: Some(0.03),
                timing_impact_x_m: Some(0.04),
                swing_error_x_m: Some(0.05),
                swing_error_z_m: Some(0.06),
                contact_offset_x_m: Some(0.07),
                contact_offset_z_m: Some(0.08),
                thickness_offset_m: Some(0.09),
                length_offset_m: 0.04,
                original_contact_type:
                    crate::domain::resolver::batting_resolver::SwingContactType::WeakContact,
                adjusted_contact_type:
                    crate::domain::resolver::batting_resolver::SwingContactType::SolidContact,
                ball: batted_ball(),
                fielder_position: None,
                result: BattingResult::Single,
            }],
            player_fieldings: Vec::new(),
            player_contact_states: Vec::new(),
            player_fielding_candidates: Vec::new(),
            player_runnings: Vec::new(),
        };

        repo.update_game_result(&game).unwrap();

        let conn = conn(&repo);
        let contact_types: (f64, String, String) = conn
            .query_row(
                "SELECT length_offset_m, original_contact_type, adjusted_contact_type FROM player_game_batting WHERE game_id = 1 AND count_seq = 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(
            contact_types,
            (0.04, "WeakContact".into(), "SolidContact".into())
        );
        let diagnostics = conn.query_row(
            "SELECT adapted_horizontal_offset_m, adapted_vertical_offset_m, adapted_timing_offset_sec, timing_impact_x_m, swing_error_x_m, swing_error_z_m, contact_offset_x_m, contact_offset_z_m, thickness_offset_m FROM player_game_batting WHERE game_id = 1 AND count_seq = 1",
            [],
            |row| (0..9).map(|i| row.get::<_, Option<f64>>(i)).collect::<rusqlite::Result<Vec<_>>>(),
        ).unwrap();
        assert_eq!(diagnostics, (1..=9).map(|i| Some(i as f64 / 100.0)).collect::<Vec<_>>());
        let mut stmt = conn
            .prepare(
                "SELECT pitcher_id, decision
                FROM player_game_pitching_decision
                WHERE game_id = 1
                ORDER BY decision, pitcher_id",
            )
            .unwrap();
        let decisions = stmt
            .query_map([], |row| {
                Ok((row.get::<_, u32>(0)?, row.get::<_, String>(1)?))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();

        assert_eq!(
            decisions,
            vec![
                (10, "Loss".to_string()),
                (2, "Save".to_string()),
                (1, "Win".to_string()),
            ]
        );
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn save_game_result_rolls_back_when_count_insert_fails() {
        let (mut repo, path) = setup_repo();
        seed_teams(&repo);
        seed_players(&repo);
        seed_game(&repo, 1, 2026, 1, 1, None);
        let count = Count {
            fielding_positions: None,
            hit_and_run: false,
            seq: 1,
            ball: 1,
            strike: 1,
            point: 1,
            out: 0,
        };
        let game = GameResult {
            game_roster: Default::default(),
            bullpen: Default::default(),
            position_player_workloads: Default::default(),
            injuries: Vec::new(),
            id: 1,
            actual_date: "2026-04-01".parse().unwrap(),
            away_total_point: 4,
            home_total_point: 3,
            innings: vec![Inning {
                seq: 1,
                tb: TB::Top,
                counts: vec![count.clone(), count],
            }],
            player_entries: Vec::new(),
            player_pitchings: Vec::new(),
            player_battings: Vec::new(),
            player_fieldings: Vec::new(),
            player_contact_states: Vec::new(),
            player_fielding_candidates: Vec::new(),
            player_runnings: Vec::new(),
        };

        assert!(repo.update_game_result(&game).is_err());
        seed_game(&repo, 2, 2026, 1, 2, None);
        let mut valid = game.clone();
        valid.id = 2;
        valid.innings[0].counts.pop();
        assert!(repo.save_round_batch(&[(&valid, &[]), (&game, &[])]).is_err());

        let conn = conn(&repo);
        assert_eq!(conn.query_row("SELECT COUNT(*) FROM game WHERE actual_date IS NOT NULL", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        let (actual_date, away_points, home_points): (Option<String>, u8, u8) = conn
            .query_row(
                "SELECT actual_date, away_points, home_points FROM game WHERE id = 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(actual_date, None);
        assert_eq!(away_points, 3);
        assert_eq!(home_points, 2);

        let innings: u8 = conn
            .query_row("SELECT COUNT(*) FROM inning WHERE game_id = 1", [], |row| {
                row.get(0)
            })
            .unwrap();
        let counts: u8 = conn
            .query_row("SELECT COUNT(*) FROM count WHERE game_id = 1", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(innings, 0);
        assert_eq!(counts, 0);
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn update_current_round_seq_increments_current_round_seq() {
        let (mut repo, path) = setup_repo();
        seed_game_season(&repo, 2026, 7);

        repo.update_current_round_seq().unwrap();

        let current_round_seq: u16 = conn(&repo)
            .query_row("SELECT current_round_seq FROM game_season", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(current_round_seq, 8);
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn load_team_players_returns_batter_players_for_team() {
        let (repo, path) = setup_repo();
        seed_teams(&repo);
        seed_players(&repo);
        seed_player_skills(&repo);

        conn(&repo).execute_batch("UPDATE player_info SET throw_side='Left', batting_side='Left' WHERE team_id=2").unwrap();
        let players = repo.load_team_players(2).unwrap();
        use crate::domain::shared::player::RL;
        for p in &players {
            assert_eq!((p.info.throw_side, p.info.batting_side), (RL::Left, RL::Left));
            if let Some(pitcher) = &p.defense_skills.pitcher {
                assert_eq!(pitcher.throw_side, p.info.throw_side);
            }
            if let Some(batter) = &p.offense_skills.batter {
                assert_eq!(batter.batting_side, p.info.batting_side);
            }
        }

        assert_eq!(players.len(), 9);
        assert_eq!(players[0].info.id, 10);
        assert_eq!(players[0].info.first_name, "First10");
        assert_eq!(players[0].info.last_name, "Last10");
        assert_eq!(players[0].info.age_on(chrono::Local::now().date_naive()), Some(30));
        assert_eq!(players[0].info.base_recovery, 1.0);

        let conn = repo.db_client.get_conn().unwrap();
        conn.execute_batch(include_str!("../../migrations/upgrades/add_player_base_recovery.sql"))
            .unwrap();
        conn.execute("UPDATE player_info SET base_recovery = 1.11 WHERE id = 10", [])
            .unwrap();
        let players = repo.load_team_players(2).unwrap();
        assert_eq!(players[0].info.base_recovery, 1.11);
        assert_eq!(players[1].info.base_recovery, 1.0);
        drop(conn);
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn load_defensive_skills_returns_skills_for_player() {
        let (repo, path) = setup_repo();
        seed_teams(&repo);
        seed_players(&repo);
        seed_defensive_skills(&repo);
        let skills = repo.load_defense_skills(1).unwrap();

        assert!(matches!(skills.position, Position::P));
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn batting_contact_upgrade_preserves_history_and_nullable_diagnostics() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE player_game_batting (game_id INTEGER, count_seq INTEGER, result TEXT);
             INSERT INTO player_game_batting VALUES (1, 1, 'Strikeout');",
        ).unwrap();
        conn.execute_batch(include_str!(
            "../../migrations/upgrades/add_batting_contact_diagnostics.sql"
        )).unwrap();
        let historical: (String, Option<f64>, Option<f64>) = conn.query_row(
            "SELECT result, adapted_timing_offset_sec, thickness_offset_m
             FROM player_game_batting WHERE game_id = 1 AND count_seq = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        ).unwrap();
        assert_eq!(historical, ("Strikeout".into(), None, None));
    }

}
