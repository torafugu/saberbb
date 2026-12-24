//! Replay the saved play log for batting and pitching statistics.
use super::pitching_stat_cache::GamePitching;
use crate::domain::resolver::running_resolver::loose_pitch_advances_runner;
use crate::domain::shared::{
    ball::BallLocation,
    game::{GameSchedule, GameType, PitchResult},
    player::{Position, RL},
};
use anyhow::Result;
use chrono::Days;
use rusqlite::{Connection, params};
use std::collections::BTreeMap;

pub(super) const COUNTS: &str = "ab,single,double,triple,homerun,rbi,games,pa,runs,so,bb,hbp,sf,sb,cs,gidp,risp_hits,risp_ab,errors,sh";

pub(super) fn load_form_before_game(
    conn: &Connection,
    game: &GameSchedule,
) -> rusqlite::Result<BTreeMap<i64, f64>> {
    if matches!(game.game_type, GameType::Exhibition) {
        return Ok(BTreeMap::new());
    }
    let window_start = game
        .planned_date
        .checked_sub_days(Days::new(14))
        .unwrap_or(chrono::NaiveDate::MIN);
    let mut query = conn.prepare_cached(
        "SELECT b.player_id, SUM(b.ab),
                SUM(b.single+b.double+b.triple+b.homerun),
                SUM(b.bb+b.hbp), SUM(b.sf), SUM(b.single+2*b.double+3*b.triple+4*b.homerun)
         FROM player_info p JOIN game_batting_stat_cache b ON b.player_id=p.id
         JOIN game g ON g.id=b.game_id
         WHERE p.team_id IN (?1,?2) AND g.season=?3 AND g.game_type<>'Exhibition'
           AND g.actual_date>=?4 AND g.id<>?7 AND (g.actual_date,COALESCE(g.seq,0),g.id)<(?5,?6,?7)
         GROUP BY b.player_id HAVING SUM(b.pa)>0",
    )?;
    let rows = query.query_map(
        params![
            game.away_team.id,
            game.home_team.id,
            game.season,
            window_start,
            game.planned_date,
            game.seq,
            game.id
        ],
        |row| {
            let ab = row.get::<_, f64>(1)?;
            let hits = row.get::<_, f64>(2)?;
            let walks_and_hbp = row.get::<_, f64>(3)?;
            let sf = row.get::<_, f64>(4)?;
            let bases = row.get::<_, f64>(5)?;
            let obp_denominator = ab + walks_and_hbp + sf;
            // Shrink OBP and SLG separately so a walk-only sample leaves SLG neutral.
            let obp = (hits + walks_and_hbp + 0.320 * 30.0) / (obp_denominator + 30.0);
            let slg = (bases + 0.380 * 30.0) / (ab + 30.0);
            let form = (obp + slg - 0.700).clamp(-0.400, 0.400);
            Ok((row.get(0)?, form))
        },
    )?;
    rows.collect()
}

#[derive(Default)]
struct Line {
    ab: u32,
    single: u32,
    double: u32,
    triple: u32,
    homerun: u32,
    rbi: u32,
    pa: u32,
    runs: u32,
    so: u32,
    bb: u32,
    hbp: u32,
    sh: u32,
    sf: u32,
    sb: u32,
    cs: u32,
    gidp: u32,
    risp_hits: u32,
    risp_ab: u32,
    errors: u32,
}

type Bases = [Option<i64>; 3];

struct StealRecord {
    runner: i64,
    ruling: String,
    bases: Bases,
    runs: u32,
}


fn has_batting_column(conn: &Connection, name: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('player_game_batting') WHERE name=?1)",
        [name],
        |row| row.get(0),
    )
}

pub(super) fn ensure_pitch_outcome_columns(conn: &Connection) -> rusqlite::Result<()> {
    if !has_batting_column(conn, "hbp_avoided")? {
        conn.execute_batch(
            "ALTER TABLE player_game_batting ADD COLUMN hbp_avoided INTEGER CHECK (hbp_avoided IN (0,1));",
        )?;
    }
    if !has_batting_column(conn, "catcher_blocked")? {
        conn.execute_batch(
            "ALTER TABLE player_game_batting ADD COLUMN catcher_blocked INTEGER CHECK (catcher_blocked IN (0,1));",
        )?;
    }
    if !has_batting_column(conn, "catcher_passed_ball")? {
        conn.execute_batch(
            "ALTER TABLE player_game_batting ADD COLUMN catcher_passed_ball INTEGER CHECK (catcher_passed_ball IN (0,1));",
        )?;
    }
    Ok(())
}

pub(super) fn fill(conn: &Connection, game: Option<u32>) -> Result<()> {
    if let Some(game) = game {
        return fill_game(conn, game);
    }
    let games = conn
        .prepare(
            "SELECT DISTINCT game_id FROM player_game_entry
             UNION SELECT DISTINCT game_id FROM player_game_batting
             UNION SELECT DISTINCT game_id FROM player_game_pitching
             UNION SELECT DISTINCT game_id FROM player_game_pitching_decision
             UNION SELECT DISTINCT game_id FROM player_game_running
             UNION SELECT DISTINCT game_id FROM player_game_fielding",
        )?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<Vec<u32>>>()?;
    for game in games {
        fill_game(conn, game)?;
    }
    Ok(())
}

fn score_game(
    conn: &Connection,
    game: u32,
    mut on_play: impl FnMut(u32, Option<i64>, Option<i64>, Option<ScoredAppearance>, &BTreeMap<i64, Line>, &GamePitching),
) -> Result<(BTreeMap<i64, Line>, GamePitching)> {
    let mut lines = BTreeMap::<i64, Line>::new();
    let mut pitching = GamePitching::default();
    let mut entries =
        conn.prepare_cached("SELECT DISTINCT player_id FROM player_game_entry WHERE game_id=?1")?;
    for player in entries.query_map([game], |row| row.get(0))? {
        lines.entry(player?).or_default();
    }

    let players = super::statistics_repository::historical_players(conn)?;
    // A runner can be replaced between counts. Follow the batting slot, even
    // when the next play (e.g. a homer) has no running snapshot of its own.
    let mut changes = BTreeMap::<u32, Vec<(i64, i64)>>::new();
    if super::fielding_scoring::has_column(conn, "player_game_entry", "batting_order")? {
        let mut q = conn.prepare_cached(&format!(
            "SELECT n.start_count_seq, o.player_id, n.player_id
             FROM player_game_entry n JOIN player_game_entry o
               ON o.game_id=n.game_id AND o.end_count_seq=n.start_count_seq-1
               AND o.batting_order=n.batting_order
             JOIN {players} a ON a.id=o.player_id
             JOIN {players} b ON b.id=n.player_id AND b.team_id=a.team_id
             WHERE n.game_id=?1 AND n.position='PR' AND n.start_count_seq>1 AND n.batting_order>0"))?;
        for row in q.query_map([game], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))? {
            let (seq, old, new) = row?;
            changes.entry(seq).or_default().push((old, new));
        }
    }

    // The old catch record can name the throw recipient. Resolve its interception
    // position against the defense; scored mistakes already identify the fielder.
    let error_credits = super::fielding_scoring::error_credits_sql(conn, "f.game_id=?1")?;
    let mut errors = conn.prepare_cached(&format!(
        "SELECT COALESCE(f.fielder_id, (
            SELECT e.player_id FROM player_game_entry e
            JOIN {players} p ON p.id=e.player_id
            WHERE e.game_id=f.game_id
              AND e.position=f.position
              AND e.start_count_seq<=f.count_seq
              AND (e.end_count_seq=0 OR e.end_count_seq>=f.count_seq)
              AND p.team_id=CASE c.inning_tb WHEN 'Top' THEN g.home_team_id WHEN 'Bottom' THEN g.away_team_id END
            ORDER BY e.start_count_seq DESC LIMIT 1
         )) FROM ({error_credits}) f
         JOIN count c ON c.game_id=f.game_id AND c.seq=f.count_seq
         JOIN game g ON g.id=f.game_id",
    ))?;
    for fielder in errors.query_map([game], |row| row.get::<_, Option<i64>>(0))? {
        if let Some(fielder) = fielder? {
            lines.entry(fielder).or_default().errors += 1;
        }
    }

    let has_misplays = has_batting_column(conn, "fielding_misplays")?;
    let blocked = if has_batting_column(conn, "catcher_blocked")? {
        "b.catcher_blocked"
    } else {
        "NULL"
    };
    let swing_decision = if has_batting_column(conn, "decision_swung")? {
        "b.decision_swung"
    } else {
        "NULL"
    };
    let passed = if has_batting_column(conn, "catcher_passed_ball")? {
        "b.catcher_passed_ball"
    } else {
        "NULL"
    };
    let (tag_up_snapshot, prevented_double_play) = if has_misplays {
        (
            "b.fielding_misplays IS NOT NULL",
            "EXISTS (SELECT 1 FROM json_each(b.fielding_misplays) m
                     WHERE json_extract(m.value, '$.error.prevented_double_play') = 1)",
        )
    } else {
        ("0", "0")
    };
    // Runners who reached or advanced because of a fielding error, keyed by count.
    let mut tainted = BTreeMap::<u32, Vec<i64>>::new();
    if has_misplays {
        let mut stmt = conn.prepare_cached(
            "SELECT f.count_seq, CAST(json_extract(a.value, '$.runner_id') AS INTEGER)
             FROM player_game_batting f
             JOIN json_each(f.fielding_misplays) m
             JOIN json_each(m.value, '$.error.additional_advances') a
             WHERE f.game_id=?1 AND json_type(m.value, '$.error')='object'
             UNION ALL
             SELECT f.count_seq, CAST(o.value AS INTEGER)
             FROM player_game_batting f
             JOIN json_each(f.fielding_misplays) m
             JOIN json_each(m.value, '$.error.missed_outs') o
             WHERE f.game_id=?1 AND json_type(m.value, '$.error')='object'",
        )?;
        let mut rows = stmt.query([game])?;
        while let Some(row) = rows.next()? {
            let seq: u32 = row.get(0)?;
            let runner: i64 = row.get(1)?;
            tainted.entry(seq).or_default().push(runner);
        }
    }
    // Multiple runners can attempt a steal on the same pitch. Keep these
    // records out of the pitch join so it still visits each pitch only once.
    let steal_runs_sql = if super::fielding_scoring::has_column(
        conn,
        "player_game_running",
        "runs_scored",
    )? {
        "runs_scored"
    } else {
        "0"
    };
    let mut steal_rows = conn.prepare_cached(&format!(
        "SELECT count_seq,target_runner_id,ruling,runner_1st_id,runner_2nd_id,runner_3rd_id,{steal_runs_sql}
         FROM player_game_running
         WHERE game_id=?1 AND event='BaseSteal' AND target_runner_id IS NOT NULL
         ORDER BY count_seq,seq",
    ))?;
    let mut steals = BTreeMap::<u32, Vec<StealRecord>>::new();
    let mut rows = steal_rows.query([game])?;
    while let Some(row) = rows.next()? {
        steals.entry(row.get(0)?).or_default().push(StealRecord {
            runner: row.get(1)?,
            ruling: row.get(2)?,
            bases: [row.get(3)?, row.get(4)?, row.get(5)?],
            runs: row.get(6)?,
        });
    }

    // Only databases that predate fielding_misplays have unreplayable legacy
    // errors. Newer records always record their fielding outcome (or lack of one)
    // in fielding_misplays, so a fumble with no scored effect must not be treated
    // as an uncertain legacy error.
    let legacy_error = if has_misplays {
        "0"
    } else {
        "errors.count_seq IS NOT NULL"
    };
    let pickoff_pitcher = if super::fielding_scoring::has_column(conn, "player_game_fielding", "play_type")?
        && super::fielding_scoring::has_column(conn, "player_game_fielding", "catch_fielder_id")?
    {
        "(SELECT f.catch_fielder_id FROM player_game_fielding f
          WHERE f.game_id=?1 AND f.count_seq=k.seq AND f.play_type='Pickoff' LIMIT 1)"
    } else {
        "NULL"
    };
    let mut plays = conn.prepare_cached(&format!(
        "WITH counts AS MATERIALIZED (
            SELECT seq,inning_seq,inning_tb,point,out FROM count WHERE game_id=?1
         ), pitch AS (
            SELECT seq FROM counts
            UNION SELECT count_seq FROM player_game_batting WHERE game_id=?1
            UNION SELECT count_seq FROM player_game_running WHERE game_id=?1
            UNION SELECT count_seq FROM player_game_pitching WHERE game_id=?1
         ), errors AS MATERIALIZED (
            SELECT count_seq, SUM(runs_scored_on_error) AS runs
            FROM ({error_credits}) GROUP BY count_seq
         ), running AS (
            SELECT *,
                ROW_NUMBER() OVER(PARTITION BY count_seq ORDER BY seq DESC) AS last
            FROM player_game_running WHERE game_id=?1
         )
         SELECT c.inning_seq,c.inning_tb,COALESCE(c.point,0),b.batter_id,b.result,
                r.event,r.runner_1st_id,r.runner_2nd_id,r.runner_3rd_id,r.target_runner_id,r.ruling,
                first.target_runner_id,first.ruling,p.actual_location_x,p.actual_location_y,
                COALESCE(p.pitcher_id,b.pitcher_id,{pickoff_pitcher}),c.out,
                {legacy_error}, {blocked}, {passed},
                COALESCE(errors.runs, 0), {tag_up_snapshot}, {prevented_double_play}, k.seq, {swing_decision}
         FROM pitch k
         LEFT JOIN counts c ON c.seq=k.seq
         LEFT JOIN errors ON errors.count_seq=k.seq
         LEFT JOIN player_game_batting b ON b.game_id=?1 AND b.count_seq=k.seq
         LEFT JOIN player_game_pitching p ON p.game_id=?1 AND p.count_seq=k.seq
         LEFT JOIN running r ON r.count_seq=k.seq AND r.last=1
         LEFT JOIN running first ON first.count_seq=k.seq AND first.event='GrounderPlay' AND r.event='DoublePlay'
         ORDER BY k.seq",
    ))?;
    let mut pitches = plays.query([game])?;
    let mut half = (None, None);
    let mut bases: Bases = [None; 3];
    while let Some(row) = pitches.next()? {
        let current_half = (
            row.get::<_, Option<u32>>(0)?,
            row.get::<_, Option<String>>(1)?,
        );
        if current_half != half {
            bases = [None; 3];
            pitching.start_half();
            half = current_half;
        }
        let pitcher = pitching.record_pitch(
            row.get(15)?,
            half.0,
            half.1.as_deref(),
            row.get(16)?,
            row.get::<_, bool>(17)?,
        );
        let seq = row.get::<_, u32>(23)?;
        for (old, new) in changes.remove(&seq).unwrap_or_default() {
            if let Some(base) = bases.iter_mut().find(|base| **base == Some(old)) {
                *base = Some(new);
                pitching.replace_runner(old, new);
            }
        }
        if let Some(runners) = tainted.get(&seq) {
            pitching.record_tainted(runners);
        }
        let points: u32 = row.get(2)?;
        let batter: Option<i64> = row.get(3)?;
        let result: Option<String> = row.get(4)?;
        let event: Option<String> = row.get(5)?;
        let recorded_bases = [row.get(6)?, row.get(7)?, row.get(8)?];
        let target: Option<i64> = row.get(9)?;
        let ruling: Option<String> = row.get(10)?;
        let first_ruling: Option<String> = row.get(12)?;
        let first_retired = if first_ruling.as_deref() == Some("Out") {
            row.get::<_, Option<i64>>(11)?
        } else {
            None
        };
        let retired = (ruling.as_deref() == Some("Out")).then_some(target).flatten();

        let risp_at_pitch = bases[1].is_some() || bases[2].is_some();
        let mut scorers = Vec::new();
        let mut steal_runs = 0;
        if let Some(records) = steals.get(&seq) {
            let caught = records.iter().any(|record| record.ruling == "Out");
            for record in records {
                let line = lines.entry(record.runner).or_default();
                match record.ruling.as_str() {
                    "Safe" => {
                        // Rule 9.07(d): advancement stands when a partner is
                        // retired on a double steal, but it carries no SB credit.
                        line.sb += u32::from(!caught);
                        bases = record.bases;
                        if record.runs > 0 {
                            steal_runs += record.runs;
                            scorers.push(record.runner);
                        }
                    }
                    "Out" => {
                        line.cs += 1;
                        // Older failed attempts saved the runner on the original base.
                        for base in &mut bases {
                            if *base == Some(record.runner) {
                                *base = None;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        let result = result.as_deref().unwrap_or_default();
        let event = event.as_deref().unwrap_or_default();
        let before = bases;
        let runs_scored_on_error: u32 = row.get(20)?;
        let prevented_double_play: bool = row.get(22)?;
        // The first ruling is joined only for a recorded ground-ball relay.
        // Fall back to the batting result for older records without both legs.
        let grounded_into_double_play = first_ruling.as_deref().map_or(
            result == "DoublePlay",
            |first| first == "Out" && ruling.as_deref() == Some("Out"),
        ) || prevented_double_play;
        let sacrifice_fly = result == "Out" && event == "TagUp" && points > runs_scored_on_error;
        let wild_ball_four = result == "Walk"
            && row.get::<_, Option<bool>>(18)? != Some(true)
            && matches!(
                (row.get::<_, Option<f64>>(13)?, row.get::<_, Option<f64>>(14)?),
                (Some(x), Some(y)) if matches!((BallLocation { x, y }).call(RL::Right), PitchResult::WildPitch)
            );
        let scored_wild_pitch = row.get::<_, Option<bool>>(19)? != Some(true)
            && (wild_ball_four || result == "WildPitch")
            && loose_pitch_advances_runner(before.map(|runner| runner.is_some()), wild_ball_four);
        // A loose pitch (wild pitch or passed ball) advances runners beyond the
        // ordinary outcome, so those runners' eventual runs are unearned.
        let loose_pitch = (wild_ball_four || result == "WildPitch")
            && loose_pitch_advances_runner(before.map(|runner| runner.is_some()), wild_ball_four);
        if loose_pitch {
            let mut advanced = Vec::new();
            if wild_ball_four {
                if before[1].is_some() && before[0].is_none() {
                    advanced.extend(before[1]);
                }
                if before[2].is_some() && !(before[0].is_some() && before[1].is_some()) {
                    advanced.extend(before[2]);
                }
            } else {
                advanced.extend(before.into_iter().flatten());
            }
            pitching.record_tainted(&advanced);
        }
        match (result, event) {
            ("HomeRun", _) => {
                scorers.extend(before.into_iter().flatten());
                scorers.extend(batter);
                bases = [None; 3];
            }
            ("Walk" | "HitByPitch", _) if !wild_ball_four => {
                if before.iter().all(Option::is_some) {
                    scorers.extend(before[2]);
                }
                bases = [
                    batter,
                    before[0].or(before[1]),
                    if before[0].is_some() && before[1].is_some() {
                        before[1]
                    } else {
                        before[2]
                    },
                ];
            }
            ("WildPitch" | "Walk", _) => {
                scorers.extend(before[2]);
                bases = [
                    if wild_ball_four { batter } else { None },
                    before[0],
                    before[1],
                ];
            }
            (_, "GrounderPlay" | "DoublePlay") => {
                scorers.extend(before.into_iter().rev().flatten().filter(|id| {
                    !recorded_bases.contains(&Some(*id))
                        && Some(*id) != retired
                        && Some(*id) != first_retired
                }));
                bases = recorded_bases;
            }
            (_, "Retouch" | "Pickoff") => bases = recorded_bases,
            (_, "PickoffError") => {
                let runners = before.into_iter().flatten().collect::<Vec<_>>();
                pitching.record_tainted(&runners);
                scorers.extend(before[2]);
                bases = recorded_bases;
            }
            (_, "Balk") => {
                scorers.extend(before[2]);
                bases = recorded_bases;
            }
            ("Double", "") => {
                // A ground-rule double has no separate running record.
                scorers.extend(before[1..].iter().copied().flatten());
                bases = [None, batter, before[0]];
            }
            (_, "TagUp") => {
                if row.get::<_, bool>(21)? {
                    let retired = (ruling.as_deref() == Some("Out")).then_some(target).flatten();
                    scorers.extend(before.into_iter().rev().flatten().filter(|id| {
                        !recorded_bases.contains(&Some(*id)) && Some(*id) != retired
                    }));
                    bases = recorded_bases;
                } else {
                    // Older tag-ups save the run without committing the runner snapshot.
                    scorers.extend(before[2]);
                }
            }
            _ => {}
        }
        for &scorer in scorers.iter().take(points as usize) {
            lines.entry(scorer).or_default().runs += 1;
        }

        let mut appearance = None;
        if let Some(batter) = batter {
            let line = lines.entry(batter).or_default();
            let hit = matches!(result, "Single" | "Double" | "Triple" | "HomeRun");
            let at_bat = !sacrifice_fly
                && (hit
                    || matches!(
                        result,
                        "Strikeout" | "Out" | "FieldersChoice" | "ReachedOnError" | "DoublePlay"
                    ));
            let completed = at_bat || sacrifice_fly || matches!(result, "Walk" | "HitByPitch" | "SacrificeBunt");
            if let Some(pitcher) = pitcher {
                let replaced_runner = if result == "FieldersChoice" {
                    first_retired.or(retired)
                } else {
                    None
                };
                pitching.record_batter(
                    pitcher,
                    batter,
                    result,
                    completed,
                    at_bat,
                    hit,
                    scored_wild_pitch,
                    replaced_runner,
                );
            }
            line.ab += u32::from(at_bat);
            line.pa += u32::from(completed);
            line.single += u32::from(result == "Single");
            line.double += u32::from(result == "Double");
            line.triple += u32::from(result == "Triple");
            line.homerun += u32::from(result == "HomeRun");
            line.so += u32::from(result == "Strikeout");
            line.bb += u32::from(result == "Walk");
            line.hbp += u32::from(result == "HitByPitch");
            line.sh += u32::from(result == "SacrificeBunt");
            line.sf += u32::from(sacrifice_fly);
            line.gidp += u32::from(grounded_into_double_play);
            let risp = if result == "Strikeout" {
                risp_at_pitch
            } else {
                before[1].is_some() || before[2].is_some()
            };
            if at_bat && risp {
                line.risp_ab += 1;
                line.risp_hits += u32::from(hit);
            }
            let rbi = if !grounded_into_double_play
                && !matches!(result, "WildPitch" | "BalkNoStop" | "BalkInterruptedDelivery")
                && (!wild_ball_four || before.iter().all(Option::is_some))
            {
                points.saturating_sub(runs_scored_on_error + steal_runs)
            } else {
                0
            };
            line.rbi += rbi;
            if completed {
                appearance = Some(ScoredAppearance {
                    hit, rbi, sacrifice_fly, risp, swung: row.get(24)?,
                });
            }
        }
        if points > 0
            && let Some(pitcher) = pitcher
        {
            pitching.record_runs(pitcher, points, &scorers);
        }
        on_play(seq, pitcher, batter, appearance, &lines, &pitching);
    }

    Ok((lines, pitching))
}

fn fill_game(conn: &Connection, game: u32) -> Result<()> {
    let (lines, pitching) = score_game(conn, game, |_, _, _, _, _, _| {})?;
    let mut insert = conn.prepare_cached(&format!(
        "INSERT INTO game_batting_stat_cache(game_id,player_id,{COUNTS})
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,1,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21)"
    ))?;
    for (player, s) in lines {
        insert.execute(params![
            game,
            player,
            s.ab,
            s.single,
            s.double,
            s.triple,
            s.homerun,
            s.rbi,
            s.pa,
            s.runs,
            s.so,
            s.bb,
            s.hbp,
            s.sf,
            s.sb,
            s.cs,
            s.gidp,
            s.risp_hits,
            s.risp_ab,
            s.errors,
            s.sh,
        ])?;
    }
    pitching.save(conn, game)
}

/// Reuse official scoring for sacrifice flies, steal timing and RBI on errors.
pub(super) fn batter_appearances(
    conn: &Connection,
    game: u32,
    player: i64,
) -> Result<BTreeMap<u32, ScoredAppearance>> {
    let mut appearances = BTreeMap::new();
    score_game(conn, game, |seq, _, batter, appearance, _, _| {
        if batter == Some(player) && let Some(pa) = appearance {
            appearances.insert(seq, pa);
        }
    })?;
    Ok(appearances)
}

pub(crate) struct ScoredAppearance {
    pub risp: bool,
    pub hit: bool,
    pub rbi: u32,
    pub sacrifice_fly: bool,
    pub swung: Option<bool>,
}

#[derive(Default)]
pub(crate) struct FinalBattingFigures {
    pub season_average: Option<f64>,
    pub sacrifice_bunts: u32,
    pub at_bats: u32,
    pub runs: u32,
    pub hits: u32,
    pub rbi: u32,
    pub walks: u32,
    pub hit_by_pitch: u32,
    pub steals: u32,
    pub errors: u32,
    pub home_runs: u32,
}

/// Cumulative batting and pitching figures after each recorded play.
#[derive(Default)]
pub(crate) struct ReplayMatchups {
    pub game_roster: BTreeMap<i64, (u16, Position)>,
    pub pregame_era: std::sync::Arc<BTreeMap<i64, f64>>,
    pub pregame_batting: std::sync::Arc<BTreeMap<i64, (u32, u32)>>,
    pub batters: BTreeMap<i64, FinalBattingFigures>,
    pub throws: BTreeMap<i64, RL>,
    pub plays: BTreeMap<u32, ReplayFigures>,
}

pub(crate) struct ReplayFigures {
    pub appearance: Option<ScoredAppearance>,
    pub pitcher: Option<i64>,
    pub era: Option<f64>,
    pub season_at_bats: u32,
    pub season_hits: u32,
}

/// Reserves have no appearances yet. Use the same season cutoff in the
/// pregame screen and saved replay, including the order of doubleheaders.
pub(crate) fn pregame_rates(conn: &Connection, game: u32, live: bool) -> Result<ReplayMatchups> {
    let date = if live { "f.planned_date" } else { "f.actual_date" };
    let cutoff = format!(
        "JOIN game g ON g.id=b.game_id
         JOIN game f ON f.season=g.season AND f.game_type=g.game_type
         WHERE f.id=?1 AND g.actual_date!='1900-01-01'
           AND (g.actual_date,COALESCE(g.seq,0),g.id)<({date},COALESCE(f.seq,0),f.id)
         GROUP BY b.player_id"
    );
    let mut batting = conn.prepare(&format!(
        "SELECT b.player_id,SUM(ab),SUM(single+double+triple+homerun)
         FROM game_batting_stat_cache b {cutoff}"
    ))?;
    let prior = batting.query_map([game], |r| Ok((r.get(0)?, (r.get(1)?,r.get(2)?))))?
        .collect::<rusqlite::Result<BTreeMap<_, _>>>()?;
    let mut pitching = conn.prepare(&format!(
        "SELECT b.player_id,27.0*SUM(earned_runs)/SUM(outs)
         FROM game_pitching_stat_cache b {cutoff}
         HAVING SUM(outs)>0 AND SUM(unclassified_runs)=0"
    ))?;
    let era = pitching.query_map([game], |r| Ok((r.get(0)?,r.get(1)?)))?
        .collect::<rusqlite::Result<BTreeMap<_, _>>>()?;
    Ok(ReplayMatchups { pregame_batting: prior.into(), pregame_era: era.into(), ..Default::default() })
}

pub(crate) fn load_replay_matchups(conn: &Connection, game: u32) -> Result<ReplayMatchups> {
    let mut stats = pregame_rates(conn, game, false)?;
    if conn.table_exists(None, "game_roster")? {
        let mut roster = conn.prepare("SELECT player_id,team_id,position FROM game_roster WHERE game_id=?1")?;
        stats.game_roster = roster.query_map([game], |r| Ok((r.get(0)?, (r.get(1)?,r.get(2)?))))?
            .collect::<rusqlite::Result<_>>()?;
    }
    let prior = &stats.pregame_batting;
    let mut hands = conn.prepare("SELECT id,throw_side FROM player_info
        WHERE id IN (SELECT player_id FROM player_game_entry WHERE game_id=?1)")?;
    let throws = hands.query_map([game], |r| Ok((r.get(0)?,r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
    let mut plays = BTreeMap::new();
    let (lines, _) = score_game(conn, game, |seq, pitcher, batter, appearance, lines, pitching| {
        let (mut ab, mut hits) = batter.and_then(|id| prior.get(&id).copied()).unwrap_or_default();
        if let Some(line) = batter.and_then(|id| lines.get(&id)) {
            ab += line.ab;
            hits += line.single + line.double + line.triple + line.homerun;
        }
        plays.insert(seq, ReplayFigures {
            appearance, pitcher, era: pitcher.and_then(|id| pitching.era(id)),
            season_at_bats: ab, season_hits: hits,
        });
    })?;
    let batters = lines.into_iter().map(|(id, line)| {
        let hits = line.single + line.double + line.triple + line.homerun;
        let (prior_ab, prior_hits) = prior.get(&id).copied().unwrap_or_default();
        let season_ab = prior_ab + line.ab;
        let season_average = (season_ab > 0).then(|| f64::from(prior_hits + hits) / f64::from(season_ab));
        (id, FinalBattingFigures {
            season_average, sacrifice_bunts: line.sh, at_bats: line.ab, runs: line.runs, hits, rbi: line.rbi,
            walks: line.bb, hit_by_pitch: line.hbp, steals: line.sb, errors: line.errors,
            home_runs: line.homerun,
        })
    }).collect();
    Ok(ReplayMatchups { throws, plays, batters, ..stats })
}
