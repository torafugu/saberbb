use super::fielding_statistics::{self, FieldingStats};
use crate::domain::shared::{player::FieldingPosition, stats::Standing};
use crate::domain::shared::stats::{BattingStats, PitchingStats};
use crate::error::AppError;
use crate::repositories::db::{DbClient, SqlDb};
use anyhow::Result;
use rusqlite::params;

pub(crate) mod career;
pub(crate) mod player_season;

pub(super) const COMPLETED_REGULAR_GAME: &str =
    "game_type='Regular' AND actual_date!='1900-01-01'";
pub(super) const TEAM_GAMES_CTE: &str = "team_games AS (
    SELECT team_id, COUNT(*) AS games FROM (
        SELECT away_team_id AS team_id FROM completed
        UNION ALL SELECT home_team_id AS team_id FROM completed
    ) GROUP BY team_id
)";
// Both qualification queries use s for player totals and t for team games.
pub(super) const QUALIFIED_PITCHING_RULE: &str = "s.outs >= 3 * t.games";

const BATTING_COLUMNS: &str =
    "s.*,pi.first_name AS batter_first_name,pi.last_name AS batter_last_name,
     COALESCE(ROUND(CAST((s.single+s.double+s.triple+s.homerun) AS REAL)/NULLIF(s.ab,0),3),0.0) AS ba";
const PITCHING_COLUMNS: &str =
    "s.*,pi.first_name AS pitcher_first_name,pi.last_name AS pitcher_last_name";

pub(crate) fn latest_completed_regular_season(
    conn: &rusqlite::Connection,
) -> rusqlite::Result<Option<u16>> {
    conn.query_row(
        &format!("SELECT MAX(season) FROM game WHERE {COMPLETED_REGULAR_GAME}"),
        [],
        |row| row.get(0),
    )
}

pub trait StatRepository {
    fn load_standings(&self) -> Result<Vec<Standing>, AppError>;
    fn load_season_standings(&self, season: u16) -> Result<Vec<Standing>, AppError>;
    fn load_batting_stats(&self) -> Result<Vec<BattingStats>, AppError>;
    fn load_team_batting_stats(&self, team_id: u16) -> Result<Vec<BattingStats>, AppError>;
    fn load_pitching_stats(&self) -> Result<Vec<PitchingStats>, AppError>;
    fn load_team_pitching_stats(&self, team_id: u16) -> Result<Vec<PitchingStats>, AppError>;
}

#[derive(Clone)]
pub struct SqlStatRepository {
    db_client: DbClient,
}
impl SqlStatRepository {
    pub(crate) fn load_fielding_stats(
        &self,
        season: u16,
        league: u16,
        team: u16,
        position: Option<FieldingPosition>,
        qualified_only: bool,
    ) -> Result<Vec<FieldingStats>, AppError> {
        crate::repositories::stat_cache::ensure_ready(&self.db_client).map_err(AppError::Internal)?;
        let conn = self.db_client.db.get_conn()?;
        Ok(fielding_statistics::load(
            &conn,
            season,
            league,
            team,
            position,
            qualified_only,
        )?)
    }

    pub fn new() -> Result<Self> {
        let db_client = DbClient { db: SqlDb::new()? };
        Ok(Self { db_client })
    }
}

// Only statistics use the last club of a departed player. Roster queries must
// continue to use player_info.team_id, which is NULL after separation.
pub(super) fn historical_players(conn: &rusqlite::Connection) -> rusqlite::Result<&'static str> {
    Ok(if conn.table_exists(None, "season_turnover")? {
        "(SELECT p.id,p.first_name,p.last_name,COALESCE(p.team_id,x.team_id) AS team_id
          FROM player_info p LEFT JOIN season_turnover x ON x.outgoing=p.id)"
    } else {
        "player_info"
    })
}

impl SqlStatRepository {
    fn historical_players(&self) -> Result<&'static str, AppError> {
        let conn = self.db_client.get_conn()?;
        Ok(historical_players(&conn)?)
    }

    fn cached_standings(&self, season: Option<u16>) -> Result<Vec<Standing>, AppError> {
        // Read the small per-game cache for a season, never the pitch/event logs.
        let totals = if season.is_some() {
            "SELECT c.team_id,SUM(c.games) AS games,SUM(c.wins) AS wins,SUM(c.losses) AS losses,
             SUM(c.draws) AS draws,SUM(c.runs) AS runs,SUM(c.runs_allowed) AS runs_allowed,
             SUM(c.homeruns) AS homeruns,SUM(c.steals) AS steals,SUM(c.errors) AS errors,
             SUM(c.hits) AS hits,SUM(c.at_bats) AS at_bats,SUM(c.pitching_outs) AS pitching_outs
             FROM game_team_stat_cache c JOIN game g ON g.id=c.game_id WHERE g.season=?1 GROUP BY c.team_id"
        } else { "SELECT * FROM team_stat_totals" };
        crate::repositories::stat_cache::ensure_ready(&self.db_client).map_err(AppError::Internal)?;
        let weather = {
            let conn = self.db_client.get_conn()?;
            super::weather::column(&conn)?
        };
        self.db_client.query_rows(&format!("WITH selected AS ({totals}), pending AS (
            SELECT team_id,COUNT(*) AS remaining FROM (
                SELECT away_team_id AS team_id FROM game g WHERE {weather} IS NOT 'Rain' AND (actual_date IS NULL OR actual_date='1900-01-01') AND (?1 IS NULL OR season=?1)
                UNION ALL SELECT home_team_id FROM game g WHERE {weather} IS NOT 'Rain' AND (actual_date IS NULL OR actual_date='1900-01-01') AND (?1 IS NULL OR season=?1)
            ) GROUP BY team_id
        ) SELECT t.id AS team_id,t.name AS team_name,COALESCE(s.games,0) AS games,
            COALESCE(s.wins,0) AS wins,COALESCE(s.losses,0) AS losses,COALESCE(s.draws,0) AS draws,
            COALESCE(CAST(s.wins AS REAL)/NULLIF(s.wins+s.losses,0),0.0) AS pct,
            COALESCE(p.remaining,0) AS remaining,COALESCE(s.runs,0) AS runs,
            COALESCE(s.runs_allowed,0) AS runs_allowed,COALESCE(s.homeruns,0) AS homeruns,
            COALESCE(s.steals,0) AS steals,COALESCE(s.errors,0) AS errors,
            CAST(s.hits AS REAL)/NULLIF(s.at_bats,0) AS ba,
            CAST(s.runs_allowed AS REAL)*27.0/NULLIF(s.pitching_outs,0) AS era
            FROM team t LEFT JOIN selected s ON s.team_id=t.id
            LEFT JOIN pending p ON p.team_id=t.id
            ORDER BY pct DESC,wins DESC,t.id"),params![season])
    }
    fn cached_batting(&self, team: Option<u16>) -> Result<Vec<BattingStats>, AppError> {
        crate::repositories::stat_cache::ensure_ready(&self.db_client).map_err(AppError::Internal)?;
        self.db_client.query_rows(
            &format!("SELECT {BATTING_COLUMNS}
              FROM batting_stat_totals s JOIN {players} pi ON pi.id=s.player_id
              WHERE ?1 IS NULL OR pi.team_id=?1 ORDER BY s.player_id", players = self.historical_players()?),
            params![team],
        )
    }

    fn cached_pitching(&self, team: Option<u16>) -> Result<Vec<PitchingStats>, AppError> {
        crate::repositories::stat_cache::ensure_ready(&self.db_client).map_err(AppError::Internal)?;
        self.db_client.query_rows(
            &format!("SELECT {PITCHING_COLUMNS}
              FROM pitching_stat_totals s JOIN {players} pi ON pi.id=s.player_id
              WHERE ?1 IS NULL OR pi.team_id=?1 ORDER BY s.player_id", players = self.historical_players()?),
            params![team],
        )
    }

    /// One season of totals. Every season sums the same per-game cache as the career
    /// totals, so adding all of them reproduces those totals.
    pub(crate) fn load_season_batting_stats(
        &self,
        season: u16,
        team: Option<u16>,
    ) -> Result<Vec<BattingStats>, AppError> {
        crate::repositories::stat_cache::ensure_ready(&self.db_client).map_err(AppError::Internal)?;
        self.db_client.query_rows(
            &season_stats_query(
                self.historical_players()?,
                "game_batting_stat_cache",
                super::batting_stat_cache::COUNTS,
                BATTING_COLUMNS,
                SeasonScope::All,
            ),
            params![season, team],
        )
    }

    pub(crate) fn load_season_pitching_stats(
        &self,
        season: u16,
        team: Option<u16>,
    ) -> Result<Vec<PitchingStats>, AppError> {
        crate::repositories::stat_cache::ensure_ready(&self.db_client).map_err(AppError::Internal)?;
        self.db_client.query_rows(
            &season_stats_query(
                self.historical_players()?,
                "game_pitching_stat_cache",
                super::pitching_stat_cache::COUNTS,
                PITCHING_COLUMNS,
                SeasonScope::All,
            ),
            params![season, team],
        )
    }

    pub(crate) fn load_qualified_batting_stats(
        &self,
        season: u16,
        team: Option<u16>,
    ) -> Result<Vec<BattingStats>, AppError> {
        crate::repositories::stat_cache::ensure_ready(&self.db_client).map_err(AppError::Internal)?;
        self.db_client.query_rows(
            &season_stats_query(
                self.historical_players()?,
                "game_batting_stat_cache",
                super::batting_stat_cache::COUNTS,
                BATTING_COLUMNS,
                // 3.1 PA per team game, rounded to the nearest whole PA.
                SeasonScope::Qualified("s.pa >= (31 * t.games + 5) / 10"),
            ),
            params![season, team],
        )
    }

    pub(crate) fn load_qualified_pitching_stats(
        &self,
        season: u16,
        team: Option<u16>,
    ) -> Result<Vec<PitchingStats>, AppError> {
        crate::repositories::stat_cache::ensure_ready(&self.db_client).map_err(AppError::Internal)?;
        self.db_client.query_rows(
            &season_stats_query(
                self.historical_players()?,
                "game_pitching_stat_cache",
                super::pitching_stat_cache::COUNTS,
                PITCHING_COLUMNS,
                SeasonScope::Qualified(QUALIFIED_PITCHING_RULE),
            ),
            params![season, team],
        )
    }
}

enum SeasonScope {
    All,
    Qualified(&'static str),
    Player,
}

fn season_stats_query(
    players: &str,
    cache: &str,
    counts: &str,
    columns: &str,
    scope: SeasonScope,
) -> String {
    let sums = counts
        .split(',')
        .map(|name| format!("SUM(c.{name}) AS {name}"))
        .collect::<Vec<_>>()
        .join(", ");
    let (filter, threshold) = match scope {
        SeasonScope::All => ("(?2 IS NULL OR pi.team_id=?2)", None),
        SeasonScope::Qualified(rule) => ("(?2 IS NULL OR pi.team_id=?2)", Some(rule)),
        SeasonScope::Player => ("s.player_id=?2", None),
    };
    let games = if !matches!(scope, SeasonScope::All) {
        format!(" AND {COMPLETED_REGULAR_GAME}")
    } else {
        String::new()
    };
    let (team_games, join, qualification) = threshold.map_or_else(
        || (String::new(), String::new(), String::new()),
        |threshold| {
            (
                format!(", {TEAM_GAMES_CTE}"),
                " JOIN team_games t ON t.team_id=pi.team_id".to_string(),
                format!(" AND {threshold}"),
            )
        },
    );
    format!(
        "WITH completed AS (
            SELECT id, away_team_id, home_team_id FROM game WHERE season=?1{games}
        ){team_games}, season_totals AS (
            SELECT c.player_id, {sums} FROM {cache} c
            JOIN completed g ON g.id=c.game_id
            GROUP BY c.player_id
        )
        SELECT {columns} FROM season_totals s
        JOIN {players} pi ON pi.id=s.player_id{join}
        WHERE {filter}{qualification} ORDER BY s.player_id"
    )
}

impl StatRepository for SqlStatRepository {
    #[tracing::instrument(skip(self), err)]
    fn load_standings(&self) -> Result<Vec<Standing>, AppError> {
        self.cached_standings(None)
    }

    fn load_season_standings(&self, season: u16) -> Result<Vec<Standing>, AppError> {
        self.cached_standings(Some(season))
    }

    fn load_batting_stats(&self) -> Result<Vec<BattingStats>,AppError> { self.cached_batting(None) }
    fn load_team_batting_stats(&self,team:u16) -> Result<Vec<BattingStats>,AppError> { self.cached_batting(Some(team)) }
    fn load_pitching_stats(&self) -> Result<Vec<PitchingStats>,AppError> { self.cached_pitching(None) }
    fn load_team_pitching_stats(&self,team:u16) -> Result<Vec<PitchingStats>,AppError> { self.cached_pitching(Some(team)) }

}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repositories::db::{DbClient, SqliteManager};
    use deadpool::managed::Pool;
    use rusqlite::{Connection, params};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static TEST_DB_SEQ: AtomicU64 = AtomicU64::new(0);

    type SqlitePool = Pool<SqliteManager>;

    fn test_db_path() -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let seq = TEST_DB_SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "saberbb-statistics-repository-{}-{nanos}-{seq}.db",
            std::process::id()
        ))
    }

    fn setup_repo() -> (SqlStatRepository, PathBuf) {
        let path = test_db_path();
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "
            CREATE TABLE team (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                league_id INTEGER NOT NULL,
                name TEXT NOT NULL,
                UNIQUE(league_id, name)
            );

            CREATE TABLE player (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                team_id INTEGER NOT NULL,
                first_name TEXT NOT NULL,
                last_name TEXT NOT NULL,
                age INTEGER NOT NULL,
                throw TEXT NOT NULL,
                bat TEXT NOT NULL,
                mod_ba REAL NOT NULL,
                mod_slg REAL NOT NULL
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
                game_type TEXT NOT NULL,
                away_points INTEGER,
                home_points INTEGER
            );

            CREATE TABLE count (
                game_id INTEGER,
                inning_seq INTEGER,
                inning_tb TEXT,
                seq INTEGER,
                bases_occupied INTEGER NOT NULL DEFAULT 0,
                pitcher_id INTEGER,
                catcher_id INTEGER,
                first_baseman_id INTEGER,
                second_baseman_id INTEGER,
                third_baseman_id INTEGER,
                shortstop_id INTEGER,
                left_fielder_id INTEGER,
                center_fielder_id INTEGER,
                right_fielder_id INTEGER,
                batter_id INTEGER,
                result TEXT NOT NULL,
                point INTEGER NOT NULL,
                out INTEGER NOT NULL,
                PRIMARY KEY (game_id, inning_seq, inning_tb, seq)
            );

            CREATE TABLE player_info (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                team_id INTEGER,
                first_name TEXT NOT NULL,
                last_name TEXT NOT NULL,
                age INTEGER NOT NULL,
                uniform_number INTEGER NOT NULL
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

            CREATE TABLE player_game_batting (
                game_id INTEGER,
                count_seq INTEGER,
                pitcher_id INTEGER NOT NULL,
                batter_id INTEGER NOT NULL,
                timing_error REAL NOT NULL,
                bat_speed REAL NOT NULL,
                angular_velocity REAL NOT NULL,
                approach_variation_deg REAL NOT NULL,
                pull_bias_deg REAL NOT NULL,
                timing_angle_error REAL NOT NULL,
                final_hla_deg REAL NOT NULL,
                launch_speed REAL NOT NULL,
                launch_angle REAL NOT NULL,
                polar_distance REAL NOT NULL,
                polar_angle REAL NOT NULL,
                total_time REAL NOT NULL,
                first_bounce_distance REAL,
                first_bounce_angle REAL,
                first_bounce_time REAL,
                fence_impact_distance REAL,
                fence_impact_angle REAL,
                fence_impact_time REAL,
                outbound_result TEXT NOT NULL,
                fielder_position TEXT,
                result TEXT NOT NULL,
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
        conn.execute_batch("CREATE TABLE player_game_running(game_id INTEGER,count_seq INTEGER,seq INTEGER,event TEXT,ruling TEXT,
                target_runner_id INTEGER,runner_1st_id INTEGER,runner_2nd_id INTEGER,runner_3rd_id INTEGER);
            CREATE TABLE player_game_fielding(game_id INTEGER,count_seq INTEGER,error_type TEXT,interception_fielder_position TEXT);
            CREATE TABLE player_game_entry(game_id INTEGER,player_id INTEGER,position TEXT,start_count_seq INTEGER,end_count_seq INTEGER);").unwrap();
        drop(conn);
        let manager = SqliteManager::from_path(path.clone());
        let pool: SqlitePool = Pool::builder(manager).max_size(16).build().unwrap();
        (
            SqlStatRepository {
                db_client: DbClient {
                    db: SqlDb::from_pool(pool),
                },
            },
            path,
        )
    }

    fn conn(repo: &SqlStatRepository) -> deadpool::managed::Object<SqliteManager> {
        repo.db_client.get_conn().unwrap()
    }

    fn seed_team(repo: &SqlStatRepository, id: u16, name: &str) {
        conn(repo)
            .execute(
                "INSERT INTO team (id, league_id, name) VALUES (?1, 1, ?2)",
                params![id, name],
            )
            .unwrap();
    }

    fn seed_game(
        repo: &SqlStatRepository,
        id: u32,
        away_team_id: u16,
        home_team_id: u16,
        away_points: Option<u8>,
        home_points: Option<u8>,
        actual_date: Option<&str>,
    ) {
        conn(repo)
            .execute(
                "INSERT INTO game (
                    id, season, round_seq, seq, planned_date, actual_date,
                    away_team_id, home_team_id, game_type, away_points, home_points
                ) VALUES (?1, 2026, 1, ?1, '2026-04-01', ?2, ?3, ?4, 'Regular', ?5, ?6)",
                params![
                    id,
                    actual_date,
                    away_team_id,
                    home_team_id,
                    away_points,
                    home_points
                ],
            )
            .unwrap();
    }

    fn seed_count(
        repo: &SqlStatRepository,
        game_id: u32,
        inning_seq: u8,
        inning_tb: &str,
        count_seq: u16,
        point: u8,
    ) {
        conn(repo)
            .execute(
                "INSERT INTO count (
                    game_id, inning_seq, inning_tb, seq, result, point, out
                ) VALUES (?1, ?2, ?3, ?4, 'Out', ?5, 1)",
                params![game_id, inning_seq, inning_tb, count_seq, point],
            )
            .unwrap();
    }

    fn seed_player_info(repo: &SqlStatRepository, id: i64, first_name: &str, last_name: &str) {
        seed_team_player_info(repo, id, 1, first_name, last_name);
    }

    fn seed_team_player_info(
        repo: &SqlStatRepository,
        id: i64,
        team_id: u16,
        first_name: &str,
        last_name: &str,
    ) {
        conn(repo)
            .execute(
                "INSERT INTO player_info (
                    id, team_id, first_name, last_name, birth_date, height_cm, weight_kg, birthplace, uniform_number
                ) VALUES (?1, ?2, ?3, ?4, '2000-01-01', 181, 87, '東京都', 11)",
                params![id, team_id, first_name, last_name],
            )
            .unwrap();
    }

    fn seed_player_game_pitching(
        repo: &SqlStatRepository,
        game_id: u32,
        count_seq: u16,
        pitcher_id: i64,
    ) {
        conn(repo)
            .execute(
                "INSERT INTO player_game_pitching (
                    game_id, count_seq, pitcher_id, pitch_type, speed, spin_rate, spin_angle,
                    spin_efficiency, release_point_x, release_point_y, release_point_z,
                    flight_time, aim_zone, aim_location_x, aim_location_y, actual_location_x,
                    actual_location_y, ball_movement_x_m, ball_movement_z_m, timing_bias_sec,
                    spatial_bias_x, spatial_bias_y, crossfire_multiplier, release_x_factor,
                    horizontal_offset_m, vertical_offset_m, timing_offset_sec
                ) VALUES (
                    ?1, ?2, ?3, 'FourSeamFastball', 41.67, 2200.0, 0.0,
                    0.9, 0.0, 18.0, 6.0, 0.4, 'Center', 0.0, 0.0, 0.0,
                    0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0,
                    0.0, 0.0, 0.0
                )",
                params![game_id, count_seq, pitcher_id],
            )
            .unwrap();
    }

    fn seed_player_game_batting(
        repo: &SqlStatRepository,
        game_id: u32,
        count_seq: u16,
        pitcher_id: i64,
        batter_id: i64,
        result: &str,
    ) {
        conn(repo)
            .execute(
                "INSERT INTO player_game_batting (
                    game_id, count_seq, pitcher_id, batter_id, timing_error, bat_speed,
                    angular_velocity, approach_variation_deg, pull_bias_deg, timing_angle_error, final_hla_deg,
                    launch_speed, launch_angle, polar_distance, polar_angle, total_time,
                    first_bounce_distance, first_bounce_angle, first_bounce_time,
                    fence_impact_distance, fence_impact_angle, fence_impact_time,
                    outbound_result, fielder_position, result
                ) VALUES (
                    ?1, ?2, ?3, ?4, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
                    0.0, 0.0, 0.0, 0.0, 0.0, NULL, NULL, NULL, NULL,
                    NULL, NULL, 'InField', NULL, ?5
                )",
                params![game_id, count_seq, pitcher_id, batter_id, result],
            )
            .unwrap();
    }

    fn seed_player_game_pitching_decision(
        repo: &SqlStatRepository,
        game_id: u32,
        pitcher_id: i64,
        decision: &str,
    ) {
        conn(repo)
            .execute(
                "INSERT INTO player_game_pitching_decision (
                    game_id, pitcher_id, decision
                ) VALUES (?1, ?2, ?3)",
                params![game_id, pitcher_id, decision],
            )
            .unwrap();
    }

    #[test]
    fn qualified_stats_use_completed_regular_games_and_each_teams_minimum() {
        let (repo, path) = setup_repo();
        let conn = conn(&repo);
        assert_eq!(latest_completed_regular_season(&conn).unwrap(), None);
        seed_team(&repo, 1, "Aces");
        seed_team(&repo, 2, "Bees");
        seed_team(&repo, 3, "Cats");
        for game in 1..=4 {
            seed_game(&repo, game, 1, 2, Some(2), Some(1), Some("2026-04-01"));
        }
        seed_game(&repo, 5, 3, 1, Some(1), Some(1), Some("2026-04-02"));
        seed_game(&repo, 6, 1, 2, None, None, None);
        seed_game(&repo, 7, 1, 2, None, None, Some("1900-01-01"));
        seed_game(&repo, 8, 1, 2, Some(2), Some(1), Some("2026-04-03"));
        seed_game(&repo, 9, 1, 2, Some(2), Some(1), Some("2025-04-01"));
        seed_game(&repo, 10, 1, 2, None, None, None);
        seed_game(&repo, 11, 1, 2, Some(2), Some(1), Some("2027-03-01"));
        conn.execute_batch(
            "UPDATE game SET game_type='Exhibition' WHERE id IN (8,11);
             UPDATE game SET season=2025 WHERE id=9;
             UPDATE game SET season=2027 WHERE id IN (10,11);",
        )
        .unwrap();
        assert_eq!(latest_completed_regular_season(&conn).unwrap(), Some(2026));

        seed_team_player_info(&repo, 10, 1, "A", "One");
        seed_team_player_info(&repo, 20, 1, "A", "Two");
        seed_team_player_info(&repo, 30, 2, "B", "One");
        crate::repositories::stat_cache::ensure_ready(&repo.db_client).unwrap();

        // Five games require 16 PA and 15 outs. Four require 12 PA and 12 outs.
        for (game, player, pa, outs) in [
            (1, 10, 9, 8),
            (2, 10, 7, 7),
            (1, 20, 15, 14),
            (1, 30, 12, 12),
            (6, 20, 2, 2),
            (7, 20, 2, 2),
            (8, 20, 2, 2),
            (9, 20, 2, 2),
        ] {
            conn.execute(
                "INSERT INTO game_batting_stat_cache
                     (game_id, player_id, ab, single, double, triple, homerun, rbi, games, pa, bb)
                 VALUES (?1, ?2, ?3-1, 1, 0, 0, 0, 0, 1, ?3, 1)",
                params![game, player, pa],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO game_pitching_stat_cache
                     (game_id, player_id, games, outs, runs, wins, losses, saves,
                      holds, so, bb, starts, complete_games, shutouts, quality_starts,
                      uncertain_starts, relief_wins, hits, home_runs, hbp, wild_pitches,
                      earned_runs, unclassified_runs, at_bats)
                 VALUES (?1, ?2, 1, ?3, 0, 0, 0, 0, 0, 1, 0, 1, 0, 0, 0,
                         0, 0, 0, 0, 0, 0, 0, 0, ?3)",
                params![game, player, outs],
            )
            .unwrap();
        }

        conn.execute_batch(
            "CREATE TABLE season_turnover(outgoing INTEGER PRIMARY KEY,team_id INTEGER);
             INSERT INTO season_turnover VALUES(10,1);
             UPDATE player_info SET team_id=NULL WHERE id=10;"
        ).unwrap();
        let batting = repo.load_qualified_batting_stats(2026, None).unwrap();
        let batters: Vec<_> = batting.iter().map(|s| (s.batter.info.id, s.pa, s.ab)).collect();
        assert_eq!(batters, [(10, 16, 14), (30, 12, 11)]);

        let pitching = repo.load_qualified_pitching_stats(2026, None).unwrap();
        let pitchers: Vec<_> = pitching.iter().map(|s| (s.batter.info.id, s.outs)).collect();
        assert_eq!(pitchers, [(10, 15), (30, 12)]);

        let batting = repo.load_qualified_batting_stats(2026, Some(2)).unwrap();
        assert_eq!(batting.len(), 1);
        assert_eq!(batting[0].batter.info.id, 30);
        let pitching = repo.load_qualified_pitching_stats(2026, Some(1)).unwrap();
        assert_eq!(pitching.len(), 1);
        assert_eq!(pitching[0].batter.info.id, 10);
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn season_batting_and_pitching_stats_scope_the_cache_to_one_year() {
        let (repo, path) = setup_repo();
        seed_team(&repo, 1, "Aces");
        seed_team(&repo, 2, "Bees");
        seed_game(&repo, 1, 1, 2, Some(2), Some(1), Some("2026-04-01"));
        seed_game(&repo, 2, 1, 2, Some(1), Some(3), Some("2027-04-01"));
        seed_team_player_info(&repo, 10, 1, "A", "One");
        seed_team_player_info(&repo, 20, 2, "B", "One");
        conn(&repo)
            .execute_batch("UPDATE game SET season=2027 WHERE id=2;")
            .unwrap();
        crate::repositories::stat_cache::ensure_ready(&repo.db_client).unwrap();
        let conn = conn(&repo);
        conn.execute(
            "INSERT INTO game_batting_stat_cache
                 (game_id, player_id, ab, single, double, triple, homerun, rbi, games, pa)
             VALUES (1, 10, 3, 2, 0, 0, 1, 2, 1, 4), (2, 10, 4, 1, 0, 0, 0, 1, 1, 4),
                    (2, 20, 2, 2, 0, 0, 0, 0, 1, 2)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO game_pitching_stat_cache
                 (game_id, player_id, games, outs, runs, wins, losses, saves, holds, so, bb,
                  starts, complete_games, shutouts, quality_starts, uncertain_starts, relief_wins,
                  hits, home_runs, hbp, wild_pitches, earned_runs, unclassified_runs, at_bats)
             VALUES (1, 10, 1, 3, 1, 1, 0, 0, 0, 2, 0, 1, 0, 0, 1, 0, 0, 2, 0, 0, 0, 1, 0, 12),
                    (2, 10, 1, 6, 2, 0, 1, 0, 0, 4, 1, 1, 0, 0, 1, 0, 0, 4, 1, 0, 0, 2, 0, 24)",
            [],
        )
        .unwrap();

        let batting = repo.load_season_batting_stats(2026, None).unwrap();
        let rows: Vec<_> = batting.iter().map(|s| (s.batter.info.id, s.ab, s.homerun, s.pa)).collect();
        assert_eq!(rows, [(10, 3, 1, 4)]);
        let batting = repo.load_season_batting_stats(2027, None).unwrap();
        let rows: Vec<_> = batting.iter().map(|s| (s.batter.info.id, s.ab, s.single)).collect();
        assert_eq!(rows, [(10, 4, 1), (20, 2, 2)]);
        let batting = repo.load_season_batting_stats(2027, Some(2)).unwrap();
        assert_eq!(batting.len(), 1);
        assert_eq!(batting[0].batter.info.id, 20);

        let pitching = repo.load_season_pitching_stats(2026, None).unwrap();
        assert_eq!(pitching.len(), 1);
        assert_eq!((pitching[0].outs, pitching[0].so), (3, 2));
        let pitching = repo.load_season_pitching_stats(2027, None).unwrap();
        assert_eq!(pitching.len(), 1);
        assert_eq!((pitching[0].outs, pitching[0].so, pitching[0].losses), (6, 4, 1));
        assert!(repo.load_season_pitching_stats(2028, None).unwrap().is_empty());
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn season_standings_keep_results_rates_and_remaining_in_the_same_year() {
        let (repo,path)=setup_repo();
        seed_team(&repo,1,"Aces");seed_team(&repo,2,"Bees");
        seed_game(&repo,1,1,2,Some(8),Some(2),Some("2026-04-01"));
        seed_game(&repo,2,1,2,Some(3),Some(3),Some("2026-04-02"));
        seed_game(&repo,3,1,2,Some(1),Some(9),Some("2027-04-01"));
        seed_game(&repo,4,1,2,None,None,None);
        seed_game(&repo,5,1,2,None,None,Some("1900-01-01"));
        seed_game(&repo,6,1,2,None,None,None);
        conn(&repo).execute_batch("UPDATE game SET season=2027 WHERE id IN (3,5);
            UPDATE game SET season=2028 WHERE id=6;").unwrap();
        // Prepare the cache once, then use distinct cached rates to detect cross-year leakage.
        let all=repo.load_standings().unwrap();
        assert_eq!((all[0].games,all[0].wins,all[0].losses,all[0].draws,all[0].remaining),(3,1,1,1,3));
        conn(&repo).execute_batch("UPDATE game_team_stat_cache SET homeruns=1,steals=2,errors=1,hits=3,at_bats=10,pitching_outs=27 WHERE game_id IN (1,2);
            UPDATE game_team_stat_cache SET homeruns=5,steals=7,errors=4,hits=9,at_bats=10,pitching_outs=3 WHERE game_id=3;").unwrap();
        let year=repo.load_season_standings(2026).unwrap();
        let a=&year[0];
        assert_eq!(a.team.id,1);
        assert_eq!((a.games,a.wins,a.losses,a.draws,a.remaining),(2,1,0,1,1));
        assert_eq!((a.r,a.ra,a.homeruns,a.steals,a.errors),(11,5,2,4,2));
        assert_eq!(a.pct,1.0);assert_eq!(a.ba,Some(0.3));assert_eq!(a.era,Some(2.5));
        let next=repo.load_season_standings(2027).unwrap();
        assert_eq!(next[0].team.id,2);
        let a=next.iter().find(|s|s.team.id==1).unwrap();
        assert_eq!((a.games,a.losses,a.remaining,a.r,a.ra),(1,1,1,1,9));
        assert_eq!((a.homeruns,a.steals,a.errors),(5,7,4));
        assert_eq!(a.ba,Some(0.9));assert_eq!(a.era,Some(81.0));
        for a in repo.load_season_standings(2028).unwrap() {
            assert_eq!((a.games,a.remaining),(0,1));assert_eq!(a.ba,None);assert_eq!(a.era,None);
        }
        for a in repo.load_season_standings(2099).unwrap() {assert_eq!((a.games,a.remaining),(0,0));}
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn load_standings_returns_team_records_ordered_by_pct_then_wins() {
        let (repo, path) = setup_repo();
        seed_team(&repo, 1, "Aces");
        seed_team(&repo, 2, "Bees");
        seed_team(&repo, 3, "Cats");
        seed_game(&repo, 1, 2, 1, Some(1), Some(3), Some("2026-04-01"));
        seed_game(&repo, 2, 3, 1, Some(2), Some(4), Some("2026-04-02"));
        seed_game(&repo, 3, 2, 3, Some(5), Some(2), Some("2026-04-03"));

        let standings = repo.load_standings().unwrap();

        assert_eq!(standings.len(), 3);
        assert_eq!(standings[0].team.id, 1);
        assert_eq!(standings[0].team.name.as_ref(), "Aces");
        assert_eq!(standings[0].games, 2);
        assert_eq!(standings[0].wins, 2);
        assert_eq!(standings[0].losses, 0);
        assert_eq!(standings[0].draws, 0);
        assert_eq!(standings[0].pct, 1.0);

        assert_eq!(standings[1].team.id, 2);
        assert_eq!(standings[1].games, 2);
        assert_eq!(standings[1].wins, 1);
        assert_eq!(standings[1].losses, 1);
        assert_eq!(standings[1].pct, 0.5);

        assert_eq!(standings[2].team.id, 3);
        assert_eq!(standings[2].games, 2);
        assert_eq!(standings[2].wins, 0);
        assert_eq!(standings[2].losses, 2);
        assert_eq!(standings[2].pct, 0.0);
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn load_standings_counts_draws() {
        let (repo, path) = setup_repo();
        seed_team(&repo, 1, "Away");
        seed_team(&repo, 2, "Home");
        seed_game(&repo, 1, 1, 2, Some(3), Some(3), Some("2026-04-01"));

        let standings = repo.load_standings().unwrap();

        assert_eq!(standings.len(), 2);
        for standing in standings {
            assert_eq!(standing.games, 1);
            assert_eq!(standing.wins, 0);
            assert_eq!(standing.losses, 0);
            assert_eq!(standing.draws, 1);
            assert_eq!(standing.pct, 0.0);
        }
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn load_standings_ignores_unplayed_games() {
        let (repo, path) = setup_repo();
        seed_team(&repo, 1, "Away");
        seed_team(&repo, 2, "Home");
        seed_game(&repo, 1, 1, 2, None, None, None);

        let standings = repo.load_standings().unwrap();

        assert_eq!(standings.len(), 2);
        for standing in standings {
            assert_eq!(standing.games, 0);
            assert_eq!(standing.wins, 0);
            assert_eq!(standing.losses, 0);
            assert_eq!(standing.draws, 0);
            assert_eq!(standing.pct, 0.0);
        }
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn load_standings_returns_empty_when_no_games() {
        let (repo, path) = setup_repo();

        let standings = repo.load_standings().unwrap();

        assert!(standings.is_empty());
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn load_pitching_stats_returns_games_strikeouts_and_walks() {
        let (repo, path) = setup_repo();
        seed_player_info(&repo, 10, "Shohei", "Ohtani");
        seed_player_info(&repo, 20, "Mike", "Trout");
        seed_count(&repo, 1, 1, "Top", 1, 0);
        seed_count(&repo, 1, 1, "Top", 2, 0);
        seed_count(&repo, 2, 1, "Bottom", 1, 0);
        seed_player_game_pitching(&repo, 1, 1, 10);
        seed_player_game_pitching(&repo, 1, 2, 10);
        seed_player_game_pitching(&repo, 2, 1, 10);
        seed_player_game_batting(&repo, 1, 1, 10, 20, "Strikeout");
        seed_player_game_batting(&repo, 1, 2, 10, 20, "Walk");
        seed_player_game_batting(&repo, 2, 1, 10, 20, "HitByPitch");

        let stats = repo.load_pitching_stats().unwrap();

        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].batter.info.id, 10);
        assert_eq!(stats[0].batter.info.first_name.as_str(), "Shohei");
        assert_eq!(stats[0].batter.info.last_name.as_str(), "Ohtani");
        assert_eq!(stats[0].games, 2);
        assert_eq!(stats[0].outs, 2);
        assert_eq!(stats[0].wins, 0);
        assert_eq!(stats[0].losses, 0);
        assert_eq!(stats[0].saves, 0);
        assert_eq!(stats[0].holds, 0);
        assert_eq!(stats[0].earned_runs, Some(0));
        assert_eq!(stats[0].so, 1);
        assert_eq!(stats[0].bb, 1);
        assert_eq!(stats[0].hbp, 1);
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn load_team_batting_stats_returns_only_selected_team_batters() {
        let (repo, path) = setup_repo();
        seed_team_player_info(&repo, 10, 1, "Shohei", "Ohtani");
        seed_team_player_info(&repo, 20, 2, "Yu", "Darvish");
        seed_team_player_info(&repo, 30, 1, "Mike", "Trout");
        seed_count(&repo, 1, 1, "Top", 1, 1);
        seed_count(&repo, 1, 1, "Top", 2, 0);
        seed_player_game_batting(&repo, 1, 1, 20, 10, "HomeRun");
        seed_player_game_batting(&repo, 1, 2, 10, 20, "Single");

        let stats = repo.load_team_batting_stats(1).unwrap();

        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].batter.info.id, 10);
        assert_eq!(stats[0].ab, 1);
        assert_eq!(stats[0].homerun, 1);
        assert_eq!(stats[0].ba, 1.0);
        assert_eq!(stats[0].rbi, 1);
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn load_pitching_stats_counts_pitcher_decisions() {
        let (repo, path) = setup_repo();
        seed_player_info(&repo, 10, "Shohei", "Ohtani");
        seed_player_info(&repo, 20, "Mike", "Trout");
        seed_count(&repo, 1, 1, "Top", 1, 0);
        seed_count(&repo, 2, 1, "Top", 1, 0);
        seed_player_game_pitching(&repo, 1, 1, 10);
        seed_player_game_pitching(&repo, 2, 1, 10);
        seed_player_game_batting(&repo, 1, 1, 10, 20, "Strikeout");
        seed_player_game_batting(&repo, 2, 1, 10, 20, "Out");
        seed_player_game_pitching_decision(&repo, 1, 10, "Win");
        seed_player_game_pitching_decision(&repo, 2, 10, "Save");
        seed_player_game_pitching_decision(&repo, 3, 10, "Hold");
        seed_player_game_pitching_decision(&repo, 4, 10, "Loss");

        let stats = repo.load_pitching_stats().unwrap();

        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].wins, 1);
        assert_eq!(stats[0].losses, 1);
        assert_eq!(stats[0].saves, 1);
        assert_eq!(stats[0].holds, 1);
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn load_pitching_stats_reports_runs_and_outs() {
        let (repo, path) = setup_repo();
        seed_player_info(&repo, 10, "Shohei", "Ohtani");
        seed_player_info(&repo, 20, "Mike", "Trout");
        seed_count(&repo, 1, 1, "Top", 1, 1);
        seed_count(&repo, 1, 2, "Top", 2, 0);
        seed_player_game_pitching(&repo, 1, 1, 10);
        seed_player_game_pitching(&repo, 1, 2, 10);
        seed_player_game_batting(&repo, 1, 1, 10, 20, "Single");
        seed_player_game_batting(&repo, 1, 2, 10, 20, "Out");

        let stats = repo.load_pitching_stats().unwrap();

        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].outs, 2);
        assert_eq!(stats[0].runs, 1);
        assert_eq!(stats[0].earned_runs, Some(1));
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn load_team_pitching_stats_returns_only_selected_team_pitchers() {
        let (repo, path) = setup_repo();
        seed_team_player_info(&repo, 10, 1, "Shohei", "Ohtani");
        seed_team_player_info(&repo, 20, 2, "Yu", "Darvish");
        seed_team_player_info(&repo, 30, 1, "Mike", "Trout");
        seed_count(&repo, 1, 1, "Top", 1, 1);
        seed_count(&repo, 1, 1, "Top", 2, 0);
        seed_player_game_pitching(&repo, 1, 1, 10);
        seed_player_game_pitching(&repo, 1, 2, 20);
        seed_player_game_batting(&repo, 1, 1, 10, 30, "Strikeout");
        seed_player_game_batting(&repo, 1, 2, 20, 30, "Walk");

        let stats = repo.load_team_pitching_stats(1).unwrap();

        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].batter.info.id, 10);
        assert_eq!(stats[0].so, 1);
        assert_eq!(stats[0].runs, 1);
        assert_eq!(stats[0].outs, 1);
        std::fs::remove_file(path).ok();
    }
    #[test]
    fn warmed_statistics_do_not_read_pitch_logs() {
        let (repo,path)=setup_repo();
        seed_player_info(&repo,1,"First","Last");
        seed_team(&repo,1,"Team");
        // First read backfills an empty database. Subsequent reads need only totals and names.
        assert!(repo.load_batting_stats().unwrap().is_empty());
        conn(&repo).execute_batch("DROP TABLE player_game_batting;DROP TABLE player_game_pitching;DROP TABLE player_game_pitching_decision;DROP TABLE count;DROP TABLE player_game_running;DROP TABLE player_game_fielding;").unwrap();
        assert!(repo.load_batting_stats().unwrap().is_empty());
        assert!(repo.load_pitching_stats().unwrap().is_empty());
        assert_eq!(repo.load_standings().unwrap().len(),1);
        assert_eq!(repo.load_season_standings(2026).unwrap().len(),1);
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn standings_include_pending_games_runs_and_cached_team_rates() {
        let (repo,path)=setup_repo();
        seed_team(&repo,1,"Away");seed_team(&repo,2,"Home");seed_team(&repo,3,"No games");
        seed_game(&repo,1,1,2,Some(4),Some(2),Some("2026-04-01"));
        seed_game(&repo,2,1,2,None,None,None);
        seed_count(&repo,1,1,"Top",1,1);seed_count(&repo,1,1,"Bottom",2,0);
        seed_player_game_batting(&repo,1,1,20,10,"HomeRun");
        let rows=repo.load_standings().unwrap();
        let away=rows.iter().find(|r|r.team.id==1).unwrap();
        assert_eq!((away.remaining,away.r,away.ra,away.homeruns),(1,4,2,1));
        assert_eq!(away.ba,Some(1.0));assert_eq!(away.era,Some(54.0));
        let empty=rows.iter().find(|r|r.team.id==3).unwrap();
        assert_eq!(empty.ba,None);assert_eq!(empty.era,None);assert_eq!(empty.remaining,0);
        std::fs::remove_file(path).ok();
    }

}
