//! Factorial comparison on completed fixtures. Each arm reuses scheduled game logic.
use super::*;
use saberbb::domain::{resolver::second_decision, shared::stadium::Base};
use saberbb::domain::{
    resolver::{fielding_resolver::PlayType, running_resolver::RunningEvent},
    shared::game_state::{SCHEDULED_OUTFIELD_PREP_REDUCTION_SEC, without_outfield_prep_reduction},
};

#[derive(Clone, Copy, Debug, Serialize, Eq, PartialEq)]
struct Arm {
    depth_m: i8,
    prep_reduction: bool,
    supplemental_air: bool,
}

const CURRENT: Arm = Arm {
    depth_m: SCHEDULED_OUTFIELD_DEPTH_OFFSET_M,
    prep_reduction: true,
    supplemental_air: true,
};

fn arms() -> impl Iterator<Item = Arm> {
    [0, 3, 6].into_iter().flat_map(|depth_m| {
        [false, true].into_iter().flat_map(move |prep_reduction| {
            [false, true].into_iter().map(move |supplemental_air| Arm {
                depth_m,
                prep_reduction,
                supplemental_air,
            })
        })
    })
}

impl Arm {
    fn apply<T>(self, run: impl FnOnce() -> T) -> T {
        // Keep the control on the unmodified production path. In particular,
        // an explicit "true" air trial would expand the angle to infinity.
        if self == CURRENT {
            return run();
        }
        with_outfield_depth_trial(self.depth_m, || {
            let defense = || {
                if self.supplemental_air {
                    run()
                } else {
                    with_outfield_air_direction_trial(false, run)
                }
            };
            if self.prep_reduction {
                defense()
            } else {
                without_outfield_prep_reduction(defense)
            }
        })
    }
}

// Match the batting cache: the last running event must be a tag-up and
// at least one run must have scored independently of a fielding error.
fn sacrifice_flies(game: &GameResult) -> u64 {
    let mut last = BTreeMap::new();
    for r in &game.player_runnings {
        let event = last.entry(r.count_seq).or_insert((r.seq, r.event));
        if r.seq > event.0 {
            *event = (r.seq, r.event);
        }
    }
    let mut total = 0;
    for b in &game.player_battings {
        if b.result != BattingResult::Out
            || !last
                .get(&b.count_seq)
                .is_some_and(|e| e.1 == RunningEvent::TagUp)
        {
            continue;
        }
        let errors = b
            .fielding_misplays
            .iter()
            .flatten()
            .filter_map(|m| m.error.as_ref())
            .map(|e| u32::from(e.runs_scored_on_error))
            .sum::<u32>();
        if game
            .innings
            .iter()
            .flat_map(|i| &i.counts)
            .any(|c| c.seq == b.count_seq && u32::from(c.point) > errors)
        {
            total += 1;
        }
    }
    total
}

fn summary(arm: Arm, sample: &Sample, sf: u64) -> Value {
    let c = &sample.counts;
    // Counts::batting includes every Out in ab, including sacrifice flies.
    let ab = c.ab - sf;
    let bip = ab + sf - c.strikeouts - c.hr;
    let hits = c.single + c.double + c.triple;
    let mut v = sample.summary(true);
    v["configuration"] = json!(arm);
    v["current"] = json!(arm == CURRENT);
    v["prep_reduction_sec"] = json!(if arm.prep_reduction {
        SCHEDULED_OUTFIELD_PREP_REDUCTION_SEC
    } else {
        0.
    });
    v["ab"] = json!(ab);
    v["sacrifice_flies"] = json!(sf);
    v["balls_in_play"] = json!(bip);
    v["ba"] = json!((ab > 0).then(|| (hits + c.hr) as f64 / ab as f64));
    v["babip"] = json!((bip > 0).then(|| hits as f64 / bip as f64));
    v
}

fn running_out(event: RunningEvent, play: PlayType) -> bool {
    matches!(event, RunningEvent::TagUp | RunningEvent::Retouch)
        || (matches!(event, RunningEvent::GrounderPlay | RunningEvent::DoublePlay)
            && play == PlayType::TouchPlay)
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Mode {
    Defense,
    Turn,
    Second,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Forecast {
    margin: f64,
    sigma: f64,
}

fn forecasts() -> impl Iterator<Item = Forecast> {
    std::iter::once(Forecast::default()).chain([0.2, 0.4, 0.6].into_iter().flat_map(|margin| {
        [0., 0.15, 0.30]
            .into_iter()
            .map(move |sigma| Forecast { margin, sigma })
    }))
}

pub(super) fn run(
    games: &[GameSchedule],
    repo: &SqlGameRepository,
    settings: &saberbb::config::SimulationConfig,
    seed: u64,
    budget: u32,
    mode: Mode,
) -> Result<Value> {
    let trials: Vec<_> = match mode {
        Mode::Turn => [0., 0.3, 0.6, 0.9, 1.2]
            .map(|peak| (CURRENT, peak, Forecast::default()))
            .to_vec(),
        Mode::Defense => arms()
            .map(|arm| (arm, settings.outfield_turn_max_sec, Forecast::default()))
            .collect(),
        Mode::Second => forecasts()
            .map(|forecast| (CURRENT, 0.6, forecast))
            .collect(),
    };
    let simulate_arm = |(arm, peak, forecast): (Arm, f64, Forecast)| -> Result<Value> {
        let mut sample = Sample::default();
        let mut sf = 0;
        let mut config = settings.clone();
        config.outfield_turn_max_sec = peak;
        let mut outs_at_second = 0u64;
        let mut batter_outs_at_second = 0u64;
        let scheduled = ScheduledGameSimulation::new(config)?;
        let mut runs = 0u64;
        let mut outs = 0u64;
        for game in games {
            sample.simulate(|| {
                let game_seed = derived_seed(seed, game.id);
                let rng = Box::new(RealRng::from_seed(game_seed));
                let play = || scheduled.simulate(repo, game.clone(), rng, Some(budget), false);
                let result = if mode == Mode::Second {
                    second_decision::with_trial(game_seed, forecast.margin, forecast.sigma, play)
                } else {
                    arm.apply(play)
                }
                .with_context(|| {
                    format!(
                        "seed {seed}, game {}, {arm:?}, peak {peak}, {forecast:?}",
                        game.id
                    )
                })?;
                sf += sacrifice_flies(&result);
                if mode == Mode::Second {
                    for r in &result.player_runnings {
                        if r.ruling == Ruling::Out
                            && r.throw_target_base == Base::Second
                            && running_out(r.event, r.play_type)
                        {
                            outs_at_second += 1;
                            if result.player_battings.iter().any(|b| {
                                b.count_seq == r.count_seq
                                    && Some(b.batter_id) == r.target_runner_id
                            }) {
                                batter_outs_at_second += 1;
                            }
                        }
                    }
                }
                if mode != Mode::Defense {
                    runs += u64::from(result.away_total_point) + u64::from(result.home_total_point);
                    outs += result
                        .player_runnings
                        .iter()
                        .filter(|r| r.ruling == Ruling::Out && running_out(r.event, r.play_type))
                        .count() as u64;
                }
                Ok(result)
            })?;
        }
        eprintln!(
            "seed {seed}: {arm:?}, peak {peak}, {forecast:?}, {} triples",
            sample.counts.triple
        );
        let mut row = summary(arm, &sample, sf);
        row["max_turn_sec"] = json!(peak);
        if mode != Mode::Defense {
            row["current"] = json!(peak == settings.outfield_turn_max_sec);
            row["runs"] = json!(runs);
            row["baserunning_outs"] = json!(outs);
            if let Some(pursuit) = row["pursuit"].as_object_mut() {
                pursuit.remove("by_peak_delay");
            }
        }
        if mode == Mode::Second {
            row["current"] = json!(
                forecast.margin == second_decision::REQUIRED_MARGIN_SEC
                    && forecast.sigma == second_decision::FORECAST_SIGMA_SEC
                    && peak == settings.outfield_turn_max_sec
            );
            row["apply_tendencies"] = json!(false);
            row["control"] = json!(forecast == Forecast::default());
            row["required_margin_sec"] = json!(forecast.margin);
            row["forecast_sigma_sec"] = json!(forecast.sigma);
            row["outs_at_second"] = json!(outs_at_second);
            row["batter_outs_at_second"] = json!(batter_outs_at_second);
        }
        Ok(row)
    };
    // Independent simulation overrides and audits are thread-local. Bound
    // concurrency below the read-only pool size and retain stable report order.
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get().min(6));
    let mut rows = Vec::new();
    for batch in trials.chunks(workers) {
        std::thread::scope(|scope| -> Result<()> {
            let mut handles = Vec::new();
            for &arm in batch {
                handles.push(
                    std::thread::Builder::new()
                        .stack_size(8 * 1024 * 1024)
                        .spawn_scoped(scope, move || simulate_arm(arm))?,
                );
            }
            for handle in handles {
                rows.push(
                    handle
                        .join()
                        .map_err(|_| anyhow::anyhow!("outfield comparison worker panicked"))??,
                );
            }
            Ok(())
        })?;
    }
    Ok(if mode == Mode::Second {
        json!({"seed":seed,"second_decision_grid":rows})
    } else if mode == Mode::Turn {
        json!({"seed":seed,"turn_sweep":rows})
    } else {
        json!({"seed":seed,"grid":rows})
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_grid_has_one_control_and_nine_distinct_trials() {
        let args = ["check", "--season", "2026", "--second-decision-grid"];
        assert!(Args::try_parse_from(args).unwrap().matched_outfield_games());
        for other in [
            "--outfield-season-grid",
            "--outfield-turn-sweep",
            "--double-diagnostics",
        ] {
            assert!(Args::try_parse_from(args.into_iter().chain([other])).is_err());
        }
        let all: Vec<_> = forecasts().collect();
        assert_eq!(all.len(), 10);
        assert_eq!(all[0], Forecast::default());
        for (i, f) in all.iter().enumerate().skip(1) {
            assert!(!all[..i].contains(f));
            assert!([0.2, 0.4, 0.6].contains(&f.margin));
            assert!([0., 0.15, 0.3].contains(&f.sigma));
        }
    }

    #[test]
    fn all_combinations_once_and_one_control() {
        let all = arms().collect::<Vec<_>>();
        assert_eq!(all.len(), 12);
        assert_eq!(all.iter().filter(|&&a| a == CURRENT).count(), 1);
        for (i, arm) in all.iter().enumerate() {
            assert!(!all[..i].contains(arm));
        }
    }

    #[test]
    fn sacrifice_flies_reduce_at_bats_but_stay_in_babip_denominator() {
        let mut sample = Sample::default();
        let empty = summary(CURRENT, &sample, 0);
        assert!(empty["ba"].is_null() && empty["babip"].is_null());
        use BattingResult::*;
        for result in [
            Single,
            Double,
            Triple,
            HomeRun,
            Strikeout,
            Out,
            Out,
            Walk,
            SacrificeBunt,
        ] {
            sample.add(1, result);
        }
        let report = summary(CURRENT, &sample, 1);
        assert_eq!(report["ab"], 6);
        assert_eq!(report["balls_in_play"], 5);
        assert_eq!(report["ba"], 4.0 / 6.0);
        assert_eq!(report["babip"], 3.0 / 5.0);
    }

    #[test]
    fn turn_sweep_is_standalone_and_counts_advancement_outs() {
        let base = ["check", "--season", "2026", "--outfield-turn-sweep"];
        assert!(Args::try_parse_from(base).unwrap().matched_outfield_games());
        for other in ["--outfield-season-grid", "--outfield-advance-diagnostics"] {
            assert!(Args::try_parse_from(base.into_iter().chain([other])).is_err());
        }
        assert!(running_out(RunningEvent::GrounderPlay, PlayType::TouchPlay));
        assert!(running_out(RunningEvent::Retouch, PlayType::RetouchPlay));
        assert!(!running_out(
            RunningEvent::GrounderPlay,
            PlayType::ForcePlay
        ));
        assert!(!running_out(RunningEvent::BaseSteal, PlayType::TouchPlay));
    }

    #[test]
    fn grid_uses_matched_games_and_rejects_mixed_modes() {
        let base = ["check", "--season", "2026", "--outfield-season-grid"];
        assert!(Args::try_parse_from(base).unwrap().matched_outfield_games());
        for other in [
            "--outfield-season-comparison",
            "--outfield-depth-comparison",
            "--outfield-advance-diagnostics",
        ] {
            assert!(Args::try_parse_from(base.into_iter().chain([other])).is_err());
        }
    }
}
