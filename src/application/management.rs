//! Management use cases shared by CLI, TUI, and GUI.
use anyhow::{Context, Result};
use chrono::Datelike;
use crate::app_context;
use crate::domain::{game_service::GameService, manager_service::ManagerService,
    player_factory::PlayerFactory, player_service::PlayerService,
    random_provider::RealRng, schedule_service::ScheduleService};
use crate::repositories::manager_repository::SqlManagerRepository;
use crate::I18nManager;

#[derive(Clone, Debug)]
pub struct GenerationReport { pub players: u16, pub managers: usize }

/// Game-owned tables cleared when deleting all games, in the required cleanup order.
const GAME_DATA_TABLES: [&str; 11] = [
    "count",
    "inning",
    "game",
    "player_game_batting",
    "player_game_entry",
    "player_game_fielding",
    "player_game_running",
    "player_game_pitching",
    "player_game_contact_state",
    "player_game_fielding_candidate",
    "player_game_pitching_decision",
];

/// Delete every game and its game-owned rows, then reset the season cursor to
/// the current year so schedules can be rebuilt from that year.
pub fn delete_games() -> Result<()> {
    let db = crate::repositories::db::DbClient::new()?;
    let mut conn = db.get_conn()?;
    let tx = conn.transaction()?;
    reset_game_data(&tx, chrono::Local::now().year())?;
    tx.commit()?;
    Ok(())
}

fn reset_game_data(conn: &rusqlite::Connection, year: i32) -> Result<()> {
    for table in GAME_DATA_TABLES {
        conn.execute(&format!("DELETE FROM {table}"), [])
            .with_context(|| format!("failed to delete {table} rows"))?;
    }
    crate::repositories::pitcher_workload::clear(conn)?;
    crate::repositories::position_player_workload::clear(conn)?;
    crate::repositories::stat_cache::clear(conn)?;
    conn.execute("UPDATE game_season SET current_season = ?1", [year])?;
    conn.execute("UPDATE game_season SET scheduled_season = ?1", [year - 1])?;
    conn.execute("UPDATE game_season SET current_round_seq = 1", [])?;
    Ok(())
}

/// Tables cleared when replacing generated players, in the required cleanup order.
const PLAYER_DATA_TABLES: [&str; 8] = [
    "player_batting_character",
    "player_info",
    "batter_info",
    "running_skills",
    "defense_skills",
    "fielder_info",
    "pitcher_info",
    "pitch_skill",
];

/// Delete all generated players and their player-owned rows in one transaction.
pub fn delete_players() -> Result<()> {
    let db = crate::repositories::db::DbClient::new()?;
    let mut conn = db.get_conn()?;
    let tx = conn.transaction()?;
    for table in PLAYER_DATA_TABLES {
        tx.execute(&format!("DELETE FROM {table}"), [])
            .with_context(|| format!("failed to delete {table} rows"))?;
    }
    tx.commit()?;
    Ok(())
}

pub fn generate_characters(players: u16) -> Result<GenerationReport> {
    generate_characters_with_progress(players, |_| {})
}

pub fn generate_characters_with_progress(players: u16, progress: impl FnMut(u16)) -> Result<GenerationReport> {
    generate_characters_with_options(players, false, progress)
}

/// Generate players, optionally replacing all existing players first.
pub fn generate_characters_with_options(
    players: u16,
    delete_existing: bool,
    mut progress: impl FnMut(u16),
) -> Result<GenerationReport> {
    if delete_existing {
        delete_players().context("deleting existing players")?;
    }
    if players > 0 {
        let service = PlayerService { repo: app_context().player_repository.clone() };
        let mut factory = PlayerFactory::new(service);
        factory.load_player_probs()?;
        for index in 0..players {
            factory.generate_and_save_player()
                .with_context(|| format!("player generation failed after {index} saved players"))?;
            progress(index + 1);
        }
    }
    let mut managers = ManagerService { repo: SqlManagerRepository::new()? };
    let managers = managers.generate_missing_managers(&I18nManager::global().lang_db(), &mut RealRng::new())?;
    Ok(GenerationReport { players, managers })
}

pub fn schedule_seasons(seasons: u8) -> Result<()> {
    schedule_seasons_with_progress(seasons, |_| {})
}

pub fn schedule_seasons_with_progress(seasons: u8, progress: impl FnMut(u16)) -> Result<()> {
    schedule_seasons_with_options(seasons, false, progress)
}

/// Schedule seasons, optionally deleting all existing games first so the new
/// schedule starts from the current year.
pub fn schedule_seasons_with_options(
    seasons: u8,
    delete_existing: bool,
    mut progress: impl FnMut(u16),
) -> Result<()> {
    if delete_existing {
        delete_games().context("deleting existing games")?;
    }
    let mut service = ScheduleService { repo: app_context().schedule_repository.clone() };
    for index in 0..seasons {
        service.schedule_season().with_context(|| format!("scheduling failed after {index} saved seasons"))?;
        progress(u16::from(index) + 1);
    }
    Ok(())
}

pub fn process_rounds(rounds: u16, analysis: bool) -> Result<()> {
    process_rounds_with_progress(rounds, analysis, |_| {})
}

pub fn process_rounds_with_progress(rounds: u16, analysis: bool, mut progress: impl FnMut(u16)) -> Result<()> {
    let mut service = GameService { repo: app_context().game_repository.clone() };
    let db = crate::repositories::db::DbClient::new()?;
    for index in 0..rounds {
        let mut conn = db.get_conn()?;
        prepare_next_round(&mut conn)
            .with_context(|| format!("processing failed after {index} completed rounds"))?;
        drop(conn);
        let result = if analysis { service.analyze_game_round() } else { service.process_game_round() };
        result.with_context(|| format!("processing failed after {index} completed rounds"))?;
        progress(index + 1);
    }
    Ok(())
}

// Scheduling may add a future season while the active season is exhausted (or
// still the initial seed year). Select its first unfinished round rather than
// reporting success for an empty round and advancing the cursor without games.
fn prepare_next_round(conn: &mut rusqlite::Connection) -> Result<()> {
    let status = crate::domain::holdout_schedule::inspect(conn)?;
    anyhow::ensure!(status.past_pending_games == 0, "Unprocessed games remain before the active season; inspect the season cursor before continuing.");
    let next = status.pending_rounds.first().context("No scheduled games remain. Create a schedule first.")?;
    if (next.season, next.round_seq) != (status.current_season, status.current_round_seq) {
        crate::domain::holdout_schedule::align_cursor(conn, (status.current_season, status.current_round_seq), next)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn populated_game_database() -> rusqlite::Connection {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        for table in GAME_DATA_TABLES {
            conn.execute_batch(&format!(
                "CREATE TABLE {table} (id INTEGER); INSERT INTO {table} VALUES (1);"
            )).unwrap();
        }
        conn.execute_batch(
            "CREATE TABLE game_season (
                current_season INTEGER, scheduled_season INTEGER, current_round_seq INTEGER
             );
             INSERT INTO game_season VALUES (2020, 2021, 42);
             CREATE TABLE player_info (id INTEGER);
             INSERT INTO player_info VALUES (1);",
        ).unwrap();
        conn
    }

    #[test]
    fn deleting_games_clears_game_data_and_resets_the_season_cursor() {
        let mut conn = populated_game_database();
        let tx = conn.transaction().unwrap();
        reset_game_data(&tx, 2031).unwrap();
        tx.commit().unwrap();

        for table in GAME_DATA_TABLES {
            let count: i64 = conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0)).unwrap();
            assert_eq!(count, 0, "{table} was not cleared");
        }
        let season: (i32, i32, i32) = conn.query_row(
            "SELECT current_season, scheduled_season, current_round_seq FROM game_season", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            }).unwrap();
        assert_eq!(season, (2031, 2030, 1));
        let players: i64 = conn.query_row("SELECT COUNT(*) FROM player_info", [], |r| r.get(0)).unwrap();
        assert_eq!(players, 1, "deleting games must keep players");
    }

    #[test]
    fn deleting_games_rolls_back_when_the_cursor_cannot_be_reset() {
        let mut conn = populated_game_database();
        conn.execute_batch(
            "CREATE TRIGGER reject_season_update BEFORE UPDATE OF scheduled_season
             ON game_season BEGIN SELECT RAISE(ABORT, 'test failure'); END;",
        ).unwrap();
        let tx = conn.transaction().unwrap();
        assert!(reset_game_data(&tx, 2031).is_err());
        tx.rollback().unwrap();

        for table in GAME_DATA_TABLES {
            let count: i64 = conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0)).unwrap();
            assert_eq!(count, 1, "{table} deletion was not rolled back");
        }
        let current: i32 = conn.query_row("SELECT current_season FROM game_season", [], |r| r.get(0)).unwrap();
        assert_eq!(current, 2020);
    }

    #[test]
    fn processing_requires_pending_games_and_aligns_future_seasons() {
        let mut conn=rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE game_season(current_season INTEGER,current_round_seq INTEGER,scheduled_season INTEGER); INSERT INTO game_season VALUES(2025,1,2026); CREATE TABLE game(id INTEGER, season INTEGER, round_seq INTEGER, actual_date TEXT);").unwrap();
        assert!(prepare_next_round(&mut conn).is_err());
        assert_eq!(conn.query_row("SELECT current_round_seq FROM game_season",[],|r|r.get::<_,i64>(0)).unwrap(),1);
        conn.execute_batch("INSERT INTO game VALUES(1,2026,1,NULL);").unwrap();
        prepare_next_round(&mut conn).unwrap();
        assert_eq!(conn.query_row("SELECT current_season FROM game_season",[],|r|r.get::<_,i64>(0)).unwrap(),2026);
        conn.execute_batch("INSERT INTO game VALUES(2,2025,1,NULL);").unwrap();
        assert!(prepare_next_round(&mut conn).is_err());
    }
}
