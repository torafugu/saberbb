//! Persistence for player personality and independently identified managers.
use crate::domain::shared::batting_personnel::{BatterCharacter, Manager, ManagerBattingPolicy};
use crate::domain::strategy::baserunning_strategy::{ExtraBaseTendency, HitAndRunPolicy, ManagerStealPolicy};
use crate::domain::strategy::pitching_strategy::pitchout::PitchoutPolicy;
use crate::domain::strategy::position_player_usage::ManagerLineupStrategy;
use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

fn exists(conn:&Connection,table:&str)->Result<bool> {
    Ok(conn.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1)",[table],|r|r.get(0))?)
}
pub fn load_character(conn:&Connection,player_id:i64)->Result<BatterCharacter> {
    if !exists(conn,"player_batting_character")? {return Ok(BatterCharacter::default());}
    let raw:Option<String>=conn.query_row("SELECT character_json FROM player_batting_character WHERE player_id=?1",[player_id],|r|r.get(0)).optional()?;
    Ok(match raw {Some(s)=>serde_json::from_str(&s)?,None=>BatterCharacter::default()})
}
pub fn save_character(conn:&Connection,player_id:i64,character:BatterCharacter)->Result<()> {
    ensure!(player_id>0,"invalid player ID");
    if !exists(conn,"player_batting_character")? {
        ensure!(character==BatterCharacter::default(),"apply batting personnel migration before saving non-default character");return Ok(());
    }
    let known:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM player_info WHERE id=?1 AND team_id IS NOT NULL)",[player_id],|r|r.get(0))?;ensure!(known,"unknown player ID");
    conn.execute("INSERT INTO player_batting_character(player_id,character_json) VALUES(?1,?2) ON CONFLICT(player_id) DO UPDATE SET character_json=excluded.character_json",params![player_id,serde_json::to_string(&character)?])?;Ok(())
}
fn has_manager_column(conn: &Connection, name: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('manager') WHERE name=?1)",
        [name],
        |row| row.get(0),
    )
}

pub(super) fn ensure_lineup_strategy(conn: &Connection) -> rusqlite::Result<()> {
    if !has_manager_column(conn, "lineup_strategy")? {
        conn.execute_batch("ALTER TABLE manager ADD COLUMN lineup_strategy TEXT")?;
    }
    Ok(())
}

fn ensure_steal_policy(conn: &Connection) -> rusqlite::Result<()> {
    if !has_manager_column(conn, "steal_policy")? {
        conn.execute_batch("ALTER TABLE manager ADD COLUMN steal_policy TEXT")?;
    }
    Ok(())
}

fn ensure_pitchout_policy(conn: &Connection) -> rusqlite::Result<()> {
    if !has_manager_column(conn, "pitchout_policy")? {
        conn.execute_batch("ALTER TABLE manager ADD COLUMN pitchout_policy TEXT")?;
    }
    Ok(())
}

fn ensure_extra_base_policy(conn: &Connection) -> rusqlite::Result<()> {
    if !has_manager_column(conn, "extra_base_policy")? {
        conn.execute_batch("ALTER TABLE manager ADD COLUMN extra_base_policy TEXT")?;
    }
    Ok(())
}

fn ensure_hit_and_run_policy(conn: &Connection) -> rusqlite::Result<()> {
    if !has_manager_column(conn, "hit_and_run_policy")? {
        conn.execute_batch("ALTER TABLE manager ADD COLUMN hit_and_run_policy TEXT")?;
    }
    Ok(())
}

pub fn save_runner_tendency(
    conn: &mut Connection,
    player_id: i64,
    tendency: ExtraBaseTendency,
) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    ensure!(
        update_runner_tendency(&tx, player_id, tendency)? == 1,
        "unknown runner ID"
    );
    tx.commit()?;
    Ok(())
}

pub(super) fn update_runner_tendency(
    conn: &Connection,
    player_id: i64,
    tendency: ExtraBaseTendency,
) -> Result<usize, rusqlite::Error> {
    let column: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('running_skills') WHERE name='extra_base_tendency')",
        [],
        |row| row.get(0),
    )?;
    if !column {
        conn.execute_batch("ALTER TABLE running_skills ADD COLUMN extra_base_tendency TEXT")?;
    }
    let value = match tendency {
        ExtraBaseTendency::Conservative => "conservative",
        ExtraBaseTendency::Balanced => "balanced",
        ExtraBaseTendency::Aggressive => "aggressive",
    };
    conn.execute(
        "UPDATE running_skills SET extra_base_tendency=?1 WHERE player_id=?2",
        params![value, player_id],
    )
}

pub fn load_team_manager(conn: &Connection, team_id: u16) -> Result<Option<Manager>> {
    let people = exists(conn, "manager")?;
    let assignments = exists(conn, "team_manager")?;
    ensure!(
        people == assignments,
        "incomplete manager schema; apply batting personnel migration"
    );
    if !people {
        return Ok(None);
    }
    let assigned: Option<i64> = conn
        .query_row(
            "SELECT manager_id FROM team_manager WHERE team_id=?1",
            [team_id],
            |r| r.get(0),
        )
        .optional()?;
    let Some(id) = assigned else {
        return Ok(None);
    };
    let strategy_column = if has_manager_column(conn, "lineup_strategy")? {
        "lineup_strategy"
    } else {
        "NULL"
    };
    let steal_column = if has_manager_column(conn, "steal_policy")? { "steal_policy" } else { "NULL" };
    let pitchout_column = if has_manager_column(conn, "pitchout_policy")? { "pitchout_policy" } else { "NULL" };
    let extra_base_column = if has_manager_column(conn, "extra_base_policy")? {
        "extra_base_policy"
    } else {
        "NULL"
    };
    let hit_and_run_column = if has_manager_column(conn, "hit_and_run_policy")? {
        "hit_and_run_policy"
    } else {
        "NULL"
    };
    // Old databases opened for read-only diagnostics still expose manager.name.
    let (name_column, source) = if super::manager_profile::legacy_schema(conn)? {
        ("name", "manager")
    } else {
        let name = if crate::I18nManager::global().is_japanese() {
            "trim(p.last_name || ' ' || p.first_name)"
        } else {
            "trim(p.first_name || ' ' || p.last_name)"
        };
        (name, "manager JOIN player_info p ON p.id=manager.player_info_id")
    };
    let (name, policy, strategy, steal, pitchout, extra_base, hit_and_run): (
        String, String, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>,
    ) =
        conn.query_row(
            &format!("SELECT {name_column},batting_policy,{strategy_column},{steal_column},{pitchout_column},{extra_base_column},{hit_and_run_column} FROM {source} WHERE manager.id=?1"),
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?)),
        )?;
    let pitchout_policy = pitchout
        .map(|raw| serde_json::from_value(serde_json::Value::String(raw)))
        .transpose()?
        .unwrap_or_default();
    let steal_policy = steal
        .map(|raw| serde_json::from_value(serde_json::Value::String(raw)))
        .transpose()?
        .unwrap_or_default();
    let strategies = ManagerLineupStrategy::ALL;
    // Existing managers gain a stable style without tying it to their batting policy.
    let lineup_strategy = match strategy {
        Some(raw) => serde_json::from_value(serde_json::Value::String(raw))?,
        None => strategies[id.saturating_sub(1).rem_euclid(strategies.len() as i64) as usize],
    };
    let manager = Manager {
        id,
        name,
        batting_policy: serde_json::from_value(serde_json::Value::String(policy))?,
        lineup_strategy,
        steal_policy,
        extra_base_policy: extra_base
            .map(|raw| serde_json::from_value(serde_json::Value::String(raw)))
            .transpose()?
            .unwrap_or_default(),
        pitchout_policy,
        hit_and_run_policy: hit_and_run
            .map(|raw| serde_json::from_value(serde_json::Value::String(raw)))
            .transpose()?
            .unwrap_or_default(),
    };
    manager.validate().map_err(anyhow::Error::msg)?;
    Ok(Some(manager))
}
pub fn save_manager(conn: &mut Connection, manager: &Manager, team_id: Option<u16>) -> Result<()> {
    save_manager_settings(
        conn,
        manager.id,
        &manager.name,
        manager.batting_policy,
        team_id,
        Some(manager.lineup_strategy),
        Some(manager.steal_policy),
        Some(manager.pitchout_policy),
        Some(manager.extra_base_policy),
        Some(manager.hit_and_run_policy),
    )
}

pub fn save_manager_settings(
    conn: &mut Connection,
    id: i64,
    name: &str,
    batting_policy: ManagerBattingPolicy,
    team_id: Option<u16>,
    lineup_strategy: Option<ManagerLineupStrategy>,
    steal_policy: Option<ManagerStealPolicy>,
    pitchout_policy: Option<PitchoutPolicy>,
    extra_base_policy: Option<ExtraBaseTendency>,
    hit_and_run_policy: Option<HitAndRunPolicy>,
) -> Result<()> {
    Manager {
        id,
        name: name.to_owned(),
        batting_policy,
        lineup_strategy: lineup_strategy.unwrap_or_default(),
        steal_policy: steal_policy.unwrap_or_default(),
        pitchout_policy: pitchout_policy.unwrap_or_default(),
        extra_base_policy: extra_base_policy.unwrap_or_default(),
        hit_and_run_policy: hit_and_run_policy.unwrap_or_default(),
    }
    .validate()
    .map_err(anyhow::Error::msg)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    super::manager_profile::migrate(&tx)?;
    ensure_lineup_strategy(&tx)?;
    ensure_steal_policy(&tx)?;
    ensure_pitchout_policy(&tx)?;
    ensure_extra_base_policy(&tx)?;
    ensure_hit_and_run_policy(&tx)?;
    if let Some(team)=team_id {
        let known:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM team WHERE id=?1)",[team],|r|r.get(0))?;ensure!(known,"unknown team ID");
    }
    let policy = serde_json::to_value(batting_policy)?;
    let strategy = lineup_strategy.map(serde_json::to_value).transpose()?;
    let steal = steal_policy.map(serde_json::to_value).transpose()?;
    let pitchout = pitchout_policy.map(serde_json::to_value).transpose()?;
    let extra_base = extra_base_policy.map(serde_json::to_value).transpose()?;
    let hit_and_run = hit_and_run_policy.map(serde_json::to_value).transpose()?;
    let current: Option<(i64, String, String)> = tx.query_row(
        "SELECT p.id,p.first_name,p.last_name FROM manager m JOIN player_info p ON p.id=m.player_info_id WHERE m.id=?1",
        [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    ).optional()?;
    let person_id = if let Some((person, first, last)) = current {
        if name != crate::I18nManager::global().full_name(&first,&last).trim() {
            let parts = super::manager_profile::from_display_name(&tx, name)?;
            tx.execute("UPDATE player_info SET first_name=?1,last_name=?2 WHERE id=?3",params![parts.first,parts.last,person])?;
        }
        person
    } else {
        super::manager_profile::insert(&tx, &super::manager_profile::from_display_name(&tx, name)?)?
    };
    tx.execute(
        "INSERT INTO manager(id,player_info_id,batting_policy,lineup_strategy,steal_policy,pitchout_policy,extra_base_policy,hit_and_run_policy) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)
         ON CONFLICT(id) DO UPDATE SET batting_policy=excluded.batting_policy,
            lineup_strategy=COALESCE(excluded.lineup_strategy,manager.lineup_strategy),
            steal_policy=COALESCE(excluded.steal_policy,manager.steal_policy),
            pitchout_policy=COALESCE(excluded.pitchout_policy,manager.pitchout_policy),
            extra_base_policy=COALESCE(excluded.extra_base_policy,manager.extra_base_policy),
            hit_and_run_policy=COALESCE(excluded.hit_and_run_policy,manager.hit_and_run_policy)",
        params![
            id,
            person_id,
            policy.as_str(),
            strategy.as_ref().and_then(serde_json::Value::as_str),
            steal.as_ref().and_then(serde_json::Value::as_str),
            pitchout.as_ref().and_then(serde_json::Value::as_str),
            extra_base.as_ref().and_then(serde_json::Value::as_str),
            hit_and_run.as_ref().and_then(serde_json::Value::as_str),
        ],
    )?;
    if let Some(team) = team_id {
        tx.execute("DELETE FROM team_manager WHERE manager_id=?1", [id])?;
        tx.execute("INSERT INTO team_manager(team_id,manager_id) VALUES(?1,?2) ON CONFLICT(team_id) DO UPDATE SET manager_id=excluded.manager_id",params![team,id])?;
    }
    tx.commit()?;Ok(())
}
pub fn migrate(conn: &Connection) -> Result<()> {
    conn.execute_batch(include_str!(
        "../../migrations/upgrades/add_batting_personnel.sql"
    ))?;
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    super::manager_profile::migrate(&tx)?;
    ensure_lineup_strategy(&tx)?;
    ensure_steal_policy(&tx)?;
    ensure_pitchout_policy(&tx)?;
    ensure_extra_base_policy(&tx)?;
    ensure_hit_and_run_policy(&tx)?;
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_managers_have_stable_styles_and_explicit_settings_survive_updates() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE team(id INTEGER PRIMARY KEY);
             INSERT INTO team VALUES(1),(2);
             CREATE TABLE manager(id INTEGER PRIMARY KEY,name TEXT NOT NULL,batting_policy TEXT NOT NULL);
             CREATE TABLE team_manager(team_id INTEGER PRIMARY KEY,manager_id INTEGER UNIQUE);
             INSERT INTO manager VALUES(2,'First','situational'),(3,'Second','situational');
             INSERT INTO team_manager VALUES(1,2),(2,3);",
        ).unwrap();
        conn.execute_batch(include_str!("../../migrations/ddl/player_info_table.sql")).unwrap();
        assert_eq!(
            load_team_manager(&conn, 1)
                .unwrap()
                .unwrap()
                .lineup_strategy,
            ManagerLineupStrategy::BattingFirst
        );
        migrate(&conn).unwrap();
        migrate(&conn).unwrap();
        assert_eq!(
            load_team_manager(&conn, 2)
                .unwrap()
                .unwrap()
                .lineup_strategy,
            ManagerLineupStrategy::DefenseFirst
        );

        save_manager_settings(
            &mut conn,
            2,
            "First",
            ManagerBattingPolicy::Situational,
            None,
            Some(ManagerLineupStrategy::ConditionFirst),
            Some(ManagerStealPolicy::Aggressive),
            Some(PitchoutPolicy::Off),
            Some(ExtraBaseTendency::Conservative),
            Some(HitAndRunPolicy::Selective),
        )
        .unwrap();
        save_manager_settings(
            &mut conn,
            2,
            "Updated",
            ManagerBattingPolicy::SeekLineDrive,
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let manager = load_team_manager(&conn, 1).unwrap().unwrap();
        assert_eq!(
            manager.lineup_strategy,
            ManagerLineupStrategy::ConditionFirst
        );
        assert_eq!(manager.batting_policy, ManagerBattingPolicy::SeekLineDrive);
        assert_eq!(manager.name, "Updated");
        assert_eq!(manager.steal_policy, ManagerStealPolicy::Aggressive);
        assert_eq!(manager.pitchout_policy, PitchoutPolicy::Off);
        assert_eq!(manager.extra_base_policy, ExtraBaseTendency::Conservative);
        assert_eq!(manager.hit_and_run_policy, HitAndRunPolicy::Selective);
    }

    #[test]
    fn runner_tendency_survives_loading_a_legacy_running_skills_row() {
        use crate::domain::shared::player::RunningSkills;
        use crate::repositories::db::FromRow;

        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE running_skills(player_id INTEGER PRIMARY KEY, speed REAL, lead_distance REAL, start_reaction REAL);
             INSERT INTO running_skills VALUES(7, 7.5, 4.0, 0.2);",
        ).unwrap();
        fn load(conn: &Connection) -> RunningSkills {
            conn.prepare("SELECT * FROM running_skills WHERE player_id=7")
                .unwrap()
                .query_and_then([], RunningSkills::from_row)
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
        }
        assert_eq!(load(&conn).extra_base_tendency, ExtraBaseTendency::Balanced);
        save_runner_tendency(&mut conn, 7, ExtraBaseTendency::Aggressive).unwrap();
        assert_eq!(
            load(&conn).extra_base_tendency,
            ExtraBaseTendency::Aggressive
        );
        assert_eq!(load(&conn).speed, 7.5);
        assert!(save_runner_tendency(&mut conn, 9, ExtraBaseTendency::Conservative).is_err());
    }

    #[test]
    fn migration_persistence_transfer_and_rollback_preserve_people() {
        let mut conn=Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE team(id INTEGER PRIMARY KEY);INSERT INTO team VALUES(1),(2);").unwrap();
        conn.execute_batch(include_str!("../../migrations/ddl/player_info_table.sql")).unwrap();
        conn.execute("INSERT INTO player_info(id,team_id,first_name,last_name,birth_date,height_cm,weight_kg,birthplace,uniform_number) VALUES(7,1,'Test','Player','2000-01-01',180,87,'東京都',7)",[]).unwrap();
        assert_eq!(load_character(&conn, 7).unwrap(), BatterCharacter::Balanced);
        assert!(load_team_manager(&conn, 1).unwrap().is_none());
        migrate(&conn).unwrap();
        save_character(&conn, 7, BatterCharacter::Adaptive).unwrap();
        let manager = Manager {
            id: 50,
            name: "Independent manager".into(),
            batting_policy: ManagerBattingPolicy::Situational,
            lineup_strategy: ManagerLineupStrategy::DefenseFirst,
            steal_policy: Default::default(),
            extra_base_policy: Default::default(),
            hit_and_run_policy: Default::default(),
            pitchout_policy: Default::default(),
        };
        save_manager(&mut conn, &manager, Some(1)).unwrap();
        migrate(&conn).unwrap();
        assert_eq!(load_character(&conn, 7).unwrap(), BatterCharacter::Adaptive);
        assert_eq!(load_team_manager(&conn, 1).unwrap(), Some(manager.clone()));
        save_manager(&mut conn, &manager, Some(2)).unwrap();
        assert!(load_team_manager(&conn, 1).unwrap().is_none());
        assert_eq!(load_team_manager(&conn, 2).unwrap(), Some(manager.clone()));
        let bad = Manager {
            name: "Must not persist".into(),
            ..manager.clone()
        };
        assert!(save_manager(&mut conn, &bad, Some(999)).is_err());
        assert_eq!(load_team_manager(&conn, 2).unwrap(), Some(manager));
        assert!(save_character(&conn, 99, BatterCharacter::Adaptive).is_err());
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM manager", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );
    }
}
