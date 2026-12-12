//! Move handedness off role-specific records without changing existing skills.
use super::fielding_scoring::has_column;
use crate::domain::{
    random_provider::{RandomProvider, RealRng},
    shared::player::RL,
};
use rusqlite::{Connection, Result, TransactionBehavior, params};

/// Default left-handed shares from item_weighted_sample.sql, for profiles
/// without a skill record (including staff).
pub(super) fn defaults(id: i64) -> (RL, RL) {
    let mut rng = RealRng::from_seed((id as u64) ^ 0x68616e6473);
    let throws = if rng.random_bool(0.1) {
        RL::Left
    } else {
        RL::Right
    };
    let bats = if rng.random_bool(0.3) {
        RL::Left
    } else {
        RL::Right
    };
    (throws, bats)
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
    let ids = tx
        .prepare("SELECT id FROM player_info")?
        .query_map([], |r| r.get::<_, i64>(0))?
        .collect::<Result<Vec<_>>>()?;
    for (table, column) in [
        ("pitcher_info", "throw_side"),
        ("batter_info", "batting_side"),
    ] {
        if !has_column(&tx, "player_info", column)? {
            tx.execute_batch(&format!("ALTER TABLE player_info ADD COLUMN {column} TEXT NOT NULL DEFAULT 'Right' CHECK ({column} IN ('Right','Left'))"))?;
            let mut set_left = tx.prepare(&format!(
                "UPDATE player_info SET {column}='Left' WHERE id=?1"
            ))?;
            for &id in &ids {
                let (throws, bats) = defaults(id);
                if (if column == "throw_side" { throws } else { bats }) == RL::Left {
                    set_left.execute(params![id])?;
                }
            }
            drop(set_left);
            if has_column(&tx, table, column)? {
                tx.execute_batch(&format!(
                    "UPDATE player_info SET {column}=CASE lower(s.{column})
                    WHEN 'left' THEN 'Left' WHEN 'right' THEN 'Right' ELSE s.{column} END
                    FROM {table} s WHERE player_info.id=s.player_id"
                ))?;
            }
        }
        if !read_only && has_column(&tx, table, column)? {
            tx.execute_batch(&format!("ALTER TABLE {table} DROP COLUMN {column}"))?;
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
        assert_eq!(preview[1].1, RL::Left);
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
