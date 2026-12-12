//! Manager identities are stable across transfers. Their player_info rows have
//! no playing-team assignment; team_manager records the club they manage.
use crate::domain::{
    random_provider::{RandomProvider, RealRng},
    shared::{player::FullName, player_bio::PlayerBio},
};
use rusqlite::{Connection, Transaction, TransactionBehavior, params};

pub(super) fn insert(conn: &Connection, name: &FullName) -> rusqlite::Result<i64> {
    let mut rng = RealRng::new();
    let age = rng.gen_range(40, 69) as u8;
    let bio = PlayerBio::generate(age, chrono::Local::now().date_naive(), &mut rng);
    conn.execute(
        "INSERT INTO player_info(team_id,first_name,last_name,birth_date,height_cm,weight_kg,birthplace,uniform_number)
         VALUES(NULL,?1,?2,?3,?4,?5,?6,?7)",
        params![name.first,name.last,bio.birth_date,bio.height_cm,bio.weight_kg,bio.birthplace,rng.gen_range(70,99) as u8],
    )?;
    let id = conn.last_insert_rowid();
    let (throws, bats) = super::player_hands::defaults(id);
    conn.execute("UPDATE player_info SET throw_side=?1,batting_side=?2 WHERE id=?3", params![throws, bats, id])?;
    Ok(id)
}

/// Old rosters and the personnel CLI supply a display name. Recover the name
/// parts when they match the generator's dictionaries, retaining custom text otherwise.
pub(super) fn from_display_name(conn: &Connection, display: &str) -> rusqlite::Result<FullName> {
    if let Some((left, right)) = display.split_once(' ') {
        let dictionaries = conn.query_row(
            "SELECT COUNT(*) FROM sqlite_schema WHERE type='table' AND name IN ('first_names','last_names')",
            [], |r| r.get::<_, u8>(0),
        )?;
        if dictionaries == 2 {
            for (country, first, last) in [("jp", right, left), ("us", left, right)] {
                let known = conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM first_names WHERE country=?1 AND name=?2)
                     AND EXISTS(SELECT 1 FROM last_names WHERE country=?1 AND name=?3)",
                    params![country, first, last],
                    |r| r.get::<_, bool>(0),
                )?;
                if known {
                    return Ok(FullName {
                        first: first.into(),
                        last: last.into(),
                    });
                }
            }
        }
    }
    Ok(FullName {
        first: String::new(),
        last: display.into(),
    })
}

pub(super) fn legacy_schema(conn: &Connection) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('manager') WHERE name='name')",
        [],
        |r| r.get(0),
    )
}

pub(super) fn upgrade(conn: &mut Connection) -> rusqlite::Result<()> {
    if legacy_schema(conn)? {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        migrate(&tx)?;
        tx.commit()?;
    }
    Ok(())
}

pub(super) fn migrate(tx: &Transaction) -> rusqlite::Result<()> {
    if tx.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('player_info') WHERE name='team_id' AND \"notnull\"=1)", [], |r| r.get::<_,bool>(0))? {
        tx.execute_batch("ALTER TABLE player_info ALTER COLUMN team_id DROP NOT NULL")?;
    }
    if !legacy_schema(tx)? {
        return Ok(());
    }
    tx.execute_batch(
        "ALTER TABLE manager ADD COLUMN player_info_id INTEGER REFERENCES player_info(id)",
    )?;
    let rows = tx
        .prepare("SELECT id,name FROM manager ORDER BY id")?
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (id, name) in rows {
        let person = insert(tx, &from_display_name(tx, &name)?)?;
        tx.execute(
            "UPDATE manager SET player_info_id=?1 WHERE id=?2",
            params![person, id],
        )?;
    }
    tx.execute_batch(
        "ALTER TABLE manager ALTER COLUMN player_info_id SET NOT NULL;
                      CREATE UNIQUE INDEX manager_person ON manager(player_info_id);
                      ALTER TABLE manager DROP COLUMN name;",
    )
}
