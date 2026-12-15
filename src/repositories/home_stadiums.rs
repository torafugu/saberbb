use super::{db::FromRow, fielding_scoring::has_column};
use crate::domain::shared::stadium::Stadium;
use crate::error::AppError;
use anyhow::Result;
use rusqlite::{Connection, params};
use std::collections::HashMap;

pub(crate) fn upgrade(conn: &mut Connection) -> Result<()> {
    if !has_column(conn, "stadium", "id")? {
        return Ok(());
    }
    if has_column(conn, "stadium", "home_team_id")? {
        return refresh_standard_fences(conn);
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

// Match the old 6-size / 4-shape rotation by its exact stored geometry.
// This also works after teams are renamed or reordered. Skip custom and neutral parks.
fn refresh_standard_fences(conn: &mut Connection) -> Result<()> {
    let mut legacy = HashMap::new();
    for index in 0..12 {
        legacy.insert(Stadium::legacy_home_fence_json(index)?, index);
    }
    let mut changes = Vec::new();
    {
        let mut stmt = conn.prepare(
            "SELECT id, foul_pole_distance, center_fence_distance, fence_line FROM stadium
             WHERE home_team_id IS NOT NULL AND fence_line IS NOT NULL",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let path: String = row.get(3)?;
            if let Some(&index) = legacy.get(&path) {
                let park = Stadium::home_park("", index);
                if park.foul_pole_distance == row.get::<_, f64>(1)?
                    && park.center_fence_distance == row.get::<_, f64>(2)?
                {
                    changes.push((row.get::<_, i64>(0)?, path, park.fence_line_json()?));
                }
            }
        }
    }
    if !changes.is_empty() {
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        for (id, old, new) in changes {
            tx.execute(
                "UPDATE stadium SET fence_line=?3 WHERE id=?1 AND fence_line=?2 AND home_team_id IS NOT NULL",
                params![id, old, new],
            )?;
        }
        tx.commit()?;
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refresh_only_replaces_generated_home_fences_once() -> Result<()> {
        let mut db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE stadium(id INTEGER PRIMARY KEY, home_team_id INTEGER,
             foul_pole_distance REAL, center_fence_distance REAL, fence_line TEXT)",
        )?;
        for index in 0..12 {
            let park = Stadium::home_park("", index);
            db.execute(
                "INSERT INTO stadium VALUES (?1, ?1, ?2, ?3, ?4)",
                params![
                    index as i64,
                    park.foul_pole_distance,
                    park.center_fence_distance,
                    Stadium::legacy_home_fence_json(index)?
                ],
            )?;
        }
        let custom = Stadium::build_fence_line_json(96., 118.)?;
        let neutral = Stadium::legacy_home_fence_json(1)?;
        db.execute(
            "INSERT INTO stadium VALUES (12, 12, 96, 118, ?1), (13, NULL, 96, 118, ?2)",
            params![custom, neutral],
        )?;
        let before = db.total_changes();
        upgrade(&mut db)?;
        upgrade(&mut db)?;
        assert_eq!(db.total_changes() - before, 12);
        let path = |id: usize| {
            db.query_row(
                "SELECT fence_line FROM stadium WHERE id=?1",
                [id as i64],
                |row| row.get::<_, String>(0),
            )
        };
        for index in 0..12 {
            assert_eq!(
                path(index)?,
                Stadium::home_park("", index).fence_line_json()?
            );
        }
        assert_eq!(path(12)?, custom);
        assert_eq!(path(13)?, neutral);
        Ok(())
    }
}
