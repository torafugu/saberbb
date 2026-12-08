use super::batting_ability_sweep::is_power_window;
use super::{Args, BattingResult, Counts, GameResult, GameSchedule, RealRng, derived_seed};
use anyhow::{Context, Result, ensure};
use saberbb::{
    domain::{
        game_service::ScheduledGameSimulation,
        resolver::running_resolver::RunningEvent,
        shared::{
            game_stats::PlayerGameBatting,
            player_form::{Form, batting_form_on},
        },
    },
    repositories::game_repository::SqlGameRepository,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const FORMS: [Form; 3] = [Form::Hot, Form::Neutral, Form::Cold];

#[derive(Default)]
struct Sample {
    counts: Counts,
    sacrifice_flies: u64,
    measured_fair: u64,
    unmeasured_fair: u64,
    window_contacts: u64,
    window_home_runs: u64,
    outside_window_home_runs: u64,
    unmeasured_home_runs: u64,
}

impl Sample {
    fn observe(&mut self, row: &PlayerGameBatting, sacrifice_fly: bool) {
        let before = self.counts.ab;
        self.counts.batting(row.result);
        if self.counts.ab == before || row.result == BattingResult::Strikeout {
            return;
        }
        if sacrifice_fly {
            self.counts.ab -= 1;
            self.sacrifice_flies += 1;
        }
        let ev = row.ball.launch_speed;
        let vla = row.ball.launch_angle;
        let home_run = u64::from(row.result == BattingResult::HomeRun);
        if !ev.is_finite() || ev <= 0.0 || !vla.is_finite() {
            self.unmeasured_fair += 1;
            self.unmeasured_home_runs += home_run;
            return;
        }
        self.measured_fair += 1;
        if is_power_window(ev, vla) {
            self.window_contacts += 1;
            self.window_home_runs += home_run;
        } else {
            self.outside_window_home_runs += home_run;
        }
    }

    fn report(&self) -> Value {
        let c = &self.counts;
        let rate = |n, d| (d > 0).then(|| n as f64 / d as f64);
        let non_hr_hits = c.single + c.double + c.triple;
        let bip = c.ab - c.strikeouts - c.hr + self.sacrifice_flies;
        json!({
            "pa": c.pa, "ab": c.ab, "hits": non_hr_hits + c.hr,
            "ba": rate(non_hr_hits + c.hr, c.ab),
            "strikeouts": c.strikeouts, "strikeouts_per_ab": rate(c.strikeouts, c.ab),
            "home_runs": c.hr, "home_runs_per_ab": rate(c.hr, c.ab),
            "sacrifice_flies": self.sacrifice_flies, "balls_in_play": bip,
            "babip": rate(non_hr_hits, bip),
            "measured_fair_contacts": self.measured_fair,
            "unmeasured_fair_contacts": self.unmeasured_fair,
            "power_window_contacts": self.window_contacts,
            "power_window_per_pa": rate(self.window_contacts, c.pa),
            "power_window_share_of_measured_fair": rate(self.window_contacts, self.measured_fair),
            "power_window_home_runs": self.window_home_runs,
            "home_runs_per_power_window_contact": rate(self.window_home_runs, self.window_contacts),
            "outside_power_window_home_runs": self.outside_window_home_runs,
            "unmeasured_home_runs": self.unmeasured_home_runs,
        })
    }
}

#[derive(Default)]
struct BatterSamples {
    total: Sample,
    by_form: [Sample; 3],
}

fn observe_game(
    result: &GameResult,
    phase_indices: &BTreeMap<i64, usize>,
    totals: &mut BTreeMap<i64, BatterSamples>,
) {
    let tag_ups: BTreeSet<_> = result
        .player_runnings
        .iter()
        .filter(|running| running.event == RunningEvent::TagUp)
        .map(|running| running.count_seq)
        .collect();
    let points: BTreeMap<_, _> = result
        .innings
        .iter()
        .flat_map(|inning| &inning.counts)
        .map(|count| (count.seq, u32::from(count.point)))
        .collect();
    for row in &result.player_battings {
        let Some(&phase_index) = phase_indices.get(&row.batter_id) else {
            continue;
        };
        let sacrifice_fly = row.result == BattingResult::Out
            && tag_ups.contains(&row.count_seq)
            && points.get(&row.count_seq).copied().unwrap_or_default()
                > row
                    .fielding_misplays
                    .iter()
                    .flatten()
                    .filter_map(|misplay| misplay.error.as_ref())
                    .map(|error| u32::from(error.runs_scored_on_error))
                    .sum::<u32>();
        let samples = totals.get_mut(&row.batter_id).expect("tracked batter");
        samples.total.observe(row, sacrifice_fly);
        samples.by_form[phase_index].observe(row, sacrifice_fly);
    }
}

pub(super) fn run(
    args: &Args,
    games: &[GameSchedule],
    conn: &rusqlite::Connection,
    repo: &SqlGameRepository,
    input_hash: &str,
) -> Result<Value> {
    let ids: BTreeSet<_> = args.player_form_batters.iter().copied().collect();
    ensure!(
        ids.len() == args.player_form_batters.len(),
        "duplicate batter IDs"
    );
    let consistency: BTreeMap<_, _> = games
        .iter()
        .flat_map(|game| game.away_team.players.iter().chain(&game.home_team.players))
        .filter(|p| ids.contains(&p.info.id) && p.defense_skills.pitcher.is_none())
        .filter_map(|p| {
            p.offense_skills
                .batter
                .as_ref()
                .map(|b| (p.info.id, b.consistency))
        })
        .collect();
    for &id in &ids {
        ensure!(
            consistency.contains_key(&id),
            "batter {id} is not on the selected schedule"
        );
    }
    let saved = repo.replay_simulation_settings()?;
    let pregame = SqlGameRepository::replay_pregame(conn, games)?;
    let mut results = Vec::new();
    for &seed in &args.seeds {
        let mut form_games: BTreeMap<_, [Vec<_>; 3]> =
            ids.iter().map(|&id| (id, Default::default())).collect();
        let phases: Vec<BTreeMap<_, _>> = games
            .iter()
            .map(|game| {
                game.away_team
                    .players
                    .iter()
                    .chain(&game.home_team.players)
                    .filter_map(|player| {
                        let id = player.info.id;
                        let &rating = consistency.get(&id)?;
                        let form =
                            batting_form_on(id, game.season, game.planned_date, Some(seed), rating);
                        let index = FORMS
                            .iter()
                            .position(|&value| value == form)
                            .expect("known form");
                        form_games.get_mut(&id).expect("tracked batter")[index].push(game.id);
                        Some((id, index))
                    })
                    .collect()
            })
            .collect();
        let scheduled_form = form_games
            .into_iter()
            .map(|(id, by_form)| {
                json!({
                    "batter_id": id,
                    "games_by_form": FORMS.iter().zip(by_form)
                        .map(|(form, ids)| json!({"form": form, "game_ids": ids}))
                        .collect::<Vec<_>>(),
                })
            })
            .collect::<Vec<_>>();
        let mut arms = Vec::new();
        for enabled in [false, true] {
            let mut settings = saved.clone();
            settings.player_form = enabled;
            settings.scheduled_game_seed = Some(seed);
            let simulation = ScheduledGameSimulation::new(settings)?;
            let mut totals: BTreeMap<_, BatterSamples> = ids
                .iter()
                .map(|&id| (id, BatterSamples::default()))
                .collect();
            for ((game, history), phase_indices) in games.iter().zip(&pregame).zip(&phases) {
                let result = simulation
                    .simulate_with_pregame(
                        game.clone(),
                        Box::new(RealRng::from_seed(derived_seed(seed, game.id))),
                        Some(args.max_pitches),
                        false,
                        history,
                    )
                    .with_context(|| {
                        format!(
                            "simulate game {}, seed {seed}, player form {enabled}",
                            game.id
                        )
                    })?;
                observe_game(&result, phase_indices, &mut totals);
            }
            eprintln!(
                "Player form {enabled}, seed {seed}: {} games complete",
                games.len()
            );
            arms.push(json!({
                "player_form": enabled,
                "batters": totals.into_iter().map(|(id, samples)| json!({
                    "batter_id": id,
                    "consistency": consistency[&id],
                    "total": samples.total.report(),
                    "by_scheduled_form": FORMS.iter().zip(&samples.by_form)
                        .map(|(form, sample)| json!({"form": form, "stats": sample.report()}))
                        .collect::<Vec<_>>(),
                })).collect::<Vec<_>>(),
            }));
        }
        results.push(
            json!({"seed": seed.to_string(), "scheduled_form": scheduled_form, "arms": arms}),
        );
    }
    Ok(json!({
        "season": args.season,
        "scheduled_games": games.len(),
        "schedule_input_sha256": input_hash,
        "engine_source_sha256": saberbb::domain::seeded_diagnostic::ENGINE,
        "source_simulation_settings": saved,
        "method": "Both arms use the same pregame history and game seed. Simulated results never feed into later games. This replay does not apply or sample injuries. The off arm groups games using the same scheduled form as the on arm.",
        "power_window": "Measured fair contacts, including home runs, with EV >= 40 m/s and VLA from 20 degrees inclusive to 50 degrees exclusive.",
        "results": results,
    }))
}
