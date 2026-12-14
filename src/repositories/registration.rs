use crate::domain::{registration::initial, shared::player::Player};
use anyhow::Result;
use rusqlite::Connection;
use std::collections::HashSet;

// Teams without manual changes use a deterministic selection, including on old databases.
pub(crate) fn active_ids(conn: &Connection, team: u16, players: &[Player]) -> Result<HashSet<i64>> {
    if conn.table_exists(None, "team_registration")? {
        let mut statement =
            conn.prepare("SELECT player_id FROM team_registration WHERE team_id=?1 AND active=1")?;
        let mut ids = statement
            .query_map([team], |r| r.get(0))?
            .collect::<rusqlite::Result<HashSet<i64>>>()?;
        if !ids.is_empty()
            || conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM team_registration WHERE team_id=?1)",
                [team],
                |r| r.get::<_, bool>(0),
            )?
        {
            ids.retain(|id| players.iter().any(|p| p.info.id == *id));
            return Ok(ids);
        }
    }
    Ok(initial(players))
}

#[cfg(feature = "gui")]
pub(crate) mod moves {
    use super::*;
    use crate::domain::{registration::LIMIT, shared::player::Position};
    use anyhow::ensure;
    use chrono::{Days, NaiveDate};
    use rusqlite::TransactionBehavior;
    use std::collections::HashMap;

    pub(crate) struct Board {
        pub active: HashSet<i64>,
        pub date: NaiveDate,
        pub locked: HashMap<i64, NaiveDate>,
        pub missing: Vec<Position>,
        pub protected: HashSet<i64>,
    }

    pub(crate) fn board(conn: &Connection, team: u16, players: &[Player]) -> Result<Board> {
        let weather = crate::repositories::weather::column(conn)?;
        let date = conn.query_row(
            &format!(
                "SELECT COALESCE(
            MIN(CASE WHEN actual_date IS NULL AND {weather} IS NOT 'Rain' AND ?1 IN (home_team_id,away_team_id) THEN planned_date END),
            MAX(NULLIF(actual_date,'1900-01-01')),
            (SELECT season_start_date FROM game_season LIMIT 1)) FROM game g"
            ),
            [team],
            |r| r.get::<_, NaiveDate>(0),
        )?;
        let mut locked = HashMap::new();
        if conn.table_exists(None, "team_registration")? {
            let mut statement = conn.prepare("SELECT player_id, eligible_on FROM team_registration WHERE team_id=?1 AND eligible_on>?2")?;
            locked = statement
                .query_map((team, date), |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
        }
        let active = active_ids(conn, team, players)?;
        let mut missing = Vec::new();
        let mut protected = HashSet::new();
        // A temporary vacancy can be filled from the farm. Losing the last
        // eligible player would prevent playing the games needed to unlock them.
        let available: Vec<_> = players
            .iter()
            .filter(|p| !locked.contains_key(&p.info.id))
            .collect();
        for pos in Position::ALL.into_iter().filter(|pos| *pos != Position::DH) {
            let mut candidates = available
                .iter()
                .filter(|p| p.defense_skills.position == pos);
            if let Some(only) = candidates.next()
                && candidates.next().is_none()
            {
                protected.insert(only.info.id);
            }
            if !players
                .iter()
                .any(|p| p.defense_skills.position == pos && active.contains(&p.info.id))
            {
                missing.push(pos);
            }
        }
        // Eight fielders plus one hitter are required for the DH lineup.
        let hitters: Vec<_> = available
            .iter()
            .filter(|p| p.defense_skills.position != Position::P)
            .collect();
        if hitters.len() <= 9 {
            protected.extend(hitters.iter().map(|p| p.info.id));
        }
        if hitters
            .iter()
            .filter(|p| active.contains(&p.info.id))
            .count()
            < 9
            && missing.is_empty()
        {
            missing.push(Position::DH);
        }
        Ok(Board {
            date,
            locked,
            active,
            missing,
            protected,
        })
    }

    pub(crate) fn change(
        conn: &mut Connection,
        team: u16,
        players: &[Player],
        id: i64,
        promote: bool,
    ) -> Result<()> {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure!(
            crate::repositories::game_mode::read(&tx)? == Some(team),
            "Only the managed team can change registration"
        );
        let roster = board(&tx, team, players)?;
        ensure!(
            players.iter().any(|p| p.info.id == id)
                && tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM player_info WHERE team_id=?1 AND id=?2)",
                    (team, id),
                    |r| r.get::<_, bool>(0)
                )?,
            "Player is no longer on this team"
        );
        ensure!(
            roster.active.contains(&id) != promote,
            "Registration already changed"
        );
        if promote {
            ensure!(roster.active.len() < LIMIT, "First team is full");
            ensure!(
                !roster.locked.contains_key(&id),
                "Player cannot be registered yet"
            );
        } else {
            ensure!(
                !roster.protected.contains(&id),
                "No eligible replacement for this player"
            );
        }
        // Freeze the initial roster so a demotion leaves a vacancy until a manual promotion.
        if !tx.table_exists(None, "team_registration")? {
            tx.execute_batch(include_str!(
                "../../migrations/ddl/team_registration_table.sql"
            ))?;
        }
        {
            let mut insert = tx.prepare(
                "INSERT OR IGNORE INTO team_registration(team_id,player_id,active) VALUES(?1,?2,?3)"
            )?;
            for p in players {
                insert.execute((team, p.info.id, roster.active.contains(&p.info.id)))?;
            }
        }
        let eligible = if promote {
            None
        } else {
            Some(roster.date + Days::new(10))
        };
        tx.execute(
            "UPDATE team_registration SET active=?3, eligible_on=?4 WHERE team_id=?1 AND player_id=?2",
            (team,id,promote,eligible),
        )?;
        tx.commit()?;
        Ok(())
    }
}

#[cfg(all(test, feature = "gui"))]
mod tests {
    use super::{moves::*, *};
    use crate::domain::{shared::player::Position, test_support::player};
    use chrono::NaiveDate;

    #[test]
    fn registration_checks_team_capacity_and_ten_calendar_days() -> Result<()> {
        let mut db = Connection::open_in_memory()?;
        db.execute_batch("CREATE TABLE league(id INTEGER PRIMARY KEY);
            CREATE TABLE team(id INTEGER PRIMARY KEY,league_id INTEGER);
            CREATE TABLE player_info(id INTEGER PRIMARY KEY,team_id INTEGER);
            CREATE TABLE game_season(season_start_date TEXT);
            CREATE TABLE game(planned_date TEXT,actual_date TEXT,weather TEXT,home_team_id INTEGER,away_team_id INTEGER);
            INSERT INTO league VALUES(1);
            INSERT INTO team VALUES(1,1),(2,1);
            INSERT INTO game_season VALUES('2026-03-28');
            INSERT INTO game VALUES('2026-03-29',NULL,'Rain',1,2),('2026-03-30',NULL,NULL,1,2);")?;
        db.execute_batch(include_str!("../../migrations/ddl/user_game_mode.sql"))?;
        let players: Vec<_> = (1..=33).map(|id| player(id, Position::C, None)).collect();
        for p in &players {
            db.execute("INSERT INTO player_info VALUES(?1,1)", [p.info.id])?;
        }
        assert!(!db.table_exists(None, "team_registration")?);
        assert!(change(&mut db, 1, &players, 1, false).is_err());
        db.execute("INSERT INTO user_game_mode VALUES(1,1)", [])?;
        assert!(change(&mut db, 2, &players, 1, false).is_err());
        assert!(change(&mut db, 1, &players, 32, true).is_err());
        change(&mut db, 1, &players, 1, false)?;
        assert!(change(&mut db, 1, &players, 1, false).is_err());
        let state = board(&db, 1, &players)?;
        assert_eq!(state.active.len(), 30);
        assert_eq!(
            state.locked[&1],
            NaiveDate::from_ymd_opt(2026, 4, 9).unwrap()
        );
        change(&mut db, 1, &players, 32, true)?;
        assert!(change(&mut db, 1, &players, 33, true).is_err());
        change(&mut db, 1, &players, 2, false)?;
        db.execute(
            "UPDATE game SET planned_date='2026-04-08' WHERE weather IS NULL",
            [],
        )?;
        assert!(change(&mut db, 1, &players, 1, true).is_err());
        db.execute(
            "UPDATE game SET planned_date='2026-04-09' WHERE weather IS NULL",
            [],
        )?;
        change(&mut db, 1, &players, 1, true)?;
        let state = board(&db, 1, &players)?;
        assert_eq!(state.active.len(), 31);
        assert!(state.active.contains(&1) && state.active.contains(&32));
        assert!(!state.active.contains(&2) && state.locked.is_empty());
        let mut players = players;
        players[0] = player(1, Position::SS, None);
        assert!(board(&db, 1, &players)?.protected.contains(&1));
        assert!(change(&mut db, 1, &players, 1, false).is_err());
        players[1] = player(2, Position::SS, None);
        change(&mut db, 1, &players, 1, false)?;
        assert!(board(&db, 1, &players)?.missing.contains(&Position::SS));
        change(&mut db, 1, &players, 2, true)?;
        assert!(!board(&db, 1, &players)?.missing.contains(&Position::SS));
        Ok(())
    }
}
