//! Management use cases shared by the CLI and desktop GUI.
use anyhow::{Context, Result, ensure};
use chrono::Datelike;
use crate::app_context;
use crate::domain::{game_service::GameService, holdout_schedule::ScheduleStatus,
    manager_service::ManagerService, player_factory::PlayerFactory,
    player_service::PlayerService, random_provider::RealRng,
    schedule_service::ScheduleService};
use crate::repositories::manager_repository::SqlManagerRepository;
use crate::I18nManager;

mod leagues;
mod founding;
pub use founding::founding_draft;
#[cfg(feature = "gui")]
pub(crate) mod pitching;
#[cfg(feature = "gui")]
pub(crate) mod live;
#[cfg(feature = "gui")]
pub(crate) mod manager_office;
pub use leagues::{create_leagues, league_teams, team_limit};

#[derive(Clone, Debug)]
pub struct GenerationReport { pub players: u16, pub managers: usize }

pub fn load_balance_settings() -> Result<crate::config::SimulationConfig> {
    use crate::repositories::game_repository::GameRoundWriter;
    app_context().game_repository.load_simulation_settings()
}

pub fn save_balance_settings(settings: &crate::config::SimulationConfig) -> Result<()> {
    app_context().game_repository.save_simulation_settings(settings)
}

/// A season that still has unprocessed games and its remaining round count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScheduledSeason { pub season: u16, pub rounds: u16 }

/// Progress reported while scheduling seasons and optionally processing them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScheduleProgress {
    /// A season schedule was saved.
    Scheduled { completed: u16, total: u16 },
    /// Games are being simulated for a created season.
    Processing { season: u16, completed: u16, total: u16 },
}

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
    crate::repositories::development::reset_games(conn, year)?;
    if conn.table_exists(None, "registration_history")? {
        conn.execute("DELETE FROM registration_history", [])?;
    }
    if conn.table_exists(None, "team_registration")? {
        conn.execute("UPDATE team_registration SET eligible_on=NULL", [])?;
    }
    if conn.table_exists(None, "game_roster")? {
        conn.execute("DELETE FROM game_roster", [])?;
    }
    for table in GAME_DATA_TABLES {
        conn.execute(&format!("DELETE FROM {table}"), [])
            .with_context(|| format!("failed to delete {table} rows"))?;
    }
    crate::repositories::game_repository::clear_batting_timing_references(conn)?;
    crate::repositories::player_injuries::clear(conn)?;
    crate::repositories::pitcher_workload::clear(conn)?;
    crate::repositories::position_player_workload::clear(conn)?;
    crate::repositories::stat_cache::clear(conn)?;
    conn.execute("UPDATE game_season SET current_season = ?1", [year])?;
    conn.execute("UPDATE game_season SET scheduled_season = ?1", [year - 1])?;
    conn.execute("UPDATE game_season SET current_round_seq = 1", [])?;
    Ok(())
}

/// Tables cleared when replacing generated players and managers, in the required cleanup order.
const PERSONNEL_DATA_TABLES: [&str; 10] = [
    "team_manager",
    "manager",
    "player_batting_character",
    "batter_info",
    "running_skills",
    "defense_skills",
    "fielder_info",
    "pitcher_info",
    "pitch_skill",
    "player_info",
];

/// Delete players, managers and their owned rows in one transaction.
pub fn delete_players_and_managers() -> Result<()> {
    let db = crate::repositories::db::DbClient::new()?;
    let mut conn = db.get_conn()?;
    let tx = conn.transaction()?;
    clear_personnel(&tx)?;
    tx.commit()?;
    Ok(())
}

fn clear_personnel(tx: &rusqlite::Connection) -> Result<()> {
    crate::repositories::development::clear(tx)?;
    if tx.table_exists(None, "bullpen_policy")? { tx.execute("DELETE FROM bullpen_policy", [])?; }
    if tx.table_exists(None, "pitcher_roles")? { tx.execute("DELETE FROM pitcher_roles", [])?; }
    if tx.table_exists(None, "manager_office")? { tx.execute("DELETE FROM manager_office", [])?; }
    if tx.table_exists(None, "registration_history")? {
        tx.execute("DELETE FROM registration_history", [])?;
    }
    if tx.table_exists(None, "team_registration")? {
        tx.execute("DELETE FROM team_registration", [])?;
    }
    // Catcher attributes are optional in databases created before catcher profiles.
    if tx.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='catcher_info' AND type='table')", [], |r| r.get::<_,bool>(0))? {
        tx.execute("DELETE FROM catcher_info", [])?;
    }
    for table in PERSONNEL_DATA_TABLES {
        tx.execute(&format!("DELETE FROM {table}"), [])
            .with_context(|| format!("failed to delete {table} rows"))?;
    }
    Ok(())
}

pub fn generate_characters(players: u16) -> Result<GenerationReport> {
    generate_characters_with_progress(players, |_| {})
}

pub fn generate_characters_with_progress(players: u16, progress: impl FnMut(u16)) -> Result<GenerationReport> {
    generate_characters_with_options(players, false, progress)
}

/// Generate players, optionally replacing existing players and managers first.
pub fn generate_characters_with_options(
    players: u16,
    delete_existing: bool,
    mut progress: impl FnMut(u16),
) -> Result<GenerationReport> {
    if delete_existing {
        delete_players_and_managers().context("deleting existing players and managers")?;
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

pub fn schedule_seasons_with_progress(seasons: u8, mut progress: impl FnMut(u16)) -> Result<()> {
    schedule_seasons_with_options(seasons, false, false, |update| {
        if let ScheduleProgress::Scheduled { completed, .. } = update {
            progress(completed);
        }
    })
}

/// Schedule seasons, optionally deleting all existing games first so the new
/// schedule starts from the current year. When `process_games` is set, simulate
/// every game in the newly created seasons without diagnostics.
pub fn schedule_seasons_with_options(
    seasons: u8,
    delete_existing: bool,
    process_games: bool,
    mut progress: impl FnMut(ScheduleProgress),
) -> Result<()> {
    if delete_existing {
        delete_games().context("deleting existing games")?;
    }
    let mut service = ScheduleService { repo: app_context().schedule_repository.clone() };
    for index in 0..seasons {
        service.schedule_season().with_context(|| format!("scheduling failed after {index} saved seasons"))?;
        progress(ScheduleProgress::Scheduled { completed: u16::from(index) + 1, total: u16::from(seasons) });
    }
    if process_games {
        process_created_seasons(seasons, &mut progress)?;
    }
    Ok(())
}

/// Process the seasons created by the latest scheduling call. They are the
/// highest scheduled seasons, so an earlier pending season keeps the normal
/// Process games ordering guard.
fn process_created_seasons(seasons: u8, progress: &mut impl FnMut(ScheduleProgress)) -> Result<()> {
    let created = scheduled_seasons()?
        .into_iter()
        .rev()
        .take(usize::from(seasons))
        .collect::<Vec<_>>();
    for entry in created.into_iter().rev() {
        let season = entry.season;
        let total = entry.rounds;
        progress(ScheduleProgress::Processing { season, completed: 0, total });
        process_season_with_totals(season, false, |completed, total| {
            progress(ScheduleProgress::Processing { season, completed, total });
        })
        .with_context(|| format!("processing created season {season}"))?;
    }
    Ok(())
}

/// Seasons that still have scheduled games, with the number of pending rounds.
/// The Management screen uses the years for the season selector.
pub fn scheduled_seasons() -> Result<Vec<ScheduledSeason>> {
    let db = crate::repositories::db::DbClient::new()?;
    let conn = db.get_conn()?;
    let weather = crate::repositories::weather::column(&conn)?;
    let mut stmt = conn.prepare(&format!(
        "SELECT season, COUNT(DISTINCT round_seq)
         FROM game g
         WHERE actual_date IS NULL AND {weather} IS NOT 'Rain'
         GROUP BY season
         ORDER BY season"
    ))?;
    let rows = stmt.query_map([], |row| Ok((row.get::<_, u16>(0)?, row.get::<_, i64>(1)?)))?;
    let mut seasons = Vec::new();
    for row in rows {
        let (season, rounds) = row?;
        let rounds = u16::try_from(rounds)
            .with_context(|| format!("season {season} has too many pending rounds"))?;
        seasons.push(ScheduledSeason { season, rounds });
    }
    Ok(seasons)
}

pub fn process_season(season: u16, analysis: bool) -> Result<()> {
    process_season_with_progress(season, analysis, |_| {})
}

/// Process every unprocessed game in one season, one saved round at a time.
/// Earlier pending seasons are refused so statistics are never built out of order.
pub fn process_season_with_progress(
    season: u16,
    analysis: bool,
    mut progress: impl FnMut(u16),
) -> Result<()> {
    process_season_with_totals(season, analysis, |completed, _| progress(completed))
}

pub(crate) fn process_season_with_totals(
    season: u16,
    analysis: bool,
    progress: impl FnMut(u16, u16),
) -> Result<()> {
    process_selected_games(season, None, analysis, progress)
}

/// Recheck the selected season and count on the worker before saving any games.
pub(crate) fn process_selected_games(
    season: u16,
    round_limit: Option<u16>,
    analysis: bool,
    mut progress: impl FnMut(u16, u16),
) -> Result<()> {
    crate::perf::job(Some(season), || {
        process_season_inner(season, round_limit, analysis, &mut progress)
    })
}

fn process_season_inner(
    season: u16,
    round_limit: Option<u16>,
    analysis: bool,
    progress: &mut impl FnMut(u16, u16),
) -> Result<()> {
    let db = crate::repositories::db::DbClient::new()?;
    let mut completed = 0u16;
    loop {
        let conn = db.get_conn()?;
        let inspect = crate::perf::start("schedule");
        let status = crate::domain::holdout_schedule::inspect(&conn)?;
        drop(inspect);
        drop(conn);
        if completed > 0 && !status.pending_rounds.iter().any(|r| r.season == season) {
            return Ok(());
        }
        // Rainouts can append rounds, including while playing makeups. Never
        // consume a round belonging to a later, already scheduled season.
        let rounds = pending_rounds_for_season(&status, season)?;
        if let Some(limit) = round_limit {
            ensure!((1..=rounds).contains(&limit), "Season {season} has {rounds} rounds remaining. Select 1 to {rounds} rounds.");
            // Newly scheduled rain makeups stay pending in round mode.
            return process_rounds_with_progress(limit, analysis, |n| progress(n, limit));
        }
        let total = completed.checked_add(rounds).context("Too many rounds in season")?;
        process_rounds_with_progress(rounds, analysis, |n| progress(completed + n, total))?;
        completed = total;
    }
}

fn pending_rounds_for_season(status: &ScheduleStatus, season: u16) -> Result<u16> {
    ensure!(
        status.past_pending_games == 0,
        "Unprocessed games remain in an earlier season; process that season first."
    );
    let first = status
        .pending_rounds
        .first()
        .context("No scheduled games remain. Create a schedule first.")?;
    status
        .pending_rounds
        .iter()
        .find(|round| round.season == season)
        .with_context(|| format!("No scheduled games remain for season {season}."))?;
    ensure!(
        first.season == season,
        "Unprocessed games remain before season {season}; process season {} first.",
        first.season
    );
    let rounds = status
        .pending_rounds
        .iter()
        .filter(|round| round.season == season)
        .count();
    u16::try_from(rounds).with_context(|| format!("season {season} has too many pending rounds"))
}

pub fn process_rounds(rounds: u16, analysis: bool) -> Result<()> {
    process_rounds_with_progress(rounds, analysis, |_| {})
}

pub fn process_rounds_with_progress(rounds: u16, analysis: bool, progress: impl FnMut(u16)) -> Result<()> {
    crate::perf::job(None, || process_rounds_inner(rounds, analysis, None, progress))
}

/// Override the saved parallelism for a single CLI run.
pub fn process_with_worker_limit(rounds: u16, limit: std::num::NonZeroUsize) -> Result<()> {
    crate::perf::job(None, || process_rounds_inner(rounds, false, Some(limit), |_| {}))
}

fn process_rounds_inner(
    rounds: u16,
    analysis: bool,
    limit: Option<std::num::NonZeroUsize>,
    mut progress: impl FnMut(u16),
) -> Result<()> {
    let workers = limit.or(crate::config::load_app_config()?.game_workers);
    let mut service = GameService { repo: app_context().game_repository.clone().for_simulation() };
    let db = crate::repositories::db::DbClient::new()?;
    for index in 0..rounds {
        let prepare = crate::perf::start("prepare");
        let mut conn = db.get_conn()?;
        prepare_next_round(&mut conn)
            .with_context(|| format!("processing failed after {index} completed rounds"))?;
        drop(conn);
        drop(prepare);
        let result = match workers {
            Some(limit) => service.process_with_workers(analysis, limit),
            None if analysis => service.analyze_game_round(),
            None => service.process_game_round(),
        };
        result.with_context(|| format!("processing failed after {index} completed rounds"))?;
        progress(index + 1);
    }
    Ok(())
}

// Scheduling may add a future season while the active season is exhausted (or
// still the initial seed year). Select its first unfinished round rather than
// reporting success for an empty round and advancing the cursor without games.
fn prepare_next_round(conn: &mut rusqlite::Connection) -> Result<()> {
    let status = crate::domain::holdout_schedule::inspect_next(conn)?;
    anyhow::ensure!(status.past_pending_games == 0, "Unprocessed games remain before the active season; inspect the season cursor before continuing.");
    let next = status.pending_rounds.first().context("No scheduled games remain. Create a schedule first.")?;
    if (next.season, next.round_seq) != (status.current_season, status.current_round_seq) {
        let tx = conn.transaction()?;
        for year in status.current_season..next.season {
            founding::rollover(&tx, year)?;
        }
        let changed = tx.execute("UPDATE game_season SET current_season=?1,current_round_seq=?2 WHERE current_season=?3 AND current_round_seq=?4",
            rusqlite::params![next.season,next.round_seq,status.current_season,status.current_round_seq])?;
        ensure!(changed == 1, "Season cursor changed during processing");
        tx.commit()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn populated_game_database() -> rusqlite::Connection {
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

    fn schedule_status(rounds: &[(u16, u16)], past_pending_games: u64) -> ScheduleStatus {
        ScheduleStatus {
            current_season: rounds.first().map_or(0, |(season, _)| *season),
            current_round_seq: rounds.first().map_or(0, |(_, round)| *round),
            scheduled_season: rounds.last().map_or(0, |(season, _)| *season),
            pending_rounds: rounds
                .iter()
                .map(|(season, round_seq)| crate::domain::holdout_schedule::PlannedRound {
                    season: *season,
                    round_seq: *round_seq,
                    game_ids: Vec::new(),
                })
                .collect(),
            past_pending_games,
        }
    }

    #[test]
    fn season_processing_counts_only_the_selected_season_in_order() {
        let status = schedule_status(&[(2026, 1), (2026, 2), (2027, 1)], 0);
        assert_eq!(pending_rounds_for_season(&status, 2026).unwrap(), 2);
        assert!(pending_rounds_for_season(&status, 2027).is_err());
        assert!(pending_rounds_for_season(&status, 2025).is_err());
        assert!(pending_rounds_for_season(&schedule_status(&[(2026, 1)], 1), 2026).is_err());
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

#[cfg(feature = "gui")]
pub(crate) fn change_registration(team: u16, id: i64, promote: bool) -> Result<()> {
    let players = super::viewing::players(team)?;
    let mut conn = crate::repositories::db::SqlDb::new()?.get_conn()?;
    crate::repositories::registration::moves::change(&mut conn, team, &players, id, promote)
}
