pub(crate) mod farm;
use crate::domain::{
    registration::{
        automatic::{Sample, review_limits},
        initial,
    },
    shared::player::Player,
};
use anyhow::Result;
use rusqlite::Connection;
use std::collections::HashSet;

// Teams without changes use a deterministic selection, including on old databases.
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

use crate::domain::{
    registration::automatic::Registration,
    shared::{game::GameResult, team::Team},
};
use chrono::{Days, NaiveDate};

const HISTORY: &str = include_str!("../../migrations/ddl/registration_history.sql");

pub(super) fn snapshot(conn: &Connection, team: &Team, date: NaiveDate) -> Result<Registration> {
    let mut state = Registration {
        team: team.id,
        active: active_ids(conn, team.id, &team.players)?,
        ..Default::default()
    };
    if conn.table_exists(None, "team_registration")? {
        state.locked = conn
            .prepare("SELECT player_id FROM team_registration WHERE team_id=?1 AND eligible_on>?2")?
            .query_map((team.id, date), |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
    }
    if conn.table_exists(None, "registration_history")? {
        let strategy = team
            .manager
            .as_ref()
            .map(|m| m.lineup_strategy)
            .unwrap_or_default();
        let mut seen = HashSet::new();
        let mut stmt = conn.prepare(
            "SELECT player_id, moved_on, reason, active, game_id FROM registration_history
            WHERE team_id=?1 AND moved_on>=date(?2,'-120 days') AND moved_on<=?2
            ORDER BY moved_on DESC,id DESC",
        )?;
        let mut rows = stmt.query((team.id, date))?;
        while let Some(row) = rows.next()? {
            let id = row.get(0)?;
            let moved: NaiveDate = row.get(1)?;
            let days = (date - moved).num_days();
            let reason = row.get_ref(2)?.as_str()?;
            let up = row.get::<_, bool>(3)?;
            state.resting |= up
                && days < review_limits(strategy).1
                && matches!(reason, "performance" | "fatigue");
            if seen.insert(id) {
                if up {
                    state.promoted.insert(id, (moved, row.get(4)?));
                    if days < 10 {
                        state.recent.insert(id);
                    }
                } else if reason == "performance" {
                    state.slump_days.insert(id, days);
                }
            }
        }
    }
    Ok(state)
}

/// A bullpen assignment alone is not an outing. Only use completed games
/// before this fixture, including game one of a doubleheader.
pub(super) fn recent_outings(
    conn: &Connection,
    state: &mut Registration,
    game: &crate::domain::shared::game::GameSchedule,
) -> Result<()> {
    if !conn.table_exists(None, "game_bullpen")?
        || !conn.table_exists(None, "game_pitching_stat_cache")?
    {
        return Ok(());
    }
    let mut stmt = conn.prepare_cached(
        "SELECT player_id,role FROM (
            SELECT b.player_id, CASE WHEN c.starts>0 THEN 'Starter'
                WHEN b.role='Starter' THEN 'Middle' ELSE b.role END AS role,
                ROW_NUMBER() OVER (PARTITION BY b.player_id
                    ORDER BY g.actual_date DESC,COALESCE(g.seq,0) DESC,g.id DESC) AS rn
            FROM game_bullpen b JOIN game g ON g.id=b.game_id
            JOIN game_pitching_stat_cache c ON c.game_id=g.id AND c.player_id=b.player_id
            WHERE b.team_id=?1 AND g.season=?2 AND g.game_type='Regular' AND c.games>0
              AND g.actual_date>'1900-01-01' AND g.id<>?5
              AND (g.actual_date,COALESCE(g.seq,0),g.id)<(?3,?4,?5)
         ) WHERE rn<=?6 ORDER BY player_id,rn",
    )?;
    let mut rows = stmt.query((
        state.team,
        game.season,
        game.planned_date,
        game.seq,
        game.id,
        crate::domain::registration::automatic::ROLE_WINDOW as i64,
    ))?;
    while let Some(row) = rows.next()? {
        state
            .recent_outings
            .entry(row.get(0)?)
            .or_default()
            .push(row.get::<_, String>(1)?.parse()?);
    }
    Ok(())
}

/// Most recent 50 PA (complete games) within 60 days of today or the demotion.
/// Read only prior games, including the earlier game of a doubleheader.
pub(super) fn batting_sample(
    conn: &Connection,
    state: &mut Registration,
    game: &crate::domain::shared::game::GameSchedule,
) -> Result<()> {
    if !conn.table_exists(None, "game_batting_stat_cache")? {
        return Ok(());
    }
    let mut stmt = conn.prepare(
        "SELECT b.player_id,g.actual_date,COALESCE(g.seq,0),g.id,b.pa,b.ab,
          b.single+b.double+b.triple+b.homerun,b.bb+b.hbp,b.sf,b.single+2*b.double+3*b.triple+4*b.homerun
         FROM game g JOIN game_batting_stat_cache b ON b.game_id=g.id
         JOIN player_info p ON p.id=b.player_id
         WHERE p.team_id=?1 AND g.season=?2 AND g.game_type<>'Exhibition' AND b.pa>0
         AND g.actual_date>=date(?3,'-180 days') AND g.id<>?5
         AND (g.actual_date,COALESCE(g.seq,0),g.id)<(?3,?4,?5)
         ORDER BY g.actual_date DESC,COALESCE(g.seq,0) DESC,g.id DESC")?;
    let mut rows = stmt.query((
        state.team,
        game.season,
        game.planned_date,
        game.seq,
        game.id,
    ))?;
    let mut finished = HashSet::new();
    while let Some(row) = rows.next()? {
        let id: i64 = row.get(0)?;
        if finished.contains(&id) {
            continue;
        }
        let day: NaiveDate = row.get(1)?;
        let age =
            (game.planned_date - day).num_days() - state.slump_days.get(&id).copied().unwrap_or(0);
        if age > 60 {
            finished.insert(id);
            continue;
        }
        if let Some(&(start, game_id)) = state.promoted.get(&id) {
            if day < start {
                finished.insert(id);
                continue;
            }
            if game_id == Some(row.get::<_, u32>(3)?) {
                finished.insert(id);
            }
        }
        let s = state.sample.entry(id).or_insert_with(Sample::default);
        s.games += 1;
        s.pa += row.get::<_, u32>(4)?;
        s.ab += row.get::<_, u32>(5)?;
        s.hits += row.get::<_, u32>(6)?;
        s.free += row.get::<_, u32>(7)?;
        s.sf += row.get::<_, u32>(8)?;
        s.bases += row.get::<_, u32>(9)?;
        if s.pa >= 50 {
            finished.insert(id);
        }
    }
    Ok(())
}

fn record(
    conn: &Connection,
    team: u16,
    date: NaiveDate,
    game: Option<u32>,
    id: i64,
    promote: bool,
    reason: &str,
) -> Result<()> {
    let retired = reason == "retirement";
    let eligible = (!promote && !retired).then(|| date + Days::new(10));
    let lock = if retired {
        Some(crate::domain::shared::injury::PlayerInjury::NEVER)
    } else {
        eligible
    };
    conn.execute("INSERT INTO team_registration(team_id,player_id,active,eligible_on) VALUES(?1,?2,?3,?4)
        ON CONFLICT(team_id,player_id) DO UPDATE SET active=excluded.active,eligible_on=excluded.eligible_on",
        (team,id,promote,lock))?;
    conn.execute("INSERT INTO registration_history(moved_on,game_id,team_id,player_id,active,eligible_on,reason)
        VALUES(?1,?2,?3,?4,?5,?6,?7)",(date,game,team,id,promote,eligible,reason))?;
    Ok(())
}

pub(super) fn save_plan(
    tx: &rusqlite::Transaction,
    game: &GameResult,
    plan: &Registration,
) -> Result<()> {
    if !plan.pitcher_reviews.is_empty() {
        tx.execute_batch(include_str!("../../migrations/ddl/game_pitcher_review.sql"))?;
        tx.execute(
            "INSERT OR REPLACE INTO game_pitcher_review(game_id,team_id,details) VALUES(?1,?2,?3)",
            (game.id, plan.team, serde_json::to_string(&plan.pitcher_reviews)?),
        )?;
    }
    if plan.moves.is_empty() {
        return Ok(());
    }
    if !tx.table_exists(None, "team_registration")? {
        tx.execute_batch(include_str!(
            "../../migrations/ddl/team_registration_table.sql"
        ))?;
    }
    tx.execute_batch(HISTORY)?;
    // Materialize the initial selection only on the first actual change.
    if !tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM team_registration WHERE team_id=?1)",
        [plan.team],
        |r| r.get::<_, bool>(0),
    )? {
        tx.execute(
            "INSERT INTO team_registration(team_id,player_id,active)
            SELECT team_id,id,0 FROM player_info WHERE team_id=?1",
            [plan.team],
        )?;
        let mut activate =
            tx.prepare("UPDATE team_registration SET active=1 WHERE team_id=?1 AND player_id=?2")?;
        for &id in &plan.active {
            activate.execute((plan.team, id))?;
        }
    }
    for &(id, promote, reason) in &plan.moves {
        record(
            tx,
            plan.team,
            game.actual_date,
            Some(game.id),
            id,
            promote,
            reason,
        )?;
        if let Some(detail) = plan.decisions.get(&id) {
            tx.execute(
                "INSERT INTO registration_decision(history_id,detail) VALUES(?1,?2)",
                (tx.last_insert_rowid(), detail.to_string()),
            )?;
        }
    }
    Ok(())
}

#[cfg(feature = "gui")]
pub(crate) mod moves {
    use super::*;
    use crate::domain::{registration::LIMIT, shared::player::Position};
    use anyhow::ensure;
    use chrono::NaiveDate;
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
        let mut locked: HashMap<i64, NaiveDate> = HashMap::new();
        if conn.table_exists(None, "team_registration")? {
            let mut statement = conn.prepare("SELECT player_id, eligible_on FROM team_registration WHERE team_id=?1 AND eligible_on>?2")?;
            locked = statement
                .query_map((team, date), |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
        }
        for injury in super::super::player_injuries::active_for_team(conn, team, date)? {
            if injury.strict_absence() {
                locked
                    .entry(injury.player_id)
                    .and_modify(|d| *d = (*d).max(injury.playable_on()))
                    .or_insert(injury.playable_on());
            }
        }
        let active = active_ids(conn, team, players)?;
        use crate::domain::shared::coverage::{self, Roles};
        let missing = coverage::missing(
            players
                .iter()
                .filter(|p| active.contains(&p.info.id))
                .map(Roles::new),
        );
        let available: Vec<_> = players
            .iter()
            .filter(|p| !locked.contains_key(&p.info.id))
            .collect();
        let roles: Vec<_> = available.iter().map(|p| Roles::new(p)).collect();
        let assigned = coverage::cover(&roles);
        let filled = assigned.iter().flatten().count();
        let mut protected = HashSet::new();
        // Only a matched player can be indispensable. Include unlocked farm players.
        for index in assigned.into_iter().flatten() {
            let mut remaining = roles.clone();
            remaining.remove(index);
            if coverage::cover(&remaining).iter().flatten().count() < filled {
                protected.insert(available[index].info.id);
            }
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
        tx.execute_batch(HISTORY)?;
        record(&tx, team, roster.date, None, id, promote, "manual")?;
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
        assert_eq!(db.query_row("SELECT count(*) FROM registration_history WHERE game_id IS NULL AND reason='manual'",[],|r|r.get::<_,i64>(0))?,4);
        assert_eq!(state.active.len(), 31);
        assert!(state.active.contains(&1) && state.active.contains(&32));
        assert!(!state.active.contains(&2) && state.locked.is_empty());
        let mut players = players;
        players[0] = player(1, Position::SS, None);
        assert!(board(&db, 1, &players)?.protected.contains(&1));
        assert!(change(&mut db, 1, &players, 1, false).is_err());
        // One middle infielder cannot occupy both second and short.
        players[2] = player(3, Position::SB, None);
        players[1] = player(2, Position::SS, None);
        change(&mut db, 1, &players, 1, false)?;
        assert!(board(&db, 1, &players)?.missing.contains(&Position::SS));
        change(&mut db, 1, &players, 2, true)?;
        assert!(!board(&db, 1, &players)?.missing.contains(&Position::SS));
        Ok(())
    }
}

#[cfg(test)]
mod automatic_tests {
    use super::*;
    use crate::domain::{
        shared::player::Position,
        test_support::{player, team, test_date},
    };

    #[test]
    fn recent_roles_use_actual_prior_regular_appearances() -> Result<()> {
        use crate::domain::strategy::pitching_usage::PitcherRole::*;
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE game(id INTEGER PRIMARY KEY,seq,season,game_type,actual_date);
             CREATE TABLE game_pitching_stat_cache(game_id,player_id,starts,games);
             CREATE TABLE game_bullpen(game_id,team_id,player_id,role);
             INSERT INTO game VALUES (1,1,2026,'Regular','2026-04-01'),
             (2,1,2026,'Regular','2026-04-12'), (3,1,2026,'Regular','2026-04-13'),
             (4,1,2026,'Regular','2026-04-14'), (5,2,2026,'Regular','2026-04-14'),
             (6,1,2026,'Exhibition','2026-04-13'),(7,1,2025,'Regular','2026-04-13');
             INSERT INTO game_pitching_stat_cache SELECT id,11,id=4,id<>3 FROM game;
             INSERT INTO game_bullpen SELECT id,1,11,CASE id WHEN 2 THEN 'Long' ELSE 'Setup' END FROM game;"
        )?;
        let mut game = crate::domain::test_support::game_schedule();
        game.season = 2026;
        game.planned_date = "2026-04-14".parse().unwrap();
        game.seq = 2;
        game.id = 5;
        let mut state = Registration {
            team: 1,
            ..Default::default()
        };
        recent_outings(&db, &mut state, &game)?;
        assert_eq!(state.recent_outings[&11], vec![Starter, Long, Setup]);
        Ok(())
    }

    #[test]
    fn sample_uses_only_prior_games_with_pa_in_this_stint() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE player_info(id INTEGER PRIMARY KEY,team_id INTEGER);
            INSERT INTO player_info VALUES(11,1);
            CREATE TABLE game(id INTEGER PRIMARY KEY,seq,season,game_type,actual_date);
            INSERT INTO game VALUES (1,1,2026,'Regular','2026-04-01'),
             (2,1,2026,'Regular','2026-04-12'), (3,1,2026,'Regular','2026-04-13'),
             (4,1,2026,'Regular','2026-04-14'), (5,2,2026,'Regular','2026-04-14'),
             (6,1,2026,'Exhibition','2026-04-13'),(7,1,2025,'Regular','2026-04-13');",
        )?;
        db.execute_batch(include_str!("../../migrations/ddl/stat_cache_table.sql"))?;
        db.execute_batch("INSERT INTO game_batting_stat_cache(game_id,player_id,ab,single,double,triple,homerun,rbi,pa)
            SELECT id,11,4,0,0,0,1,0,CASE WHEN id=3 THEN 0 ELSE 4 END FROM game")?;
        let mut game = crate::domain::test_support::game_schedule();
        game.season = 2026;
        game.planned_date = "2026-04-14".parse().unwrap();
        game.seq = 2;
        game.id = 5;
        let mut state = Registration {
            team: 1,
            ..Default::default()
        };
        state
            .promoted
            .insert(11, ("2026-04-12".parse().unwrap(), Some(2)));
        batting_sample(&db, &mut state, &game)?;
        let s = state.sample[&11];
        assert_eq!((s.games, s.pa, s.hits, s.bases), (2, 8, 2, 8));
        Ok(())
    }

    #[test]
    fn reviews_without_moves_do_not_freeze_the_initial_roster() -> Result<()> {
        let mut db = Connection::open_in_memory()?;
        let plan = Registration {
            team: 1,
            pitcher_reviews: vec![serde_json::json!({"player_id":12})],
            ..Default::default()
        };
        let game = GameResult::new(42, test_date(), &[], &[]);
        let tx = db.transaction()?;
        save_plan(&tx, &game, &plan)?;
        save_plan(&tx, &game, &plan)?;
        tx.commit()?;
        assert!(!db.table_exists(None, "team_registration")?);
        assert!(!db.table_exists(None, "registration_history")?);
        let count = || db.query_row("SELECT COUNT(*) FROM game_pitcher_review", [], |r| r.get::<_, i64>(0));
        assert_eq!(count()?, 1);
        crate::repositories::pitcher_workload::clear(&db)?;
        assert_eq!(count()?, 0);
        Ok(())
    }

    #[test]
    fn automatic_changes_are_atomic_and_follow_the_calendar() -> Result<()> {
        let mut db = Connection::open_in_memory()?;
        db.execute_batch("CREATE TABLE player_info(id INTEGER PRIMARY KEY, team_id INTEGER)")?;
        let mut club = team(1, "AAA", 1);
        club.players
            .extend((11..=32).map(|id| player(id, Position::LF, None)));
        for p in &club.players {
            db.execute("INSERT INTO player_info VALUES(?1,1)", [p.info.id])?;
        }
        let date = test_date();
        let mut plan = snapshot(&db, &club, date)?;
        assert!(plan.active.remove(&11));
        assert!(plan.active.insert(32));
        plan.moves = vec![(11, false, "performance"), (32, true, "performance")];
        plan.decisions.insert(32, serde_json::json!({"group_rank":1}));
        let game = GameResult::new(42, date, &[], &[]);
        let tx = db.transaction()?;
        save_plan(&tx, &game, &plan)?;
        tx.rollback()?;
        assert!(!db.table_exists(None, "registration_history")?);
        assert!(snapshot(&db, &club, date)?.active.contains(&11));
        let tx = db.transaction()?;
        save_plan(&tx, &game, &plan)?;
        tx.commit()?;
        assert_eq!(db.query_row("SELECT player_id FROM registration_history h
            JOIN registration_decision d ON d.history_id=h.id", [], |r|r.get::<_,i64>(0))?,32);
        let next = |days| snapshot(&db, &club, date + Days::new(days));
        assert_eq!(next(1)?.active, plan.active);
        assert!(next(9)?.resting && !next(10)?.resting);
        assert!(next(9)?.locked.contains(&11));
        assert!(next(9)?.recent.contains(&32));
        assert!(next(10)?.locked.is_empty() && next(10)?.recent.is_empty());
        record(&db, 1, date, Some(42), 32, false, "retirement")?;
        assert!(!next(365)?.active.contains(&32));
        assert!(next(365)?.locked.contains(&32));
        assert!(db.query_row(
            "SELECT eligible_on IS NULL FROM registration_history WHERE reason='retirement'",
            [],
            |r| r.get::<_, bool>(0)
        )?);
        assert_eq!(db.query_row("SELECT count(*) FROM registration_history WHERE game_id=42 AND reason='performance'",[],|r|r.get::<_,i64>(0))?,2);
        Ok(())
    }
}

#[cfg(any(test, feature = "gui"))]
pub(crate) mod notices;
