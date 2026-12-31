#[cfg(feature = "gui")]
use crate::domain::strategy::manager_office::BattingOrder;
use crate::domain::{
    shared::game::GameSchedule,
    strategy::manager_office::{
        GamePlan, PINCH_HITTERS, REST_DAYS, ROTATION_SIZE, Rotation, SETUP_SLOTS,
    },
    strategy::position_player_usage::FielderPolicy,
};
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension};

pub(crate) fn load(conn: &Connection, team: u16) -> Result<Option<GamePlan>> {
    if !conn.table_exists(None, "manager_office")? {
        return Ok(None);
    }
    let pinch_hitters =
        if super::fielding_scoring::has_column(conn, "manager_office", "pinch_hitters")? {
            "pinch_hitters"
        } else {
            "NULL"
        };
    let fielder_policy =
        if super::fielding_scoring::has_column(conn, "manager_office", "fielder_policy")? {
            "fielder_policy"
        } else {
            "NULL"
        };
    let row = conn
        .query_row(
            &format!(
                "SELECT rotation,batting_order,{pinch_hitters},{fielder_policy} FROM manager_office WHERE team_id=?1"
            ),
            [team],
            |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            },
        )
        .optional()?;
    let Some((rotation, order, pinch_hitters, fielder_policy)) = row else {
        return Ok(None);
    };
    let mut rotation: Rotation = rotation
        .as_deref()
        .map(serde_json::from_str)
        .transpose()?
        .unwrap_or_default();
    rotation.starters.truncate(ROTATION_SIZE);
    rotation.setups.truncate(SETUP_SLOTS);
    let mut pinch_hitters: Vec<i64> = pinch_hitters
        .as_deref()
        .map(serde_json::from_str)
        .transpose()?
        .unwrap_or_default();
    pinch_hitters.truncate(PINCH_HITTERS);
    let fielder_policy: Option<FielderPolicy> = fielder_policy
        .as_deref()
        .map(serde_json::from_str)
        .transpose()?;
    anyhow::ensure!(
        fielder_policy.is_none_or(FielderPolicy::valid),
        "Invalid fielder policy parameters"
    );
    Ok(Some(GamePlan {
        team,
        rotation,
        order: order.as_deref().map(serde_json::from_str).transpose()?,
        pinch_hitters,
        fielder_policy,
        ..Default::default()
    }))
}

pub(super) fn for_game(conn: &Connection, game: &GameSchedule) -> Result<Option<GamePlan>> {
    if !conn.table_exists(None, "manager_office")? {
        return Ok(None);
    }
    let Some(team) = super::game_mode::read(conn)?
        .filter(|team| *team == game.home_team.id || *team == game.away_team.id)
    else {
        return Ok(None);
    };
    if !conn
        .query_row(
            "SELECT actual_date IS NULL FROM game WHERE id=?1",
            [game.id],
            |row| row.get::<_, bool>(0),
        )
        .optional()?
        .unwrap_or(false)
    {
        return Ok(None);
    }
    let Some(mut plan) = load(conn, team)? else {
        return Ok(None);
    };
    if plan.rotation == Rotation::default() {
        return Ok(Some(plan));
    }

    let has_roster = conn.table_exists(None, "game_roster")?;
    let (join, historical_team) = if has_roster {
        (
            "LEFT JOIN game_roster r ON r.game_id=g.id AND r.player_id=e.player_id",
            "COALESCE(r.team_id,?1)",
        )
    } else {
        ("", "?1")
    };
    let mut query = conn.prepare_cached(&format!(
        "SELECT e.player_id,g.actual_date,g.season,({historical_team}=?1 AND ?1 IN (g.home_team_id,g.away_team_id))
         FROM game g JOIN player_game_entry e ON e.game_id=g.id
         JOIN player_info p ON p.id=e.player_id {join}
         WHERE p.team_id=?1 AND e.position='P' AND e.start_count_seq=1 AND COALESCE(e.end_count_seq,1)>=1
           AND g.actual_date!='1900-01-01'
           AND (g.season=?2 OR g.actual_date>=date(?3,?6))
           AND (g.actual_date,COALESCE(g.seq,0),g.id)<(?3,?4,?5)
         ORDER BY g.actual_date DESC,COALESCE(g.seq,0) DESC,g.id DESC",
    ))?;
    let rest_window = format!("-{REST_DAYS} days");
    let mut rows = query.query((
        team,
        game.season,
        game.planned_date,
        game.seq,
        game.id,
        rest_window,
    ))?;
    while let Some(row) = rows.next()? {
        let id = row.get(0)?;
        plan.last_starts.entry(id).or_insert(row.get(1)?);
        if plan.last_primary.is_none()
            && row.get::<_, u16>(2)? == game.season
            && row.get::<_, bool>(3)?
        {
            if plan.rotation.starters.contains(&id) {
                plan.last_primary = Some(id);
            } else if plan
                .rotation
                .others
                .iter()
                .flatten()
                .any(|p| p.id == id && p.long)
            {
                plan.spot_starts += 1;
            }
        }
    }
    Ok(Some(plan))
}

#[cfg(feature = "gui")]
pub(crate) enum Change {
    Pitching {
        rotation: Rotation,
        policy: crate::domain::strategy::bullpen::Settings,
    },
    Fielders {
        order: Option<BattingOrder>,
        pinch_hitters: Vec<i64>,
        policy: Option<FielderPolicy>,
    },
}

#[cfg(feature = "gui")]
pub(crate) fn save(
    conn: &mut Connection,
    team: u16,
    players: &[crate::domain::shared::player::Player],
    change: &Change,
) -> Result<()> {
    use crate::domain::shared::player::Position;
    use anyhow::ensure;
    use std::collections::HashSet;

    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    ensure!(
        super::game_mode::read(&tx)? == Some(team),
        "Only the managed team can set its lineup"
    );
    tx.execute_batch(include_str!("../../migrations/ddl/manager_office.sql"))?;
    let eligible = |id, position| -> Result<bool> {
        Ok(players
            .iter()
            .any(|p| p.info.id == id && p.can_play(position))
            && tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM player_info WHERE team_id=?1 AND id=?2)",
                (team, id),
                |row| row.get::<_, bool>(0),
            )?)
    };
    let mut selected = HashSet::new();
    match change {
        Change::Pitching { rotation, policy } => {
            ensure!(
                rotation.complete(),
                "Select six starters, two setup pitchers and a closer"
            );
            let active = super::registration::active_ids(&tx, team, players)?;
            for id in rotation.required() {
                ensure!(
                    selected.insert(id) && active.contains(&id) && eligible(id, Position::P)?,
                    "Select distinct first-team pitchers"
                );
            }
            for pitcher in rotation.others.iter().flatten() {
                let id = pitcher.id;
                ensure!(
                    selected.insert(id) && active.contains(&id) && eligible(id, Position::P)?,
                    "Assign relief duties to distinct remaining first-team pitchers"
                );
            }
            super::bullpen::write_settings(&tx, team, *policy)?;
            tx.execute(
                "INSERT INTO manager_office(team_id,rotation) VALUES(?1,?2)
                 ON CONFLICT(team_id) DO UPDATE SET rotation=excluded.rotation",
                (team, serde_json::to_string(rotation)?),
            )?;
        }
        Change::Fielders {
            order,
            pinch_hitters,
            policy,
        } => {
            ensure!(
                policy.is_none_or(FielderPolicy::valid),
                "Invalid fielder policy parameters"
            );
            if let Some(order) = order {
                let mut positions = HashSet::new();
                for slot in &order.0 {
                    ensure!(
                        slot.position != Position::P
                            && Position::ALL.contains(&slot.position)
                            && positions.insert(slot.position),
                        "Each batting slot needs a distinct fielding position"
                    );
                    if let Some(id) = slot.player {
                        ensure!(
                            selected.insert(id) && eligible(id, slot.position)?,
                            "Select distinct players who can play their assigned positions"
                        );
                    }
                }
            }
            ensure!(
                pinch_hitters.len() <= PINCH_HITTERS,
                "Too many pinch hitters"
            );
            selected.clear();
            for &id in pinch_hitters {
                ensure!(
                    selected.insert(id) && eligible(id, Position::PH)?,
                    "Select distinct pinch hitters from the managed team"
                );
            }
            if !super::fielding_scoring::has_column(&tx, "manager_office", "pinch_hitters")? {
                tx.execute(
                    "ALTER TABLE manager_office ADD COLUMN pinch_hitters TEXT",
                    [],
                )?;
            }
            tx.execute(
                "INSERT INTO manager_office(team_id,batting_order,pinch_hitters) VALUES(?1,?2,?3)
                 ON CONFLICT(team_id) DO UPDATE SET batting_order=excluded.batting_order,pinch_hitters=excluded.pinch_hitters",
                (team, order.as_ref().map(serde_json::to_string).transpose()?, serde_json::to_string(pinch_hitters)?),
            )?;
            if let Some(policy) = policy {
                if !super::fielding_scoring::has_column(&tx, "manager_office", "fielder_policy")? {
                    tx.execute("ALTER TABLE manager_office ADD COLUMN fielder_policy TEXT", [])?;
                }
                tx.execute(
                    "UPDATE manager_office SET fielder_policy=?2 WHERE team_id=?1",
                    (team, serde_json::to_string(policy)?),
                )?;
            }
        }
    }
    tx.commit()?;
    Ok(())
}

#[cfg(all(test, feature = "gui"))]
mod tests {
    use super::*;
    use crate::domain::{
        shared::player::Position,
        test_support::{game_schedule, player},
    };

    #[test]
    fn office_saves_independent_settings_and_reads_only_prior_starts() -> Result<()> {
        let mut conn = Connection::open_in_memory()?;
        conn.execute_batch(
            "CREATE TABLE team(id,league_id); INSERT INTO team VALUES(1,1),(2,1);
             CREATE TABLE league(id); INSERT INTO league VALUES(1);
             CREATE TABLE user_game_mode(id,team_id); INSERT INTO user_game_mode VALUES(1,1);
             CREATE TABLE manager_office(team_id INTEGER PRIMARY KEY,rotation TEXT,batting_order TEXT);
             CREATE TABLE team_manager(team_id,manager_id); INSERT INTO team_manager VALUES(1,10);
             CREATE TABLE bullpen_policy(team_id,manager_id,policy,PRIMARY KEY(team_id,manager_id));
             INSERT INTO bullpen_policy VALUES(1,10,'Protect');
             CREATE TABLE player_info(id,team_id); INSERT INTO player_info VALUES(11,1),(12,1),(13,1),(14,1),(15,1),(16,1),(17,1),(18,1),(19,1),(20,1),(21,2),(22,1);
             CREATE TABLE game(id,season,seq,actual_date,home_team_id,away_team_id);
             INSERT INTO game VALUES(1,2026,1,'2026-04-01',1,2),(2,2026,1,'2026-04-05',2,1),
                (3,2026,2,'2026-04-05',2,1),(4,2026,3,NULL,2,1),(5,2026,4,'2026-04-05',2,1);
             CREATE TABLE player_game_entry(game_id,start_count_seq,end_count_seq,position,player_id);
             INSERT INTO player_game_entry VALUES(1,1,10,'P',11),(2,50,100,'P',13),
                (2,1,0,'P',12),(2,1,49,'P',22),(3,1,90,'P',12),(5,1,90,'P',11);
             CREATE TABLE game_roster(game_id,player_id,team_id);
             INSERT INTO game_roster VALUES(1,11,1),(2,22,1),(3,12,2),(5,11,1);",
        )?;
        use crate::domain::strategy::{
            bullpen::Policy, manager_office::OtherPitcher, pitching_usage::PitcherRole,
        };
        let mut roster: Vec<_> = [11, 12, 13, 15, 16, 17, 18, 19, 20, 21, 22]
            .into_iter()
            .map(|id| player(id, Position::P, None))
            .collect();
        roster.push(player(14, Position::C, None));
        assert!(load(&conn, 1)?.is_none());
        conn.execute(
            "INSERT INTO manager_office(team_id,rotation) VALUES(1,?1)",
            [r#"{"starters":[11,12,13,15,16,17],"reserves":[18,19],"others":{"22":"Long","19":"MopUp"}}"#],
        )?;
        let loaded = load(&conn, 1)?.unwrap();
        assert_eq!(loaded.rotation.starters, [11, 12, 13, 15, 16, 17]);
        assert!(loaded.rotation.setups.is_empty());
        assert_eq!(loaded.rotation.role(22), PitcherRole::Long);
        assert_eq!(loaded.rotation.role(19), PitcherRole::MopUp);
        assert!(loaded.pinch_hitters.is_empty());
        assert!(loaded.fielder_policy.is_none());
        assert_eq!(
            super::super::bullpen::settings(&conn, 1, 10)?,
            Policy::Protect.settings()
        );
        let rotation = Rotation {
            starters: vec![11, 12, 15, 16, 17, 18],
            setups: vec![13, 19],
            closer: Some(20),
            others: vec![
                None,
                Some(OtherPitcher::from_role(22, PitcherRole::LongMopUp)),
            ],
        };
        let mut policy = Policy::WinNow.settings();
        policy.params.close_fatigue_limit = 0.77;
        let change = Change::Pitching {
            rotation: rotation.clone(),
            policy,
        };
        assert!(save(&mut conn, 2, &roster, &change).is_err());
        let mut incomplete = rotation.clone();
        incomplete.closer = None;
        assert!(
            save(
                &mut conn,
                1,
                &roster,
                &Change::Pitching {
                    rotation: incomplete,
                    policy
                }
            )
            .is_err()
        );
        let mut outsider = rotation.clone();
        outsider.closer = Some(21);
        assert!(
            save(
                &mut conn,
                1,
                &roster,
                &Change::Pitching {
                    rotation: outsider,
                    policy
                }
            )
            .is_err()
        );
        save(&mut conn, 1, &roster, &change)?;
        assert_eq!(super::super::bullpen::settings(&conn, 1, 10)?, policy);
        let mut invalid = policy;
        invalid.params.fatigue_bands[2] = 0.01;
        assert!(
            save(
                &mut conn,
                1,
                &roster,
                &Change::Pitching {
                    rotation: rotation.clone(),
                    policy: invalid
                }
            )
            .is_err()
        );
        assert_eq!(super::super::bullpen::settings(&conn, 1, 10)?, policy);
        let mut order = BattingOrder::default();
        order.0[0].player = Some(14);
        let mut fielders = crate::domain::strategy::position_player_usage::ManagerLineupStrategy::DefenseFirst.settings();
        fielders.defense.min_fatigue = 0.71;
        assert!(
            save(
                &mut conn,
                1,
                &roster,
                &Change::Fielders {
                    order: Some(order.clone()),
                    pinch_hitters: vec![14],
                    policy: Some(fielders),
                }
            )
            .is_ok()
        );
        order.0[1].player = Some(14);
        assert!(
            save(
                &mut conn,
                1,
                &roster,
                &Change::Fielders {
                    order: Some(order),
                    pinch_hitters: vec![],
                    policy: None,
                }
            )
            .is_err()
        );
        assert!(
            save(
                &mut conn,
                1,
                &roster,
                &Change::Fielders {
                    order: None,
                    pinch_hitters: vec![11],
                    policy: None,
                }
            )
            .is_err()
        );
        assert!(
            save(
                &mut conn,
                1,
                &roster,
                &Change::Fielders {
                    order: None,
                    pinch_hitters: vec![14, 14],
                    policy: None,
                }
            )
            .is_err()
        );
        let mut invalid = fielders;
        invalid.pinch_hit.max_margin = invalid.pinch_hit.development_margin;
        assert!(
            save(&mut conn, 1, &roster, &Change::Fielders {
                order: None,
                pinch_hitters: vec![],
                policy: Some(invalid),
            }).is_err()
        );

        let mut game = game_schedule();
        game.id = 4;
        game.seq = 3;
        game.planned_date = "2026-04-05".parse().unwrap();
        let pregame = for_game(&conn, &game)?.unwrap();
        assert_eq!(pregame.rotation, rotation);
        assert_eq!(pregame.pinch_hitters, [14]);
        assert_eq!(pregame.fielder_policy, Some(fielders));
        assert_eq!(pregame.order.unwrap().0[0].player, Some(14));
        assert_eq!(pregame.last_primary, Some(11));
        assert_eq!(pregame.spot_starts, 1);
        assert_eq!(
            pregame.last_starts[&11],
            "2026-04-01".parse::<chrono::NaiveDate>().unwrap()
        );
        assert_eq!(pregame.last_starts[&12], game.planned_date);
        assert_eq!(pregame.last_starts[&22], game.planned_date);
        assert!(!pregame.last_starts.contains_key(&13));
        save(
            &mut conn,
            1,
            &roster,
            &Change::Fielders {
                order: None,
                pinch_hitters: vec![],
                policy: None,
            },
        )?;
        let reset = load(&conn, 1)?.unwrap();
        assert!(reset.order.is_none());
        assert_eq!(reset.rotation, rotation);
        assert_eq!(reset.fielder_policy, Some(fielders));
        conn.execute("DELETE FROM user_game_mode", [])?;
        assert!(for_game(&conn, &game)?.is_none());
        Ok(())
    }
}
