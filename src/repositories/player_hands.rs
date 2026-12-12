//! Move handedness off role-specific records without changing existing skills.
use super::fielding_scoring::has_column;
use crate::domain::{
    random_provider::RealRng,
    shared::{
        handedness::complete_profile,
        player::{Position, RL},
    },
};
use rusqlite::{Connection, Result, TransactionBehavior, params};

fn profile_rng(id: i64) -> RealRng {
    RealRng::from_seed((id as u64) ^ 0x68616e6473)
}

pub(super) fn defaults(id: i64) -> (RL, RL) {
    complete_profile(&mut profile_rng(id), None, None, None)
}

fn side_source(conn: &Connection, table: &str, column: &str) -> Result<String> {
    if has_column(conn, "player_info", column)? {
        Ok(format!("p.{column}"))
    } else if has_column(conn, table, column)? {
        Ok(format!(
            "(SELECT {column} FROM {table} WHERE player_id=p.id)"
        ))
    } else {
        Ok("NULL".into())
    }
}

fn needs_upgrade(conn: &Connection) -> Result<bool> {
    Ok(has_column(conn, "player_info", "birth_date")?
        && (!has_column(conn, "player_info", "throw_side")?
            || !has_column(conn, "player_info", "batting_side")?))
}

pub(super) fn upgrade(conn: &mut Connection, read_only: bool) -> Result<()> {
    if !needs_upgrade(conn)? {
        return Ok(());
    }
    let tx = conn.transaction_with_behavior(if read_only {
        TransactionBehavior::Deferred
    } else {
        TransactionBehavior::Immediate
    })?;
    if !needs_upgrade(&tx)? {
        return tx.commit();
    }
    // A legacy age migration may already have made a temporary profile table.
    if read_only {
        tx.execute_batch(
            "CREATE TEMP TABLE IF NOT EXISTS player_info AS SELECT * FROM main.player_info;
            CREATE UNIQUE INDEX IF NOT EXISTS temp.hands_id ON player_info(id);",
        )?;
    }
    let throws = side_source(&tx, "pitcher_info", "throw_side")?;
    let bats = side_source(&tx, "batter_info", "batting_side")?;
    let position = if has_column(&tx, "defense_skills", "position")? {
        "(SELECT position FROM defense_skills WHERE player_id=p.id)"
    } else {
        "NULL"
    };
    let profiles = tx
        .prepare(&format!(
            "SELECT p.id, {position}, {throws}, {bats} FROM player_info p"
        ))?
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, Option<Position>>(1)?,
                row.get::<_, Option<RL>>(2)?,
                row.get::<_, Option<RL>>(3)?,
            ))
        })?
        .collect::<Result<Vec<_>>>()?;
    for column in ["throw_side", "batting_side"] {
        if !has_column(&tx, "player_info", column)? {
            tx.execute_batch(&format!("ALTER TABLE player_info ADD COLUMN {column} TEXT NOT NULL DEFAULT 'Right' CHECK ({column} IN ('Right','Left'))"))?;
        }
    }
    let mut save =
        tx.prepare("UPDATE player_info SET throw_side=?1,batting_side=?2 WHERE id=?3")?;
    for (id, position, throws, bats) in profiles {
        let (throws, bats) = complete_profile(&mut profile_rng(id), position, throws, bats);
        save.execute(params![throws, bats, id])?;
    }
    drop(save);
    if !read_only {
        for (table, column) in [
            ("pitcher_info", "throw_side"),
            ("batter_info", "batting_side"),
        ] {
            if has_column(&tx, table, column)? {
                tx.execute_batch(&format!("ALTER TABLE {table} DROP COLUMN {column}"))?;
            }
        }
    }
    tx.commit()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_recorded_sides_and_fills_missing_sides_once() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "
            CREATE TABLE player_info(id INTEGER PRIMARY KEY,birth_date TEXT);
            INSERT INTO player_info(id) VALUES(1),(2),(3),(4);
            CREATE TABLE defense_skills(player_id INTEGER PRIMARY KEY,position TEXT);
            INSERT INTO defense_skills VALUES(1,'P'),(2,'SS'),(3,'FB');
            CREATE TABLE pitcher_info(player_id INTEGER PRIMARY KEY,throw_side TEXT);
            CREATE TABLE batter_info(player_id INTEGER PRIMARY KEY,batting_side TEXT);
            INSERT INTO pitcher_info VALUES(1,'Left'),(3,'Right');
            INSERT INTO batter_info VALUES(2,'Left'),(3,'Left');",
        )
        .unwrap();
        let sides = |conn: &Connection| {
            conn.prepare("SELECT throw_side,batting_side FROM player_info ORDER BY id")
                .unwrap()
                .query_map([], |r| Ok((r.get::<_, RL>(0)?, r.get::<_, RL>(1)?)))
                .unwrap()
                .collect::<Result<Vec<_>>>()
                .unwrap()
        };
        upgrade(&mut conn, true).unwrap();
        let preview = sides(&conn);
        assert_eq!(preview[0].0, RL::Left);
        assert_eq!(preview[1], (RL::Right, RL::Left));
        assert_eq!(preview[2], (RL::Right, RL::Left));
        assert_eq!(preview[3], defaults(4));
        conn.execute_batch("DROP TABLE temp.player_info").unwrap();
        assert!(needs_upgrade(&conn).unwrap());
        upgrade(&mut conn, false).unwrap();
        assert_eq!(sides(&conn), preview);
        assert!(!has_column(&conn, "pitcher_info", "throw_side").unwrap());
        assert!(!has_column(&conn, "batter_info", "batting_side").unwrap());
        conn.execute_batch(
            "DELETE FROM pitcher_info; DELETE FROM batter_info;
            INSERT INTO pitcher_info VALUES(2); INSERT INTO batter_info VALUES(1);",
        )
        .unwrap();
        upgrade(&mut conn, false).unwrap();
        assert_eq!(sides(&conn), preview);
    }
}
