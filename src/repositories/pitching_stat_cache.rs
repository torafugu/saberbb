//! Accumulate pitching statistics alongside the batting cache's saved-play replay.
use crate::domain::shared::{
    game::GameSchedule,
    stats::{SeasonPitchingLine, SeasonPitchingStats},
};
use anyhow::Result;
use rusqlite::{Connection, params};
use std::collections::{BTreeMap, HashMap, HashSet};

pub(super) const COUNTS: &str = "games,outs,runs,wins,losses,saves,holds,so,bb,starts,complete_games,shutouts,quality_starts,uncertain_starts,relief_wins,hits,home_runs,hbp,wild_pitches,balks,earned_runs,unclassified_runs,at_bats";

pub(super) fn load_season_before_game(
    conn: &Connection,
    game: &GameSchedule,
) -> Result<SeasonPitchingStats> {
    // Unplayed games always use the new rule. Read-only replays can also
    // point at a pre-upgrade database, where the marker does not exist.
    let marker = if super::fielding_scoring::has_column(conn, "game", "slot_pitching_baseline")? {
        "slot_pitching_baseline"
    } else {
        "0"
    };
    let legacy: bool = conn.query_row(
        &format!("SELECT EXISTS(SELECT 1 FROM game WHERE id=?1 AND actual_date IS NOT NULL
                  AND actual_date!='1900-01-01' AND {marker}=0)"),
        [game.id],
        |row| row.get(0),
    )?;
    // Other clubs in the same date/sequence slot are simultaneous, even
    // when replaying a saved game or resuming a partially committed round.
    // Retain an earlier appearance by either club in a doubleheader.
    let mut query = conn.prepare_cached(
        "SELECT CASE WHEN p.team_id IN (?1,?2) THEN c.player_id END AS roster_pitcher,
                SUM(c.outs), SUM(c.runs)
         FROM game_pitching_stat_cache c
         JOIN game g ON g.id=c.game_id
         LEFT JOIN player_info p ON p.id=c.player_id
         WHERE g.season=?3 AND g.game_type='Regular' AND g.actual_date!='1900-01-01'
           AND g.id!=?6 AND (g.actual_date,COALESCE(g.seq,0),g.id)<(?4,?5,?6)
           AND (?7 OR (g.actual_date,COALESCE(g.seq,0)) < (?4,?5) OR p.team_id IN (?1,?2))
         GROUP BY roster_pitcher",
    )?;
    let mut rows = query.query(params![
        game.away_team.id,
        game.home_team.id,
        game.season,
        game.planned_date,
        game.seq,
        game.id,
        legacy,
    ])?;
    let mut stats = SeasonPitchingStats::default();
    while let Some(row) = rows.next()? {
        let line = SeasonPitchingLine {
            outs: row.get(1)?,
            runs: row.get(2)?,
        };
        stats.season_total.outs += line.outs;
        stats.season_total.runs += line.runs;
        if let Some(player_id) = row.get::<_, Option<i64>>(0)? {
            stats.pitchers.insert(player_id, line);
        }
    }
    Ok(stats)
}

#[derive(Default)]
struct Line {
    faced: u32,
    appeared: bool,
    started: bool,
    outs: u32,
    runs: u32,
    wins: u32,
    losses: u32,
    saves: u32,
    holds: u32,
    so: u32,
    bb: u32,
    hits: u32,
    home_runs: u32,
    hbp: u32,
    wild_pitches: u32,
    balks: u32,
    unclassified_runs: u32,
    unearned_runs: u32,
    at_bats: u32,
}

#[derive(Default)]
struct Defense {
    last_pitcher: Option<i64>,
    first_pitcher: Option<i64>,
    used_reliever: bool,
}

#[derive(Default)]
pub(super) struct GamePitching {
    lines: BTreeMap<i64, Line>,
    defenses: [Defense; 2],
    responsible: HashMap<i64, i64>,
    /// Runners who reached or advanced because of a fielding error.
    tainted: HashSet<i64>,
    /// A passed ball or legacy fielding error whose effect cannot be replayed.
    uncertain: bool,
    outs: u32,
    current_pitcher: Option<i64>,
}

impl Line {
    fn earned_runs(&self) -> u32 {
        self.runs.saturating_sub(self.unearned_runs).saturating_sub(self.unclassified_runs)
    }
}

impl GamePitching {
    pub(super) fn era(&self, pitcher: i64) -> Option<f64> {
        let line = self.lines.get(&pitcher)?;
        (line.outs > 0 && line.unclassified_runs == 0)
            .then(|| 27.0 * f64::from(line.earned_runs()) / f64::from(line.outs))
    }

    pub(super) fn start_half(&mut self) {
        self.responsible.clear();
        self.tainted.clear();
        self.uncertain = false;
        self.outs = 0;
        self.current_pitcher = None;
    }

    pub(super) fn record_pitch(
        &mut self,
        pitcher: Option<i64>,
        inning: Option<u32>,
        side: Option<&str>,
        outs: Option<u32>,
        uncertain: bool,
    ) -> Option<i64> {
        self.uncertain |= uncertain;
        let pitcher = pitcher.or(self.current_pitcher)?;
        self.current_pitcher = Some(pitcher);
        let line = self.lines.entry(pitcher).or_default();
        line.appeared = true;
        if let Some(defense) = match side {
            Some("Top") => Some(&mut self.defenses[0]),
            Some("Bottom") => Some(&mut self.defenses[1]),
            _ => None,
        } {
            defense.last_pitcher = Some(pitcher);
            match defense.first_pitcher {
                None => {
                    defense.first_pitcher = Some(pitcher);
                    line.started |= inning == Some(1);
                }
                Some(first) => defense.used_reliever |= first != pitcher,
            }
        }
        if let Some(outs) = outs {
            let outs = outs.min(3);
            line.outs += outs.saturating_sub(self.outs);
            self.outs = outs;
        }
        Some(pitcher)
    }

    pub(super) fn record_batter(
        &mut self,
        pitcher: i64,
        batter: i64,
        result: &str,
        completed: bool,
        at_bat: bool,
        hit: bool,
        scored_wild_pitch: bool,
        replaced_runner: Option<i64>,
    ) {
        let line = self.lines.entry(pitcher).or_default();
        line.faced += u32::from(completed);
        line.at_bats += u32::from(at_bat);
        line.hits += u32::from(hit);
        line.home_runs += u32::from(result == "HomeRun");
        line.so += u32::from(result == "Strikeout");
        line.bb += u32::from(result == "Walk");
        line.hbp += u32::from(result == "HitByPitch");
        line.wild_pitches += u32::from(scored_wild_pitch);
        line.balks += u32::from(matches!(result, "BalkNoStop" | "BalkInterruptedDelivery"));

        if hit
            || matches!(
                result,
                "Walk" | "HitByPitch" | "FieldersChoice" | "ReachedOnError" | "DoublePlay"
            )
        {
            // On a fielder's choice the replacement runner inherits the retired runner's charge.
            let responsible = replaced_runner
                .and_then(|runner| self.responsible.get(&runner).copied())
                .unwrap_or(pitcher);
            self.responsible.insert(batter, responsible);
        }
        if result == "ReachedOnError" {
            self.tainted.insert(batter);
        }
    }

    pub(super) fn replace_runner(&mut self, old: i64, new: i64) {
        if let Some(pitcher) = self.responsible.remove(&old) {
            self.responsible.insert(new, pitcher);
        }
        if self.tainted.remove(&old) {
            self.tainted.insert(new);
        }
    }

    /// Mark the runners who reached or advanced because of a fielding error, so
    /// their eventual runs are charged as unearned.
    pub(super) fn record_tainted(&mut self, runners: &[i64]) {
        self.tainted.extend(runners.iter().copied());
    }

    pub(super) fn record_runs(&mut self, pitcher: i64, points: u32, scorers: &[i64]) {
        for index in 0..points as usize {
            let scorer = scorers.get(index).copied();
            let responsible = scorer
                .and_then(|runner| self.responsible.get(&runner).copied())
                .unwrap_or(pitcher);
            let line = self.lines.entry(responsible).or_default();
            line.runs += 1;
            if self.uncertain {
                // A passed ball or legacy error cannot be replayed without its effect.
                line.unclassified_runs += 1;
            } else if scorer.is_some_and(|runner| self.tainted.contains(&runner)) {
                line.unearned_runs += 1;
            }
        }
    }

    pub(super) fn save(mut self, conn: &Connection, game: u32) -> Result<()> {
        let mut decisions = conn.prepare_cached(
            "SELECT pitcher_id,decision FROM player_game_pitching_decision WHERE game_id=?1",
        )?;
        let mut rows = decisions.query([game])?;
        while let Some(row) = rows.next()? {
            let line = self.lines.entry(row.get(0)?).or_default();
            match row.get::<_, String>(1)?.as_str() {
                "Win" => line.wins += 1,
                "Loss" => line.losses += 1,
                "Hold" => line.holds += 1,
                "Save" => line.saves += 1,
                _ => {}
            }
        }
        let completed: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM game WHERE id=?1 AND actual_date IS NOT NULL AND actual_date!='1900-01-01')",
            [game],
            |row| row.get(0),
        )?;
        let mut insert = conn.prepare_cached(&format!(
            "INSERT INTO game_pitching_stat_cache(game_id,player_id,{COUNTS},faced,finishes,no_walks)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,?26,?27,?28)"
        ))?;
        for (player, line) in self.lines {
            let complete_game = completed
                && line.started
                && self
                    .defenses
                    .iter()
                    .any(|side| side.first_pitcher == Some(player) && !side.used_reliever);
            let qs_eligible = line.started && line.outs >= 18;
            let earned_runs = line.earned_runs();
            // A quality start is definite when every run is classified, or when the
            // raw run count is already low enough that earned runs cannot exceed three.
            let clear_quality_start = if line.unclassified_runs == 0 {
                earned_runs <= 3
            } else {
                line.runs <= 3
            };
            let uncertain_quality_start =
                line.unclassified_runs > 0 && line.runs > 3 && earned_runs <= 3;
            insert.execute(params![
                game,
                player,
                line.appeared,
                line.outs,
                line.runs,
                line.wins,
                line.losses,
                line.saves,
                line.holds,
                line.so,
                line.bb,
                line.started,
                complete_game,
                complete_game && line.runs == 0,
                qs_eligible && clear_quality_start,
                qs_eligible && uncertain_quality_start,
                if line.appeared && !line.started {
                    line.wins
                } else {
                    0
                },
                line.hits,
                line.home_runs,
                line.hbp,
                line.wild_pitches,
                line.balks,
                earned_runs,
                line.unclassified_runs,
                line.at_bats,
                line.faced,
                completed && !line.started && self.defenses.iter().any(|side| side.last_pitcher == Some(player)),
                complete_game && line.bb == 0 && line.hbp == 0,
            ])?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::shared::{game::GameType, stadium::Stadium, team::Team};

    #[test]
    fn season_pitching_stats_use_only_prior_completed_regular_games() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE game(id INTEGER PRIMARY KEY, season INTEGER, seq INTEGER,
                               actual_date TEXT, game_type TEXT);
             CREATE TABLE player_info(id INTEGER PRIMARY KEY, team_id INTEGER);
             CREATE TABLE game_pitching_stat_cache(game_id INTEGER, player_id INTEGER,
                                                   outs INTEGER, runs INTEGER);
             INSERT INTO player_info VALUES (1,1),(2,2),(3,3);
             INSERT INTO game VALUES
                 (1,2026,2,'2026-04-01','Regular'),
                 (2,2026,2,'2026-04-02','Regular'),
                 (3,2026,1,'2026-04-02','Regular'),
                 (4,2025,2,'2025-04-01','Regular'),
                 (5,2026,2,'1900-01-01','Regular'),
                 (6,2026,2,NULL,'Regular'),
                 (7,2026,2,'2026-04-01','Exhibition'),
                 (8,2026,2,'2026-04-01','Postseason'),
                 (9,2026,3,'2026-04-02','Regular'),
                 (10,2026,2,'2026-04-02','Regular'),
                 (11,2026,2,'2026-04-02','Regular'),
                 (12,2026,1,'2026-04-03','Regular');
             INSERT INTO game_pitching_stat_cache
                 SELECT id,1,18,4 FROM game;
             INSERT INTO game_pitching_stat_cache VALUES (1,2,0,2),(1,3,27,3),(2,3,27,9);",
        )
        .unwrap();
        let game = GameSchedule {
            id: 10,
            season: 2026,
            round_seq: 1,
            seq: 2,
            planned_date: "2026-04-02".parse().unwrap(),
            away_team: Team::min(1, "Away"),
            home_team: Team::min(2, "Home"),
            stadium: Stadium::default(),
            game_type: GameType::Regular,
            max_inning: 9,
            base_four_seam_speed: 40.833,
        };
        let old = load_season_before_game(&conn, &game).unwrap();
        assert_eq!(old.season_total, SeasonPitchingLine { outs: 108, runs: 26 });
        conn.execute_batch("ALTER TABLE game ADD COLUMN slot_pitching_baseline INTEGER NOT NULL DEFAULT 0;
                            UPDATE game SET slot_pitching_baseline=1 WHERE id=10;").unwrap();
        let stats = load_season_before_game(&conn, &game).unwrap();
        assert_eq!(stats.pitchers.len(), 2);
        assert_eq!(
            stats.pitchers[&1],
            SeasonPitchingLine { outs: 54, runs: 12 }
        );
        assert_eq!(stats.pitchers[&2], SeasonPitchingLine { outs: 0, runs: 2 });
        assert_eq!(
            stats.season_total,
            SeasonPitchingLine { outs: 81, runs: 17 }
        );
    }

    #[test]
    fn fielding_errors_classify_runs_as_unearned_instead_of_uncertain() {
        let mut pitching = GamePitching::default();
        pitching.start_half();
        pitching.record_pitch(Some(10), Some(1), Some("Top"), Some(0), false);
        // Batter 11 reaches on an error; batter 12 is a clean single.
        pitching.record_batter(10, 11, "ReachedOnError", true, true, false, false, None);
        pitching.record_batter(10, 12, "Single", true, true, true, false, None);
        // The error also taints runner 11 (e.g. an extra base from a misplay).
        pitching.record_tainted(&[11]);
        // Two runs: tainted runner 11 is unearned, clean runner 12 is earned.
        pitching.record_runs(10, 2, &[11, 12]);

        let line = &pitching.lines[&10];
        assert_eq!(line.runs, 2);
        assert_eq!(line.unearned_runs, 1);
        assert_eq!(line.unclassified_runs, 0);
    }

    #[test]
    fn legacy_errors_keep_runs_uncertain() {
        let mut pitching = GamePitching::default();
        pitching.start_half();
        // A legacy fielding error cannot be replayed without its effect.
        pitching.record_pitch(Some(10), Some(1), Some("Top"), Some(0), true);
        pitching.record_batter(10, 11, "Single", true, true, true, false, None);
        pitching.record_runs(10, 1, &[11]);

        let line = &pitching.lines[&10];
        assert_eq!(line.runs, 1);
        assert_eq!(line.unearned_runs, 0);
        assert_eq!(line.unclassified_runs, 1);
    }
}
