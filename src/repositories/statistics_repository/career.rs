//! Read season lines and a weighted career total in a single SQLite snapshot.
use super::{BATTING_COLUMNS, PITCHING_COLUMNS, SqlStatRepository};
use crate::domain::shared::stats::{BattingStats, PitchingStats};
use crate::repositories::{batting_stat_cache, db::FromRow, pitching_stat_cache, stat_cache};
use anyhow::Result;
use rusqlite::Connection;

pub(crate) enum Line {
    Batter(BattingStats),
    Pitcher {
        stats: PitchingStats,
        no_walks: u32,
        finishes: u32,
        faced: u32,
    },
}

pub(crate) struct CareerRow {
    pub year: Option<u16>,
    pub team: String,
    pub line: Line,
}

impl SqlStatRepository {
    pub(crate) fn career(&self, id: i64, pitcher: bool) -> Result<Vec<CareerRow>> {
        stat_cache::ensure_ready(&self.db_client)?;
        let conn = self.db_client.get_conn()?;
        read(&conn, id, pitcher)
    }
}

pub(in crate::repositories) fn read(
    conn: &Connection,
    id: i64,
    pitcher: bool,
) -> Result<Vec<CareerRow>> {
    let (kind, columns, projection, extra) = if pitcher {
        (
            "pitching",
            pitching_stat_cache::COUNTS,
            PITCHING_COLUMNS,
            ",no_walks,finishes,faced",
        )
    } else {
        ("batting", batting_stat_cache::COUNTS, BATTING_COLUMNS, "")
    };
    let counts = format!("{columns}{extra}");
    let sums = counts
        .split(',')
        .map(|col| format!("SUM({col})"))
        .collect::<Vec<_>>()
        .join(",");
    let mut query = conn.prepare(&format!(
        "WITH years AS (SELECT player_id,season,team_id,first_game,{counts}
                        FROM player_{kind}_history WHERE player_id=?1),
              s AS (SELECT * FROM years UNION ALL
                    SELECT player_id,NULL,NULL,NULL,{sums} FROM years GROUP BY player_id)
         SELECT {projection}, COALESCE(t.name,'—') AS team_name
         FROM s JOIN player_info pi ON pi.id=s.player_id
         LEFT JOIN season_team_names t ON t.season=s.season AND t.team_id=s.team_id
         ORDER BY s.season IS NULL,s.season,s.first_game,s.team_id"
    ))?;
    let mut rows = query.query([id])?;
    let mut history = Vec::new();
    while let Some(row) = rows.next()? {
        let line = if pitcher {
            Line::Pitcher {
                stats: PitchingStats::from_row(row)?,
                no_walks: row.get("no_walks")?,
                finishes: row.get("finishes")?,
                faced: row.get("faced")?,
            }
        } else {
            Line::Batter(BattingStats::from_row(row)?)
        };
        history.push(CareerRow {
            year: row.get("season")?,
            team: row.get("team_name")?,
            line,
        });
    }
    Ok(history)
}
