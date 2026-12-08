use super::{
    Args, BattingResult, Counts, GameSchedule, RealRng, SqlGameRepository, bip_audit::BipAudit,
    derived_seed, with_line_drive_lift_trial, with_right_field_first_trial,
};
use anyhow::{Context, Result, ensure};
use rusqlite::Connection;
use saberbb::domain::{
    game_service::ScheduledGameSimulation,
    resolver::running_resolver::RunningEvent,
    shared::{game::GameType, infield_opportunity_audit::InfieldOpportunityAudit},
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Clone, Copy)]
enum Trial {
    Baseline,
    RightFieldFirst,
    Lift15,
}

impl Trial {
    fn name(self) -> &'static str {
        match self {
            Self::Baseline => "baseline",
            Self::RightFieldFirst => "right_field_first",
            Self::Lift15 => "line_drive_lift_15mm",
        }
    }
}

pub(super) fn run(
    args: &Args,
    games: &[GameSchedule],
    conn: &Connection,
    repo: &SqlGameRepository,
    batter_id: i64,
    input_hash: &str,
) -> Result<Value> {
    let mut team_games = BTreeMap::<u16, u64>::new();
    let mut batter_teams = BTreeMap::new();
    for game in games {
        ensure!(
            matches!(game.game_type, GameType::Regular),
            "expected regular-season games"
        );
        for team in [&game.away_team, &game.home_team] {
            *team_games.entry(team.id).or_default() += 1;
            for player in &team.players {
                batter_teams.insert(player.info.id, team.id);
            }
        }
    }
    ensure!(
        batter_teams.contains_key(&batter_id),
        "batter {batter_id} is not on the schedule"
    );
    let settings = repo.replay_simulation_settings()?;
    let history = SqlGameRepository::replay_pregame(conn, games)?;
    let mut reports = Vec::new();
    for &seed in &args.seeds {
        let mut replay_settings = settings.clone();
        replay_settings.scheduled_game_seed = Some(seed);
        let simulation = ScheduledGameSimulation::new(replay_settings)?;
        for trial in [Trial::Baseline, Trial::RightFieldFirst, Trial::Lift15] {
            let mut grounders = BipAudit::for_batter(batter_id);
            let mut league_grounders = BipAudit::default();
            let mut infield = InfieldOpportunityAudit::default();
            let mut batters = BTreeMap::<i64, Counts>::new();
            let mut league = Counts::default();
            let mut right_field_outs = 0;
            let mut bands = BTreeMap::<&str, [Counts; 2]>::new();
            for (game, pregame) in games.iter().zip(&history) {
                let play = || {
                    simulation.simulate_with_pregame(
                        game.clone(),
                        Box::new(RealRng::from_seed(derived_seed(seed, game.id))),
                        Some(args.max_pitches),
                        false,
                        pregame,
                    )
                };
                let result = match trial {
                    Trial::Baseline => infield.observe_game(play),
                    Trial::RightFieldFirst => {
                        let (result, outs) = with_right_field_first_trial(play);
                        right_field_outs += outs;
                        result
                    }
                    Trial::Lift15 => with_line_drive_lift_trial(15, play).0,
                }
                .with_context(|| format!("seed {seed}, {} game {}", trial.name(), game.id))?;
                if matches!(trial, Trial::Baseline) {
                    grounders.observe(game, &result);
                    league_grounders.observe(game, &result);
                }

                let events: BTreeMap<_, _> = result
                    .player_runnings
                    .iter()
                    .map(|r| (r.count_seq, (r.seq, r.event)))
                    .fold(BTreeMap::new(), |mut events, (count, event)| {
                        let last = events.entry(count).or_insert(event);
                        if event.0 > last.0 {
                            *last = event;
                        }
                        events
                    });
                let points: BTreeMap<_, _> = result
                    .innings
                    .iter()
                    .flat_map(|i| &i.counts)
                    .map(|c| (c.seq, u32::from(c.point)))
                    .collect();
                for ball in &result.player_battings {
                    let line = batters.entry(ball.batter_id).or_default();
                    let sacrifice_fly = ball.result == BattingResult::Out
                        && events
                            .get(&ball.count_seq)
                            .is_some_and(|(_, event)| *event == RunningEvent::TagUp)
                        && points.get(&ball.count_seq).copied().unwrap_or_default()
                            > ball
                                .fielding_misplays
                                .iter()
                                .flatten()
                                .filter_map(|m| m.error.as_ref())
                                .map(|e| u32::from(e.runs_scored_on_error))
                                .sum::<u32>();
                    let ev = ball.ball.launch_speed;
                    let angle = ball.ball.launch_angle;
                    let band = if (45.0..50.0).contains(&ev) && (0.0..10.0).contains(&angle) {
                        Some("hard_grounder")
                    } else if (40.0..47.5).contains(&ev) && (10.0..15.0).contains(&angle) {
                        Some("low_liner")
                    } else {
                        None
                    };
                    if let Some(band) = band.filter(|_| {
                        matches!(
                            ball.result,
                            BattingResult::Single
                                | BattingResult::Double
                                | BattingResult::Triple
                                | BattingResult::Out
                                | BattingResult::FieldersChoice
                                | BattingResult::ReachedOnError
                                | BattingResult::DoublePlay
                        )
                    }) {
                        let [league_band, batter_band] = bands.entry(band).or_default();
                        league_band.batting(ball.result);
                        if ball.batter_id == batter_id {
                            batter_band.batting(ball.result);
                        }
                    }
                    league.batting(ball.result);
                    line.batting(ball.result);
                    if sacrifice_fly {
                        league.ab -= 1;
                        line.ab -= 1;
                    }
                }
                league.games += 1;
                league.runs +=
                    u64::from(result.away_total_point) + u64::from(result.home_total_point);
            }
            let mut qualified: Vec<_> = batters
                .iter()
                .filter(|&(&id, line)| {
                    line.ab > 0 && line.pa >= (31 * team_games[&batter_teams[&id]] + 5) / 10
                })
                .map(|(&id, line)| {
                    let h = line.single + line.double + line.triple + line.hr;
                    (id, h as f64 / line.ab as f64)
                })
                .collect();
            qualified.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
            let mut report = json!({
                "seed": seed, "trial": trial.name(),
                "league": league.json(),
                "batter": batters.get(&batter_id).map(Counts::json),
                "qualified_at_least_400": qualified.iter().filter(|(_, ba)| *ba >= 0.400).count(),
                "max_qualified_ba": qualified.first().map(|(_, ba)| *ba),
                "max_home_runs": batters.values().map(|line| line.hr).max(),
                "right_field_first_outs": right_field_outs,
                "non_hr_contact_bands": bands.into_iter().map(|(band, [league, batter])| {
                    (band, json!({"league": league.json(), "batter": batter.json()}))
                }).collect::<BTreeMap<_, _>>(),
            });
            if matches!(trial, Trial::Baseline) {
                report["hard_grounder_first_base"] = grounders.hard_grounder_report();
                report["league_hard_grounder_first_base"] = league_grounders.hard_grounder_report();
                report["infield_opportunity_diagnostics"] = serde_json::to_value(infield)?;
            }
            reports.push(report);
            eprintln!(
                "Seed {seed}, {}: {} games complete",
                trial.name(),
                games.len()
            );
        }
    }
    Ok(json!({
        "season": args.season, "games_per_replay": games.len(), "batter_id": batter_id,
        "schedule_input_sha256": input_hash, "source_simulation_settings": settings,
        "definition": "Same saved pregame history and game-start seeds for each trial. Trial results do not feed into subsequent games. Injuries are not applied or sampled. Qualification uses 3.1 PA per team game rounded to the nearest PA.",
        "reports": reports,
    }))
}
