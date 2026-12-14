//! Compare the batter's original decision clock with a throw to second.
use super::*;
use saberbb::domain::shared::double_audit::{self, Decision};

#[derive(Default, Serialize)]
struct Group {
    plays: u64,
    mean_distance_m: f64,
    mean_field_sec: f64,
    mean_return_sec: f64,
    mean_turn_sec: f64,
    mean_runner_second_sec: f64,
    mean_decision_margin_sec: f64,
    mean_second_margin_sec: f64,
    gained_second_only_on_other_clock: u64,
    margins: BTreeMap<&'static str, u64>,
    targets: BTreeMap<String, u64>,
    samples: Vec<Value>,
}

fn band(m: f64) -> &'static str {
    if m <= 0. {
        "nonpositive"
    } else if m < 0.1 {
        "0_0.1"
    } else if m < 0.3 {
        "0.1_0.3"
    } else if m < 0.6 {
        "0.3_0.6"
    } else {
        "ge0.6"
    }
}

impl Group {
    fn add(&mut self, d: &Decision, game: u32, batter: i64) {
        self.plays += 1;
        for (mean, value) in [
            (&mut self.mean_distance_m, d.distance_m),
            (&mut self.mean_field_sec, d.field_sec),
            (&mut self.mean_return_sec, d.return_sec),
            (&mut self.mean_turn_sec, d.turn_sec),
            (&mut self.mean_runner_second_sec, d.runner_second_sec),
            (&mut self.mean_decision_margin_sec, d.decision_margin_sec),
            (&mut self.mean_second_margin_sec, d.second_margin_sec),
        ] {
            *mean += (value - *mean) / self.plays as f64;
        }
        self.gained_second_only_on_other_clock += u64::from(
            d.planned_base == 2
                && d.decision_margin_sec + d.forecast_error_sec > d.required_margin_sec
                && d.second_margin_sec + d.forecast_error_sec <= d.required_margin_sec,
        );
        *self.margins.entry(band(d.decision_margin_sec)).or_default() += 1;
        *self.targets.entry(d.decision_target.clone()).or_default() += 1;
        if self.samples.len() < 5 {
            self.samples
                .push(json!({"game_id":game,"batter_id":batter,"decision":d}));
        }
    }
}

pub(super) fn run(
    games: &[GameSchedule],
    repo: &SqlGameRepository,
    scheduled: &ScheduledGameSimulation,
    seed: u64,
    budget: u32,
) -> Result<Value> {
    let mut groups = BTreeMap::<String, Group>::new();
    let mut transitions = BTreeMap::<String, u64>::new();
    let mut total = 0u64;
    let mut matched = 0u64;
    let mut unmatched = 0u64;
    for game in games {
        let rng = Box::new(RealRng::from_seed(derived_seed(seed, game.id)));
        let (result, rows) = double_audit::observe(|| {
            scheduled.simulate(repo, game.clone(), rng, Some(budget), false)
        });
        let result = result.with_context(|| format!("game {}, seed {seed}", game.id))?;
        let batting: BTreeMap<_, _> = result
            .player_battings
            .iter()
            .map(|b| (b.count_seq, b))
            .collect();
        total += result
            .player_battings
            .iter()
            .filter(|b| b.result == BattingResult::Double)
            .count() as u64;
        for d in rows {
            let Some(b) = batting.get(&d.count_seq) else {
                unmatched += 1;
                continue;
            };
            matched += u64::from(b.result == BattingResult::Double);
            let route = if d.relay { "relay" } else { "direct" };
            let outcome = b.result.as_ref();
            *transitions
                .entry(format!("{}->{outcome}", d.planned_base))
                .or_default() += 1;
            groups
                .entry(format!("{outcome}/{route}"))
                .or_default()
                .add(&d, game.id, b.batter_id);
        }
    }
    Ok(
        json!({"seed":seed,"games":games.len(),"official_doubles":total,"audited_doubles":matched,
        "unmatched_decisions":unmatched,"planned_base_to_result":transitions,"by_result_and_decision_route":groups}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn matched_mode_and_strict_margin_boundaries() {
        let args = ["check", "--season", "2026", "--double-diagnostics"];
        assert!(Args::try_parse_from(args).unwrap().matched_outfield_games());
        assert!(Args::try_parse_from(args.into_iter().chain(["--outfield-turn-sweep"])).is_err());
        assert_eq!(band(0.), "nonpositive");
        assert_eq!(band(0.1), "0.1_0.3");
        assert_eq!(band(0.6), "ge0.6");
    }
}
