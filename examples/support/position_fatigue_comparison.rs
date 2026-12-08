use super::{Args, BattingResult, Counts, GameResult, GameSchedule, RealRng, derived_seed};
use anyhow::{Context, Result, ensure};
use saberbb::{
    domain::{
        game_service::ScheduledGameSimulation,
        resolver::running_resolver::RunningEvent,
        shared::{
            game_state::{PositionFatiguePitch, with_position_fatigue_audit},
            game_stats::PlayerGameBatting,
            player::Position,
        },
    },
    repositories::game_repository::{GamePlayerReader, SqlGameRepository},
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const BAND_STARTS: [f64; 4] = [0.20, 0.50, 0.80, 1.20];

#[derive(Default)]
struct BattingSample {
    counts: Counts,
    fatigue_sum: f64,
    swing_speed_sum: f64,
    recorded_speed_sum: f64,
    recorded_speeds: u64,
    sacrifice_flies: u64,
}

impl BattingSample {
    fn observe(
        &mut self,
        pitch: &PositionFatiguePitch,
        row: &PlayerGameBatting,
        sacrifice_fly: bool,
    ) {
        self.counts.batting(row.result);
        self.fatigue_sum += pitch.fatigue;
        self.swing_speed_sum += pitch.effective_swing_speed_ms;
        if row.bat_speed > 0.0 {
            self.recorded_speeds += 1;
            self.recorded_speed_sum += row.bat_speed;
        }
        if sacrifice_fly {
            self.counts.ab -= 1;
            self.sacrifice_flies += 1;
        }
    }

    fn report(&self) -> Value {
        let c = &self.counts;
        let rate = |n: f64, d: u64| (d > 0).then(|| n / d as f64);
        let hits = c.single + c.double + c.triple + c.hr;
        json!({
            "pitches": c.pitches,
            "pa": c.pa,
            "ab": c.ab,
            "hits": hits,
            "ba": rate(hits as f64, c.ab),
            "home_runs": c.hr,
            "strikeouts": c.strikeouts,
            "strikeouts_per_pa": rate(c.strikeouts as f64, c.pa),
            "sacrifice_flies": self.sacrifice_flies,
            "mean_fatigue_at_pitch": rate(self.fatigue_sum, c.pitches),
            "mean_effective_swing_speed_ms": rate(self.swing_speed_sum, c.pitches),
            "recorded_swing_speeds": self.recorded_speeds,
            "mean_recorded_swing_speed_ms": rate(self.recorded_speed_sum, self.recorded_speeds),
        })
    }
}

#[derive(Default)]
struct BatterReport {
    games_at_catcher: u64,
    games_with_a_plate_appearance: u64,
    total: BattingSample,
    bands: [BattingSample; 5],
}

impl BatterReport {
    fn report(&self) -> Value {
        json!({
            "games_at_catcher": self.games_at_catcher,
            "games_with_a_plate_appearance": self.games_with_a_plate_appearance,
            "total": self.total.report(),
            "by_fatigue_band": self.bands.iter().map(BattingSample::report).collect::<Vec<_>>(),
        })
    }
}

fn observe_game(
    totals: &mut [BatterReport; 2],
    ids: [i64; 2],
    result: GameResult,
    pitches: Vec<PositionFatiguePitch>,
) -> Result<()> {
    let audited: BTreeMap<_, _> = pitches
        .iter()
        .map(|pitch| ((pitch.batter_id, pitch.count_seq), pitch))
        .collect();
    let final_running: BTreeMap<_, _> = result
        .player_runnings
        .iter()
        .map(|row| (row.count_seq, row))
        .collect();
    let points: BTreeMap<_, _> = result
        .innings
        .iter()
        .flat_map(|inning| &inning.counts)
        .map(|count| (count.seq, count.point))
        .collect();
    for (id, total) in ids.into_iter().zip(totals) {
        total.games_at_catcher += u64::from(
            result
                .player_entries
                .iter()
                .any(|entry| entry.player_id == id && entry.position == Position::C),
        );
        let pa_before = total.total.counts.pa;
        for row in result
            .player_battings
            .iter()
            .filter(|row| row.batter_id == id && !row.result.is_balk())
        {
            let pitch = audited.get(&(id, row.count_seq)).with_context(|| {
                format!(
                    "no fatigue sample for game {}, batter {id}, count {}",
                    result.id, row.count_seq
                )
            })?;
            let sacrifice_fly = row.result == BattingResult::Out
                && final_running
                    .get(&row.count_seq)
                    .is_some_and(|running| running.event == RunningEvent::TagUp)
                && u32::from(points.get(&row.count_seq).copied().unwrap_or(0))
                    > row
                        .fielding_misplays
                        .iter()
                        .flatten()
                        .filter_map(|misplay| misplay.error.as_ref())
                        .map(|error| u32::from(error.runs_scored_on_error))
                        .sum::<u32>();
            let band = BAND_STARTS.partition_point(|&edge| pitch.fatigue >= edge);
            total.total.observe(pitch, row, sacrifice_fly);
            total.bands[band].observe(pitch, row, sacrifice_fly);
        }
        total.games_with_a_plate_appearance += u64::from(total.total.counts.pa > pa_before);
    }
    Ok(())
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
    for id in ids {
        repo.load_batter_info(id)
            .with_context(|| format!("load batter {id}"))?;
    }
    let saved = repo.replay_simulation_settings()?;
    let simulations = [false, true].map(|enabled| {
        let mut settings = saved.clone();
        settings.position_player_execution_fatigue = enabled;
        ScheduledGameSimulation::new(settings)
    });
    let [off, on] = simulations;
    let simulations = [off?, on?];
    let pregame = SqlGameRepository::replay_pregame(conn, games)?;
    let mut results = Vec::new();
    for &seed in &args.seeds {
        let mut arms = Vec::new();
        for simulation in &simulations {
            let enabled = simulation.settings().position_player_execution_fatigue;
            let mut totals: [BatterReport; 2] = Default::default();
            for (game, history) in games.iter().zip(&pregame) {
                let (result, pitches) =
                    with_position_fatigue_audit(ids, &history.position_fatigue, || {
                        simulation.simulate_with_pregame(
                            game.clone(),
                            Box::new(RealRng::from_seed(derived_seed(seed, game.id))),
                            Some(args.max_pitches),
                            false,
                            history,
                        )
                    });
                let result = result.with_context(|| {
                    format!(
                        "simulate game {}, seed {seed}, fatigue penalties {enabled}",
                        game.id
                    )
                })?;
                observe_game(&mut totals, ids, result, pitches)?;
            }
            arms.push(json!({
                "position_player_execution_fatigue": enabled,
                "batters": ids.into_iter().zip(&totals).map(|(id, total)| {
                    json!({"batter_id": id, "stats": total.report()})
                }).collect::<Vec<_>>(),
            }));
        }
        results.push(json!({"seed": seed, "arms": arms}));
    }
    Ok(json!({
        "season": args.season,
        "scheduled_games": games.len(),
        "schedule_input_sha256": input_hash,
        "engine_source_sha256": saberbb::domain::seeded_diagnostic::ENGINE,
        "current_source_simulation_settings": saved,
        "fatigue_band_edges": BAND_STARTS,
        "method": "Both arms start each game with the same source-database pregame history, current rosters, and game seed. Simulated outcomes can diverge within a game and do not change later games' pregame histories.",
        "sampling": "Fatigue is measured before each delivered pitch, including in the off arm. PA results are assigned to the fatigue band of the final pitch. Recorded swing speeds are the positive values in the batting logs.",
        "results": results,
    }))
}
