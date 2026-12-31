#[cfg(feature = "gui")]
use crate::domain::strategy::manager_office::BattingOrder;
use crate::domain::{
    shared::game::GameSchedule,
    strategy::manager_office::{GamePlan, REST_DAYS, Rotation},
};
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension};

pub(crate) fn load(conn: &Connection, team: u16) -> Result<Option<GamePlan>> {
    if !conn.table_exists(None, "manager_office")? {
        return Ok(None);
    }
    let row = conn
        .query_row(
            "SELECT rotation,batting_order FROM manager_office WHERE team_id=?1",
            [team],
            |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get::<_, Option<String>>(1)?,
                ))
            },
        )
        .optional()?;
    let Some((rotation, order)) = row else {
        return Ok(None);
    };
    Ok(Some(GamePlan {
        team,
        rotation: rotation
            .as_deref()
            .map(serde_json::from_str)
            .transpose()?
            .unwrap_or_default(),
        order: order.as_deref().map(serde_json::from_str).transpose()?,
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
            && plan.rotation.starters.contains(&id)
            && row.get::<_, u16>(2)? == game.season
            && row.get::<_, bool>(3)?
        {
            plan.last_primary = Some(id);
        }
    }
    Ok(Some(plan))
}

#[cfg(feature = "gui")]
pub(crate) enum Change {
    Rotation(Rotation),
    BattingOrder(Option<BattingOrder>),
}

#[cfg(feature = "gui")]
pub(crate) fn save(
    conn: &mut Connection,
    team: u16,
    players: &[crate::domain::shared::player::Player],
    change: &Change,
) -> Result<()> {
    use crate::domain::{
        shared::player::Position,
        strategy::manager_office::{ROTATION_SIZE, SPOT_STARTERS},
    };
    use anyhow::ensure;
    use std::collections::HashSet;

    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    ensure!(
        super::game_mode::read(&tx)? == Some(team),
        "Only the managed team can set its lineup"
    );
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
    let (column, value) = match change {
        Change::Rotation(rotation) => {
            ensure!(
                rotation.starters.len() <= ROTATION_SIZE
                    && rotation.reserves.len() <= SPOT_STARTERS,
                "Too many rotation pitchers"
            );
            for &id in rotation.starters.iter().chain(&rotation.reserves) {
                ensure!(
                    selected.insert(id) && eligible(id, Position::P)?,
                    "Select distinct pitchers from the managed team"
                );
            }
            ("rotation", Some(serde_json::to_string(rotation)?))
        }
        Change::BattingOrder(order) => {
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
            (
                "batting_order",
                order.as_ref().map(serde_json::to_string).transpose()?,
            )
        }
    };
    tx.execute_batch(include_str!("../../migrations/ddl/manager_office.sql"))?;
    tx.execute(
        &format!(
            "INSERT INTO manager_office(team_id,{column}) VALUES(?1,?2)
        ON CONFLICT(team_id) DO UPDATE SET {column}=excluded.{column}"
        ),
        (team, value),
    )?;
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
             CREATE TABLE player_info(id,team_id); INSERT INTO player_info VALUES(11,1),(12,1),(13,1),(14,1),(21,2);
             CREATE TABLE game(id,season,seq,actual_date,home_team_id,away_team_id);
             INSERT INTO game VALUES(1,2026,1,'2026-04-01',1,2),(2,2026,1,'2026-04-05',2,1),
                (3,2026,2,'2026-04-05',2,1),(4,2026,3,NULL,2,1),(5,2026,4,'2026-04-05',2,1);
             CREATE TABLE player_game_entry(game_id,start_count_seq,end_count_seq,position,player_id);
             INSERT INTO player_game_entry VALUES(1,1,10,'P',11),(2,50,100,'P',13),
                (2,1,0,'P',12),(2,1,49,'P',13),(3,1,90,'P',12),(5,1,90,'P',11);
             CREATE TABLE game_roster(game_id,player_id,team_id);
             INSERT INTO game_roster VALUES(1,11,1),(2,13,1),(3,12,2),(5,11,1);",
        )?;
        let roster = [
            player(11, Position::P, None),
            player(12, Position::P, None),
            player(13, Position::P, None),
            player(14, Position::C, None),
            player(21, Position::P, None),
        ];
        assert!(load(&conn, 1)?.is_none());
        let rotation = Rotation {
            starters: vec![11, 12],
            reserves: vec![13],
        };
        save(&mut conn, 1, &roster, &Change::Rotation(rotation.clone()))?;
        assert!(save(&mut conn, 2, &roster, &Change::Rotation(rotation.clone())).is_err());
        assert!(
            save(
                &mut conn,
                1,
                &roster,
                &Change::Rotation(Rotation {
                    starters: vec![11, 21],
                    reserves: vec![]
                })
            )
            .is_err()
        );
        let mut order = BattingOrder::default();
        order.0[0].player = Some(14);
        assert!(
            save(
                &mut conn,
                1,
                &roster,
                &Change::BattingOrder(Some(order.clone()))
            )
            .is_ok()
        );
        order.0[1].player = Some(14);
        assert!(save(&mut conn, 1, &roster, &Change::BattingOrder(Some(order))).is_err());

        let mut game = game_schedule();
        game.id = 4;
        game.seq = 3;
        game.planned_date = "2026-04-05".parse().unwrap();
        let pregame = for_game(&conn, &game)?.unwrap();
        assert_eq!(pregame.rotation, rotation);
        assert_eq!(pregame.order.unwrap().0[0].player, Some(14));
        assert_eq!(pregame.last_primary, Some(11));
        assert_eq!(
            pregame.last_starts[&11],
            "2026-04-01".parse::<chrono::NaiveDate>().unwrap()
        );
        assert_eq!(pregame.last_starts[&12], game.planned_date);
        assert_eq!(pregame.last_starts[&13], game.planned_date);
        save(&mut conn, 1, &roster, &Change::BattingOrder(None))?;
        assert!(load(&conn, 1)?.unwrap().order.is_none());
        assert_eq!(load(&conn, 1)?.unwrap().rotation, rotation);
        conn.execute("DELETE FROM user_game_mode", [])?;
        assert!(for_game(&conn, &game)?.is_none());
        Ok(())
    }
}
