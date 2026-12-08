use crate::domain::shared::{
    game::{GameResult, GameSchedule},
    injury::PlayerInjury,
};
use chrono::NaiveDate;
use rusqlite::{Connection, Result, Row, params};
use serde::Serialize;
use std::collections::BTreeMap;

const SCHEMA: &str = include_str!("../../migrations/ddl/game_player_injury_table.sql");

fn exists(conn: &Connection) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='game_player_injury')",
        [],
        |row| row.get(0),
    )
}

pub(super) fn record_game(conn: &Connection, game: &GameResult) -> Result<()> {
    if game.injuries.is_empty() && !exists(conn)? {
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

fn read_injury(row: &Row<'_>) -> Result<PlayerInjury> {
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

pub(super) fn load_before_game(
    conn: &Connection,
    game: &GameSchedule,
) -> Result<BTreeMap<i64, PlayerInjury>> {
    if !exists(conn)? {
        return Ok(BTreeMap::new());
    }
    let mut stmt = conn.prepare_cached(
        "SELECT i.player_id,i.region,i.severity,i.injured_on,i.eligible_on
         FROM game_player_injury i JOIN game g ON g.id=i.game_id
         JOIN player_info p ON p.id=i.player_id
         WHERE p.team_id IN (?1,?2) AND i.eligible_on>?3
           AND (i.injured_on,COALESCE(g.seq,0),g.id)<(?3,?4,?5)
         ORDER BY i.injured_on,COALESCE(g.seq,0),g.id",
    )?;
    stmt.query_map(
        params![
            game.away_team.id,
            game.home_team.id,
            game.planned_date,
            game.seq,
            game.id
        ],
        read_injury,
    )?
    .map(|injury| injury.map(|injury| (injury.player_id, injury)))
    .collect()
}

#[derive(Serialize)]
pub struct InjuryStatus {
    pub game_id: u32,
    #[serde(flatten)]
    pub injury: PlayerInjury,
    pub recovery_progress: f64,
    pub active: bool,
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
        && exists(conn)?
    {
        let mut stmt = conn.prepare(
            "SELECT i.player_id,i.region,i.severity,i.injured_on,i.eligible_on,i.game_id
             FROM game_player_injury i JOIN game g ON g.id=i.game_id
             ORDER BY i.injured_on DESC,i.game_id DESC,i.player_id",
        )?;
        injuries = stmt
            .query_map([], |row| {
                let injury = read_injury(row)?;
                Ok(InjuryStatus {
                    game_id: row.get(5)?,
                    recovery_progress: injury.recovery_progress(date),
                    active: injury.is_active_on(date),
                    injury,
                })
            })?
            .collect::<Result<_>>()?;
    }
    Ok(InjuryReport { as_of, injuries })
}

pub fn clear(conn: &Connection) -> Result<()> {
    if exists(conn)? {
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
        assert_eq!(load_before_game(&conn, &next).unwrap()[&2], injury);
        next.id = 1;
        next.seq = 1;
        assert!(load_before_game(&conn, &next).unwrap().is_empty());
        next.planned_date = injury.eligible_on;
        assert!(load_before_game(&conn, &next).unwrap().is_empty());
        assert!(report(&conn).unwrap().injuries[0].active);
        game.injuries.clear();
        record_game(&conn, &game).unwrap();
        assert!(report(&conn).unwrap().injuries.is_empty());
    }
}
