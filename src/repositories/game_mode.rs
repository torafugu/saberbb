//! A managed team represents manager mode. None represents administrator mode.
use super::db::SqlDb;
use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension};

const SCHEMA: &str = include_str!("../../migrations/ddl/user_game_mode.sql");

pub(crate) fn load() -> Result<Option<u16>> {
    let conn = SqlDb::new()?.get_conn()?;
    read(&conn)
}

pub(crate) fn save(team: Option<u16>) -> Result<()> {
    let mut conn = SqlDb::new()?.get_conn()?;
    write(&mut conn, team)
}

pub(crate) fn read(conn: &Connection) -> Result<Option<u16>> {
    // Older databases need no setup or writes until the first mode change.
    if !conn.table_exists(None, "user_game_mode")? {
        return Ok(None);
    }
    Ok(conn
        .query_row(
            "SELECT t.id FROM user_game_mode m JOIN team t ON t.id = m.team_id
         JOIN league l ON l.id = t.league_id WHERE m.id = 1",
            [],
            |r| r.get(0),
        )
        .optional()?)
}

fn write(conn: &mut Connection, team: Option<u16>) -> Result<()> {
    let tx = conn.transaction()?;
    tx.execute_batch(SCHEMA)?;
    if let Some(id) = team {
        let changed = tx.execute(
            "INSERT INTO user_game_mode (id, team_id)
             SELECT 1, t.id FROM team t JOIN league l ON l.id = t.league_id WHERE t.id = ?1
             ON CONFLICT(id) DO UPDATE SET team_id = excluded.team_id",
            [id],
        )?;
        ensure!(changed == 1, "Selected team or league no longer exists");
    } else {
        tx.execute("DELETE FROM user_game_mode", [])?;
    }
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_mode_requires_a_team_in_an_existing_league() -> Result<()> {
        let mut db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE league(id INTEGER PRIMARY KEY);
            CREATE TABLE team(id INTEGER PRIMARY KEY, league_id INTEGER);",
        )?;
        assert_eq!(read(&db)?, None);
        assert!(write(&mut db, Some(1)).is_err());
        db.execute_batch("INSERT INTO team VALUES(1, 7), (2, 7);")?;
        assert!(write(&mut db, Some(1)).is_err());
        db.execute_batch("INSERT INTO league VALUES(7);")?;
        write(&mut db, Some(1))?;
        assert_eq!(read(&db)?, Some(1));
        write(&mut db, Some(2))?;
        assert!(write(&mut db, Some(3)).is_err());
        assert_eq!(read(&db)?, Some(2));
        db.execute_batch("DELETE FROM team WHERE id = 2; INSERT INTO team VALUES(2, 7);")?;
        assert_eq!(read(&db)?, None);
        write(&mut db, Some(1))?;
        db.execute_batch("DELETE FROM league; INSERT INTO league VALUES(7);")?;
        assert_eq!(read(&db)?, None);
        write(&mut db, Some(1))?;
        write(&mut db, None)?;
        assert_eq!(read(&db)?, None);
        Ok(())
    }
}
