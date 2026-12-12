//! Read-only third-base timing estimates on the actual saved doubles.
use anyhow::{Context, Result, ensure};
use clap::Parser;
use rusqlite::{Connection, OpenFlags, Row};
use saberbb::{
    domain::{
        resolver::{
            fielding_config::TOUCH_PENALTY_TIME,
            fielding_timing::DefenseTimeCalculator,
            running_resolver::{
                ACCELERATION_LAG_AFTER_FIRST_BASE, ACCELERATION_LAG_TO_FIRST_BASE, RunnersOnBase,
            },
        },
        shared::{
            game_state::{ActiveFielder, ActiveRunner, SCHEDULED_OUTFIELD_PREP_REDUCTION_SEC},
            player::{FielderInfo, FielderType, Position, RL, RunningSkills},
            stadium::{Base, FieldingPositions},
        },
    },
    repositories::db::FromRow,
};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashMap;

#[path = "triple_opportunities/formation.rs"]
mod formation;

#[derive(Parser)]
struct Args {
    #[arg(long)]
    season: u16,
    /// Compare nine-player movement plans for saved outfield hits.
    #[arg(long)]
    formation: bool,
}

/// The recorded catch_fielder_id can be the receiver. Use the candidate at the
/// recorded position and the same side-dependent cutoff as plan_outfield_hit.
const SQL: &str = "
SELECT b.game_id,b.count_seq,b.batter_id,b.outbound_result,b.launch_angle,b.launch_speed,
       i.batting_side,c.fielding_positions,f.time_to_field,f.catch_fielder_position,
       f.cutoff_fielder_id,f.final_fielder_id,f.final_fielder_position,
       a.fielder_id AS thrower,k.fielder_id AS relay,
       r.throw_target_base,r.runner_time,r.defense_time,r.target_runner_id,r.runner_3rd_id
FROM game g JOIN player_game_batting b ON b.game_id=g.id
LEFT JOIN player_info i ON i.id=b.batter_id
LEFT JOIN count c ON c.game_id=g.id AND c.seq=b.count_seq
LEFT JOIN player_game_fielding f ON f.game_id=g.id AND f.count_seq=b.count_seq AND f.seq=1
LEFT JOIN player_game_running r ON r.game_id=g.id AND r.count_seq=b.count_seq AND r.seq=1 AND r.event='GrounderPlay'
LEFT JOIN player_game_fielding_candidate a ON a.game_id=g.id AND a.count_seq=b.count_seq
 AND a.fielder_position=f.catch_fielder_position
LEFT JOIN player_game_fielding_candidate k ON k.game_id=g.id AND k.count_seq=b.count_seq
 AND k.fielder_position=CASE f.catch_fielder_position WHEN 'RF' THEN 'SB' ELSE 'SS' END
WHERE g.season=? AND g.game_type='Regular' AND g.actual_date!='1900-01-01' AND b.result='Double'
ORDER BY b.game_id,b.count_seq";

#[derive(Serialize)]
struct Race {
    game_id: u32,
    count_seq: u16,
    batter_id: i64,
    position: Position,
    launch_angle: f64,
    exit_speed_ms: f64,
    recorded_target: String,
    third_occupied: bool,
    targeted_at_third: bool,
    from_recorded_second: bool,
    runner_second: f64,
    runner_third: f64,
    field_time: f64,
    recorded_defense: f64,
    direct: f64,
    relay: f64,
    via_second: Option<f64>,
    second_clock_residual: Option<f64>,
    lead: f64,
}

fn runner_times(mut skills: RunningSkills, side: RL, recorded: Option<f64>) -> Result<(f64, f64)> {
    let times = |skills| -> Result<_> {
        let runners = RunnersOnBase {
            batter_runner: Some(ActiveRunner { id: 1, skills }),
            ..Default::default()
        };
        Ok((
            runners.batter_runner_time_to(Base::Second, true, side)?,
            runners.batter_runner_time_to(Base::Third, true, side)?,
        ))
    };
    ensure!(
        skills.speed.is_finite() && skills.speed > 0.,
        "invalid runner speed"
    );
    if let Some(t) = recorded {
        let lag = ACCELERATION_LAG_TO_FIRST_BASE + ACCELERATION_LAG_AFTER_FIRST_BASE;
        ensure!(t.is_finite() && t > lag, "invalid recorded runner time");
        skills.speed *= (times(skills)?.0 - lag) / (t - lag);
    }
    times(skills)
}

fn race(
    r: &Row,
    fielders: &HashMap<(i64, FielderType), FielderInfo>,
    runners: &HashMap<i64, RunningSkills>,
) -> Result<Option<Race>> {
    let Some(pos) = r.get::<_, Option<Position>>("catch_fielder_position")? else {
        return Ok(None);
    };
    if !pos.is_outfielder() {
        return Ok(None);
    }
    let Some(target) = r.get::<_, Option<String>>("throw_target_base")? else {
        return Ok(None);
    };
    let Some(raw) = r.get::<_, Option<String>>("fielding_positions")? else {
        return Ok(None);
    };
    let origin = serde_json::from_str::<FieldingPositions>(&raw)?
        .get(pos)
        .context("missing throw origin")?;
    let lookup = |key: &str, role: Position| -> Result<Option<ActiveFielder>> {
        let Some(id) = r.get::<_, Option<i64>>(key)? else {
            return Ok(None);
        };
        Ok(fielders
            .get(&(
                id,
                if role.is_outfielder() {
                    FielderType::Outfielder
                } else {
                    FielderType::MiddleInfielder
                },
            ))
            .map(|info| ActiveFielder::new(role, id, *info)))
    };
    let cutoff_pos = if pos == Position::RF {
        Position::SB
    } else {
        Position::SS
    };
    let (Some(thrower), Some(cutoff)) = (lookup("thrower", pos)?, lookup("relay", cutoff_pos)?)
    else {
        return Ok(None);
    };
    let id = r.get("batter_id")?;
    let (Some(&skills), Some(side)) = (runners.get(&id), r.get::<_, Option<RL>>("batting_side")?)
    else {
        return Ok(None);
    };
    let batter_target = r.get::<_, Option<i64>>("target_runner_id")? == Some(id);
    let recorded = if target == "Second" && batter_target {
        r.get("runner_time")?
    } else {
        None
    };
    let (second, third) = runner_times(skills, side, recorded)?;
    let clock = DefenseTimeCalculator::default();
    let field: f64 = r.get("time_to_field")?;
    let defense: f64 = r.get("defense_time")?;
    let direct = field + clock.direct_play_time(&thrower, &origin, Base::Third, true);
    let relay = field + clock.relay_throw_time(&thrower, &origin, Base::Third, &cutoff);
    let (via_second, residual) = if target == "Second" {
        let receiver = lookup("final_fielder_id", r.get("final_fielder_position")?)?;
        let via = receiver.map(|f| {
            defense + clock.direct_play_time(&f, &Base::Second.polar_position(), Base::Third, true)
        });
        let actual_cutoff = lookup("cutoff_fielder_id", cutoff_pos)?;
        let predicted = field
            + clock.best_outfield_throw_time(
                &thrower,
                &origin,
                Base::Second,
                true,
                actual_cutoff.as_ref(),
            );
        (via, Some(defense - predicted))
    } else {
        (None, None)
    };
    let occupied = r
        .get::<_, Option<i64>>("runner_3rd_id")?
        .is_some_and(|runner| runner != id);
    Ok(Some(Race {
        game_id: r.get("game_id")?,
        count_seq: r.get("count_seq")?,
        batter_id: id,
        position: pos,
        launch_angle: r.get("launch_angle")?,
        exit_speed_ms: r.get("launch_speed")?,
        targeted_at_third: batter_target && target == "Third",
        recorded_target: target,
        third_occupied: occupied,
        from_recorded_second: recorded.is_some(),
        runner_second: second,
        runner_third: third,
        field_time: field,
        recorded_defense: defense,
        direct,
        relay,
        via_second,
        second_clock_residual: residual,
        lead: direct.min(relay) - third,
    }))
}

impl Race {
    fn clear(&self) -> bool {
        !self.third_occupied && !self.targeted_at_third
    }
}

fn summary(rows: &[&Race]) -> Value {
    let count = |test: fn(&Race) -> bool| rows.iter().filter(|r| test(r)).count();
    let mean = |f: fn(&Race) -> f64| {
        (!rows.is_empty()).then(|| rows.iter().map(|r| f(r)).sum::<f64>() / rows.len() as f64)
    };
    let delays = [0.1, 0.3, 0.5, 1., 1.5, 2.].map(|s| {
        let n = rows.iter().filter(|r| r.clear() && r.lead + s > 0.).count();
        json!({"delay": s, "count": n})
    });
    json!({
        "n": rows.len(),
        "third_occupied": count(|r| r.third_occupied),
        "already_targeted_at_third": count(|r| r.targeted_at_third),
        "clear": count(Race::clear),
        "beat_direct_clear": count(|r| r.clear() && r.direct > r.runner_third),
        "beat_relay_clear": count(|r| r.clear() && r.relay > r.runner_third),
        "relay_faster": count(|r| r.relay < r.direct),
        "beat_fastest": count(|r| r.lead > 0.),
        "beat_fastest_clear": count(|r| r.clear() && r.lead > 0.),
        "clear_lead_over_0_2s": count(|r| r.clear() && r.lead > 0.2),
        "clear_if_relay_also_tags": count(|r| r.clear() && r.direct.min(r.relay + TOUCH_PENALTY_TIME) > r.runner_third),
        "via_second_clear_n": count(|r| r.clear() && r.via_second.is_some()),
        "beat_via_second_clear": count(|r| r.clear() && r.via_second.is_some_and(|t| t > r.runner_third)),
        "recorded_second_used": count(|r| r.from_recorded_second),
        "second_residual_over_0_1s": count(|r| r.second_clock_residual.is_some_and(|t| t.abs() > 0.1)),
        "mean_seconds": {
            "pickup": mean(|r| r.field_time),
            "runner_second": mean(|r| r.runner_second),
            "runner_third": mean(|r| r.runner_third),
            "direct_to_third": mean(|r| r.direct),
            "relay_to_third": mean(|r| r.relay),
            "lead": mean(|r| r.lead)
        },
        "clear_if_defense_later_by_seconds": delays
    })
}

fn report(c: &Connection, season: u16, include_formation: bool) -> Result<Value> {
    let mut fielders = HashMap::new();
    let mut q = c.prepare("SELECT * FROM fielder_info")?;
    let mut it = q.query([])?;
    while let Some(r) = it.next()? {
        let mut info = FielderInfo::from_row(r)?;
        if info.fielder_type == FielderType::Outfielder {
            info.prep_time = (info.prep_time - SCHEDULED_OUTFIELD_PREP_REDUCTION_SEC).max(0.);
        }
        fielders.insert((r.get("player_id")?, info.fielder_type), info);
    }
    let mut runners = HashMap::new();
    let mut q = c.prepare("SELECT * FROM running_skills")?;
    let mut it = q.query([])?;
    while let Some(r) = it.next()? {
        runners.insert(r.get("player_id")?, RunningSkills::from_row(r)?);
    }
    let mut q = c.prepare(SQL)?;
    let mut it = q.query([season])?;
    let (mut doubles, mut awards, mut missing) = (0usize, 0, 0);
    let mut rows = Vec::new();
    while let Some(r) = it.next()? {
        doubles += 1;
        if r.get::<_, Option<String>>("outbound_result")?.as_deref() == Some("GroundRuleDouble") {
            awards += 1;
            continue;
        }
        match race(r, &fielders, &runners)? {
            Some(play) => rows.push(play),
            None => missing += 1,
        }
    }
    let expected: i64 = c.query_row(
        "SELECT count(*) FROM player_game_batting b JOIN game g ON g.id=b.game_id
         WHERE g.season=? AND g.game_type='Regular' AND g.actual_date!='1900-01-01'
         AND b.result='Double'",
        [season],
        |r| r.get(0),
    )?;
    ensure!(expected == doubles as i64, "duplicate play keys");
    rows.sort_by(|a, b| b.lead.total_cmp(&a.lead));
    let select =
        |test: fn(&Race) -> bool| summary(&rows.iter().filter(|r| test(r)).collect::<Vec<_>>());
    let examples: Vec<_> = rows
        .iter()
        .take_while(|r| r.lead > 0.)
        .chain(rows.iter().filter(|r| r.lead <= 0.).take(10))
        .collect();
    let mut output = json!({
        "season": season,
        "doubles": doubles,
        "ground_rule": awards,
        "missing_or_non_outfield": missing,
        "modeled": select(|_| true),
        "by_position": {
            "LF": select(|r| r.position == Position::LF),
            "CF": select(|r| r.position == Position::CF),
            "RF": select(|r| r.position == Position::RF)
        },
        "returned_to_second": select(|r| r.recorded_target == "Second"),
        "examples": examples,
        "definitions": [
            "Saved doubles. Seconds from contact. Positive lead means the runner beats both direct and cutoff throws to third.",
            "Estimates use saved throw origin, pickup time, roster skills and scheduled prep reduction. Temporary effects may differ.",
            "Runner speed inferred from recorded batter arrival at second when possible, otherwise roster speed.",
            "Clear excludes another runner recorded at third and batters already targeted there. No alternate runner decisions or errors simulated.",
            "Via second starts at recorded defense time. Residual is recorded minus estimated defense time at second.",
            "Tag sensitivity adds the touch penalty to the cutoff route only. Examples are positive leads plus the ten closest misses."
        ]
    });
    if include_formation {
        output["formation"] = formation::audit(c, season, &fielders, &rows)?;
    }
    Ok(output)
}

fn main() -> Result<()> {
    let args = Args::parse();
    let path = std::env::var("SABERBB_DB").context("SABERBB_DB is not set")?;
    ensure!(!path.trim().is_empty(), "SABERBB_DB is blank");
    let c = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    c.execute_batch("PRAGMA query_only=ON; BEGIN;")?;
    println!(
        "{}",
        serde_json::to_string_pretty(&report(&c, args.season, args.formation)?)?
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recorded_second_recovers_effective_speed() {
        let skills = RunningSkills {
            speed: 8.0,
            lead_distance: 0.,
            start_reaction: 0.,
            extra_base_tendency: Default::default(),
        };
        for side in [RL::Left, RL::Right] {
            let (second, third) = runner_times(skills, side, None).unwrap();
            let slower = RunningSkills {
                speed: 6.5,
                ..skills
            };
            let (s, t) = runner_times(slower, side, Some(second)).unwrap();
            assert!((s - second).abs() < 1e-9 && (t - third).abs() < 1e-9);
            assert!(runner_times(skills, side, Some(0.)).is_err());
        }
    }

    #[test]
    fn relay_tag_and_reactive_return_are_separate_scenarios() {
        let mut play = Race {
            game_id: 1,
            count_seq: 2,
            batter_id: 3,
            position: Position::RF,
            launch_angle: 20.,
            exit_speed_ms: 40.,
            recorded_target: "Second".into(),
            third_occupied: false,
            targeted_at_third: false,
            from_recorded_second: true,
            runner_second: 7.,
            runner_third: 10.,
            field_time: 6.,
            recorded_defense: 9.,
            direct: 10.5,
            relay: 10.,
            via_second: Some(10.6),
            second_clock_residual: Some(0.),
            lead: 0.,
        };
        let totals = summary(&[&play]);
        assert_eq!(totals["beat_direct_clear"], 1);
        assert_eq!(totals["beat_fastest_clear"], 0);
        assert_eq!(totals["clear_if_relay_also_tags"], 1);
        assert_eq!(totals["beat_via_second_clear"], 1);
        play.third_occupied = true;
        assert_eq!(summary(&[&play])["clear_if_relay_also_tags"], 0);
        play.third_occupied = false;
        play.targeted_at_third = true;
        assert_eq!(summary(&[&play])["beat_via_second_clear"], 0);
        assert!(summary(&[])["mean_seconds"]["lead"].is_null());
    }
}
