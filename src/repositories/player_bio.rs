use crate::domain::{random_provider::RealRng, shared::player_bio::PlayerBio};
use chrono::Local;
use rusqlite::{Connection, TransactionBehavior, params};

fn has_age(conn: &Connection) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('player_info') WHERE name='age')",
        [],
        |r| r.get(0),
    )
}

pub(super) fn upgrade(conn: &mut Connection, read_only: bool) -> rusqlite::Result<()> {
    if !has_age(conn)? {
        return Ok(());
    }
    let behavior = if read_only {
        TransactionBehavior::Deferred
    } else {
        TransactionBehavior::Immediate
    };
    let tx = conn.transaction_with_behavior(behavior)?;
    if !has_age(&tx)? {
        return tx.commit();
    }
    // Diagnostic connections can project a legacy roster without modifying the file.
    if read_only {
        tx.execute_batch(
            "CREATE TEMP TABLE player_info AS SELECT * FROM main.player_info;
                          CREATE UNIQUE INDEX temp.player_bio_id ON player_info(id);",
        )?;
    }
    tx.execute_batch(
        "ALTER TABLE player_info ADD COLUMN birth_date TEXT;
                      ALTER TABLE player_info ADD COLUMN height_cm INTEGER;
                      ALTER TABLE player_info ADD COLUMN weight_kg INTEGER;
                      ALTER TABLE player_info ADD COLUMN birthplace TEXT;",
    )?;
    let players = tx
        .prepare("SELECT id, age FROM player_info")?
        .query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, u8>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let today = Local::now().date_naive();
    let mut update = tx.prepare(
        "UPDATE player_info SET birth_date=?2,height_cm=?3,weight_kg=?4,birthplace=?5 WHERE id=?1",
    )?;
    for (id, age) in players {
        let bio = PlayerBio::generate(age, today, &mut RealRng::from_seed(id as u64));
        update.execute(params![
            id,
            bio.birth_date,
            bio.height_cm,
            bio.weight_kg,
            bio.birthplace
        ])?;
    }
    drop(update);
    tx.execute_batch(
        "ALTER TABLE player_info DROP COLUMN age;
                      ALTER TABLE player_info ALTER COLUMN birth_date SET NOT NULL;
                      ALTER TABLE player_info ALTER COLUMN height_cm SET NOT NULL;
                      ALTER TABLE player_info ALTER COLUMN weight_kg SET NOT NULL;
                      ALTER TABLE player_info ALTER COLUMN birthplace SET NOT NULL;",
    )?;
    tx.commit()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_roster_upgrades_once_and_read_only_keeps_the_original() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE player_info(id INTEGER PRIMARY KEY, age INTEGER NOT NULL);
                            INSERT INTO player_info VALUES(1,25),(2,37);",
        )
        .unwrap();
        let profiles = |conn: &Connection| {
            conn.prepare(
                "SELECT id,birth_date,height_cm,weight_kg,birthplace FROM player_info ORDER BY id",
            )
            .unwrap()
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, chrono::NaiveDate>(1)?,
                    r.get::<_, u16>(2)?,
                    r.get::<_, u16>(3)?,
                    r.get::<_, String>(4)?,
                ))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
        };
        upgrade(&mut conn, true).unwrap();
        let preview = profiles(&conn);
        assert_eq!(
            conn.query_row("SELECT age FROM main.player_info WHERE id=2", [], |r| r
                .get::<_, u8>(0))
                .unwrap(),
            37
        );
        conn.execute_batch("DROP TABLE temp.player_info").unwrap();
        upgrade(&mut conn, false).unwrap();
        assert_eq!(profiles(&conn), preview);
        assert!(!has_age(&conn).unwrap());
        for (row, age) in preview.iter().zip([25, 37]) {
            assert_eq!(Local::now().date_naive().years_since(row.1), Some(age));
        }
        upgrade(&mut conn, false).unwrap();
        assert_eq!(profiles(&conn), preview);
    }
}

/// The biography migration runs first, including for rosters that still store age.
pub(super) fn retire_pitcher_height(conn: &mut Connection) -> rusqlite::Result<()> {
    use super::fielding_scoring::has_column;
    if !has_column(conn, "pitcher_info", "height")?
        || !has_column(conn, "player_info", "height_cm")?
    {
        return Ok(());
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if has_column(&tx, "pitcher_info", "height")? {
        tx.execute_batch("ALTER TABLE pitcher_info DROP COLUMN height")?;
        if tx.table_exists(None, "normal_param")? {
            tx.execute("DELETE FROM normal_param WHERE category1='player' AND category2='pitcher_info' AND name='height'", [])?;
        }
    }
    tx.commit()
}

#[test]
fn old_pitcher_height_is_retired_without_overwriting_the_profile() {
    let mut conn = Connection::open_in_memory().unwrap();
    conn.execute_batch("CREATE TABLE player_info(id INTEGER PRIMARY KEY,height_cm INTEGER);
        INSERT INTO player_info VALUES(1,193);
        CREATE TABLE pitcher_info(player_id INTEGER PRIMARY KEY,height REAL NOT NULL,extension REAL);
        INSERT INTO pitcher_info VALUES(1,1.85,1.7);
        CREATE TABLE normal_param(category1 TEXT,category2 TEXT,name TEXT);
        INSERT INTO normal_param VALUES('player','pitcher_info','height'),('player','pitcher_info','extension');").unwrap();
    for _ in 0..2 {
        retire_pitcher_height(&mut conn).unwrap();
    }
    assert!(!super::fielding_scoring::has_column(&conn, "pitcher_info", "height").unwrap());
    let values: (u16, f64, String) = conn.query_row("SELECT height_cm,extension,name FROM player_info JOIN pitcher_info ON player_id=id CROSS JOIN normal_param", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
    assert_eq!(values, (193, 1.7, "extension".into()));
}
