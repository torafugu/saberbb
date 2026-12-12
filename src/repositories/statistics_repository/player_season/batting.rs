use super::{BattingResult, COMPLETED_REGULAR_GAME, Outcomes, RL, batting_stat_cache, zone};
use anyhow::Result;
use rusqlite::{Connection, params};

#[derive(Default)]
pub(crate) struct Direction {
    pub balls: u32,
    pub homers: u32,
}

#[derive(Default)]
pub(crate) struct ScoringPosition {
    pub outcomes: Outcomes,
    pub pa: u32,
    pub rbi: u32,
    pub walks: u32,
    pub hbp: u32,
    pub sh: u32,
    pub sf: u32,
}

#[derive(Default)]
pub(crate) struct BatterBreakdown {
    pub bats: RL,
    pub vs_left: [Outcomes; 9],
    pub vs_right: [Outcomes; 9],
    pub combined: [Outcomes; 9],
    pub directions: [Direction; 5],
    pub risp: ScoringPosition,
}

impl BatterBreakdown {
    fn record(
        &mut self,
        pa: &batting_stat_cache::ScoredAppearance,
        result: BattingResult,
        throws: Option<RL>,
        cell: Option<usize>,
        angle: Option<f64>,
    ) {
        use BattingResult::*;
        let ab = !pa.sacrifice_fly && !matches!(result, Walk | HitByPitch | SacrificeBunt);
        if pa.risp {
            let r = &mut self.risp;
            r.pa += 1;
            r.rbi += pa.rbi;
            r.walks += u32::from(result == Walk);
            r.hbp += u32::from(result == HitByPitch);
            r.sh += u32::from(result == SacrificeBunt);
            r.sf += u32::from(pa.sacrifice_fly);
            if ab {
                r.outcomes.record(result);
            }
        }
        if ab && let Some(i) = cell {
            self.combined[i].record(result);
            match throws {
                Some(RL::Left) => self.vs_left[i].record(result),
                Some(RL::Right) => self.vs_right[i].record(result),
                None => {}
            }
        }
        // polar_angle is the saved field direction in degrees, LF -45 to RF +45.
        // Include sacrifice flies, exclude non-contact outcomes and foul territory.
        if !matches!(result, Strikeout | Walk | HitByPitch)
            && let Some(angle) = angle.filter(|a| (-45.0..=45.0).contains(a))
        {
            let i = (((angle + 45.) / 18.) as usize).min(4);
            self.directions[i].balls += 1;
            self.directions[i].homers += u32::from(result == HomeRun);
        }
    }
}

pub(super) fn load(conn: &Connection, season: u16, id: i64) -> Result<BatterBreakdown> {
    let mut data = BatterBreakdown {
        bats: conn.query_row(
            "SELECT batting_side FROM player_info WHERE id=?1",
            [id],
            |r| r.get(0),
        )?,
        ..Default::default()
    };
    let mut games = conn.prepare(&format!(
        "SELECT g.id FROM game_batting_stat_cache c JOIN game g ON g.id=c.game_id
         WHERE c.player_id=?1 AND c.pa>0 AND g.season=?2 AND {COMPLETED_REGULAR_GAME}"
    ))?;
    let mut plays = conn.prepare(
        "SELECT b.count_seq,b.result,b.polar_angle,p.actual_location_x,p.actual_location_y,pi.throw_side
         FROM player_game_batting b
         LEFT JOIN player_game_pitching p ON p.game_id=b.game_id AND p.count_seq=b.count_seq
         LEFT JOIN player_info pi ON pi.id=b.pitcher_id
         WHERE b.game_id=?1 AND b.batter_id=?2")?;
    for game in games.query_map(params![id, season], |r| r.get::<_, u32>(0))? {
        let game = game?;
        let scored = batting_stat_cache::batter_appearances(conn, game, id)?;
        let mut rows = plays.query(params![game, id])?;
        while let Some(row) = rows.next()? {
            let seq: u32 = row.get(0)?;
            if let Some(pa) = scored.get(&seq) {
                let x: Option<f64> = row.get(3)?;
                let y: Option<f64> = row.get(4)?;
                data.record(
                    pa,
                    row.get(1)?,
                    row.get(5)?,
                    x.zip(y).and_then(|(x, y)| zone(x, y)),
                    row.get(2)?,
                );
            }
        }
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use BattingResult::*;
    #[test]
    fn splits_count_official_at_bats_and_fair_contact_separately() {
        let mut data = BatterBreakdown::default();
        let mut pa = batting_stat_cache::ScoredAppearance {
            hit: false,
            rbi: 0,
            sacrifice_fly: false,
            risp: true,
            swung: None,
        };
        data.record(&pa, Strikeout, Some(RL::Left), Some(4), Some(0.));
        data.record(&pa, Walk, Some(RL::Left), Some(4), Some(0.));
        data.record(&pa, HitByPitch, Some(RL::Right), None, Some(0.));
        pa.rbi = 1;
        pa.sacrifice_fly = true;
        data.record(&pa, Out, Some(RL::Left), Some(4), Some(-45.));
        pa.sacrifice_fly = false;
        pa.hit = true;
        pa.rbi = 2;
        data.record(&pa, HomeRun, Some(RL::Right), Some(4), Some(45.));
        pa.risp = false;
        data.record(&pa, Single, Some(RL::Right), None, Some(0.));
        assert_eq!((data.combined[4].ab, data.combined[4].hits), (2, 1));
        assert_eq!((data.vs_left[4].k, data.vs_right[4].hr), (1, 1));
        assert_eq!(data.directions.each_ref().map(|d| d.balls), [1, 0, 1, 0, 1]);
        assert_eq!(data.directions[4].homers, 1);
        let r = data.risp;
        assert_eq!((r.pa, r.outcomes.ab, r.outcomes.hits, r.rbi), (5, 2, 1, 3));
        assert_eq!((r.walks, r.hbp, r.sf), (1, 1, 1));
    }
}
