use super::{db::FromRow, fielding_scoring::has_column};
use crate::domain::shared::stadium::Stadium;
use crate::error::AppError;
use anyhow::Result;
use rusqlite::{Connection, params};
use std::collections::HashMap;

pub(crate) fn upgrade(conn: &mut Connection) -> Result<()> {
    if !has_column(conn, "stadium", "id")? || has_column(conn, "stadium", "home_team_id")? {
        return Ok(());
    }
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if !has_column(&tx, "stadium", "home_team_id")? {
        tx.execute_batch(
            "ALTER TABLE stadium ADD COLUMN home_team_id INTEGER;
                          ALTER TABLE stadium ADD COLUMN is_dome INTEGER NOT NULL DEFAULT 0;",
        )?;
        assign(&tx)?;
        // Preserve historical venues and any explicitly scheduled special parks.
        tx.execute_batch(
            "UPDATE game SET stadium_id = s.id FROM stadium s
            WHERE game.home_team_id=s.home_team_id AND game.actual_date IS NULL
              AND game.stadium_id=1;",
        )?;
    }
    tx.commit()?;
    Ok(())
}

// Called inside setup, league replacement or the one-time upgrade transaction.
pub(crate) fn assign(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE UNIQUE INDEX IF NOT EXISTS stadium_home_team ON stadium(home_team_id)",
    )?;
    let mut teams = conn.prepare("SELECT id,name FROM team ORDER BY id")?;
    let mut rows = teams.query([])?;
    let mut index = 0;
    while let Some(row) = rows.next()? {
        let team: u16 = row.get(0)?;
        let park = Stadium::home_park(row.get_ref(1)?.as_str()?, index);
        let id = conn.query_row("INSERT INTO stadium
            (home_team_id,name,is_dome,foul_pole_distance,center_fence_distance,fence_height,fence_line)
            VALUES (?1,?2,?3,?4,?5,?6,?7) RETURNING id",
            params![team,park.name,park.is_dome,park.foul_pole_distance,
                park.center_fence_distance,park.fence_height,park.fence_line_json()?],
            |row| row.get::<_,u16>(0))?;
        anyhow::ensure!(id > 0, "Invalid stadium ID");
        index += 1;
    }
    Ok(())
}

pub(crate) fn load(conn: &Connection) -> Result<HashMap<u16, Stadium>, AppError> {
    let mut stmt = conn.prepare("SELECT * FROM stadium WHERE home_team_id IS NOT NULL")?;
    let mut rows = stmt.query([])?;
    let mut parks = HashMap::new();
    while let Some(row) = rows.next()? {
        parks.insert(row.get("home_team_id")?, Stadium::from_row(row)?);
    }
    Ok(parks)
}
