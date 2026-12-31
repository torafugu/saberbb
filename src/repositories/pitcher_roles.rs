use crate::domain::strategy::pitching_usage::PitcherRole;
use anyhow::Result;
use rusqlite::Connection;
use std::collections::BTreeMap;

pub(crate) fn read(conn: &Connection, away: u16, home: u16) -> Result<BTreeMap<i64, PitcherRole>> {
    if !conn.table_exists(None, "pitcher_roles")? {
        return Ok(BTreeMap::new());
    }
    let mut stmt=conn.prepare("SELECT r.player_id,r.role FROM pitcher_roles r JOIN team_manager m USING(team_id,manager_id) JOIN player_info p ON p.id=r.player_id AND p.team_id=r.team_id WHERE r.team_id IN (?1,?2)")?;
    stmt.query_map((away, home), |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
    })?
    .map(|row| {
        let (id, label) = row?;
        Ok((id, label.parse()?))
    })
    .collect()
}

#[cfg(all(test, feature = "gui"))]
pub(crate) fn save(
    conn: &mut Connection,
    team: u16,
    id: i64,
    role: Option<PitcherRole>,
) -> Result<()> {
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    anyhow::ensure!(
        super::game_mode::read(&tx)? == Some(team),
        "Only the managed team can assign roles"
    );
    let manager:i64=tx.query_row("SELECT manager_id FROM team_manager JOIN player_info p USING(team_id) JOIN pitcher_info i ON i.player_id=p.id WHERE p.team_id=?1 AND p.id=?2",(team,id),|r|r.get(0))?;
    let ddl = include_str!("../../migrations/ddl/pitcher_roles.sql");
    tx.execute_batch(ddl)?;
    // SQLite cannot extend an existing CHECK constraint in place.
    if role == Some(PitcherRole::Long)
        && !tx.query_row(
            "SELECT instr(sql,'Long')>0 FROM sqlite_schema WHERE name='pitcher_roles'",
            [],
            |r| r.get::<_, bool>(0),
        )?
    {
        tx.execute_batch("ALTER TABLE pitcher_roles RENAME TO old_pitcher_roles")?;
        tx.execute_batch(ddl)?;
        tx.execute_batch("INSERT INTO pitcher_roles SELECT * FROM old_pitcher_roles; DROP TABLE old_pitcher_roles")?;
    }
    tx.execute(
        "DELETE FROM pitcher_roles WHERE team_id=?1 AND manager_id=?2 AND player_id=?3",
        (team, manager, id),
    )?;
    if let Some(role) = role {
        tx.execute(
            "INSERT INTO pitcher_roles(team_id,manager_id,player_id,role) VALUES(?1,?2,?3,?4)",
            (team, manager, id, role.as_ref()),
        )?;
    }
    tx.commit()?;
    Ok(())
}

#[cfg(all(test, feature = "gui"))]
mod tests {
    use super::*;
    #[test]
    fn assignments_follow_manager_and_require_the_managed_team() -> Result<()> {
        let mut db = Connection::open_in_memory()?;
        db.execute_batch("CREATE TABLE team(id,league_id); INSERT INTO team VALUES(1,1),(2,1);
            CREATE TABLE league(id); INSERT INTO league VALUES(1);
            CREATE TABLE team_manager(team_id,manager_id); INSERT INTO team_manager VALUES(1,10),(2,11);
            CREATE TABLE player_info(id,team_id); INSERT INTO player_info VALUES(3,1),(4,2);
            CREATE TABLE pitcher_info(player_id); INSERT INTO pitcher_info VALUES(3),(4);
            CREATE TABLE user_game_mode(id,team_id); INSERT INTO user_game_mode VALUES(1,1);")?;
        assert!(read(&db, 1, 2)?.is_empty());
        assert!(save(&mut db, 2, 4, Some(PitcherRole::Starter)).is_err());
        assert!(save(&mut db, 1, 4, Some(PitcherRole::Starter)).is_err());
        db.execute_batch(
            &include_str!("../../migrations/ddl/pitcher_roles.sql").replace("'Long',", ""),
        )?;
        save(&mut db, 1, 3, Some(PitcherRole::Closer))?;
        use crate::domain::strategy::bullpen::Policy;
        assert!(crate::repositories::bullpen::save(&mut db, 2, Policy::WinNow).is_err());
        crate::repositories::bullpen::save(&mut db, 1, Policy::Protect)?;
        assert_eq!(
            crate::repositories::bullpen::policy(&db, 1, 10)?,
            Policy::Protect
        );
        assert_eq!(
            crate::repositories::bullpen::policy(&db, 1, 12)?,
            Policy::Balanced
        );
        assert_eq!(read(&db, 1, 2)?[&3], PitcherRole::Closer);
        save(&mut db, 1, 3, Some(PitcherRole::Long))?;
        assert_eq!(read(&db, 1, 2)?[&3], PitcherRole::Long);
        db.execute("UPDATE team_manager SET manager_id=12 WHERE team_id=1", [])?;
        assert!(read(&db, 1, 2)?.is_empty());
        db.execute("UPDATE team_manager SET manager_id=10 WHERE team_id=1", [])?;
        save(&mut db, 1, 3, None)?;
        assert!(read(&db, 1, 2)?.is_empty());
        Ok(())
    }
}
