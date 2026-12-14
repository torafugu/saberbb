//! Same completed fixtures for every arm. Never write a simulated game back to its history.
use super::*;

#[path = "outfield_season/doubles.rs"]
mod doubles;
#[path = "outfield_season/grid.rs"]
mod grid;
use saberbb::domain::{
    game_service::{ScheduledGameSimulation, with_scheduled_outfield_defense},
    resolver::fielding_resolver::with_outfield_air_direction_trial,
    shared::game_state::{SCHEDULED_OUTFIELD_DEPTH_OFFSET_M, with_outfield_depth_trial},
};
use serde_json::{Value, json};

#[derive(Default)]
struct Sample {
    counts: Counts,
    audit: OutfieldAdvanceAudit,
    triples: BTreeMap<i64, u64>,
}

impl Sample {
    fn add(&mut self, batter: i64, result: BattingResult) {
        self.counts.batting(result);
        if result == BattingResult::Triple {
            *self.triples.entry(batter).or_default() += 1;
        }
    }

    fn simulate(&mut self, run: impl FnOnce() -> Result<GameResult>) -> Result<()> {
        let result = self.audit.observe_game(run)?;
        self.counts.games += 1;
        for row in result.player_battings {
            self.add(row.batter_id, row.result);
        }
        Ok(())
    }

    fn summary(&self, simulated: bool) -> Value {
        let c = &self.counts;
        let mut report = json!({
            "games":c.games, "double":c.double,"triple":c.triple,"hr":c.hr,
            "single":c.single,"strikeouts":c.strikeouts,
            "max_player_triples":self.triples.values().max().copied().unwrap_or(0),
            "triples_by_batter":self.triples,
        });
        if simulated {
            report["pursuit"] = json!(self.audit.pursuit_summary());
        }
        report
    }
}

fn recorded(conn: &Connection, ids: &[u32]) -> Result<Value> {
    let mut sample = Sample::default();
    let mut query = conn.prepare(
        "SELECT batter_id, result FROM player_game_batting
         WHERE game_id=? AND result IN ('Single','Double','Triple','HomeRun','Strikeout')",
    )?;
    for &id in ids {
        let mut rows = query.query([id])?;
        while let Some(row) = rows.next()? {
            sample.add(row.get(0)?, row.get::<_, String>(1)?.parse()?);
        }
        sample.counts.games += 1;
    }
    Ok(sample.summary(false))
}

fn schedule_summary(conn: &Connection, season: u16, ids: &[u32]) -> Result<Value> {
    let (all, regular, completed): (i64, i64, i64) = conn.query_row(
        "SELECT count(*),count(*) FILTER (WHERE game_type='Regular'),
        count(*) FILTER (WHERE game_type='Regular' AND actual_date!='1900-01-01')
        FROM game WHERE season=?",
        [season],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let weather: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('game') WHERE name='weather')",
        [],
        |r| r.get(0),
    )?;
    let rainouts: Option<i64> = if weather {
        Some(conn.query_row(
            "SELECT count(*) FROM game WHERE season=? AND game_type='Regular' AND weather='Rain'",
            [season],
            |r| r.get(0),
        )?)
    } else {
        None
    };
    Ok(
        json!({"all":all,"regular":regular,"completed_regular":completed,
        "regular_rainouts":rainouts,"selected_ids":ids}),
    )
}

pub(super) fn compare(
    args: &Args,
    games: &[GameSchedule],
    conn: &Connection,
    repo: &SqlGameRepository,
    input_hash: &str,
) -> Result<Value> {
    let ids: Vec<_> = games.iter().map(|g| g.id).collect();
    let saved = recorded(conn, &ids)?;
    let schedule = schedule_summary(conn, args.season, &ids)?;
    let settings = repo.replay_simulation_settings()?;
    let mut reports = Vec::new();
    for &seed in &args.seeds {
        let mut config = settings.clone();
        config.scheduled_game_seed = Some(seed);

        if args.outfield_season_grid || args.outfield_turn_sweep || args.second_decision_grid {
            reports.push(grid::run(
                games,
                repo,
                &config,
                seed,
                args.max_pitches,
                if args.second_decision_grid {
                    grid::Mode::Second
                } else if args.outfield_turn_sweep {
                    grid::Mode::Turn
                } else {
                    grid::Mode::Defense
                },
            )?);
            continue;
        }
        if args.double_diagnostics {
            let mut trials = Vec::new();
            for peak in [0., config.outfield_turn_max_sec] {
                config.outfield_turn_max_sec = peak;
                let simulation = ScheduledGameSimulation::new(config.clone())?;
                let mut row = doubles::run(games, repo, &simulation, seed, args.max_pitches)?;
                row["max_turn_sec"] = json!(peak);
                trials.push(row);
                if settings.outfield_turn_max_sec == 0. {
                    break;
                }
            }
            reports.push(json!({"seed":seed,"double_diagnostics":trials}));
            continue;
        }
        let scheduled = ScheduledGameSimulation::new(config)?;
        let mut independent = Sample::default();
        let mut depth = Sample::default();
        let mut prep = Sample::default();
        let mut defense = Sample::default();
        let mut full = Sample::default();
        for (i, game) in games.iter().enumerate() {
            let rng = || Box::new(RealRng::from_seed(derived_seed(seed, game.id)));
            let run = || {
                simulate_game(
                    game.clone(),
                    rng(),
                    BattingStrategySettings::player_driven(),
                    Some(args.max_pitches),
                    false,
                )
                .with_context(|| format!("independent game {}, seed {seed}", game.id))
            };
            independent.simulate(run)?;
            depth.simulate(|| with_outfield_depth_trial(SCHEDULED_OUTFIELD_DEPTH_OFFSET_M, run))?;
            // An explicit zero expansion suppresses the scheduled supplemental air search.
            prep.simulate(|| {
                with_outfield_air_direction_trial(false, || with_scheduled_outfield_defense(run))
            })?;
            defense.simulate(|| with_scheduled_outfield_defense(run))?;
            full.simulate(|| {
                scheduled
                    .simulate(repo, game.clone(), rng(), Some(args.max_pitches), false)
                    .with_context(|| format!("scheduled game {}, seed {seed}", game.id))
            })?;
            if (i + 1) % 12 == 0 || i + 1 == games.len() {
                eprintln!("seed {seed}: {}/{} matched games", i + 1, games.len());
            }
        }
        reports.push(json!({"seed":seed,"independent":independent.summary(true),
            "depth_only":depth.summary(true),"depth_and_prep":prep.summary(true),
            "scheduled_outfield":defense.summary(true),
            "scheduled":full.summary(true)}));
    }
    Ok(json!({"season":args.season,"inputs_sha256":input_hash,
        "schedule":schedule,
        "recorded":saved,"configured_turn_max_sec":settings.outfield_turn_max_sec,"configured_seed":settings.scheduled_game_seed,"reports":reports,
        "method":"Each arm uses the same completed regular game IDs, current rosters and per-game seeds. Scheduled uses current settings and saved pregame history. Simulated outcomes do not feed into later games. Recorded counts are from batting rows, not a replay."}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recorded_counts_are_scoped_to_selected_games_and_separate_leader() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE player_game_batting(game_id,batter_id,result);
            INSERT INTO player_game_batting VALUES (1,7,'Triple'),(1,8,'Triple'),(1,7,'Double'),
            (2,7,'Triple'),(2,7,'Foul'),(3,7,'Triple');",
        )?;
        let saved = recorded(&db, &[1, 2])?;
        assert_eq!(saved["triple"], 3);
        assert_eq!(saved["max_player_triples"], 2);
        assert_eq!(saved["double"], 1);
        assert_eq!(saved["games"], 2);
        assert_eq!(recorded(&db, &[1])?["max_player_triples"], 1);
        Ok(())
    }

    #[test]
    fn account_for_rainouts_unplayed_games_and_older_databases() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch("CREATE TABLE game(season,game_type,actual_date);
            INSERT INTO game VALUES (2026,'Regular','2026-04-02'),(2026,'Regular',NULL),
            (2026,'Regular','1900-01-01'),(2026,'Exhibition','2026-03-01'),(2025,'Regular','2025-04-01');")?;
        let s = schedule_summary(&db, 2026, &[1])?;
        assert_eq!(s["all"], 4);
        assert_eq!(s["regular"], 3);
        assert_eq!(s["completed_regular"], 1);
        assert!(s["regular_rainouts"].is_null());
        db.execute_batch("ALTER TABLE game ADD COLUMN weather TEXT; UPDATE game SET weather='Rain' WHERE actual_date IS NULL;")?;
        assert_eq!(schedule_summary(&db, 2026, &[1])?["regular_rainouts"], 1);
        Ok(())
    }

    #[test]
    fn comparison_is_standalone() {
        let args = ["check", "--season", "2026", "--outfield-season-comparison"];
        assert!(Args::try_parse_from(args).is_ok());
        for other in [
            "--outfield-advance-diagnostics",
            "--outfield-depth-comparison",
            "--pre-fence-pickup-comparison",
        ] {
            assert!(Args::try_parse_from(args.into_iter().chain([other])).is_err());
        }
    }
}
