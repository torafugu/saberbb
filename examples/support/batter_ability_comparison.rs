use super::{Args, BattingResult, GameSchedule, RealRng, derived_seed};
use anyhow::{Context, Result, ensure};
use saberbb::{
    domain::{
        game_service::{ScheduledGameSimulation, roster_swing_power_median},
        resolver::{batting_resolver::SwingContactType, pitching_resolver::StrikeZoneDimensions},
        shared::{
            game_state::{BatterAbilityReplay, with_batter_ability_audit},
            player::BatterInfo,
        },
    },
    repositories::game_repository::{GamePlayerReader, GameScheduleReader, SqlGameRepository},
};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

const HEIGHT_EDGES: [f64; 5] = [0.175, 0.3048, 0.5, 0.825, 1.15];

#[derive(Default, Serialize)]
struct Outcomes {
    fair_balls: u32,
    hard_fair_balls: u32,
    hard_air_balls: u32,
    home_runs: u32,
    non_home_run_hits: u32,
}

impl Outcomes {
    fn observe(&mut self, play: BatterAbilityReplay) {
        self.home_runs += u32::from(play.result == Some(BattingResult::HomeRun));
        self.non_home_run_hits += u32::from(matches!(
            play.result,
            Some(BattingResult::Single | BattingResult::Double | BattingResult::Triple)
        ));
        if let Some(ball) = play.fair_ball {
            self.fair_balls += 1;
            if ball.launch_speed >= 45.0 {
                self.hard_fair_balls += 1;
                self.hard_air_balls += u32::from((25.0..45.0).contains(&ball.launch_angle));
            }
        }
    }
}

#[derive(Default, Serialize)]
struct Band {
    pitches: u32,
    swings: u32,
    baseline: Outcomes,
    swap_swing_speed: Outcomes,
    swap_bat_control: Outcomes,
    swap_attack_angle: Outcomes,
}

pub(super) fn run(
    args: &Args,
    games: &[GameSchedule],
    conn: &rusqlite::Connection,
    repo: &SqlGameRepository,
    ids: [i64; 2],
    input_hash: &str,
) -> Result<Value> {
    ensure!(ids[0] != ids[1], "provide two distinct batter IDs");
    let load = |id| {
        repo.load_batter_info(id)
            .with_context(|| format!("load batter {id}"))
    };
    let roster = [load(ids[0])?, load(ids[1])?];
    let simulation = ScheduledGameSimulation::new(repo.replay_simulation_settings()?)?;
    let power_median =
        roster_swing_power_median(repo.load_season_roster_swing_powers(args.season)?)?;
    let live = roster.map(|batter| BatterInfo {
        swing_speed: simulation.live_swing_speed_ms(batter.swing_speed),
        ..batter
    });
    let pregame = SqlGameRepository::replay_pregame(conn, games)?;
    let zone = StrikeZoneDimensions::default();
    let mut results = Vec::new();
    let mut total_swings = [0_u32; 2];
    for &seed in &args.seeds {
        let mut bands: [[Band; 6]; 2] = Default::default();
        for (game, history) in games.iter().zip(&pregame) {
            let (result, replayed) = with_batter_ability_audit(ids, live, || {
                simulation.simulate_with_pregame(
                    game.clone(),
                    Box::new(RealRng::from_seed(derived_seed(seed, game.id))),
                    power_median,
                    Some(args.max_pitches),
                    false,
                    history,
                )
            });
            let result =
                result.with_context(|| format!("simulate game {} seed {seed}", game.id))?;
            let pitches: BTreeMap<_, _> = result
                .player_pitchings
                .iter()
                .map(|row| (row.count_seq, row))
                .collect();
            let replayed: BTreeMap<_, _> = replayed
                .into_iter()
                .map(|replay| (replay.count_seq, replay))
                .collect();
            for row in &result.player_battings {
                let Some(index) = ids.iter().position(|&id| id == row.batter_id) else {
                    continue;
                };
                let Some(decision) = row.swing_decision else {
                    continue;
                };
                let Some(pitch) = pitches.get(&row.count_seq) else {
                    continue;
                };
                let height =
                    zone.center_height_m + zone.half_height_m * pitch.ball.actual_location.y;
                let band = &mut bands[index][HEIGHT_EDGES.partition_point(|&edge| height >= edge)];
                band.pitches += 1;
                if !decision.swung {
                    continue;
                }
                band.swings += 1;
                total_swings[index] += 1;
                let pair = replayed.get(&row.count_seq).with_context(|| {
                    format!(
                        "missing replay for game {}, pitch {}",
                        game.id, row.count_seq
                    )
                })?;
                let official = BatterAbilityReplay::new(
                    Some(row.result),
                    (row.adjusted_contact_type != SwingContactType::SwungAndMiss)
                        .then_some(row.ball),
                );
                ensure!(
                    pair.baseline.result == official.result
                        && pair
                            .baseline
                            .fair_ball
                            .map(|b| (b.launch_speed, b.launch_angle))
                            == official.fair_ball.map(|b| (b.launch_speed, b.launch_angle)),
                    "baseline mismatch in game {}, pitch {} (live {:?}, replay {:?})",
                    game.id,
                    row.count_seq,
                    official.result,
                    pair.baseline.result,
                );
                band.baseline.observe(pair.baseline);
                band.swap_swing_speed.observe(pair.swing_speed);
                band.swap_bat_control.observe(pair.bat_control);
                band.swap_attack_angle.observe(pair.attack_angle);
            }
        }
        results.push(json!({"seed": seed, "batters": ids.into_iter().zip(bands)
            .map(|(id, bands)| json!({"batter_id": id, "height_bands": bands}))
            .collect::<Vec<_>>() }));
    }
    for (id, swings) in ids.into_iter().zip(total_swings) {
        ensure!(
            swings > 0,
            "batter {id} had no swings in the selected games"
        );
    }
    Ok(json!({
        "season": args.season,
        "scheduled_games": games.len(),
        "schedule_input_sha256": input_hash,
        "simulation_settings": simulation.settings(),
        "height_band_edges_m": HEIGHT_EDGES,
        "hard_air_ball": {"exit_speed_min_ms": 45, "vertical_angle_deg": [25, 45]},
        "method": "Within each batter's newly simulated pitches, replay each swing with a fork of its pre-swing RNG. Hold the swing decision, intent, count, opponent, park and runners fixed. Swap one value at a time from the other player; preserve swing timing when swapping bat control. Counterfactuals do not advance the game.",
        "batters": ids.into_iter().zip(roster).zip(live).map(|((id, roster), live)| json!({
            "batter_id": id,
            "roster_swing_speed_ms": roster.swing_speed,
            "live_swing_speed_ms": live.swing_speed,
            "bat_control": live.bat_control,
            "attack_angle_deg": live.attack_angle,
        })).collect::<Vec<_>>(),
        "results": results,
    }))
}
