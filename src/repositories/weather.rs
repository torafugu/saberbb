use super::fielding_scoring::has_column;
use crate::domain::shared::game::Weather;
use chrono::{Days, NaiveDate};
use rusqlite::{Connection, Result, TransactionBehavior, params};

pub(crate) fn upgrade(conn: &mut Connection) -> Result<()> {
    if !has_column(conn, "game", "id")? || has_column(conn, "game", "weather")? {
        return Ok(());
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if !has_column(&tx, "game", "weather")? {
        tx.execute_batch(
            "ALTER TABLE game ADD COLUMN weather TEXT
             CHECK (weather IN ('Sunny','Cloudy','Rain','Indoor'));
             ALTER TABLE game ADD COLUMN makeup_for INTEGER;
             CREATE UNIQUE INDEX game_makeup_for ON game(makeup_for) WHERE makeup_for IS NOT NULL;",
        )?;
    }
    tx.commit()
}

/// Diagnostics can read snapshots taken before the weather column existed.
pub(crate) fn column(conn: &Connection) -> Result<&'static str> {
    Ok(if has_column(conn, "game", "weather")? {
        "g.weather"
    } else {
        "NULL"
    })
}

/// The forecast and any replacement fixture commit together. Reopening a
/// partially processed round must neither reroll nor duplicate a game.
pub(crate) fn record(conn: &mut Connection, id: u32, forecast: Weather) -> anyhow::Result<Weather> {
    Ok(record_batch(conn, &[(id, forecast)])?[0])
}

pub(crate) fn record_batch(
    conn: &mut Connection,
    forecasts: &[(u32, Weather)],
) -> anyhow::Result<Vec<Weather>> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let results = forecasts
        .iter()
        .map(|&(id, w)| record_one(&tx, id, w))
        .collect::<anyhow::Result<Vec<_>>>()?;
    tx.commit()?;
    Ok(results)
}

fn record_one(tx: &Connection, id: u32, forecast: Weather) -> anyhow::Result<Weather> {
    let previous: Option<Weather> = tx.query_row(
        "SELECT weather FROM game WHERE id=?1 AND actual_date IS NULL",
        [id],
        |row| row.get(0),
    )?;
    if let Some(weather) = previous {
        return Ok(weather);
    }
    tx.execute(
        "UPDATE game SET weather=?1 WHERE id=?2",
        params![forecast.as_ref(), id],
    )?;
    if forecast == Weather::Rain {
        schedule_makeup(tx, id)?;
    }
    Ok(forecast)
}

fn schedule_makeup(conn: &Connection, id: u32) -> anyhow::Result<()> {
    // Start after the last regular fixture and any later commitments of
    // either team or the park. Independent pairs can share a makeup date.
    let (last, round): (NaiveDate, u16) = conn.query_row(
        "SELECT MAX(g.planned_date), MAX(g.round_seq)
         FROM game original JOIN game g ON g.season=original.season
         WHERE original.id=?1 AND (
            g.makeup_for IS NULL OR g.stadium_id=original.stadium_id
            OR g.away_team_id IN (original.away_team_id,original.home_team_id)
            OR g.home_team_id IN (original.away_team_id,original.home_team_id))",
        [id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let next = last
        .checked_add_days(Days::new(1))
        .ok_or_else(|| anyhow::anyhow!("Invalid makeup date"))?;
    let date = crate::domain::schedule_service::next_playable_date(next);
    let round = round
        .checked_add(1)
        .ok_or_else(|| anyhow::anyhow!("Too many makeup rounds"))?;
    conn.execute(
        "INSERT INTO game (season,round_seq,seq,planned_date,away_team_id,home_team_id,stadium_id,game_type,makeup_for)
         SELECT season,?1,1,?2,away_team_id,home_team_id,stadium_id,game_type,id FROM game WHERE id=?3",
        params![round,date,id],
    )?;
    Ok(())
}
