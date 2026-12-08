use super::{Args, GameResult, GameSchedule, RealRng, derived_seed};
use anyhow::{Context, Result, ensure};
use chrono::NaiveDate;
use saberbb::{
    domain::{
        game_service::ScheduledGameSimulation,
        shared::{game::TB, player::Position},
        strategy::position_player_usage::{
            POSITION_PLAYER_DAILY_FATIGUE_RETENTION, with_catcher_lineup_fatigue_scale,
        },
    },
    repositories::game_repository::SqlGameRepository,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const PITCH_BAND_EDGES: [u64; 3] = [100, 130, 150];

#[derive(Default)]
struct CatcherUsage {
    starts: u64,
    outs: u64,
    pitches: u64,
    longest_start_streak: u64,
    fatigue_at_start_sum: f64,
}

#[derive(Default)]
struct NextDayStarts {
    opportunities: u64,
    starts: u64,
}

#[derive(Default)]
struct TeamUsage {
    catchers: BTreeMap<i64, CatcherUsage>,
    previous_start: Option<(NaiveDate, i64, u64, u64)>,
}

impl TeamUsage {
    fn report(&self, team_id: u16) -> Value {
        json!({
            "team_id": team_id,
            "catchers": self.catchers.iter().map(|(&id, catcher)| json!({
                "player_id": id,
                "starts": catcher.starts,
                "defensive_outs": catcher.outs,
                "defensive_innings": catcher.outs as f64 / 3.0,
                "pitches_caught": catcher.pitches,
                "longest_consecutive_team_game_start_streak": catcher.longest_start_streak,
                "mean_entering_fatigue_in_starts": (catcher.starts > 0)
                    .then(|| catcher.fatigue_at_start_sum / catcher.starts as f64),
            })).collect::<Vec<_>>(),
        })
    }
}

type FatigueHistory = BTreeMap<i64, (NaiveDate, f64)>;

fn entering_fatigue(
    game: &GameSchedule,
    carried: &FatigueHistory,
    source: &BTreeMap<i64, f64>,
    retention: f64,
) -> BTreeMap<i64, f64> {
    game.away_team
        .players
        .iter()
        .chain(&game.home_team.players)
        .map(|player| {
            let id = player.info.id;
            let fatigue = carried.get(&id).map_or_else(
                || source.get(&id).copied().unwrap_or(0.0),
                |&(date, total)| {
                    let days = (game.planned_date - date).num_days();
                    total * retention.powf(days as f64)
                },
            );
            (id, fatigue)
        })
        .collect()
}

fn observe_game(
    teams: &mut BTreeMap<u16, TeamUsage>,
    next_day: &mut [NextDayStarts; 4],
    game: &GameSchedule,
    result: &GameResult,
    entering: &BTreeMap<i64, f64>,
) -> Result<()> {
    let delivered: BTreeSet<_> = result
        .player_pitchings
        .iter()
        .map(|pitch| pitch.count_seq)
        .collect();
    let mut counted_pitches = 0;
    for (team, fielding_half) in [(&game.home_team, TB::Top), (&game.away_team, TB::Bottom)] {
        let roster: BTreeSet<_> = team.players.iter().map(|p| p.info.id).collect();
        let entries: Vec<_> = result
            .player_entries
            .iter()
            .filter(|entry| entry.position == Position::C && roster.contains(&entry.player_id))
            .collect();
        let starter = entries
            .iter()
            .find(|entry| entry.start_count_seq == 1)
            .context("missing starting catcher")?
            .player_id;
        let usage = teams.entry(team.id).or_default();
        let mut starter_pitches = 0;
        for inning in result
            .innings
            .iter()
            .filter(|inning| inning.tb == fielding_half)
        {
            let mut outs = 0;
            for count in &inning.counts {
                let catcher = entries
                    .iter()
                    .find(|entry| {
                        entry.start_count_seq <= count.seq
                            && entry.end_count_seq.is_none_or(|end| end >= count.seq)
                    })
                    .with_context(|| format!("missing active catcher at count {}", count.seq))?
                    .player_id;
                let stats = usage.catchers.entry(catcher).or_default();
                stats.outs += u64::from(count.out.min(3).saturating_sub(outs));
                outs = count.out.min(3);
                if delivered.contains(&count.seq) {
                    stats.pitches += 1;
                    counted_pitches += 1;
                    starter_pitches += u64::from(catcher == starter);
                }
            }
        }

        let mut streak = 1;
        if let Some((date, prior, pitches, prior_streak)) = usage.previous_start {
            if (game.planned_date - date).num_days() == 1 {
                let band = &mut next_day[PITCH_BAND_EDGES.partition_point(|&edge| pitches >= edge)];
                band.opportunities += 1;
                band.starts += u64::from(starter == prior);
            }
            if starter == prior {
                streak += prior_streak;
            }
        }
        let stats = usage.catchers.entry(starter).or_default();
        stats.starts += 1;
        stats.longest_start_streak = stats.longest_start_streak.max(streak);
        stats.fatigue_at_start_sum += entering.get(&starter).copied().unwrap_or(0.0);
        usage.previous_start = Some((game.planned_date, starter, starter_pitches, streak));
    }
    ensure!(
        counted_pitches == delivered.len(),
        "catcher pitch assignments do not match pitching records"
    );
    Ok(())
}

pub(super) fn run(
    args: &Args,
    games: &[GameSchedule],
    conn: &rusqlite::Connection,
    repo: &SqlGameRepository,
    input_hash: &str,
) -> Result<Value> {
    let mut settings = repo.replay_simulation_settings()?;
    settings.position_player_execution_fatigue = true;
    let simulation = ScheduledGameSimulation::new(settings)?;
    let pregame = SqlGameRepository::replay_pregame_with_uniform_recovery(conn, games)?;
    let standard_retention = POSITION_PLAYER_DAILY_FATIGUE_RETENTION;
    let conditions = if args.catcher_lineup_fatigue_comparison {
        let scales = if args.catcher_lineup_fatigue_scales.is_empty() {
            &[1.0, 0.50, 0.25]
        } else {
            args.catcher_lineup_fatigue_scales.as_slice()
        };
        ensure!(
            scales.len() >= 2 && scales.iter().all(|scale| (0.0..=1.0).contains(scale)),
            "provide at least two catcher lineup fatigue scales between 0 and 1"
        );
        ensure!(
            scales
                .iter()
                .enumerate()
                .all(|(i, scale)| !scales[..i].contains(scale)),
            "catcher lineup fatigue scales must be distinct"
        );
        scales
            .iter()
            .map(|&scale| (standard_retention, scale))
            .collect::<Vec<_>>()
    } else {
        vec![(standard_retention, 1.0), (0.60, 1.0)]
    };
    let mut results = Vec::new();
    for &seed in &args.seeds {
        let mut arms = Vec::new();
        for &(retention, lineup_scale) in &conditions {
            let mut carried = FatigueHistory::new();
            let mut teams = BTreeMap::<u16, TeamUsage>::new();
            let mut next_day: [NextDayStarts; 4] = Default::default();
            for (game, history) in games.iter().zip(&pregame) {
                let mut history = history.clone();
                history.position_fatigue =
                    entering_fatigue(game, &carried, &history.position_fatigue, retention);
                let result = with_catcher_lineup_fatigue_scale(lineup_scale, || {
                    simulation.simulate_with_pregame(
                        game.clone(),
                        Box::new(RealRng::from_seed(derived_seed(seed, game.id))),
                        Some(args.max_pitches),
                        false,
                        &history,
                    )
                })
                .with_context(|| format!(
                    "simulate game {}, seed {seed}, retention {retention}, lineup scale {lineup_scale}",
                    game.id
                ))?;
                observe_game(
                    &mut teams,
                    &mut next_day,
                    game,
                    &result,
                    &history.position_fatigue,
                )
                .with_context(|| {
                    format!(
                        "count catcher usage in game {}, seed {seed}, retention {retention}",
                        game.id
                    )
                })?;
                for (id, fatigue) in history.position_fatigue {
                    let work = result
                        .position_player_workloads
                        .get(&id)
                        .map_or(0.0, |work| work.total());
                    carried.insert(id, (game.planned_date, fatigue + work));
                }
            }
            arms.push(json!({
                "daily_fatigue_retention": retention,
                "catcher_lineup_fatigue_deduction_scale": lineup_scale,
                "teams": teams.iter().map(|(&id, usage)| usage.report(id)).collect::<Vec<_>>(),
                "next_day_starts_by_prior_starter_pitches_caught": next_day.iter().map(|band| json!({
                    "opportunities": band.opportunities,
                    "same_catcher_starts": band.starts,
                    "same_catcher_start_rate": (band.opportunities > 0)
                        .then(|| band.starts as f64 / band.opportunities as f64),
                })).collect::<Vec<_>>(),
            }));
        }
        results.push(json!({"seed": seed, "arms": arms}));
    }
    Ok(json!({
        "season": args.season,
        "completed_regular_games": games.len(),
        "schedule_input_sha256": input_hash,
        "engine_source_sha256": saberbb::domain::seeded_diagnostic::ENGINE,
        "simulation_settings_for_both_arms": simulation.settings(),
        "comparison": if args.catcher_lineup_fatigue_comparison {
            "catcher_opening_lineup_fatigue_deduction"
        } else {
            "daily_fatigue_retention"
        },
        "prior_caught_pitch_band_edges": PITCH_BAND_EDGES,
        "method": "Each arm starts from the source position-player fatigue on first appearance in the schedule, then carries its own workload forward for all position players. Pregame pitcher workload, pitching stats, and batting form are frozen to source history. Current rosters and planned game dates are used.",
        "next_day_definition": "Adjacent team games whose planned dates differ by one calendar day. Each observation uses the previous game's starting catcher and the pitches received while that player was catching.",
        "results": results,
    }))
}
