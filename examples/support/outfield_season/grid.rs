//! Factorial comparison on completed fixtures. Each arm reuses scheduled game logic.
use super::*;
use saberbb::domain::{
    resolver::running_resolver::RunningEvent,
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

pub(super) fn run(
    games: &[GameSchedule],
    repo: &SqlGameRepository,
    scheduled: &ScheduledGameSimulation,
    seed: u64,
    budget: u32,
) -> Result<Value> {
    let simulate_arm = |arm: Arm| -> Result<Value> {
        let mut sample = Sample::default();
        let mut sf = 0;
        for game in games {
            sample.simulate(|| {
                let rng = Box::new(RealRng::from_seed(derived_seed(seed, game.id)));
                let result = arm
                    .apply(|| scheduled.simulate(repo, game.clone(), rng, Some(budget), false))
                    .with_context(|| format!("seed {seed}, game {}, {arm:?}", game.id))?;
                sf += sacrifice_flies(&result);
                Ok(result)
            })?;
        }
        eprintln!("seed {seed}: {arm:?}, {} triples", sample.counts.triple);
        Ok(summary(arm, &sample, sf))
    };
    // Independent simulation overrides and audits are thread-local. Bound
    // concurrency below the read-only pool size and retain stable report order.
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get().min(6));
    let mut rows = Vec::new();
    for batch in arms().collect::<Vec<_>>().chunks(workers) {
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
    Ok(json!({"seed":seed,"grid":rows}))
}

#[cfg(test)]
mod tests {
    use super::*;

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
