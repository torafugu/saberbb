use crate::domain::shared::{
    game::{GameResult, GameSchedule},
    injury::{InjuryAvailability, InjuryHistory, PlayerInjury},
};
use chrono::NaiveDate;
use rusqlite::{Connection, Result, Row, params};
use serde::Serialize;
use std::collections::BTreeSet;

const SCHEMA: &str = include_str!("../../migrations/ddl/game_player_injury_table.sql");

fn table_exists(conn: &Connection, table: &str) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1)",
        [table],
        |row| row.get(0),
    )
}

pub(super) fn record_game(conn: &Connection, game: &GameResult) -> Result<()> {
    if game.injuries.is_empty() && !table_exists(conn, "game_player_injury")? {
        return Ok(());
    }
    conn.execute_batch(SCHEMA)?;
    conn.execute("DELETE FROM game_player_injury WHERE game_id=?1", [game.id])?;
    let mut insert = conn.prepare_cached(
        "INSERT INTO game_player_injury
         (game_id, player_id, region, severity, injured_on, eligible_on)
         VALUES (?1,?2,?3,?4,?5,?6)",
    )?;
    for injury in &game.injuries {
        insert.execute(params![
            game.id,
            injury.player_id,
            injury.region.as_ref(),
            injury.severity.as_ref(),
            injury.injured_on,
            injury.eligible_on
        ])?;
    }
    Ok(())
}

pub(super) fn read_injury(row: &Row<'_>) -> Result<PlayerInjury> {
    let region: String = row.get(1)?;
    let severity: String = row.get(2)?;
    Ok(PlayerInjury {
        player_id: row.get(0)?,
        region: region.parse().map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                1,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })?,
        severity: severity.parse().map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                2,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })?,
        injured_on: row.get(3)?,
        eligible_on: row.get(4)?,
    })
}

pub(crate) fn active_for_team(
    conn: &Connection,
    team: u16,
    date: NaiveDate,
) -> Result<Vec<PlayerInjury>> {
    if !table_exists(conn, "game_player_injury")? {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare(
        "WITH ranked AS (
             SELECT i.*, ROW_NUMBER() OVER (
                 PARTITION BY i.player_id,i.region
                 ORDER BY i.injured_on DESC,COALESCE(g.seq,0) DESC,i.game_id DESC
             ) AS rn
             FROM game_player_injury i JOIN player_info p ON p.id=i.player_id
             JOIN game g ON g.id=i.game_id
             WHERE p.team_id=?1 AND i.injured_on<=?2
         )
         SELECT player_id,region,severity,injured_on,eligible_on FROM ranked
         WHERE rn=1 AND eligible_on>?2 ORDER BY player_id,eligible_on,region",
    )?;
    stmt.query_map(params![team, date], read_injury)?.collect()
}

// Keep game first: SQLite can otherwise scan the entire player index to
// satisfy GROUP BY. The slot bound includes earlier games of a doubleheader.
// Within a player preserve the original workload insertion order for REAL sums.
fn workload_sql(table: &str, workloads: &str) -> String {
    format!(
        "SELECT w.player_id,{workloads} FROM (
             SELECT w.* FROM game g
             CROSS JOIN {table} w ON w.game_id=g.id
             CROSS JOIN player_info p ON p.id=w.player_id
             WHERE g.actual_date >= date(?3,'-365 days')
               AND (g.actual_date,COALESCE(g.seq,0),g.id)<(?3,?4,?5)
               AND p.team_id IN (?1,?2)
             ORDER BY w.rowid
         ) w GROUP BY w.player_id"
    )
}

pub(super) fn load_before_game(conn: &Connection, game: &GameSchedule) -> Result<InjuryHistory> {
    let mut history = InjuryHistory::new();
    let args = params![
        game.away_team.id,
        game.home_team.id,
        game.planned_date,
        game.seq,
        game.id
    ];
    if table_exists(conn, "game_player_injury")? {
        let mut stmt = conn.prepare_cached(
            "SELECT i.player_id,i.region,i.severity,i.injured_on,i.eligible_on
             FROM game_player_injury i JOIN game g ON g.id=i.game_id
             JOIN player_info p ON p.id=i.player_id
             WHERE p.team_id IN (?1,?2)
               AND (i.injured_on >= date(?3,'-1095 days') OR i.eligible_on > ?3)
               AND (i.injured_on,COALESCE(g.seq,0),g.id)<(?3,?4,?5)
             ORDER BY i.injured_on,COALESCE(g.seq,0),g.id",
        )?;
        for injury in stmt.query_map(args, read_injury)? {
            let injury = injury?;
            history
                .entry(injury.player_id)
                .or_default()
                .record(injury, game.planned_date);
        }
    }
    for (table, workloads) in [
        (
            "game_pitcher_workload",
            "SUM(w.pitches) / 100.0,0.0,0.0,0.0",
        ),
        (
            "game_position_player_workload",
            "0.0,SUM(w.fielding),SUM(w.running),SUM(w.batting)",
        ),
    ] {
        if !table_exists(conn, table)? {
            continue;
        }
        let mut stmt = conn.prepare_cached(&workload_sql(table, workloads))?;
        let mut rows = stmt.query(args)?;
        while let Some(row) = rows.next()? {
            let player_id = row.get(0)?;
            let work = &mut history.entry(player_id).or_default().workload;
            work.pitching += row.get::<_, f64>(1)?;
            work.fielding += row.get::<_, f64>(2)?;
            work.running += row.get::<_, f64>(3)?;
            work.batting += row.get::<_, f64>(4)?;
        }
    }
    Ok(history)
}

#[derive(Serialize)]
pub struct InjuryStatus {
    pub game_id: u32,
    #[serde(flatten)]
    pub injury: PlayerInjury,
    pub recovery_progress: f64,
    pub playable_on: NaiveDate,
    pub active: bool,
    pub availability: Option<InjuryAvailability>,
    pub superseded: bool,
}

#[derive(Serialize)]
pub struct InjuryReport {
    pub as_of: Option<NaiveDate>,
    pub injuries: Vec<InjuryStatus>,
}

pub fn report(conn: &Connection) -> Result<InjuryReport> {
    let as_of = conn.query_row(
        "SELECT MAX(actual_date) FROM game WHERE actual_date!='1900-01-01'",
        [],
        |row| row.get(0),
    )?;
    let mut injuries = Vec::new();
    if let Some(date) = as_of
        && table_exists(conn, "game_player_injury")?
    {
        let mut stmt = conn.prepare(
            "SELECT i.player_id,i.region,i.severity,i.injured_on,i.eligible_on,i.game_id
             FROM game_player_injury i JOIN game g ON g.id=i.game_id
             ORDER BY i.injured_on DESC,COALESCE(g.seq,0) DESC,i.game_id DESC,i.player_id",
        )?;
        let mut latest_regions = BTreeSet::new();
        injuries = stmt
            .query_map([], |row| {
                let injury = read_injury(row)?;
                let latest = latest_regions.insert((injury.player_id, injury.region));
                let recovering = injury.is_active_on(date);
                let superseded = recovering && !latest;
                Ok(InjuryStatus {
                    game_id: row.get(5)?,
                    recovery_progress: injury.recovery_progress(date),
                    playable_on: injury.playable_on(),
                    active: latest && recovering,
                    availability: (!superseded).then(|| injury.availability(date)),
                    superseded,
                    injury,
                })
            })?
            .collect::<Result<_>>()?;
    }
    Ok(InjuryReport { as_of, injuries })
}

pub fn clear(conn: &Connection) -> Result<()> {
    if table_exists(conn, "game_player_injury")? {
        conn.execute("DELETE FROM game_player_injury", [])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::shared::injury::{InjuryRegion, InjurySeverity};
    use crate::domain::test_support::game_schedule;
    use chrono::Days;

    #[test]
    fn annual_load_uses_date_range_and_respects_slot_and_current_team() -> Result<()> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(include_str!("../../migrations/ddl/game_table.sql"))?;
        conn.execute_batch(include_str!(
            "../../migrations/ddl/game_pitcher_workload_table.sql"
        ))?;
        conn.execute_batch(include_str!(
            "../../migrations/ddl/game_position_player_workload_table.sql"
        ))?;
        conn.execute_batch(
            "CREATE TABLE player_info(id INTEGER PRIMARY KEY, team_id INTEGER);
             INSERT INTO player_info VALUES(1,1),(2,2),(3,3);
             DROP INDEX game_actual_date_seq;",
        )?;
        conn.execute_batch(include_str!("../../migrations/upgrades/season_indexes.sql"))?;
        let mut game = game_schedule();
        game.id = 5;
        game.seq = 2;
        let date = game.planned_date;
        for (id, days, seq) in [
            (1, 366, 1),
            (2, 365, 1),
            (3, 0, 1),
            (4, 0, 2),
            (5, 0, 2),
            (6, 0, 2),
            (7, 0, 3),
        ] {
            conn.execute(
                "INSERT INTO game(id,seq,planned_date,actual_date,home_team_id,away_team_id,game_type)
                 VALUES(?1,?2,?3,?3,1,2,'Regular')",
                params![id,seq,date-Days::new(days)],
            )?;
            conn.execute(
                "INSERT INTO game_pitcher_workload(game_id,player_id,pitches,reference_pitches)
                          VALUES(?1,1,?1,100),(?1,3,?1,100)",
                [id],
            )?;
            conn.execute(
                "INSERT INTO game_position_player_workload VALUES(?1,2,?1,2*?1,3*?1)",
                [id],
            )?;
        }
        let result = load_before_game(&conn, &game)?;
        assert_eq!(result.len(), 2);
        assert_eq!(result[&1].workload.pitching, 0.09);
        let f = &result[&2].workload;
        assert_eq!((f.fielding, f.running, f.batting), (9., 18., 27.));
        for table in ["game_pitcher_workload", "game_position_player_workload"] {
            let sql = format!("EXPLAIN QUERY PLAN {}", workload_sql(table, "COUNT(*)"));
            let plan = conn
                .prepare(&sql)?
                .query_map(params![1, 2, date, game.seq, game.id], |r| {
                    r.get::<_, String>(3)
                })?
                .collect::<Result<Vec<_>>>()?;
            assert!(
                plan.iter()
                    .any(|line| line.contains("SEARCH g") && line.contains("game_actual_date_seq")),
                "{plan:?}"
            );
            assert!(
                plan.iter()
                    .any(|line| line.contains("SEARCH w") && line.contains("game_id=?")),
                "{plan:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn injury_repository_round_trips_history_and_respects_game_order_and_return_date() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE game(id INTEGER, seq INTEGER, actual_date TEXT);
             CREATE TABLE player_info(id INTEGER, team_id INTEGER);",
        )
        .unwrap();
        let mut next = game_schedule();
        next.id = 2;
        next.seq = 2;
        let date = next.planned_date;
        conn.execute("INSERT INTO game VALUES(1,1,?1)", [date])
            .unwrap();
        conn.execute("INSERT INTO player_info VALUES (2,?1)", [next.away_team.id])
            .unwrap();
        assert!(load_before_game(&conn, &next).unwrap().is_empty());

        let mut game = GameResult::new(1, date, &[], &[]);
        let injury = PlayerInjury {
            player_id: 2,
            region: InjuryRegion::Elbow,
            severity: InjurySeverity::Moderate,
            injured_on: date,
            eligible_on: date + Days::new(8),
        };
        game.injuries.push(injury.clone());
        record_game(&conn, &game).unwrap();
        let team = next.away_team.id;
        assert_eq!(
            active_for_team(&conn, team, date).unwrap(),
            vec![injury.clone()]
        );
        assert!(
            active_for_team(&conn, team, injury.eligible_on)
                .unwrap()
                .is_empty()
        );
        assert!(
            active_for_team(&conn, team, date - Days::new(1))
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            load_before_game(&conn, &next).unwrap()[&2].active[&InjuryRegion::Elbow],
            injury
        );
        next.id = 1;
        next.seq = 1;
        assert!(load_before_game(&conn, &next).unwrap().is_empty());
        next.planned_date = injury.eligible_on;
        assert!(
            load_before_game(&conn, &next).unwrap()[&2]
                .active
                .is_empty()
        );
        assert!(report(&conn).unwrap().injuries[0].active);
        conn.execute_batch(include_str!(
            "../../migrations/ddl/game_pitcher_workload_table.sql"
        ))
        .unwrap();
        conn.execute(
            "INSERT INTO game_pitcher_workload VALUES (1,2,100,0,90.0)",
            [],
        )
        .unwrap();
        let history = load_before_game(&conn, &next).unwrap();
        assert_eq!(history[&2].workload.pitching, 1.0);

        game.injuries.clear();
        record_game(&conn, &game).unwrap();
        assert!(report(&conn).unwrap().injuries.is_empty());
    }
}
