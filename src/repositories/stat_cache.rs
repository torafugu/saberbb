//! Derived, per-game additive statistics. Rates are calculated after summing counts.
use super::{batting_stat_cache, pitching_stat_cache};
pub(crate) use batting_stat_cache::{load_replay_matchups, ReplayMatchups};
use crate::repositories::db::DbClient;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use std::sync::Mutex;

// Dioxus resource cancellation does not stop an already-running blocking task.
// Serialize cold backfills across repositories so switching tabs cannot start
// another writer that times out while the first backfill is still running.
static CACHE_BUILD: Mutex<()> = Mutex::new(());
#[cfg(feature = "gui")]
pub(crate) use batting_stat_cache::{pregame_rates, ReplayFigures, ScoredAppearance};
mod history;
const CACHE_VERSION: u32 = 15;

pub fn ensure_schema(conn:&Connection)->Result<()> {
    // Version 5 counted each touched half-inning as a full inning. Replace only derived tables.
    let legacy_pitching: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('pitching_stat_totals') WHERE name='innings')",
        [],
        |row| row.get(0),
    )?;
    if legacy_pitching {
        conn.execute_batch("DROP TABLE IF EXISTS game_pitching_stat_cache; DROP TABLE pitching_stat_totals;")?;
    }
    conn.execute_batch(include_str!("../../migrations/upgrades/add_stat_cache.sql"))?;
    for table in ["game_batting_stat_cache", "batting_stat_totals"] {
        let mut schema = conn.prepare(&format!("PRAGMA table_info({table})"))?;
        let columns = schema.query_map([], |row| row.get::<_, String>(1))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for column in batting_stat_cache::COUNTS.split(',').filter(|column| {
            !columns.iter().any(|existing| existing == *column)
        }) {
            conn.execute_batch(&format!(
                "ALTER TABLE {table} ADD COLUMN {column} INTEGER NOT NULL DEFAULT 0"
            ))?;
        }
    }
    for table in ["game_pitching_stat_cache", "pitching_stat_totals"] {
        if !super::fielding_scoring::has_column(conn, table, "balks")? {
            conn.execute_batch(&format!(
                "ALTER TABLE {table} ADD COLUMN balks INTEGER NOT NULL DEFAULT 0"
            ))?;
        }
    }
    history::ensure_schema(conn)?;
    super::team_stat_cache::ensure_schema(conn)?;
    Ok(())
}
fn refresh_totals(conn:&Connection,player:Option<i64>)->Result<()> {
    for (kind, columns) in [
        ("batting", batting_stat_cache::COUNTS),
        ("pitching", pitching_stat_cache::COUNTS),
    ] {
        let totals = format!("{kind}_stat_totals");
        let sums = columns.split(',').map(|name| format!("SUM({name})")).collect::<Vec<_>>().join(",");
        let filter = if player.is_some() { "player_id=?1" } else { "?1 IS NULL" };
        conn.execute(&format!("DELETE FROM {totals} WHERE {filter}"), [player])?;
        conn.execute(&format!(
            "INSERT INTO {totals}(player_id,{columns})
             SELECT player_id,{sums} FROM game_{kind}_stat_cache
             WHERE {filter} GROUP BY player_id"
        ), [player])?;
    }
    Ok(())
}
fn affected_players(conn:&Connection,game:u32)->Result<Vec<i64>> {
    let mut stmt=conn.prepare("SELECT player_id FROM game_batting_stat_cache WHERE game_id=?1 UNION SELECT player_id FROM game_pitching_stat_cache WHERE game_id=?1")?;
    Ok(stmt.query_map([game],|r|r.get(0))?.collect::<rusqlite::Result<Vec<_>>>()?)
}
/// Called inside the game-result transaction, after all logs and pitching decisions.
pub fn refresh_game(conn:&Connection,game:u32)->Result<()> {
    let cache_setup = crate::perf::start("stats.cache_setup");
    ensure_schema(conn)?;
    let mut affected = affected_players(conn, game)?;
    let append = affected.is_empty() && is_ready(conn)?;
    drop(cache_setup);
    if append {
        // No prior contribution to undo. Only touch this game's stats.
        crate::perf::measure("stats.cache_fill", || batting_stat_cache::fill(conn, Some(game)))?;
        crate::perf::measure("stats.cache_history", || history::append(conn, game))?;
    } else {
        let _replace = crate::perf::start("stats.cache_replace");
        // Replacing a game can remove appearances or change team attribution.
        conn.execute("DELETE FROM game_batting_stat_cache WHERE game_id=?1", [game])?;
        conn.execute("DELETE FROM game_pitching_stat_cache WHERE game_id=?1", [game])?;
        batting_stat_cache::fill(conn, Some(game))?;
        affected.extend(affected_players(conn, game)?);
        affected.sort_unstable();
        affected.dedup();
        history::refresh(conn, Some(&affected))?;
        for player in affected {
            refresh_totals(conn, Some(player))?;
        }
    }
    crate::perf::measure("stats.cache_team", || super::team_stat_cache::refresh_game(conn, game))?;
    crate::perf::measure("stats.cache_fielding", || super::fielding_stat_cache::refresh_game(conn, game))?;
    Ok(())
}
fn rebuild_in_transaction(conn:&Connection)->Result<()> {
    conn.execute_batch("DELETE FROM game_batting_stat_cache;DELETE FROM game_pitching_stat_cache;")?;
    batting_stat_cache::fill(conn,None)?;
    history::refresh(conn, None)?;
    refresh_totals(conn,None)?;
    super::team_stat_cache::rebuild(conn)?;
    super::fielding_stat_cache::rebuild(conn)?;
    conn.execute("UPDATE stat_cache_state SET version=?1,ready=1 WHERE id=1",[CACHE_VERSION])?;Ok(())
}
pub(super) fn is_ready(conn: &Connection) -> rusqlite::Result<bool> {
    let exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='stat_cache_state')",
        [], |row| row.get(0),
    )?;
    if !exists { return Ok(false); }
    Ok(conn.query_row("SELECT version=?1 AND ready=1 FROM stat_cache_state WHERE id=1", [CACHE_VERSION], |row| row.get(0))
        .optional()?.unwrap_or(false))
}

pub fn ensure_ready(db: &DbClient) -> Result<()> {
    // Warm displays remain read-only and do not wait for the initialization gate.
    {
        let conn = db.get_conn()?;
        if is_ready(&conn)? { return Ok(()); }
    }
    let _build = CACHE_BUILD.lock().unwrap_or_else(|p| p.into_inner());
    let mut conn = db.get_conn()?;
    // The worker ahead of us may have finished while we waited, even if its UI
    // resource was cancelled. Recheck before asking SQLite for a write lock.
    if is_ready(&conn)? { return Ok(()); }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    ensure_schema(&tx)?;
    if !is_ready(&tx)? { rebuild_in_transaction(&tx)?; }
    tx.commit()?;
    Ok(())
}
pub fn rebuild(db: &DbClient) -> Result<()> {
    let _build = CACHE_BUILD.lock().unwrap_or_else(|p| p.into_inner());
    let mut conn = db.get_conn()?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    ensure_schema(&tx)?;
    rebuild_in_transaction(&tx)?;
    tx.commit()?;
    Ok(())
}
pub fn clear(conn:&Connection)->Result<()> {
    super::team_stat_cache::clear(conn)?;
    ensure_schema(conn)?;
    history::clear(conn)?;
    super::fielding_stat_cache::clear(conn)?;
    conn.execute_batch("DELETE FROM game_batting_stat_cache;DELETE FROM game_pitching_stat_cache;DELETE FROM batting_stat_totals;DELETE FROM pitching_stat_totals;")?;
    conn.execute("UPDATE stat_cache_state SET version=?1,ready=1 WHERE id=1", [CACHE_VERSION])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture()->Connection {
        let conn=Connection::open_in_memory().unwrap();
        seed(&conn);
        ensure_schema(&conn).unwrap();conn
    }
    fn seed(conn: &Connection) {
        conn.execute_batch("CREATE TABLE game(id INTEGER PRIMARY KEY,away_team_id INTEGER,home_team_id INTEGER,actual_date TEXT,away_points INTEGER,home_points INTEGER);
            INSERT INTO game VALUES(1,1,2,'2026-04-01',1,0),(2,1,2,'2026-04-02',2,0);
            CREATE TABLE player_game_running(game_id INTEGER,count_seq INTEGER,seq INTEGER,event TEXT,ruling TEXT,
                target_runner_id INTEGER,runner_1st_id INTEGER,runner_2nd_id INTEGER,runner_3rd_id INTEGER);
            CREATE TABLE player_game_fielding(game_id INTEGER,count_seq INTEGER,error_type TEXT,interception_fielder_position TEXT);
            CREATE TABLE player_game_entry(game_id INTEGER,player_id INTEGER,position TEXT,start_count_seq INTEGER,end_count_seq INTEGER);
            CREATE TABLE player_info(id INTEGER,team_id INTEGER);
            CREATE TABLE player_game_batting(game_id INTEGER,count_seq INTEGER,batter_id INTEGER,pitcher_id INTEGER,result TEXT);
            CREATE TABLE player_game_pitching(game_id INTEGER,count_seq INTEGER,pitcher_id INTEGER,actual_location_x REAL DEFAULT 0,actual_location_y REAL DEFAULT 0);
            CREATE TABLE count(game_id INTEGER,seq INTEGER,inning_seq INTEGER,inning_tb TEXT,point INTEGER,out INTEGER DEFAULT 1);
            CREATE TABLE player_game_pitching_decision(game_id INTEGER,pitcher_id INTEGER,decision TEXT);
            INSERT INTO player_game_batting VALUES(1,1,1,10,'Single'),(1,2,1,10,'Strikeout'),(2,1,1,10,'Double');
            INSERT INTO player_game_pitching(game_id,count_seq,pitcher_id) VALUES(1,1,10),(1,2,10),(2,1,10);
            INSERT INTO count(game_id,seq,inning_seq,inning_tb,point) VALUES(1,1,1,'Top',1),(1,2,1,'Top',0),(2,1,1,'Top',2);
            INSERT INTO player_game_pitching_decision VALUES(1,10,'Win');").unwrap();
    }
    #[test]
    fn appending_games_matches_rebuilding_all_player_counts() -> Result<()> {
        let conn = fixture();
        conn.execute_batch(
            "ALTER TABLE game ADD COLUMN season INTEGER DEFAULT 2026;
             ALTER TABLE game ADD COLUMN game_type TEXT DEFAULT 'Regular';
             CREATE TABLE team(id INTEGER PRIMARY KEY, name TEXT);
             INSERT INTO team VALUES(1,'A'),(2,'B');
             INSERT INTO player_info VALUES(1,1),(10,2);"
        )?;
        clear(&conn)?;
        // An earlier fixture can be saved after a later one. Also replace the
        // same game once to verify the slow path does not double its counts.
        refresh_game(&conn, 2)?;
        refresh_game(&conn, 1)?;
        let tables = [
            "batting_stat_totals", "pitching_stat_totals",
            "player_batting_history", "player_pitching_history", "season_team_names",
        ];
        for table in tables {
            conn.execute_batch(&format!("CREATE TEMP TABLE saved_{table} AS SELECT * FROM {table}"))?;
        }
        refresh_game(&conn, 1)?;
        rebuild_in_transaction(&conn)?;
        for table in tables {
            let sql = format!(
                "SELECT NOT EXISTS(SELECT * FROM saved_{table} EXCEPT SELECT * FROM {table})
                    AND NOT EXISTS(SELECT * FROM {table} EXCEPT SELECT * FROM saved_{table})"
            );
            assert!(conn.query_row(&sql, [], |row| row.get::<_, bool>(0))?, "{table}");
        }
        Ok(())
    }

    #[test]
    fn career_preserves_teams_and_replaces_games_across_seasons() {
        use crate::repositories::statistics_repository::career::{Line, read};
        let conn = fixture();
        conn.execute_batch(
            "
            ALTER TABLE game ADD COLUMN season INTEGER DEFAULT 2024;
            ALTER TABLE game ADD COLUMN game_type TEXT DEFAULT 'Regular';
            ALTER TABLE player_info ADD COLUMN first_name TEXT DEFAULT 'First';
            ALTER TABLE player_info ADD COLUMN last_name TEXT DEFAULT 'Last';
            INSERT INTO player_info(id,team_id) VALUES(1,2),(10,2),(11,2);
            CREATE TABLE team(id INTEGER PRIMARY KEY,name TEXT);
            INSERT INTO team VALUES(1,'Old'),(2,'New');
            CREATE TABLE game_roster(game_id INTEGER,player_id INTEGER,team_id INTEGER);
            INSERT INTO game_roster VALUES(1,1,1),(2,1,2),(1,10,2),(2,10,1);
            UPDATE game SET season=2026 WHERE id=2;
            UPDATE player_game_pitching SET pitcher_id=11 WHERE game_id=1 AND count_seq=2;
            UPDATE player_game_batting SET pitcher_id=11 WHERE game_id=1 AND count_seq=2;
        ",
        )
        .unwrap();
        rebuild_in_transaction(&conn).unwrap();
        conn.execute("UPDATE team SET name='Renamed' WHERE id=1", [])
            .unwrap();
        refresh_game(&conn, 2).unwrap();
        let rows = read(&conn, 1, false).unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!((rows[0].year, rows[0].team.as_str()), (Some(2024), "Old"));
        assert_eq!((rows[1].year, rows[1].team.as_str()), (Some(2026), "New"));
        assert_eq!(rows[2].year, None);
        let Line::Batter(total) = &rows[2].line else {
            panic!()
        };
        assert_eq!(
            (total.games, total.ab, total.single, total.double, total.ba),
            (2, 3, 1, 1, 0.667)
        );
        let pitchers = read(&conn, 10, true).unwrap();
        let Line::Pitcher {
            faced,
            finishes,
            no_walks,
            ..
        } = &pitchers[2].line
        else {
            panic!()
        };
        assert_eq!((*faced, *finishes, *no_walks), (2, 0, 1));
        let relief = read(&conn, 11, true).unwrap();
        assert!(matches!(
            relief[0].line,
            Line::Pitcher {
                faced: 1,
                finishes: 1,
                no_walks: 0,
                ..
            }
        ));
        conn.execute("UPDATE game SET season=2024 WHERE id=2", [])
            .unwrap();
        refresh_game(&conn, 2).unwrap();
        let split = read(&conn, 1, false).unwrap();
        assert_eq!(split.len(), 3);
        assert_eq!((split[0].year, split[1].year), (Some(2024), Some(2024)));
        conn.execute("UPDATE game SET game_type='Exhibition' WHERE id=2", [])
            .unwrap();
        refresh_game(&conn, 2).unwrap();
        assert_eq!(read(&conn, 1, false).unwrap().len(), 2);
        clear(&conn).unwrap();
        assert!(read(&conn, 1, false).unwrap().is_empty());
    }

    #[test]
    fn pinch_runner_scores_and_inherits_the_original_pitcher() {
        let conn = fixture();
        conn.execute_batch("ALTER TABLE player_game_entry ADD COLUMN batting_order INTEGER;
            INSERT INTO player_info VALUES(1,1),(2,1),(3,1),(10,2),(11,2);
            INSERT INTO player_game_entry VALUES(1,1,'DH',1,1,1),(1,2,'PR',2,2,1);
            UPDATE count SET point=CASE seq WHEN 1 THEN 0 ELSE 2 END WHERE game_id=1;
            INSERT INTO player_game_running(game_id,count_seq,seq,event,runner_1st_id) VALUES(1,1,1,'GrounderPlay',1);
            UPDATE player_game_pitching SET pitcher_id=11 WHERE game_id=1 AND count_seq=2;
            UPDATE player_game_batting SET batter_id=3,pitcher_id=11,result='HomeRun' WHERE game_id=1 AND count_seq=2;").unwrap();
        refresh_game(&conn, 1).unwrap();
        for (table, player, runs) in [("batting",1,0),("batting",2,1),("pitching",10,1),("pitching",11,1)] {
            let sql = format!("SELECT runs FROM game_{table}_stat_cache WHERE game_id=1 AND player_id=?1");
            assert_eq!(conn.query_row(&sql, [player], |r| r.get::<_,i32>(0)).unwrap(), runs);
        }
    }

    #[test]
    fn matchup_replay_counts_only_earlier_games_and_plays() {
        let conn = fixture();
        conn.execute_batch("
            ALTER TABLE game ADD COLUMN season INTEGER DEFAULT 2026;
            ALTER TABLE game ADD COLUMN seq INTEGER DEFAULT 1;
            ALTER TABLE game ADD COLUMN game_type TEXT DEFAULT 'Regular';
            ALTER TABLE player_info ADD COLUMN throw_side TEXT;
            INSERT INTO player_info VALUES(10,2,'Left');
            INSERT INTO player_game_entry VALUES(1,1,'DH',1,2),(2,1,'DH',1,1),(1,10,'P',1,2);
            UPDATE count SET out=seq-1 WHERE game_id=1;
        ").unwrap();
        refresh_game(&conn, 1).unwrap();
        refresh_game(&conn, 2).unwrap();
        let first = load_replay_matchups(&conn, 1).unwrap();
        assert_eq!(first.throws[&10], crate::domain::shared::player::RL::Left);
        let opening = &first.plays[&1];
        assert_eq!((opening.season_at_bats, opening.season_hits, opening.era), (1, 1, None));
        assert_eq!(opening.appearance.as_ref().unwrap().rbi, 1);
        assert!(opening.appearance.as_ref().unwrap().hit);
        assert!(!first.plays[&2].appearance.as_ref().unwrap().hit);
        assert_eq!(first.batters[&1].season_average, Some(0.5));
        let next = &first.plays[&2];
        assert_eq!((next.season_at_bats, next.season_hits, next.era), (2, 1, Some(27.0)));
        let second = load_replay_matchups(&conn, 2).unwrap();
        assert_eq!((second.plays[&1].season_at_bats, second.plays[&1].season_hits), (3, 2));
    }

    #[test]
    fn unused_reserves_have_only_pregame_rates_and_legacy_games_have_no_roster() {
        let conn = fixture();
        conn.execute_batch("
            ALTER TABLE game ADD COLUMN season INTEGER DEFAULT 2026;
            ALTER TABLE game ADD COLUMN seq INTEGER DEFAULT 1;
            ALTER TABLE game ADD COLUMN game_type TEXT DEFAULT 'Regular';
            ALTER TABLE player_info ADD COLUMN throw_side TEXT;
            UPDATE count SET out=seq-1 WHERE game_id=1;
        ").unwrap();
        refresh_game(&conn, 1).unwrap();
        refresh_game(&conn, 2).unwrap();
        assert!(load_replay_matchups(&conn, 1).unwrap().game_roster.is_empty());
        conn.execute_batch(include_str!("../../migrations/ddl/game_roster_table.sql")).unwrap();
        conn.execute_batch("
            INSERT INTO game_roster VALUES (2,2,42,'P'),(2,1,43,'SS');
            UPDATE game_pitching_stat_cache SET player_id=42,outs=6,earned_runs=1,unclassified_runs=0 WHERE game_id=1;
            UPDATE game_batting_stat_cache SET player_id=43 WHERE game_id=1 AND player_id=1;
        ").unwrap();
        let replay = load_replay_matchups(&conn, 2).unwrap();
        assert_eq!(replay.game_roster[&42], (2, crate::domain::shared::player::Position::P));
        assert_eq!(replay.pregame_era[&42], 4.5);
        assert_eq!(replay.pregame_batting[&43], (2,1));
        assert!(!replay.pregame_era.contains_key(&10));
        assert!(!replay.pregame_batting.contains_key(&1));
    }

    #[test]
    fn sacrifice_bunt_counts_as_a_plate_appearance_but_not_an_at_bat() {
        let conn = fixture();
        conn.execute_batch(
            "UPDATE player_game_batting SET batter_id=2 WHERE game_id=1 AND count_seq=1;
             UPDATE player_game_batting SET result='SacrificeBunt' WHERE game_id=1 AND count_seq=2;
             INSERT INTO player_game_running VALUES(1,1,1,'GrounderPlay','Safe',2,2,NULL,NULL),
                 (1,2,1,'GrounderPlay','Out',1,NULL,2,NULL);"
        ).unwrap();
        refresh_game(&conn, 1).unwrap();
        let totals = conn.query_row(
            "SELECT pa,ab,sh,sf FROM batting_stat_totals WHERE player_id=1", [],
            |row| Ok([row.get::<_,u32>(0)?,row.get(1)?,row.get(2)?,row.get(3)?]),
        ).unwrap();
        assert_eq!(totals, [1, 0, 1, 0]);
        let ab: u32 = conn.query_row("SELECT at_bats FROM pitching_stat_totals WHERE player_id=10", [], |row|row.get(0)).unwrap();
        assert_eq!(ab, 1);
    }

    #[test]
    fn refresh_is_idempotent_and_replaces_contributions_in_totals() {
        let conn=fixture();refresh_game(&conn,1).unwrap();refresh_game(&conn,2).unwrap();refresh_game(&conn,1).unwrap();
        let ab:i64=conn.query_row("SELECT ab FROM batting_stat_totals WHERE player_id=1",[],|r|r.get(0)).unwrap();assert_eq!(ab,3);
        let p:(i64,i64,i64)=conn.query_row("SELECT games,outs,runs FROM pitching_stat_totals WHERE player_id=10",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();assert_eq!(p,(2,2,3));
        conn.execute("UPDATE player_game_batting SET result='HomeRun' WHERE game_id=1 AND count_seq=1",[]).unwrap();refresh_game(&conn,1).unwrap();
        let hits:(i64,i64)=conn.query_row("SELECT single,homerun FROM batting_stat_totals WHERE player_id=1",[],|r|Ok((r.get(0)?,r.get(1)?))).unwrap();assert_eq!(hits,(0,1));
        conn.execute_batch("DELETE FROM player_game_batting WHERE game_id=2;DELETE FROM player_game_pitching WHERE game_id=2;").unwrap();refresh_game(&conn,2).unwrap();
        assert_eq!(conn.query_row("SELECT ab FROM batting_stat_totals WHERE player_id=1",[],|r|r.get::<_,i64>(0)).unwrap(),2);
    }
    #[test]
    fn pickoffs_score_outs_and_errors_without_a_plate_appearance_or_stolen_base() {
        let conn = fixture();
        conn.execute_batch(
            "ALTER TABLE player_game_running ADD COLUMN runs_scored INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE player_game_fielding ADD COLUMN seq INTEGER;
             ALTER TABLE player_game_fielding ADD COLUMN catch_fielder_id INTEGER;
             ALTER TABLE player_game_fielding ADD COLUMN catch_fielder_position TEXT;
             ALTER TABLE player_game_fielding ADD COLUMN final_fielder_position TEXT;
             ALTER TABLE player_game_fielding ADD COLUMN cutoff_fielder_position TEXT;
             ALTER TABLE player_game_fielding ADD COLUMN play_type TEXT;
             DELETE FROM count WHERE game_id=1;
             DELETE FROM player_game_batting WHERE game_id=1;
             DELETE FROM player_game_pitching WHERE game_id=1;
             INSERT INTO count VALUES
                 (1,1,1,'Top',0,0),(1,2,1,'Top',1,0),(1,3,1,'Top',0,0),(1,4,1,'Top',0,1);
             INSERT INTO player_game_batting VALUES (1,1,11,10,'Triple'),(1,3,12,20,'Walk');
             INSERT INTO player_game_pitching(game_id,count_seq,pitcher_id) VALUES (1,1,10),(1,3,20);
             INSERT INTO player_info VALUES (10,2),(20,2),(30,2);
             INSERT INTO player_game_entry VALUES
                 (1,10,'P',1,1),(1,20,'P',2,4),(1,30,'FB',1,4);
             INSERT INTO player_game_fielding
                 (game_id,count_seq,seq,catch_fielder_id,catch_fielder_position,final_fielder_position,play_type)
             VALUES (1,2,1,20,'P','FB','Pickoff'),(1,4,1,20,'P','FB','Pickoff');
             INSERT INTO player_game_running VALUES
                 (1,1,1,'GrounderPlay','Safe',11,NULL,NULL,11,0),
                 (1,2,1,'PickoffError','Safe',11,NULL,NULL,NULL,1),
                 (1,4,1,'Pickoff','Out',12,NULL,NULL,NULL,0);",
        ).unwrap();
        refresh_game(&conn, 1).unwrap();

        let batting: (u32, u32, u32, u32) = conn.query_row(
            "SELECT pa,runs,sb,cs FROM game_batting_stat_cache WHERE game_id=1 AND player_id=11",
            [], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        ).unwrap();
        assert_eq!(batting, (1, 1, 0, 0));
        assert_eq!(conn.query_row(
            "SELECT cs FROM game_batting_stat_cache WHERE game_id=1 AND player_id=12",
            [], |row| row.get::<_, u32>(0),
        ).unwrap(), 0);
        let pitching: (u32, u32) = conn.query_row(
            "SELECT outs,runs FROM game_pitching_stat_cache WHERE game_id=1 AND player_id=20",
            [], |row| Ok((row.get(0)?, row.get(1)?)),
        ).unwrap();
        assert_eq!(pitching, (1, 0));
        let fielding: (u32, u32) = conn.query_row(
            "SELECT assists,errors FROM game_fielding_stat_cache WHERE game_id=1 AND player_id=20",
            [], |row| Ok((row.get(0)?, row.get(1)?)),
        ).unwrap();
        assert_eq!(fielding, (1, 1));
        assert_eq!(conn.query_row(
            "SELECT putouts FROM game_fielding_stat_cache WHERE game_id=1 AND player_id=30",
            [], |row| row.get::<_, u32>(0),
        ).unwrap(), 1);
    }

    #[test]
    fn at_bats_exclude_nonterminal_pitches_walks_and_hit_by_pitch() {
        let conn=fixture();
        conn.execute_batch("INSERT INTO player_game_batting VALUES
            (1,3,1,10,'Take'),(1,4,1,10,'StrikeSwung'),(1,5,1,10,'Foul'),
            (1,6,1,10,'WildPitch'),(1,7,1,10,'Walk'),(1,8,1,10,'HitByPitch'),
            (1,9,1,10,'HomeRun'),(1,10,1,10,'Out'),(1,11,1,10,'FieldersChoice'),
            (1,12,1,10,'DoublePlay'),(1,13,1,10,'Triple');").unwrap();
        refresh_game(&conn,1).unwrap();
        let totals:(i64,i64)=conn.query_row("SELECT ab,homerun FROM batting_stat_totals WHERE player_id=1",[],|r|Ok((r.get(0)?,r.get(1)?))).unwrap();
        assert_eq!(totals,(7,1));
        // Rebuilding an old cache must correct the denominator, preserving HR counts.
        conn.execute_batch("UPDATE stat_cache_state SET version=3,ready=1;
            UPDATE game_batting_stat_cache SET ab=13 WHERE game_id=1;
            UPDATE batting_stat_totals SET ab=13;").unwrap();
        assert!(!is_ready(&conn).unwrap());
        rebuild_in_transaction(&conn).unwrap();
        assert!(is_ready(&conn).unwrap());
        assert_eq!(conn.query_row("SELECT ab,homerun FROM batting_stat_totals WHERE player_id=1",[],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?))).unwrap(),(8,1));
    }

    #[test]
    fn scored_misplays_replace_raw_diagnostics_and_keep_legacy_errors() {
        let conn = fixture();
        super::super::fielding_scoring::ensure_schema(&conn).unwrap();
        conn.execute_batch(
            r#"INSERT INTO player_info VALUES (1,1),(20,2),(21,2);
               INSERT INTO player_game_entry VALUES
                   (1,20,'SS',1,0),(1,21,'CF',1,0),(2,21,'CF',1,0);
               INSERT INTO player_game_fielding VALUES
                   (1,1,'Fumble','CF'),(1,2,'Fumble','CF'),(2,1,'Fumble','CF');
               UPDATE player_game_batting SET result='ReachedOnError',
                   fielding_misplays='[{"fielder_id":20,"position":"SS","kind":"Passed","error":{"runs_scored_on_error":1}}]'
                   WHERE game_id=1 AND count_seq=1;
               UPDATE player_game_batting SET fielding_misplays='[{"fielder_id":21,"position":"CF","kind":"Fumble","error":null}]'
                   WHERE game_id=1 AND count_seq=2;
               INSERT INTO count VALUES (1,3,1,'Top',0,1);
               INSERT INTO player_game_batting VALUES
                   (1,3,1,10,'Foul','[{"fielder_id":20,"position":"SS","kind":"Fumble","error":{"extended_at_bat":true}}]');"#,
        )
        .unwrap();
        rebuild_in_transaction(&conn).unwrap();
        let totals = conn.query_row(
            "SELECT pa,ab,single,rbi FROM game_batting_stat_cache WHERE game_id=1 AND player_id=1",
            [],
            |row| Ok((row.get::<_, u32>(0)?, row.get::<_, u32>(1)?, row.get::<_, u32>(2)?, row.get::<_, u32>(3)?)),
        ).unwrap();
        assert_eq!(totals, (2, 2, 0, 0));
        for (player, errors) in [(20, 2), (21, 1)] {
            assert_eq!(conn.query_row(
                "SELECT errors FROM batting_stat_totals WHERE player_id=?1",
                [player],
                |row| row.get::<_, u32>(0),
            ).unwrap(), errors);
        }
        for (game, errors) in [(1, 2), (2, 1)] {
            assert_eq!(conn.query_row(
                "SELECT errors FROM game_team_stat_cache WHERE game_id=?1 AND team_id=2",
                [game],
                |row| row.get::<_, u32>(0),
            ).unwrap(), errors);
        }
    }

    #[test]
    fn dropping_the_last_double_play_throw_preserves_gidp_without_the_second_out() {
        let conn = fixture();
        super::super::fielding_scoring::ensure_schema(&conn).unwrap();
        conn.execute_batch(
            r#"INSERT INTO count VALUES (1,3,1,'Top',1,2);
               INSERT INTO player_game_batting VALUES (1,3,2,10,'FieldersChoice',
                   '[{"fielder_id":20,"position":"FB","kind":"Receiving",
                      "error":{"missed_outs":[2],"prevented_double_play":true}}]');
               INSERT INTO player_game_running VALUES
                   (1,3,1,'GrounderPlay','Out',1,2,NULL,NULL),
                   (1,3,2,'DoublePlay','Safe',2,2,NULL,NULL);"#,
        )
        .unwrap();
        refresh_game(&conn, 1).unwrap();
        let batting = conn.query_row(
            "SELECT pa,ab,gidp,rbi FROM game_batting_stat_cache WHERE game_id=1 AND player_id=2",
            [],
            |row| Ok((row.get::<_, u32>(0)?, row.get::<_, u32>(1)?, row.get::<_, u32>(2)?, row.get::<_, u32>(3)?)),
        ).unwrap();
        assert_eq!(batting, (1, 1, 1, 0));
    }

    #[test]
    fn rebuilding_gidp_counts_both_recorded_outs_and_preserves_older_unlogged_results() {
        let conn = fixture();
        conn.execute_batch(
            "INSERT INTO count VALUES (1,3,1,'Top',0,1),(1,4,1,'Top',0,3),(2,3,1,'Top',0,2);
             INSERT INTO player_game_batting VALUES
                 (1,3,2,10,'DoublePlay'),(1,4,3,10,'DoublePlay'),(2,3,4,10,'DoublePlay');
             INSERT INTO player_game_running VALUES
                 (1,3,1,'GrounderPlay','Safe',20,2,20,NULL),
                 (1,3,2,'DoublePlay','Out',2,NULL,20,NULL),
                 (1,4,1,'GrounderPlay','Out',20,3,NULL,NULL),
                 (1,4,2,'DoublePlay','Out',3,NULL,NULL,NULL);
             UPDATE stat_cache_state SET version=7,ready=1;",
        )
        .unwrap();
        assert!(!is_ready(&conn).unwrap());
        rebuild_in_transaction(&conn).unwrap();
        let mut query = conn.prepare("SELECT player_id,gidp FROM batting_stat_totals WHERE player_id>=2 ORDER BY player_id").unwrap();
        let totals = query
            .query_map([], |row| Ok((row.get::<_, u32>(0)?, row.get::<_, u32>(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(totals, [(2, 0), (3, 1), (4, 1)]);
    }

    #[test]
    fn double_steals_rebuild_both_runner_records_without_duplicating_batting_or_pitching() {
        let conn = fixture();
        conn.execute_batch(
            "ALTER TABLE player_game_running ADD COLUMN runs_scored INTEGER NOT NULL DEFAULT 0;
             DELETE FROM count WHERE game_id=1;
             DELETE FROM player_game_batting WHERE game_id=1;
             INSERT INTO count VALUES
                 (1,1,1,'Top',0,0),(1,2,1,'Top',0,0),(1,3,1,'Top',1,1),
                 (1,4,1,'Top',0,1),(1,5,1,'Top',0,2);
             INSERT INTO player_game_batting VALUES
                 (1,1,11,10,'Triple'),(1,2,12,10,'Walk'),(1,3,13,10,'Strikeout'),
                 (1,4,14,10,'Walk'),(1,5,15,10,'Take');
             INSERT INTO player_game_running VALUES
                 (1,3,1,'BaseSteal','Safe',12,NULL,12,NULL,0),
                 (1,3,2,'BaseSteal','Safe',11,NULL,12,NULL,1),
                 (1,5,1,'BaseSteal','Safe',14,NULL,14,NULL,0),
                 (1,5,2,'BaseSteal','Out',12,NULL,14,NULL,0);",
        ).unwrap();
        rebuild_in_transaction(&conn).unwrap();

        let batting = |player| conn.query_row(
            "SELECT pa,sb,cs,runs,rbi FROM game_batting_stat_cache WHERE game_id=1 AND player_id=?1",
            [player],
            |row| Ok((row.get::<_, u32>(0)?, row.get::<_, u32>(1)?, row.get::<_, u32>(2)?,
                      row.get::<_, u32>(3)?, row.get::<_, u32>(4)?)),
        ).unwrap();
        assert_eq!(batting(11), (1, 1, 0, 1, 0));
        assert_eq!(batting(12), (1, 1, 1, 0, 0));
        assert_eq!(batting(13), (1, 0, 0, 0, 0));
        assert_eq!(batting(14), (1, 0, 0, 0, 0));
        let pitching = conn.query_row(
            "SELECT outs,so,runs FROM game_pitching_stat_cache WHERE game_id=1 AND player_id=10",
            [],
            |row| Ok((row.get::<_, u32>(0)?, row.get::<_, u32>(1)?, row.get::<_, u32>(2)?)),
        ).unwrap();
        assert_eq!(pitching, (2, 1, 1));
    }

    #[test]
    fn rebuilt_batting_totals_use_saved_plays_and_defensive_lineups() {
        let conn = fixture();
        conn.execute_batch(
            "DELETE FROM count;
             DELETE FROM player_game_batting;
             INSERT INTO count(game_id,seq,inning_seq,inning_tb,point)
             VALUES (1,1,1,'Top',0),(1,2,1,'Top',0),(1,3,1,'Top',1),(1,4,1,'Top',0),
                    (1,5,1,'Top',0),(1,6,1,'Top',0),(1,7,1,'Bottom',0),(1,8,1,'Bottom',0);
             INSERT INTO player_game_batting VALUES
                    (1,1,11,10,'Walk'),(1,2,12,10,'Double'),(1,3,13,10,'Out'),
                    (1,4,14,10,'Single'),(1,5,15,10,'HitByPitch'),(1,8,17,18,'Strikeout');
             INSERT INTO player_game_running VALUES
                    (1,2,1,'BaseSteal','Safe',11,NULL,11,NULL),
                    (1,2,2,'GrounderPlay','Safe',12,NULL,12,11),
                    (1,3,1,'TagUp','Safe',11,NULL,12,NULL),
                    (1,4,1,'GrounderPlay','Safe',14,14,12,NULL),
                    (1,6,1,'BaseSteal','Out',14,15,14,NULL);
             INSERT INTO player_info VALUES (16,2),(17,1);
             INSERT INTO player_game_entry VALUES (1,16,'CF',1,8),(1,17,'CF',1,8),(1,17,'LF',3,8);
             INSERT INTO player_game_fielding VALUES (1,3,'Fumble','CF');",
        ).unwrap();
        rebuild_in_transaction(&conn).unwrap();

        let counts = |player, columns| {
            conn.query_row(&format!("SELECT {columns} FROM batting_stat_totals WHERE player_id=?1"),
                [player], |row| (0..row.as_ref().column_count()).map(|i| row.get::<_, u32>(i)).collect::<rusqlite::Result<Vec<_>>>()).unwrap()
        };
        assert_eq!(counts(11, "games,pa,ab,bb,runs,sb"), [1, 1, 0, 1, 1, 1]);
        assert_eq!(counts(12, "double,risp_hits,risp_ab"), [1, 1, 1]);
        assert_eq!(counts(13, "pa,ab,sf,rbi,risp_ab"), [1, 0, 1, 1, 0]);
        assert_eq!(counts(14, "single,rbi,risp_hits,risp_ab,cs"), [1, 0, 1, 1, 1]);
        assert_eq!(counts(15, "pa,ab,hbp"), [1, 0, 1]);
        assert_eq!(counts(16, "games,pa,errors"), [1, 0, 1]);
        assert_eq!(counts(17, "games,ab,so,risp_ab,errors"), [1, 1, 1, 0, 0]);
    }

    #[test]
    fn version_four_batting_cache_is_backfilled_after_schema_upgrade() {
        let conn = Connection::open_in_memory().unwrap();
        seed(&conn);
        conn.execute_batch(
            "CREATE TABLE stat_cache_state(id INTEGER PRIMARY KEY,version INTEGER,ready INTEGER);
             INSERT INTO stat_cache_state VALUES(1,4,1);
             CREATE TABLE game_batting_stat_cache(game_id INTEGER,player_id INTEGER,ab INTEGER,
                 single INTEGER,double INTEGER,triple INTEGER,homerun INTEGER,rbi INTEGER,
                 PRIMARY KEY(game_id,player_id));
             CREATE TABLE batting_stat_totals(player_id INTEGER PRIMARY KEY,ab INTEGER,
                 single INTEGER,double INTEGER,triple INTEGER,homerun INTEGER,rbi INTEGER);
             INSERT INTO batting_stat_totals VALUES(1,99,0,0,0,0,0);",
        ).unwrap();
        assert!(!is_ready(&conn).unwrap());
        ensure_schema(&conn).unwrap();
        rebuild_in_transaction(&conn).unwrap();
        assert!(is_ready(&conn).unwrap());
        assert_eq!(
            conn.query_row("SELECT ab,pa,games FROM batting_stat_totals WHERE player_id=1", [],
                |row| Ok((row.get::<_, u32>(0)?, row.get::<_, u32>(1)?, row.get::<_, u32>(2)?))).unwrap(),
            (3, 3, 2),
        );
    }

    #[test]
    fn version_five_pitching_cache_rebuilds_outs_and_runner_responsibility() {
        let conn = fixture();
        conn.execute_batch(
            "DROP TABLE game_pitching_stat_cache;
             DROP TABLE pitching_stat_totals;
             CREATE TABLE game_pitching_stat_cache(game_id INTEGER,player_id INTEGER,innings INTEGER);
             CREATE TABLE pitching_stat_totals(player_id INTEGER PRIMARY KEY,innings INTEGER);
             INSERT INTO pitching_stat_totals VALUES(10,99);
             UPDATE stat_cache_state SET version=5,ready=1;
             DELETE FROM count WHERE game_id=1;
             DELETE FROM player_game_batting WHERE game_id=1;
             DELETE FROM player_game_pitching WHERE game_id=1;
             WITH RECURSIVE inning(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM inning WHERE n<6)
             INSERT INTO count VALUES
                (1,7,7,'Top',0,1),(1,8,7,'Top',0,1),(1,9,7,'Top',2,1),
                (1,10,7,'Top',0,1),(1,11,7,'Top',0,1),(1,12,7,'Top',0,2),
                (1,13,1,'Bottom',0,3)
             UNION ALL SELECT 1,n,n,'Top',0,3 FROM inning;
             INSERT INTO player_game_pitching(game_id,count_seq,pitcher_id)
                SELECT game_id,seq,CASE WHEN seq<9 THEN 10 WHEN seq<13 THEN 20 ELSE 30 END
                FROM count WHERE game_id=1;
             UPDATE player_game_pitching SET actual_location_x=4 WHERE game_id=1 AND count_seq=11;
             INSERT INTO player_game_batting VALUES
                (1,8,11,10,'Walk'),(1,9,12,20,'HomeRun'),(1,10,13,20,'HitByPitch'),
                (1,11,14,20,'Walk'),(1,12,15,20,'Strikeout');
             DELETE FROM player_game_pitching_decision WHERE game_id=1;
             INSERT INTO player_game_pitching_decision VALUES(1,20,'Win');",
        ).unwrap();
        assert!(!is_ready(&conn).unwrap());
        ensure_schema(&conn).unwrap();
        rebuild_in_transaction(&conn).unwrap();

        let counts = |player, columns| {
            conn.query_row(
                &format!("SELECT {columns} FROM game_pitching_stat_cache WHERE game_id=1 AND player_id=?1"),
                [player],
                |row| (0..row.as_ref().column_count()).map(|i| row.get::<_, u32>(i)).collect::<rusqlite::Result<Vec<_>>>(),
            ).unwrap()
        };
        assert_eq!(counts(10, "starts,outs,complete_games,quality_starts,bb,runs,earned_runs"), [1, 19, 0, 1, 1, 1, 1]);
        assert_eq!(counts(20, "starts,outs,relief_wins,hits,home_runs,so,bb,hbp,wild_pitches,runs"), [0, 1, 1, 1, 1, 1, 1, 1, 0, 1]);
        assert_eq!(counts(30, "starts,complete_games,shutouts"), [1, 1, 1]);
        assert!(is_ready(&conn).unwrap());

        conn.execute("INSERT INTO player_game_fielding VALUES(1,7,'Fumble','CF')", []).unwrap();
        // Classify each pitcher's run as uncertain, including the inherited runner.
        // The starter still has a QS because his maximum possible earned runs is one.
        refresh_game(&conn, 1).unwrap();
        assert_eq!(counts(10, "earned_runs,unclassified_runs,quality_starts"), [0, 1, 1]);
        assert_eq!(counts(20, "earned_runs,unclassified_runs"), [0, 1]);
    }

    #[test]
    fn fielding_errors_classify_runs_as_unearned_instead_of_uncertain() {
        let conn = fixture();
        super::super::fielding_scoring::ensure_schema(&conn).unwrap();
        conn.execute_batch(
            r#"DELETE FROM count;
               DELETE FROM player_game_batting;
               DELETE FROM player_game_pitching;
               DELETE FROM player_game_pitching_decision;
               INSERT INTO player_info VALUES (10,1),(11,1),(12,1),(13,1),(14,1),(20,1);
               INSERT INTO player_game_entry VALUES (1,20,'SS',1,0);
               INSERT INTO count VALUES
                   (1,1,1,'Top',0,0),(1,2,1,'Top',0,0),(1,3,1,'Top',0,0),(1,4,1,'Top',1,0);
               INSERT INTO player_game_pitching(game_id,count_seq,pitcher_id) VALUES
                   (1,1,10),(1,2,10),(1,3,10),(1,4,10);
               INSERT INTO player_game_batting(game_id,count_seq,batter_id,pitcher_id,result,fielding_misplays) VALUES
                   (1,1,11,10,'Walk',NULL),
                   (1,2,12,10,'Walk',NULL),
                   (1,3,13,10,'Walk',NULL),
                   (1,4,14,10,'ReachedOnError',
                    '[{"fielder_id":20,"position":"SS","kind":"Fumble","error":{"missed_outs":[14],"additional_advances":[{"runner_id":11,"ordinary_base":"Third","actual_base":"Home"}],"runs_scored_on_error":1}}]');
               INSERT INTO player_game_running VALUES
                   (1,4,1,'GrounderPlay','Safe',14,14,13,12);"#,
        )
        .unwrap();
        rebuild_in_transaction(&conn).unwrap();
        let counts = |columns| {
            conn.query_row(
                &format!(
                    "SELECT {columns} FROM game_pitching_stat_cache WHERE game_id=1 AND player_id=10"
                ),
                [],
                |row| {
                    (0..row.as_ref().column_count())
                        .map(|i| row.get::<_, u32>(i))
                        .collect::<rusqlite::Result<Vec<_>>>()
                },
            )
            .unwrap()
        };
        // The run driven in by the error is unearned, never uncertain, so the
        // earned-run total stays calculated instead of blanking out.
        assert_eq!(counts("runs,earned_runs,unclassified_runs"), [1, 0, 0]);
    }

    #[test]
    fn passed_balls_charge_runs_as_unearned_instead_of_uncertain() {
        let conn = fixture();
        super::batting_stat_cache::ensure_pitch_outcome_columns(&conn).unwrap();
        conn.execute_batch(
            r#"DELETE FROM count;
               DELETE FROM player_game_batting;
               DELETE FROM player_game_pitching;
               DELETE FROM player_game_pitching_decision;
               INSERT INTO player_info VALUES (10,1),(11,1),(12,1),(13,1),(14,1);
               INSERT INTO count VALUES
                   (1,1,1,'Top',0,0),(1,2,1,'Top',0,0),(1,3,1,'Top',0,0),(1,4,1,'Top',1,0);
               INSERT INTO player_game_pitching(game_id,count_seq,pitcher_id) VALUES
                   (1,1,10),(1,2,10),(1,3,10),(1,4,10);
               INSERT INTO player_game_batting(game_id,count_seq,batter_id,pitcher_id,result,catcher_passed_ball) VALUES
                   (1,1,11,10,'Walk',NULL),
                   (1,2,12,10,'Walk',NULL),
                   (1,3,13,10,'Walk',NULL),
                   (1,4,14,10,'WildPitch',1);"#,
        )
        .unwrap();
        rebuild_in_transaction(&conn).unwrap();
        let counts = |columns| {
            conn.query_row(
                &format!(
                    "SELECT {columns} FROM game_pitching_stat_cache WHERE game_id=1 AND player_id=10"
                ),
                [],
                |row| {
                    (0..row.as_ref().column_count())
                        .map(|i| row.get::<_, u32>(i))
                        .collect::<rusqlite::Result<Vec<_>>>()
                },
            )
            .unwrap()
        };
        // The run driven in by the passed ball is unearned, never uncertain.
        assert_eq!(counts("runs,earned_runs,unclassified_runs"), [1, 0, 0]);
    }

    #[test]
    fn version_six_wild_pitch_totals_rebuild_using_runner_advancement() {
        let conn = fixture();
        conn.execute_batch(
            "DELETE FROM count;
             DELETE FROM player_game_batting;
             DELETE FROM player_game_pitching;
             INSERT INTO count VALUES
                (1,1,1,'Top',0,0),(1,2,1,'Top',0,0),(1,3,1,'Top',0,0),
                (1,4,2,'Top',0,0),(1,5,2,'Top',0,0),
                (1,6,3,'Top',0,0),(1,7,3,'Top',0,0),(1,8,3,'Top',0,0),
                (1,9,4,'Top',0,0),(1,10,4,'Top',0,0);
             INSERT INTO player_game_batting VALUES
                (1,1,11,10,'WildPitch'),(1,2,11,10,'Walk'),(1,3,12,10,'WildPitch'),
                (1,4,13,10,'Walk'),(1,5,14,10,'Walk'),
                (1,6,15,10,'Walk'),(1,7,16,10,'WildPitch'),(1,8,16,10,'Walk'),
                (1,9,17,10,'Walk'),(1,10,18,10,'Strikeout');
             INSERT INTO player_game_pitching(game_id,count_seq,pitcher_id,actual_location_y)
                SELECT 1,seq,10,CASE WHEN seq IN (1,3,5,7,8,9) THEN -2.4 ELSE 0 END
                FROM count;",
        )
        .unwrap();
        refresh_game(&conn, 1).unwrap();
        let counts = || {
            conn.query_row(
                "SELECT wild_pitches,bb,runs,so FROM pitching_stat_totals WHERE player_id=10",
                [],
                |row| {
                    Ok((
                        row.get::<_, u32>(0)?, row.get::<_, u32>(1)?,
                        row.get::<_, u32>(2)?, row.get::<_, u32>(3)?,
                    ))
                },
            )
            .unwrap()
        };
        // 3 and 7 advance a runner; ball four at 8 advances a non-forced runner.
        assert_eq!(counts(), (3, 6, 0, 1));

        conn.execute_batch(
            "UPDATE stat_cache_state SET version=6,ready=1;
             UPDATE game_pitching_stat_cache SET wild_pitches=6;
             UPDATE pitching_stat_totals SET wild_pitches=6;",
        )
        .unwrap();
        assert!(!is_ready(&conn).unwrap());
        rebuild_in_transaction(&conn).unwrap();
        assert!(is_ready(&conn).unwrap());
        assert_eq!(counts(), (3, 6, 0, 1));
    }

    #[test]
    fn balks_charge_the_acting_pitcher_and_the_run_follows_the_inherited_runner() {
        let conn = fixture();
        conn.execute_batch(
            "DELETE FROM count WHERE game_id=1;
             DELETE FROM player_game_pitching WHERE game_id=1;
             DELETE FROM player_game_batting WHERE game_id=1;
             INSERT INTO count VALUES
                (1,1,1,'Top',0,0),(1,2,1,'Top',1,0),(1,3,1,'Top',0,0),(1,4,1,'Top',0,0);
             INSERT INTO player_game_batting VALUES
                (1,1,11,10,'Triple'),(1,2,12,20,'BalkNoStop'),
                (1,3,12,20,'Walk'),(1,4,13,20,'BalkInterruptedDelivery');
             INSERT INTO player_game_pitching(game_id,count_seq,pitcher_id)
                VALUES (1,1,10),(1,3,20);
             INSERT INTO player_game_running VALUES
                (1,1,1,'GrounderPlay','Safe',NULL,NULL,NULL,11),
                (1,2,1,'Balk','Safe',NULL,NULL,NULL,NULL),
                (1,4,1,'Balk','Safe',NULL,NULL,12,NULL);",
        ).unwrap();
        refresh_game(&conn, 1).unwrap();
        for (id, expected) in [(10, (0, 1, 1)), (20, (2, 0, 0))] {
            let row = conn.query_row(
                "SELECT balks,runs,earned_runs FROM pitching_stat_totals WHERE player_id=?1",
                [id],
                |row| Ok((row.get::<_, u32>(0)?, row.get::<_, u32>(1)?, row.get::<_, u32>(2)?)),
            ).unwrap();
            assert_eq!(row, expected);
        }
        let (pa, rbi): (u32, u32) = conn.query_row(
            "SELECT pa,rbi FROM batting_stat_totals WHERE player_id=12",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).unwrap();
        assert_eq!((pa, rbi), (1, 0));
        assert_eq!(
            conn.query_row("SELECT runs FROM batting_stat_totals WHERE player_id=11", [], |row| {
                row.get::<_, u32>(0)
            }).unwrap(),
            1,
        );
    }

    #[test]
    fn blocked_ball_four_is_rebuilt_as_an_ordinary_walk() {
        let conn = fixture();
        super::batting_stat_cache::ensure_pitch_outcome_columns(&conn).unwrap();
        super::batting_stat_cache::ensure_pitch_outcome_columns(&conn).unwrap();
        conn.execute_batch(
            "DELETE FROM count;
             DELETE FROM player_game_batting;
             DELETE FROM player_game_pitching;
             INSERT INTO count VALUES
                (1,1,1,'Top',0,0),(1,2,1,'Top',0,0),(1,3,1,'Top',0,0);
             INSERT INTO player_game_batting(game_id,count_seq,batter_id,pitcher_id,result,catcher_blocked,catcher_passed_ball) VALUES
                (1,1,11,10,'Double',NULL,NULL),(1,2,12,10,'Walk',1,NULL),
                (1,3,13,10,'WildPitch',0,1);
             INSERT INTO player_game_pitching(game_id,count_seq,pitcher_id,actual_location_y)
                VALUES (1,1,10,0),(1,2,10,-2.5),(1,3,10,-2.5);",
        ).unwrap();
        rebuild_in_transaction(&conn).unwrap();
        let totals = conn.query_row(
            "SELECT bb,wild_pitches,runs FROM pitching_stat_totals WHERE player_id=10",
            [],
            |r| Ok((r.get::<_, u32>(0)?, r.get::<_, u32>(1)?, r.get::<_, u32>(2)?)),
        ).unwrap();
        assert_eq!(totals, (1, 0, 0));
        conn.execute("UPDATE player_game_batting SET catcher_passed_ball=NULL WHERE count_seq=3", []).unwrap();
        rebuild_in_transaction(&conn).unwrap();
        assert_eq!(conn.query_row(
            "SELECT wild_pitches FROM pitching_stat_totals WHERE player_id=10",
            [], |r| r.get::<_, u32>(0),
        ).unwrap(), 1);
    }

    #[test]
    fn failed_cache_update_rolls_back_logs_and_previous_cache() {
        let mut conn=fixture();refresh_game(&conn,1).unwrap();
        conn.execute_batch("CREATE TRIGGER reject_cache BEFORE INSERT ON game_pitching_stat_cache BEGIN SELECT RAISE(ABORT,'test rejection');END;").unwrap();
        {
            let tx=conn.transaction().unwrap();
            tx.execute("INSERT INTO player_game_batting VALUES(1,3,1,10,'HomeRun')",[]).unwrap();
            assert!(refresh_game(&tx,1).is_err());
        }
        assert_eq!(conn.query_row("SELECT COUNT(*) FROM player_game_batting WHERE game_id=1",[],|r|r.get::<_,i64>(0)).unwrap(),2);
        assert_eq!(conn.query_row("SELECT ab FROM batting_stat_totals WHERE player_id=1",[],|r|r.get::<_,i64>(0)).unwrap(),2);
        assert_eq!(conn.query_row("SELECT COUNT(*) FROM game_pitching_stat_cache",[],|r|r.get::<_,i64>(0)).unwrap(),1);
    }
    #[test]
    fn backfill_and_reset_cover_all_derived_tables() {
        let conn=fixture();rebuild_in_transaction(&conn).unwrap();
        assert_eq!(conn.query_row("SELECT ab FROM batting_stat_totals",[],|r|r.get::<_,i64>(0)).unwrap(),3);
        clear(&conn).unwrap();
        for table in ["game_batting_stat_cache","game_pitching_stat_cache","batting_stat_totals","pitching_stat_totals","game_team_stat_cache","team_stat_totals"] {
            assert_eq!(conn.query_row(&format!("SELECT COUNT(*) FROM {table}"),[],|r|r.get::<_,i64>(0)).unwrap(),0);
        }
    }
    fn file_db() -> (DbClient, std::path::PathBuf) {
        let path = std::env::temp_dir().join(format!("saberbb-cache-lock-{}-{}.db", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let pool = deadpool::managed::Pool::builder(crate::repositories::db::SqliteManager::from_path(path.clone()))
            .max_size(8).build().unwrap();
        let db = DbClient { db: crate::repositories::db::SqlDb::from_pool(pool) };
        let conn = db.get_conn().unwrap();
        assert_eq!(conn.query_row("PRAGMA busy_timeout", [], |r| r.get::<_, i64>(0)).unwrap(), 30_000);
        seed(&conn);
        drop(conn);
        (db, path)
    }
    #[test]
    fn existing_logs_backfill_once_under_concurrent_requests_without_new_games() {
        let (db, path) = file_db();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        let workers: Vec<_> = (0..8).map(|_| {
            let db = db.clone(); let barrier = barrier.clone();
            std::thread::spawn(move || { barrier.wait(); ensure_ready(&db).unwrap(); })
        }).collect();
        for worker in workers { worker.join().unwrap(); }
        let conn = db.get_conn().unwrap();
        assert!(is_ready(&conn).unwrap());
        assert_eq!(conn.query_row("SELECT ab FROM batting_stat_totals WHERE player_id=1", [], |r| r.get::<_,i64>(0)).unwrap(), 3);
        assert_eq!(conn.query_row("SELECT COUNT(*) FROM game_pitching_stat_cache", [], |r| r.get::<_,i64>(0)).unwrap(), 2);
        drop(conn); drop(db); std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn cold_request_waits_for_active_backfill_instead_of_sqlite_timeout() {
        let (db, path) = file_db();
        // Emulate a long-running first initializer. A following resource must wait
        // at the process gate rather than time out trying BEGIN IMMEDIATE again.
        let build = CACHE_BUILD.lock().unwrap_or_else(|p| p.into_inner());
        let mut conn = db.get_conn().unwrap();
        ensure_schema(&conn).unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).unwrap();
        let (send, receive) = std::sync::mpsc::channel();
        let waiting_db = db.clone();
        let worker = std::thread::spawn(move || {
            waiting_db.get_conn().unwrap().busy_timeout(std::time::Duration::from_millis(10)).unwrap();
            send.send(ensure_ready(&waiting_db)).unwrap();
        });
        let premature = receive.recv_timeout(std::time::Duration::from_millis(150));
        rebuild_in_transaction(&tx).unwrap(); tx.commit().unwrap();
        drop(build);
        assert!(matches!(premature, Err(std::sync::mpsc::RecvTimeoutError::Timeout)), "initializer must wait for the current builder");
        receive.recv_timeout(std::time::Duration::from_secs(5)).unwrap().unwrap();
        worker.join().unwrap();
        drop(conn); drop(db); std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn no_played_games_returns_empty_ready_cache() {
        let (db, path) = file_db();
        db.get_conn().unwrap().execute_batch("DELETE FROM player_game_batting; DELETE FROM player_game_pitching; DELETE FROM player_game_pitching_decision; DELETE FROM count; DELETE FROM game;").unwrap();
        ensure_ready(&db).unwrap();
        let conn = db.get_conn().unwrap();
        assert!(is_ready(&conn).unwrap());
        for table in ["batting_stat_totals", "pitching_stat_totals"] {
            assert_eq!(conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get::<_,i64>(0)).unwrap(), 0);
        }
        drop(conn); drop(db); std::fs::remove_file(path).unwrap();
    }

}
