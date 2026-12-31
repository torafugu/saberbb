use crate::domain::{
    shared::game::{GameResult, GameSchedule},
    strategy::bullpen::{History, Policy, Settings},
};
use anyhow::Result;
use chrono::NaiveDate;
use rusqlite::{Connection, OptionalExtension};
use std::collections::{BTreeMap, BTreeSet};

pub fn record(conn: &Connection, game: &GameResult) -> Result<()> {
    if !conn.table_exists(None, "game_bullpen")? {
        if game.bullpen.is_empty() {
            return Ok(());
        }
        conn.execute_batch(include_str!("../../migrations/ddl/game_bullpen.sql"))?;
    }
    conn.execute("DELETE FROM game_bullpen WHERE game_id=?1", [game.id])?;
    let mut insert=conn.prepare_cached("INSERT INTO game_bullpen
        (game_id,team_id,manager_id,player_id,role,warmup,slow_share,reference_pitches,entering,streak)
        VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)")?;
    for (&id, u) in &game.bullpen {
        insert.execute((
            game.id,
            u.team,
            u.manager,
            id,
            u.role.as_ref(),
            u.warmup,
            u.slow_share(),
            u.reference,
            u.entering,
            u.streak,
        ))?;
    }
    Ok(())
}

pub fn settings(conn: &Connection, team: u16, manager: i64) -> Result<Settings> {
    if !conn.table_exists(None, "bullpen_policy")? {
        return Ok(Settings::default());
    }
    let column = if super::fielding_scoring::has_column(conn, "bullpen_policy", "parameters")? {
        "parameters"
    } else {
        "NULL"
    };
    let row = conn
        .query_row(
            &format!(
                "SELECT policy,{column} FROM bullpen_policy WHERE team_id=?1 AND manager_id=?2"
            ),
            (team, manager),
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
        )
        .optional()?;
    let Some((preset, parameters)) = row else {
        return Ok(Settings::default());
    };
    let mut settings = preset.parse::<Policy>()?.settings();
    if let Some(parameters) = parameters {
        settings.params = serde_json::from_str(&parameters)?;
        anyhow::ensure!(settings.params.valid(), "Invalid bullpen policy parameters");
    }
    Ok(settings)
}

#[cfg(test)]
pub fn policy(conn: &Connection, team: u16, manager: i64) -> Result<Policy> {
    Ok(settings(conn, team, manager)?.preset)
}

#[cfg(feature = "gui")]
pub(super) fn write_settings(conn: &Connection, team: u16, settings: Settings) -> Result<()> {
    anyhow::ensure!(settings.params.valid(), "Invalid bullpen policy parameters");
    conn.execute_batch(include_str!("../../migrations/ddl/bullpen_policy.sql"))?;
    if !super::fielding_scoring::has_column(conn, "bullpen_policy", "parameters")? {
        conn.execute("ALTER TABLE bullpen_policy ADD COLUMN parameters TEXT", [])?;
    }
    let count = conn.execute(
        "INSERT INTO bullpen_policy(team_id,manager_id,policy,parameters)
         SELECT team_id,manager_id,?2,?3 FROM team_manager WHERE team_id=?1
         ON CONFLICT(team_id,manager_id) DO UPDATE SET policy=excluded.policy,parameters=excluded.parameters",
        (team, settings.preset.as_ref(), serde_json::to_string(&settings.params)?),
    )?;
    anyhow::ensure!(count == 1, "Missing manager");
    Ok(())
}

#[cfg(all(test, feature = "gui"))]
pub fn save(conn: &mut Connection, team: u16, policy: Policy) -> Result<()> {
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    anyhow::ensure!(
        super::game_mode::read(&tx)? == Some(team),
        "Only the managed team can change policy"
    );
    write_settings(&tx, team, policy.settings())?;
    tx.commit()?;
    Ok(())
}

pub fn history(conn: &Connection, game: &GameSchedule) -> Result<History> {
    let mut h = History {
        today: game.planned_date,
        ..Default::default()
    };
    let snapshots = conn.table_exists(None, "game_bullpen")?;
    for team in [&game.away_team, &game.home_team] {
        let manager = team.manager.as_ref().map_or(0, |m| m.id);
        h.policies.insert(team.id, settings(conn, team.id, manager)?);
        if snapshots {
            let mut q=conn.prepare_cached("SELECT b.player_id,g.actual_date,b.role FROM game_bullpen b JOIN game g ON g.id=b.game_id
              WHERE b.team_id=?1 AND b.manager_id=?2 AND g.season=?3
              AND (g.actual_date,COALESCE(g.seq,0),g.id)<(?4,?5,?6)
              AND g.actual_date>=date(?4,'-14 days')
              ORDER BY g.actual_date DESC,COALESCE(g.seq,0) DESC,g.id DESC")?;
            let mut rows = q.query((
                team.id,
                manager,
                game.season,
                game.planned_date,
                game.seq,
                game.id,
            ))?;
            while let Some(row) = rows.next()? {
                h.previous
                    .entry(row.get(0)?)
                    .or_insert((row.get(1)?, row.get::<_, String>(2)?.parse()?));
            }
        }
    }
    if conn.table_exists(None, "game_pitcher_workload")? {
        let mut days: BTreeMap<i64, BTreeSet<i64>> = BTreeMap::new();
        let mut q=conn.prepare_cached("SELECT w.player_id,g.actual_date FROM game_pitcher_workload w JOIN game g ON g.id=w.game_id
            JOIN player_info p ON p.id=w.player_id WHERE p.team_id IN (?1,?2)
            AND g.actual_date BETWEEN date(?3,'-7 days') AND ?3
            AND (g.actual_date,COALESCE(g.seq,0),g.id)<(?3,?4,?5)")?;
        let mut rows = q.query((
            game.away_team.id,
            game.home_team.id,
            game.planned_date,
            game.seq,
            game.id,
        ))?;
        while let Some(row) = rows.next()? {
            let elapsed = (game.planned_date - row.get::<_, NaiveDate>(1)?).num_days();
            days.entry(row.get(0)?).or_default().insert(elapsed);
        }
        for (id, dates) in days {
            let streak = (1..=7).take_while(|i| dates.contains(i)).count() as u8;
            h.streak.insert(id, streak + u8::from(dates.contains(&0)));
        }
    }
    Ok(h)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{
        strategy::{bullpen::Usage, pitching_usage::PitcherRole},
        test_support::game_schedule,
    };
    use crate::repositories::pitcher_workload;
    #[test]
    fn preparation_survives_reload_without_an_appearance_and_rest_breaks_streak() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE game(id INTEGER PRIMARY KEY,season,seq,actual_date);
            INSERT INTO game VALUES(1,2026,1,'2026-03-30'),(2,2026,2,'2026-03-31');
            CREATE TABLE player_info(id,team_id); INSERT INTO player_info VALUES(1,1),(2,1);
            CREATE TABLE pitcher_info(player_id,stamina);",
        )?;
        db.execute_batch(include_str!(
            "../../migrations/ddl/game_pitcher_workload_table.sql"
        ))?;
        db.execute_batch(
            "INSERT INTO game_pitcher_workload VALUES(1,1,20,0,100.),(2,1,15,0,100.);",
        )?;
        let mut game = game_schedule();
        game.id = 3;
        let mut result = GameResult::new(2, game.planned_date.pred_opt().unwrap(), &[], &[]);
        let u = Usage {
            team: 1,
            manager: 0,
            role: PitcherRole::Setup,
            reference: 100.,
            entering: 10.,
            streak: 1,
            warmup: 10,
        };
        result.bullpen.insert(1, u.clone());
        result.bullpen.insert(
            2,
            Usage {
                entering: 0.,
                streak: 0,
                warmup: 6,
                ..u
            },
        );
        record(&db, &result)?;
        record(&db, &result)?;
        let h = history(&db, &game)?;
        assert_eq!(h.streak[&1], 2);
        assert!(!h.streak.contains_key(&2));
        assert_eq!(h.previous[&2].1, PitcherRole::Setup);
        let loads = pitcher_workload::load_before_game(&db, &game)?;
        assert!(loads[&1] > 17.5);
        assert_eq!(loads[&2], 3.);
        let saved = pitcher_workload::load_game(&db, 2)?;
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[&1].pitches, 15);
        assert_eq!(saved[&1].leaving_ratio(), 0.35);
        game.planned_date = game.planned_date.succ_opt().unwrap();
        assert_eq!(history(&db, &game)?.streak[&1], 0);
        pitcher_workload::clear(&db)?;
        assert!(history(&db, &game)?.previous.is_empty());
        Ok(())
    }
}
