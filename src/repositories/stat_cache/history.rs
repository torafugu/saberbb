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
    let Some((join, roster)) = roster_sql(conn)? else {
        return Ok(());
    };
    let players = super::super::statistics_repository::historical_players(conn)?;
    let filter = match affected {
        Some([]) => return Ok(()),
        Some(ids) => format!(
            "player_id IN ({})",
            ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",")
        ),
        None => "player_id IS NOT NULL".to_string(),
    };
    for (kind, columns, extra) in TABLES {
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
                {team},
                MIN(g.actual_date),{sums}
             FROM game_{kind}_stat_cache c JOIN game g ON g.id=c.game_id
             LEFT JOIN {players} p ON p.id=c.player_id {join}
             WHERE c.{filter} AND g.game_type='Regular' AND g.actual_date!='1900-01-01'
             GROUP BY 1,2,3 HAVING SUM(c.games)>0;
             INSERT OR IGNORE INTO season_team_names(season,team_id,name)
             SELECT DISTINCT h.season,h.team_id,t.name FROM player_{kind}_history h
             JOIN team t ON t.id=h.team_id WHERE h.{filter};",
            team = team_sql(roster)
        ))?;
    }
    Ok(())
}

const TABLES: [(&str, &str, &str); 2] = [
    ("batting", batting_stat_cache::COUNTS, ""),
    (
        "pitching",
        pitching_stat_cache::COUNTS,
        ",faced,finishes,no_walks",
    ),
];

fn roster_sql(conn: &Connection) -> Result<Option<(&'static str, &'static str)>> {
    // Some legacy databases predate game rosters. Do not assign a transfer
    // to a club that did not participate in that game.
    if !has_column(conn, "game", "season")?
        || !has_column(conn, "game", "game_type")?
        || !has_column(conn, "team", "name")?
    {
        return Ok(None);
    }
    Ok(Some(if conn.table_exists(None, "game_roster")? {
        (
            "LEFT JOIN game_roster r ON r.game_id=c.game_id AND r.player_id=c.player_id",
            "r.team_id",
        )
    } else {
        ("", "NULL")
    }))
}

fn team_sql(roster: &str) -> String {
    format!(
        "COALESCE({roster},CASE WHEN p.team_id IN (g.home_team_id,g.away_team_id) THEN p.team_id END,0)"
    )
}

fn additions(counts: &str) -> String {
    counts
        .split(',')
        .map(|c| format!("{c}={c}+excluded.{c}"))
        .collect::<Vec<_>>()
        .join(",")
}

/// New games contribute one row per player. All-time totals include every
/// game type, while annual history includes only completed regular games.
pub(super) fn append(conn: &Connection, game: u32) -> Result<()> {
    let roster_sql = roster_sql(conn)?;
    for (kind, columns, extra) in TABLES {
        conn.prepare_cached(&format!(
            "INSERT INTO {kind}_stat_totals(player_id,{columns})
             SELECT player_id,{columns} FROM game_{kind}_stat_cache WHERE game_id=?1
             ON CONFLICT(player_id) DO UPDATE SET {}",
            additions(columns)
        ))?
        .execute([game])?;
        let Some((join, roster)) = roster_sql else {
            continue;
        };
        let counts = format!("{columns}{extra}");
        let projection = counts
            .split(',')
            .map(|c| format!("c.{c}"))
            .collect::<Vec<_>>()
            .join(",");
        conn.prepare_cached(&format!(
            "INSERT INTO player_{kind}_history(player_id,season,team_id,first_game,{counts})
             SELECT c.player_id,g.season,{team},g.actual_date,{projection}
             FROM game_{kind}_stat_cache c JOIN game g ON g.id=c.game_id
             LEFT JOIN player_info p ON p.id=c.player_id {join}
             WHERE c.game_id=?1 AND c.games>0 AND g.game_type='Regular' AND g.actual_date!='1900-01-01'
             ON CONFLICT(player_id,season,team_id) DO UPDATE SET
             first_game=MIN(first_game,excluded.first_game),{updates}",
             team=team_sql(roster),updates=additions(&counts)
        ))?.execute([game])?;
    }
    if roster_sql.is_some() {
        conn.execute("INSERT OR IGNORE INTO season_team_names(season,team_id,name)
             SELECT g.season,t.id,t.name FROM game g JOIN team t ON t.id IN (g.home_team_id,g.away_team_id)
             WHERE g.id=?1 AND g.game_type='Regular' AND g.actual_date!='1900-01-01'",[game])?;
    }
    Ok(())
}
