//! Matched one-play comparisons. Only the scheduled control advances the game.
use super::{
    Args, GameSchedule,
    bip_audit::{band, is_bip},
    derived_seed,
};
use anyhow::{Context, Result, ensure};
use saberbb::{
    domain::{
        game_service::ScheduledGameSimulation,
        random_provider::RealRng,
        shared::{
            game::BattingResult as B,
            game_state::{LiftOutcome, with_candidate_audit},
        },
    },
    repositories::game_repository::SqlGameRepository,
};
use serde::Serialize;
use serde_json::json;
use std::collections::BTreeMap;

const ARMS: [&str; 4] = ["legacy", "direction", "distance", "both"];

#[derive(Default, Serialize)]
struct Counts {
    bip: u64,
    hits: u64,
    extra_base_hits: u64,
    air_outs: u64,
    outfield_air_outs: u64,
    hit_to_air_out: u64,
    hit_to_non_hit: u64,
    non_hit_to_hit: u64,
    changes: BTreeMap<String, u64>,
}
fn hit(b: B) -> bool {
    matches!(b, B::Single | B::Double | B::Triple)
}

impl Counts {
    fn add(&mut self, base: LiftOutcome, trial: LiftOutcome) {
        self.bip += 1;
        self.hits += u64::from(hit(trial.batting));
        self.extra_base_hits += u64::from(matches!(trial.batting, B::Double | B::Triple));
        self.air_outs += u64::from(trial.air_catch);
        self.outfield_air_outs += u64::from(trial.outfield_air_catch);
        self.hit_to_air_out += u64::from(hit(base.batting) && trial.air_catch);
        self.hit_to_non_hit += u64::from(hit(base.batting) && !hit(trial.batting));
        self.non_hit_to_hit += u64::from(!hit(base.batting) && hit(trial.batting));
        if base.batting != trial.batting {
            *self
                .changes
                .entry(format!("{:?} -> {:?}", base.batting, trial.batting))
                .or_default() += 1;
        }
    }
}

#[derive(Default, Serialize)]
struct Summary {
    totals: BTreeMap<&'static str, Counts>,
    by_angle: BTreeMap<String, BTreeMap<&'static str, Counts>>,
    by_ev_ms: BTreeMap<String, BTreeMap<&'static str, Counts>>,
}
impl Summary {
    fn add(&mut self, angle: f64, source: &str, base: LiftOutcome, trials: [LiftOutcome; 3]) {
        let bucket = band(angle, &[0., 5., 10., 15., 20., 25., 30., 40., 50.]);
        for group in [
            &mut self.totals,
            self.by_angle.entry(bucket).or_default(),
            self.by_ev_ms.entry(source.into()).or_default(),
        ] {
            for (name, trial) in ARMS.into_iter().zip(std::iter::once(base).chain(trials)) {
                group.entry(name).or_default().add(base, trial);
            }
        }
    }
    fn rates(&self) -> BTreeMap<&'static str, f64> {
        self.totals
            .iter()
            .map(|(&arm, c)| (arm, c.hits as f64 / c.bip as f64))
            .collect()
    }
}
pub(super) fn run(
    args: &Args,
    games: &[GameSchedule],
    repo: &SqlGameRepository,
    hash: &str,
) -> Result<()> {
    let sim = ScheduledGameSimulation::new(repo.replay_simulation_settings()?)?;
    let mut pooled = Summary::default();
    let mut per_seed = Vec::new();
    let mut examples = Vec::new();
    for &seed in &args.seeds {
        let mut summary = Summary::default();
        let mut all_bip = 0;
        for game in games {
            let (result, plays) = with_candidate_audit(|| {
                sim.simulate(
                    repo,
                    game.clone(),
                    Box::new(RealRng::from_seed(derived_seed(seed, game.id))),
                    Some(args.max_pitches),
                    false,
                )
            });
            let result = result.with_context(|| format!("seed {seed} game {}", game.id))?;
            all_bip += result
                .player_battings
                .iter()
                .filter(|p| is_bip(p.result))
                .count();
            for p in plays {
                let context = || format!("seed {seed} game {} count {}", game.id, p.count_seq);
                let checked = |v: Result<LiftOutcome, &'static str>| {
                    v.map_err(anyhow::Error::msg).with_context(context)
                };
                let base = checked(p.control)?;
                ensure!(
                    checked(p.alternatives[2])? == checked(p.observed)?,
                    "scheduled both-filter replay mismatch: {}",
                    context()
                );
                if !is_bip(base.batting) {
                    continue;
                }
                let [direction, distance, both] = p.alternatives;
                let trials = [checked(direction)?, checked(distance)?, checked(both)?];
                ensure!(
                    trials.iter().all(|t| is_bip(t.batting)),
                    "BIP cohort changed: {}",
                    context()
                );
                let source = if p.ball.launch_speed < 40.0 {
                    "below_40_ms"
                } else if p.ball.launch_speed < 45.0 {
                    "40_to_45_ms"
                } else {
                    "45_plus_ms"
                };
                summary.add(p.ball.launch_angle, source, base, trials);
                pooled.add(p.ball.launch_angle, source, base, trials);
                if examples.len() < 12 && trials.iter().any(|&v| v != base) {
                    examples.push(json!({"seed":seed,"game_id":game.id,"count_seq":p.count_seq,
                        "ev_ms":p.ball.launch_speed,"vla_deg":p.ball.launch_angle,
                        "legacy":base.batting,"direction":trials[0].batting,"distance":trials[1].batting,"both":trials[2].batting}));
                }
            }
        }
        ensure!(
            !summary.totals.is_empty(),
            "no paired balls in play for seed {seed}"
        );
        per_seed.push(json!({"seed":seed,"all_bip":all_bip,"paired_babip":summary.rates(),"totals":summary.totals}));
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "season":args.season,"games_per_seed":games.len(),"schedule_sha256":hash,
            "scope":"Seeded scheduled games. Same swing, fielders, runners and forked RNG. Both must match observed batting and air outs. Only both advances. Changes are relative to legacy.",
            "arms":"Legacy keeps the two-degree search. Add airborne attempts for all positions passing the fine reach probe with direction, distance or both filters lifted. Ground pickups unchanged.",
            "denominator":"Paired non-HR balls in play from replayable swings. Compare all_bip for coverage. Rates are one-play estimates, not independent seasons.",
            "per_seed":per_seed,"paired_babip":pooled.rates(),"pooled":pooled,"examples":examples
        }))?
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matched_counts_track_transitions_in_both_directions() {
        let double = LiftOutcome {
            batting: B::Double,
            air_catch: false,
            outfield_air_catch: false,
        };
        let caught = LiftOutcome {
            batting: B::Out,
            air_catch: true,
            outfield_air_catch: true,
        };
        let mut summary = Summary::default();
        summary.add(10.0, "45_plus_ms", double, [caught, double, caught]);
        summary.add(12.0, "45_plus_ms", caught, [caught, double, caught]);
        let rates = summary.rates();
        assert_eq!(rates["legacy"], 0.5);
        assert_eq!(rates["both"], 0.);
        assert_eq!(rates["distance"], 1.);
        assert_eq!(summary.totals["direction"].hit_to_air_out, 1);
        assert_eq!(summary.totals["distance"].non_hit_to_hit, 1);
        assert_eq!(summary.totals["legacy"].extra_base_hits, 1);
        assert_eq!(summary.by_angle.len(), 1);
        assert!(summary.totals.values().all(|v| v.bip == 2));
    }
}
