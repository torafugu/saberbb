//! Run disjoint fixtures in the same schedule slot against committed history.
//! Weather, makeup scheduling and result writes stay on the round's owner.
use super::*;

pub(super) fn workers() -> Result<usize> {
    match std::env::var("SABERBB_GAME_WORKERS") {
        Ok(value) => {
            let n = value
                .parse::<usize>()
                .context("SABERBB_GAME_WORKERS must be a positive integer")?;
            ensure!(n > 0, "SABERBB_GAME_WORKERS must be a positive integer");
            Ok(n)
        }
        Err(std::env::VarError::NotPresent) => {
            Ok(std::thread::available_parallelism().map_or(1, usize::from))
        }
        Err(e) => Err(e.into()),
    }
}

// Never reorder a doubleheader around another game. Stop at the first conflict,
// even if its earlier fixture might eventually be rained out.
pub(super) fn batch_len(games: &[GameSchedule], limit: usize) -> usize {
    let first = &games[0];
    let mut teams = BTreeSet::new();
    games
        .iter()
        .take(limit)
        .take_while(|g| {
            g.season == first.season
                && g.planned_date == first.planned_date
                && g.seq == first.seq
                && teams.insert(g.away_team.id)
                && teams.insert(g.home_team.id)
        })
        .count()
        .max(1)
}

type Played = (GameResult, Vec<Registration>);

impl ScheduledGameSimulation {
    fn play(
        &self,
        repo: &impl GameScheduleReader,
        game: GameSchedule,
        diagnostics: bool,
        control: Option<&mut dyn CountControl>,
    ) -> Result<Played> {
        let rng = match self.settings().scheduled_game_seed {
            Some(seed) => RealRng::from_seed(derived_seed(seed, game.id)),
            None => RealRng::new(),
        };
        let mut plans = Vec::new();
        let result = self.simulate_controlled(
            repo,
            game,
            Box::new(rng),
            None,
            diagnostics,
            control,
            Some(&mut plans),
        )?;
        Ok((result, plans))
    }
}

impl<R: GameRoundRepository + Sync> GameService<R> {
    pub(super) fn play_fixtures(
        &mut self,
        simulation: &ScheduledGameSimulation,
        games: Vec<GameSchedule>,
        diagnostics: bool,
        mut live: Option<(u32, &mut dyn CountControl)>,
        limit: usize,
    ) -> Result<()> {
        let teams = games.iter()
            .flat_map(|g| [g.away_team.id, g.home_team.id])
            .collect::<BTreeSet<_>>();
        let limit = limit.min((teams.len() / 2).max(1));
        let mut pending = games.into_iter();
        while !pending.as_slice().is_empty() {
            let n = batch_len(pending.as_slice(), limit);
            let mut ready = Vec::with_capacity(n);
            let weather_timer = crate::perf::start("weather");
            let forecasts = pending.as_slice()[..n]
                .iter()
                .map(|g| {
                    (
                        g.id,
                        scheduled_weather(g, simulation.settings().scheduled_game_seed),
                    )
                })
                .collect::<Vec<_>>();
            let weather = self.repo.record_weather_batch(&forecasts)?;
            ensure!(weather.len() == n, "Missing fixture weather");
            for (game, actual) in pending.by_ref().take(n).zip(weather) {
                if actual == Weather::Rain {
                    info!(
                        game_id = game.id,
                        "game canceled before first pitch due to rain"
                    );
                    continue;
                }
                ready.push(game);
            }
            drop(weather_timer);
            crate::perf::record_batch(limit, ready.len());
            if ready.is_empty() {
                continue;
            }
            let repo = &self.repo;
            let play_timer = crate::perf::start("play");
            let results = if ready.len() == 1 {
                let game = ready.pop().unwrap();
                let control = if live.as_ref().is_some_and(|(id, _)| *id == game.id) {
                    live.take().map(|(_, c)| c)
                } else {
                    None
                };
                vec![simulation.play(repo, game, diagnostics, control)]
            } else {
                std::thread::scope(|scope| {
                    let handles = ready
                        .into_iter()
                        .map(|game| {
                            let id = game.id;
                            let metrics = crate::perf::current();
                            std::thread::Builder::new()
                                .name(format!("game-{id}"))
                                .stack_size(8 * 1024 * 1024)
                                .spawn_scoped(scope, move || {
                                    crate::perf::with(metrics, || {
                                        simulation.play(repo, game, diagnostics, None)
                                    })
                                })
                                .with_context(|| format!("starting game {id}"))
                                .map(|handle| (id, handle))
                        })
                        .collect::<Vec<_>>();
                    handles
                        .into_iter()
                        .map(|handle| {
                            let (id, handle) = handle?;
                            handle
                                .join()
                                .map_err(|_| anyhow::anyhow!("game {id} worker panicked"))?
                        })
                        .collect::<Vec<Result<Played>>>()
                })
            };
            drop(play_timer);
            // Preserve the successful prefix on simulation failure. SQLite
            // commits the prefix as one transaction, in schedule order.
            let prefix = results.iter().take_while(|r| r.is_ok()).count();
            if prefix > 0 {
                let batch = results[..prefix]
                    .iter()
                    .flatten()
                    .map(|(game, plans)| (game, plans.as_slice()))
                    .collect::<Vec<_>>();
                self.repo.save_round_batch(&batch).with_context(|| {
                    format!(
                        "saving games {:?}",
                        batch.iter().map(|(g, _)| g.id).collect::<Vec<_>>()
                    )
                })?;
            }
            if let Some(error) = results.into_iter().find_map(Result::err) {
                return Err(error);
            }
        }
        Ok(())
    }
}
