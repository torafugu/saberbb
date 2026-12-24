//! One player's completed regular-season games. Only read pitch logs on demand.
use super::{
    BATTING_COLUMNS, COMPLETED_REGULAR_GAME, PITCHING_COLUMNS, SeasonScope, SqlStatRepository,
    season_stats_query,
};
use crate::domain::shared::{
    game::BattingResult,
    player::{PitchType, RL},
    stats::{BattingStats, PitchingStats},
};
use crate::repositories::{batting_stat_cache, fielding_scoring, pitching_stat_cache, stat_cache};
use anyhow::Result;
use rusqlite::{Connection, params};

#[derive(Default, Clone, Copy, Debug)]
pub(crate) struct Outcomes {
    pub ab: u32,
    pub hits: u32,
    pub hr: u32,
    pub k: u32,
}

impl Outcomes {
    fn record(&mut self, result: BattingResult) {
        use BattingResult::*;
        self.ab += 1;
        self.hits += u32::from(matches!(result, Single | Double | Triple | HomeRun));
        self.hr += u32::from(result == HomeRun);
        self.k += u32::from(result == Strikeout);
    }
}

#[derive(Default, Debug)]
pub(crate) struct PitchCounts {
    pub total: u32,
    pub by_side: [u32; 2],
    pub whiffs: u32,
    pub fastest: f64,
    pub speed_sum: f64,
    pub outcomes: Outcomes,
}

#[derive(Default, Debug)]
pub(crate) struct Breakdown {
    pub pitches: Vec<(PitchType, PitchCounts)>,
    pub zones: [[Outcomes; 9]; 2],
    pub faced: u32,
    pub finishes: u32,
    pub no_walks: u32,
}

mod batting;
pub(crate) use batting::BatterBreakdown;

impl SqlStatRepository {
    pub(crate) fn batter_season(
        &self,
        season: u16,
        id: i64,
    ) -> Result<Option<(BattingStats, BatterBreakdown)>> {
        stat_cache::ensure_ready(&self.db_client)?;
        let sql = season_stats_query(
            "player_info",
            "game_batting_stat_cache",
            batting_stat_cache::COUNTS,
            BATTING_COLUMNS,
            SeasonScope::Player,
        );
        let Some(stats) = self.db_client.query_rows(&sql, params![season, id])?.pop() else {
            return Ok(None);
        };
        let conn = self.db_client.db.get_conn()?;
        Ok(Some((stats, batting::load(&conn, season, id)?)))
    }

    pub(crate) fn pitcher_season(
        &self,
        season: u16,
        id: i64,
    ) -> Result<Option<(PitchingStats, Breakdown)>> {
        stat_cache::ensure_ready(&self.db_client)?;
        let sql = season_stats_query(
            "player_info",
            "game_pitching_stat_cache",
            pitching_stat_cache::COUNTS,
            PITCHING_COLUMNS,
            SeasonScope::Player,
        );
        let Some(stats) = self.db_client.query_rows(&sql, params![season, id])?.pop() else {
            return Ok(None);
        };
        let conn = self.db_client.db.get_conn()?;
        Ok(Some((stats, breakdown(&conn, season, id)?)))
    }
}

// Same catcher-view coordinates as the pitch replay. Outside pitches are not
// part of the nine strike-zone cells, but still count toward the pitch mix.
fn zone(x: f64, y: f64) -> Option<usize> {
    let axis = |n: f64| {
        if n < -1.0 / 3.0 {
            0
        } else if n > 1.0 / 3.0 {
            2
        } else {
            1
        }
    };
    (x.abs() <= 1. && y.abs() <= 1.).then(|| axis(-y) * 3 + axis(x))
}

fn breakdown(conn: &Connection, season: u16, id: i64) -> Result<Breakdown> {
    let mut data = Breakdown::default();
    let mut games = conn.prepare(&format!(
        "SELECT g.id,c.starts,c.complete_games,c.bb,c.hbp
         FROM game_pitching_stat_cache c JOIN game g ON g.id=c.game_id
         WHERE g.season=?1 AND c.player_id=?2 AND {COMPLETED_REGULAR_GAME}"
    ))?;
    let errors = fielding_scoring::error_credits_sql(conn, "f.game_id=?1")?;
    let swung = if fielding_scoring::has_column(conn, "player_game_batting", "decision_swung")? {
        "b.decision_swung"
    } else {
        "NULL"
    };
    let mut query=conn.prepare(&format!(
        "WITH runs AS MATERIALIZED (
            SELECT count_seq,SUM(runs_scored_on_error) AS errors FROM ({errors}) GROUP BY count_seq
         ), counts AS MATERIALIZED (
            SELECT seq, inning_tb, point FROM count WHERE game_id=?1
         )
         SELECT p.pitcher_id,p.pitch_type,p.speed*3.6,p.actual_location_x,p.actual_location_y,
                pi.batting_side,b.result,{swung},c.inning_tb,
                b.result='Out' AND c.point>COALESCE(runs.errors,0) AND
                    (SELECT event FROM player_game_running WHERE game_id=?1 AND count_seq=p.count_seq ORDER BY seq DESC LIMIT 1)='TagUp'
         FROM player_game_pitching p
         JOIN player_game_batting b ON b.game_id=p.game_id AND b.count_seq=p.count_seq
         LEFT JOIN player_info pi ON pi.id=b.batter_id
         LEFT JOIN counts c ON c.seq=p.count_seq
         LEFT JOIN runs ON runs.count_seq=p.count_seq
         WHERE p.game_id=?1 ORDER BY p.count_seq"))?;
    let mut rows = games.query(params![season, id])?;
    while let Some(game) = rows.next()? {
        let start = game.get::<_, bool>(1)?;
        if game.get::<_, bool>(2)? && game.get::<_, u32>(3)? == 0 && game.get::<_, u32>(4)? == 0 {
            data.no_walks += 1;
        }
        let mut pitches = query.query([game.get::<_, u32>(0)?])?;
        let mut last = [None; 2];
        while let Some(row) = pitches.next()? {
            let pitcher = row.get::<_, i64>(0)?;
            if let Some(half) = row.get::<_, Option<String>>(8)? {
                last[usize::from(half == "Bottom")] = Some(pitcher);
            }
            if pitcher != id {
                continue;
            }
            let result = row.get::<_, BattingResult>(6)?;
            if result.is_balk() {
                continue;
            }
            let kind = row.get::<_, PitchType>(1)?;
            let speed = row.get::<_, f64>(2)?;
            let side = row
                .get::<_, Option<RL>>(5)?
                .map(|s| usize::from(s == RL::Right));
            let index = data
                .pitches
                .iter()
                .position(|(k, _)| *k == kind)
                .unwrap_or_else(|| {
                    data.pitches.push((kind, PitchCounts::default()));
                    data.pitches.len() - 1
                });
            let counts = &mut data.pitches[index].1;
            counts.total += 1;
            counts.fastest = counts.fastest.max(speed);
            counts.speed_sum += speed;
            if let Some(side) = side {
                counts.by_side[side] += 1;
            }
            counts.whiffs += u32::from(
                result == BattingResult::StrikeSwung
                    || (result == BattingResult::Strikeout
                        && row.get::<_, Option<bool>>(7)?.unwrap_or(false)),
            );
            if !result.completes_plate_appearance() {
                continue;
            }
            data.faced += 1;
            if matches!(result, BattingResult::Walk | BattingResult::HitByPitch | BattingResult::SacrificeBunt)
                || row.get::<_, Option<bool>>(9)?.unwrap_or(false)
            {
                continue;
            }
            counts.outcomes.record(result);
            if let (Some(side), Some(cell)) = (side, zone(row.get(3)?, row.get(4)?)) {
                data.zones[side][cell].record(result);
            }
        }
        data.finishes += u32::from(!start && last.contains(&Some(id)));
    }
    data.pitches
        .sort_by_key(|(_, c)| std::cmp::Reverse(c.total));
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zones_use_catcher_view_and_exclude_balls() {
        assert_eq!(zone(-1., 1.), Some(0));
        assert_eq!(zone(0., 0.), Some(4));
        assert_eq!(zone(1., -1.), Some(8));
        assert_eq!(zone(1.01, 0.), None);
    }

    #[test]
    fn pitching_splits_use_actual_pitches_and_only_charge_official_at_bats() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("
        CREATE TABLE game(id,season,game_type,actual_date);
        INSERT INTO game VALUES (1,2026,'Regular','2026-04-01'),(2,2025,'Regular','2025-05-01'),
            (3,2026,'Regular',NULL),(4,2026,'Exhibition','2026-03-01');
        CREATE TABLE game_pitching_stat_cache(game_id,player_id,starts,complete_games,bb,hbp);
        INSERT INTO game_pitching_stat_cache SELECT id,7,0,0,0,0 FROM game;
        CREATE TABLE player_info(id,batting_side);
        INSERT INTO player_info VALUES (1,'Left'),(2,'Right');
        CREATE TABLE player_game_pitching(game_id,count_seq,pitcher_id,pitch_type,speed,actual_location_x,actual_location_y);
        CREATE TABLE player_game_batting(game_id,count_seq,batter_id,result,decision_swung);
        CREATE TABLE count(game_id,seq,inning_tb,point);
        CREATE TABLE player_game_running(game_id,count_seq,seq,event);
        INSERT INTO player_game_running VALUES (1,6,1,'TagUp');
        INSERT INTO player_game_batting VALUES
            (1,1,1,'StrikeSwung',1),(1,2,1,'Strikeout',1),(1,3,2,'HomeRun',1),
            (1,4,1,'Walk',0),(1,5,2,'BalkNoStop',NULL),(1,6,2,'Out',1),
            (1,7,2,'Strikeout',0),(1,8,1,'Single',1),(1,9,2,'Out',1),
            (2,1,1,'HomeRun',1),(3,1,1,'Single',1),(4,1,1,'Out',1);
        INSERT INTO count SELECT game_id,count_seq,IIF(count_seq=9,'Bottom','Top'),count_seq=6 FROM player_game_batting;
        INSERT INTO player_game_pitching SELECT game_id,count_seq,IIF(count_seq=9,8,7),
            IIF(count_seq=3,'Slider','FourSeamFastball'),40,IIF(count_seq=8,-1.2,0),0 FROM player_game_batting;
        ").unwrap();
        let data = breakdown(&db, 2026, 7).unwrap();
        assert_eq!((data.finishes, data.faced, data.no_walks), (1, 6, 0));
        let fast = &data.pitches[0].1;
        assert_eq!((fast.total, fast.by_side, fast.whiffs), (6, [4, 2], 2));
        assert_eq!(fast.fastest, 144.);
        assert_eq!(
            (fast.outcomes.ab, fast.outcomes.hits, fast.outcomes.k),
            (3, 1, 2)
        );
        assert_eq!(data.zones[0][4].ab, 1);
        assert_eq!(data.zones[1][4].hr, 1);
        assert_eq!(data.zones[1][4].ab, 2);
        db.execute(
            "UPDATE game_pitching_stat_cache SET starts=1,complete_games=1",
            [],
        )
        .unwrap();
        let complete = breakdown(&db, 2026, 7).unwrap();
        assert_eq!((complete.finishes, complete.no_walks), (0, 1));
    }
}
