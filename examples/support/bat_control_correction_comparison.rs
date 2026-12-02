use super::{Args, Counts, GameSchedule, accumulate, bip_audit::is_bip, derived_seed};
use anyhow::{Context, Result, ensure};
use saberbb::{
    config::load_app_config,
    domain::{
        game_service::{
            LIVE_COLLISION_POWER_RETAINED_FRACTION, ScheduledGameSimulation,
            roster_swing_power_median,
        },
        random_provider::RealRng,
        resolver::batting_resolver::with_bat_control_correction_trial,
        shared::{game::BattingResult, game_stats::PlayerGameBatting},
    },
    repositories::game_repository::{GameScheduleReader, SqlGameRepository},
};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

const RETAINED_FRACTIONS: [f64; 3] = [1.0, 0.75, 0.50];

#[derive(Default, Serialize)]
struct LaunchCounts {
    fair_launches: u64,
    hard_fair_ev_ge_45: u64,
    hard_lift_ev_ge_40_vla_30_to_40: u64,
}

impl LaunchCounts {
    fn observe(&mut self, batting: &PlayerGameBatting) {
        if !is_bip(batting.result) && batting.result != BattingResult::HomeRun {
            return;
        }
        let ball = &batting.ball;
        if !ball.launch_speed.is_finite() || ball.launch_speed <= 0.0 {
            return;
        }
        self.fair_launches += 1;
        self.hard_fair_ev_ge_45 += u64::from(ball.launch_speed >= 45.0);
        self.hard_lift_ev_ge_40_vla_30_to_40 +=
            u64::from(ball.launch_speed >= 40.0 && (30.0..40.0).contains(&ball.launch_angle));
    }

    fn merge(&mut self, other: Self) {
        self.fair_launches += other.fair_launches;
        self.hard_fair_ev_ge_45 += other.hard_fair_ev_ge_45;
        self.hard_lift_ev_ge_40_vla_30_to_40 += other.hard_lift_ev_ge_40_vla_30_to_40;
    }
}

#[derive(Default)]
struct Summary {
    league: Counts,
    league_launches: LaunchCounts,
    batter: Counts,
    batter_launches: LaunchCounts,
}

impl Summary {
    fn report(&self, batter_id: Option<i64>) -> Value {
        json!({
            "league": self.league.json(),
            "league_launches": self.league_launches,
            "selected_batter": batter_id.map(|id| json!({
                "batter_id": id,
                "batting": self.batter.json(),
                "launches": self.batter_launches,
            })),
        })
    }

    fn merge(&mut self, other: Self) {
        self.league.merge(other.league);
        self.league_launches.merge(other.league_launches);
        self.batter.merge(other.batter);
        self.batter_launches.merge(other.batter_launches);
    }
}

pub(super) fn run(
    args: &Args,
    games: &[GameSchedule],
    repo: &SqlGameRepository,
    input_hash: &str,
) -> Result<Value> {
    let batter_id = args.bat_control_correction_batter_id;
    if let Some(id) = batter_id {
        ensure!(
            games.iter().any(|game| {
                game.away_team
                    .players
                    .iter()
                    .chain(&game.home_team.players)
                    .any(|player| player.info.id == id)
            }),
            "batter {id} is missing from the selected regular-season rosters"
        );
    }
    let simulation = ScheduledGameSimulation::new(load_app_config()?.simulation)?;
    let power_median = roster_swing_power_median(repo.load_season_roster_swing_powers(args.season)?)?;
    let mut arms = Vec::new();
    for retained in RETAINED_FRACTIONS {
        let mut pooled = Summary::default();
        let mut reports = Vec::new();
        for &seed in &args.seeds {
            let mut summary = Summary::default();
            let mut teams = BTreeMap::new();
            let mut players = BTreeMap::new();
            for game in games {
                let result = with_bat_control_correction_trial(retained, || {
                    simulation.simulate(
                        repo,
                        game.clone(),
                        Box::new(RealRng::from_seed(derived_seed(seed, game.id))),
                        power_median,
                        Some(args.max_pitches),
                        false,
                    )
                })
                .with_context(|| {
                    format!(
                        "bat-control correction retention {retained}, seed {seed}, game {}",
                        game.id
                    )
                })?;
                accumulate(&mut summary.league, &mut teams, &mut players, game, &result)?;
                for batting in &result.player_battings {
                    summary.league_launches.observe(batting);
                    if Some(batting.batter_id) == batter_id {
                        summary.batter_launches.observe(batting);
                    }
                }
            }
            if let Some(id) = batter_id {
                summary.batter = players.remove(&id).unwrap_or_default();
            }
            let mut report = summary.report(batter_id);
            report["seed"] = json!(seed.to_string());
            reports.push(report);
            pooled.merge(summary);
            eprintln!(
                "bat-control correction retention {retained}, seed {seed}: {} games complete",
                games.len()
            );
        }
        arms.push(json!({
            "retained_fraction_above_half_correction": retained,
            "pooled": pooled.report(batter_id),
            "reports": reports,
        }));
    }
    Ok(json!({
        "season": args.season,
        "games_per_seed": games.len(),
        "inputs_sha256": input_hash,
        "engine_source_sha256": saberbb::domain::seeded_diagnostic::ENGINE,
        "simulation_settings": simulation.settings(),
        "roster_swing_power_median": power_median,
        "collision_power_retained_fraction": LIVE_COLLISION_POWER_RETAINED_FRACTION,
        "definition": "Reuse the same regular-season games, diagnostic seeds and saved pregame history. Each arm scales only the part of the adapt_to_pitch correction above 50%. A full game follows its own outcomes. Subsequent games use source DB history. Fair launch counts include recorded home runs and fair balls in play with positive exit speed. Launch angle bounds are inclusive below and exclusive above.",
        "arms": arms,
    }))
}
