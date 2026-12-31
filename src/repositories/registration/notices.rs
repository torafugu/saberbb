//! All clubs, including manual moves without a game and dates before opening day.
use crate::domain::shared::injury::PlayerInjury;
use crate::domain::shared::player::Position;
use chrono::{Datelike, NaiveDate};
use rusqlite::Connection;

pub(crate) struct Notice {
    pub id: i64,
    pub team_id: u16,
    pub player_id: i64,
    pub injury: Option<PlayerInjury>,
    pub date: NaiveDate,
    pub season: i32,
    pub team: String,
    pub first: String,
    pub last: String,
    pub position: Option<Position>,
    pub active: bool,
    pub eligible: Option<NaiveDate>,
    pub reason: String,
}

pub(crate) fn list(conn: &Connection) -> rusqlite::Result<Vec<Notice>> {
    let has_moves = conn.table_exists(None, "registration_history")?;
    let has_turnover = conn.table_exists(None, "season_turnover")?;
    if !has_moves && !has_turnover {
        return Ok(Vec::new());
    }
    // Use the injury known on the announcement date, even after recovery.
    let mut injuries = std::collections::HashMap::<i64, PlayerInjury>::new();
    if has_moves && conn.table_exists(None, "game_player_injury")? {
        let mut stmt = conn.prepare(
            "SELECT i.player_id,i.region,i.severity,i.injured_on,i.eligible_on,h.id
             FROM registration_history h JOIN game_player_injury i ON i.player_id=h.player_id
             WHERE h.active=0 AND h.reason IN ('injury','coverage','retirement','manual')
               AND i.injured_on<=h.moved_on AND i.eligible_on>h.moved_on
               AND (h.reason='retirement' OR h.game_id IS NOT i.game_id)
             ORDER BY i.injured_on,i.game_id",
        )?;
        let mut events = stmt.query([])?;
        while let Some(row) = events.next()? {
            let injury = crate::repositories::player_injuries::read_injury(row)?;
            let id = row.get(5)?;
            if injuries
                .get(&id)
                .is_none_or(|old| old.playable_on() <= injury.playable_on())
            {
                injuries.insert(id, injury);
            }
        }
    }
    // Keep offseason events out of the first-team promotion and demotion history.
    let mut sources = Vec::new();
    if has_moves {
        let (season, join) = if conn.table_exists(None, "game")? {
            ("g.season", "LEFT JOIN game g ON g.id=h.game_id")
        } else {
            ("NULL", "")
        };
        sources.push(format!(
            "SELECT h.id,h.moved_on,h.team_id,h.player_id,h.active,h.eligible_on,h.reason,{season}
             FROM registration_history h {join}"
        ));
    }
    if has_turnover {
        sources.push("SELECT -2*outgoing, printf('%04d-12-31',season),team_id,outgoing,0,NULL,reason,season
                      FROM season_turnover WHERE reason!='retirement'
                      UNION ALL SELECT -2*outgoing-1,printf('%04d-12-31',season),team_id,incoming,1,NULL,'rookie',season
                      FROM season_turnover".to_owned());
    }
    let events = sources.join(" UNION ALL ");
    conn.prepare(&format!(
        "WITH events(id,moved_on,team_id,player_id,active,eligible_on,reason,season) AS ({events})
         SELECT h.id, h.moved_on, COALESCE(t.name, '#' || h.team_id),
                COALESCE(p.first_name,''), COALESCE(p.last_name,'#' || h.player_id),
                d.position, h.active, h.eligible_on, h.reason, h.team_id, h.player_id, h.season
         FROM events h
         LEFT JOIN team t ON t.id=h.team_id
         LEFT JOIN player_info p ON p.id=h.player_id
         LEFT JOIN defense_skills d ON d.player_id=h.player_id
         ORDER BY h.moved_on DESC, h.team_id, h.id DESC",
    ))?
    .query_map([], |r| {
        let date: NaiveDate = r.get(1)?;
        Ok(Notice {
            id: r.get(0)?,
            team_id: r.get(9)?,
            player_id: r.get(10)?,
            injury: injuries.remove(&r.get::<_, i64>(0)?),
            date,
            season: r.get::<_, Option<i32>>(11)?.unwrap_or_else(|| date.year()),
            team: r.get(2)?,
            first: r.get(3)?,
            last: r.get(4)?,
            position: r.get(5)?,
            active: r.get(6)?,
            eligible: r.get(7)?,
            reason: r.get(8)?,
        })
    })?
    .collect()
}

#[test]
fn all_clubs_and_manual_moves_in_newest_first_order() -> rusqlite::Result<()> {
    let db = Connection::open_in_memory()?;
    assert!(list(&db)?.is_empty());
    assert!(!db.table_exists(None, "registration_history")?);
    db.execute_batch(super::HISTORY)?;
    db.execute_batch(
        "CREATE TABLE team(id INTEGER, name TEXT);
        CREATE TABLE player_info(id INTEGER, first_name TEXT, last_name TEXT);
        CREATE TABLE defense_skills(player_id INTEGER,position TEXT);
        INSERT INTO team VALUES(1,'A'),(2,'B');
        INSERT INTO player_info VALUES(7,'太郎','山田');
        INSERT INTO registration_history VALUES
        (1,'2026-05-01',NULL,1,7,0,'2026-05-11','manual'),
        (2,'2026-04-30',5,2,10,1,NULL,'injury'),
        (3,'2026-05-01',NULL,1,9,1,NULL,'manual');",
    )?;
    db.execute_batch(include_str!(
        "../../../migrations/ddl/game_player_injury_table.sql"
    ))?;
    db.execute_batch(
        "INSERT INTO game_player_injury VALUES
        (1,7,'elbow','moderate','2026-04-29','2026-05-13'),
        (2,7,'elbow','severe','2026-05-02','2026-06-01');",
    )?;
    let rows = list(&db)?;
    assert_eq!(
        rows[1].injury.as_ref().unwrap().playable_on().to_string(),
        "2026-05-06"
    );
    assert!(rows[0].injury.is_none());
    assert_eq!(rows.iter().map(|r| r.id).collect::<Vec<_>>(), [3, 1, 2]);
    assert_eq!(rows[1].last, "山田");
    assert_eq!(rows[1].eligible.unwrap().to_string(), "2026-05-11");
    assert_eq!(rows[2].team, "B");
    assert!(rows[2].active && rows[2].eligible.is_none());
    assert!(rows.iter().all(|row| row.season == 2026));
    // Older schedules can have a game date in a different year from the season ID.
    db.execute_batch(
        "CREATE TABLE game (id INTEGER PRIMARY KEY, season INTEGER);
         INSERT INTO game VALUES (5,2025);",
    )?;
    let rows = list(&db)?;
    assert_eq!(
        rows.iter().map(|row| row.season).collect::<Vec<_>>(),
        [2026, 2026, 2025]
    );
    Ok(())
}
