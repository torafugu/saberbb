//! Keep annual counts in the same transaction as each game. Replacing a result
//! must also remove the old line for players who no longer appear in it.
use super::{batting_stat_cache, pitching_stat_cache};
use crate::repositories::fielding_scoring::has_column;
use anyhow::Result;
use rusqlite::Connection;

pub(super) fn ensure_schema(conn: &Connection) -> Result<()> {
    for column in ["faced", "finishes", "no_walks"] {
        if !has_column(conn, "game_pitching_stat_cache", column)? {
            conn.execute_batch(&format!(
                "ALTER TABLE game_pitching_stat_cache ADD COLUMN {column} INTEGER NOT NULL DEFAULT 0"
            ))?;
        }
    }
    conn.execute_batch(include_str!(
        "../../../migrations/upgrades/add_player_history.sql"
    ))?;
    Ok(())
}

pub(super) fn clear(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "DELETE FROM player_batting_history;
         DELETE FROM player_pitching_history;
         DELETE FROM season_team_names;",
    )?;
    Ok(())
}

pub(super) fn refresh(conn: &Connection, affected: Option<&[i64]>) -> Result<()> {
    // Some legacy databases predate game rosters. Do not assign a transfer
    // to a club that did not participate in that game.
    if !has_column(conn, "game", "season")?
        || !has_column(conn, "game", "game_type")?
        || !has_column(conn, "team", "name")?
    {
        return Ok(());
    }
    let (join, roster) = if conn.table_exists(None, "game_roster")? {
        (
            "LEFT JOIN game_roster r ON r.game_id=c.game_id AND r.player_id=c.player_id",
            "r.team_id",
        )
    } else {
        ("", "NULL")
    };
    let filter = match affected {
        Some([]) => return Ok(()),
        Some(ids) => format!(
            "player_id IN ({})",
            ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",")
        ),
        None => "player_id IS NOT NULL".to_string(),
    };
    for (kind, columns, extra) in [
        ("batting", batting_stat_cache::COUNTS, ""),
        (
            "pitching",
            pitching_stat_cache::COUNTS,
            ",faced,finishes,no_walks",
        ),
    ] {
        let counts = format!("{columns}{extra}");
        let sums = counts
            .split(',')
            .map(|c| format!("SUM(c.{c})"))
            .collect::<Vec<_>>()
            .join(",");
        conn.execute_batch(&format!(
            "DELETE FROM player_{kind}_history WHERE {filter};
             INSERT INTO player_{kind}_history(player_id,season,team_id,first_game,{counts})
             SELECT c.player_id,g.season,
                COALESCE({roster},CASE WHEN p.team_id IN (g.home_team_id,g.away_team_id) THEN p.team_id END,0),
                MIN(g.actual_date),{sums}
             FROM game_{kind}_stat_cache c JOIN game g ON g.id=c.game_id
             LEFT JOIN player_info p ON p.id=c.player_id {join}
             WHERE c.{filter} AND g.game_type='Regular' AND g.actual_date!='1900-01-01'
             GROUP BY 1,2,3 HAVING SUM(c.games)>0;
             INSERT OR IGNORE INTO season_team_names(season,team_id,name)
             SELECT DISTINCT h.season,h.team_id,t.name FROM player_{kind}_history h
             JOIN team t ON t.id=h.team_id WHERE h.{filter};"
        ))?;
    }
    Ok(())
}
