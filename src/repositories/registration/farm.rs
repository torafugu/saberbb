use crate::domain::registration::farm::Window;
use chrono::{Days, NaiveDate};
use rusqlite::Connection;
use std::collections::{BTreeMap, HashMap};

/// Use one proxy development game per completed regular-season team date.
/// A call-up freezes the preceding window and carries its training effect for five days.
pub(crate) fn windows(
    conn: &Connection,
    team: u16,
    season: u16,
    date: NaiveDate,
    players: &[crate::domain::shared::player::Player],
    active: impl Fn(i64) -> bool,
) -> anyhow::Result<BTreeMap<i64, Window>> {
    let mut out = BTreeMap::new();
    if !conn.table_exists(None, "game")? {
        return Ok(out);
    }
    let from = date
        .checked_sub_days(Days::new(32))
        .unwrap_or(NaiveDate::MIN);
    let dates = conn
        .prepare_cached(
            "SELECT DISTINCT actual_date FROM game WHERE season=?1 AND game_type='Regular'
     AND (away_team_id=?2 OR home_team_id=?2) AND actual_date>=?3 AND actual_date<?4
     ORDER BY actual_date",
        )?
        .query_map((season, team, from, date), |r| r.get::<_, NaiveDate>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if dates.is_empty() {
        return Ok(out);
    }
    let mut demotions = HashMap::new();
    let mut calls = HashMap::new();
    if conn.table_exists(None, "registration_history")? {
        let mut stmt = conn.prepare_cached(
            "SELECT player_id,moved_on,active FROM registration_history
      WHERE team_id=?1 AND moved_on BETWEEN ?2 AND ?3 ORDER BY moved_on,id",
        )?;
        let mut rows = stmt.query((team, from, date))?;
        while let Some(row) = rows.next()? {
            let id: i64 = row.get(0)?;
            let moved: NaiveDate = row.get(1)?;
            if row.get::<_, bool>(2)? {
                calls.insert(id, moved);
            } else {
                demotions.insert(id, moved);
                calls.remove(&id);
            }
        }
    }
    let mut rest: HashMap<i64, Vec<(NaiveDate, NaiveDate)>> = HashMap::new();
    if conn.table_exists(None, "game_player_injury")? {
        let mut stmt = conn.prepare_cached(
            "SELECT player_id,injured_on,eligible_on FROM game_player_injury
      WHERE injured_on<?1 AND eligible_on>?2",
        )?;
        let mut rows = stmt.query((date, from))?;
        while let Some(row) = rows.next()? {
            rest.entry(row.get(0)?)
                .or_default()
                .push((row.get(1)?, row.get(2)?));
        }
    }
    for p in players {
        let id = p.info.id;
        let end = if active(id) {
            let Some(&call) = calls.get(&id) else {
                continue;
            };
            if (date - call).num_days() >= 5 {
                continue;
            }
            call
        } else {
            date
        };
        let days = dates
            .iter()
            .copied()
            .filter(|&d| {
                d < end
                    && (end - d).num_days() <= 28
                    && demotions.get(&id).is_none_or(|&start| d >= start)
                    && !rest.get(&id).is_some_and(|spells| {
                        spells.iter().any(|&(start, until)| start <= d && d < until)
                    })
            })
            .collect::<Vec<_>>();
        if !days.is_empty() {
            out.insert(
                id,
                Window {
                    dates: days,
                    days_since_call: (date - end).num_days(),
                },
            );
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{shared::player::Position, test_support::player};
    #[test]
    fn days_are_limited_to_current_healthy_stint_and_carry_expires() -> anyhow::Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE game(season,game_type,away_team_id,home_team_id,actual_date);
    INSERT INTO game VALUES(2026,'Regular',1,2,'2026-04-01'),(2026,'Regular',1,2,'2026-04-02'),
    (2026,'Regular',1,2,'2026-04-03'),(2026,'Regular',1,2,'2026-04-04'),
    (2026,'Regular',1,2,'2026-04-04'),(2026,'Regular',1,2,'2026-04-05'),
    (2026,'Regular',1,2,'2026-04-06'),(2026,'Exhibition',1,2,'2026-04-07');
    CREATE TABLE registration_history(id,team_id,player_id,moved_on,active);
    INSERT INTO registration_history VALUES(1,1,11,'2026-04-02',0),(2,1,11,'2026-04-06',1);
    CREATE TABLE game_player_injury(player_id,injured_on,eligible_on);
    INSERT INTO game_player_injury VALUES(11,'2026-04-02','2026-04-04');",
        )?;
        let players = [
            player(11, Position::LF, None),
            player(12, Position::C, None),
        ];
        let at = |day, up| {
            windows(
                &db,
                1,
                2026,
                NaiveDate::from_ymd_opt(2026, 4, day).unwrap(),
                &players,
                |_| up,
            )
        };
        assert_eq!(at(5, false)?[&11].dates.len(), 1);
        let called = at(8, true)?;
        assert_eq!(called[&11].dates.len(), 2);
        assert_eq!(called[&11].days_since_call, 2);
        assert!(!called.contains_key(&12));
        assert!(at(11, true)?.is_empty());
        Ok(())
    }
}
