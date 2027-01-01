//! Paired full-game fence comparisons from the saved schedule in SABERBB_DB.
use anyhow::{Context, Result, ensure};
use clap::Parser;
use rusqlite::{Connection, OpenFlags, params};
use saberbb::{
    I18nManager,
    domain::{
        game_service::ScheduledGameSimulation,
        random_provider::RealRng,
        seeded_diagnostic::{ENGINE, derived_seed, sha},
        shared::{
            game::{BattingResult, GameResult, GameSchedule, TB},
            stadium::Stadium,
            team::Team,
        },
    },
    repositories::{
        batting_personnel_repository::load_team_manager,
        db::FromRow,
        game_repository::{GamePlayerReader, SqlGameRepository},
    },
};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Parser)]
#[command(about = "Compare three fence conditions on the same completed regular-season matchups")]
struct Args {
    #[arg(long)]
    season: u16,
    /// The two club IDs, in either order.
    #[arg(long, num_args = 2, required = true, value_names = ["TEAM", "OPPONENT"])]
    teams: Vec<u16>,
    /// Copy this saved stadium's fence shape, and its height in the third condition.
    #[arg(long)]
    reference_stadium: u16,
    #[arg(long, value_delimiter = ',', default_value = "7,42,20261108")]
    seeds: Vec<u64>,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum Condition {
    Current,
    CommonShape,
    CommonShapeAndHeight,
}

impl Condition {
    fn stadium(self, original: &Stadium, reference: &Stadium) -> Stadium {
        match self {
            Self::Current => original.clone(),
            Self::CommonShape => original.with_fence_from(reference, false),
            Self::CommonShapeAndHeight => original.with_fence_from(reference, true),
        }
    }
}

const CONDITIONS: [Condition; 3] = [
    Condition::Current,
    Condition::CommonShape,
    Condition::CommonShapeAndHeight,
];

fn load_schedule(
    conn: &Connection,
    repo: &SqlGameRepository,
    season: u16,
    [first, second]: [u16; 2],
) -> Result<Vec<GameSchedule>> {
    let mut statement = conn.prepare(
        "SELECT g.id AS game_id,g.season,g.round_seq,g.seq,g.planned_date,g.away_team_id,
                g.home_team_id AS game_home_team_id,a.name AS away_team_name,h.name AS home_team_name,
                g.game_type,g.stadium_id,st.*,COALESCE(l.max_inning,12) AS max_inning,
                COALESCE(l.base_four_seam_speed,40.833) AS base_four_seam_speed
         FROM game g JOIN team a ON a.id=g.away_team_id JOIN team h ON h.id=g.home_team_id
         LEFT JOIN stadium st ON st.id=g.stadium_id LEFT JOIN league l ON l.id=a.league_id
         WHERE g.season=?1 AND g.game_type='Regular' AND g.actual_date>'1900-01-01'
           AND ((g.away_team_id=?2 AND g.home_team_id=?3) OR (g.away_team_id=?3 AND g.home_team_id=?2))
         ORDER BY g.planned_date,g.seq,g.id",
    )?;
    let mut rows = statement.query(params![season, first, second])?;
    let mut games = Vec::new();
    let mut teams = BTreeMap::<u16, Team>::new();
    while let Some(row) = rows.next()? {
        let game_id: u32 = row.get("game_id")?;
        ensure!(
            row.get::<_, Option<u16>>("id")?.is_some(),
            "game {game_id} has no saved stadium"
        );
        let mut game = GameSchedule::from_row(row)?;
        for team in [&mut game.away_team, &mut game.home_team] {
            let roster = match teams.entry(team.id) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    team.players = repo.load_team_players(team.id)?;
                    team.manager = load_team_manager(conn, team.id)?;
                    ensure!(
                        !team.players.is_empty(),
                        "team {} has no current roster",
                        team.id
                    );
                    entry.insert(team.clone())
                }
            };
            *team = roster.clone();
        }
        games.push(game);
    }
    ensure!(
        !games.is_empty(),
        "no completed regular-season matchups in {season} for teams {first} and {second}"
    );
    ensure!(
        games.iter().any(|g| g.home_team.id == first)
            && games.iter().any(|g| g.home_team.id == second),
        "the selected season must contain completed matchups hosted by both clubs"
    );
    Ok(games)
}

#[derive(Clone, Copy, Default)]
struct BattingLine {
    pa: u64,
    hr: u64,
}

impl BattingLine {
    fn add(&mut self, other: Self) {
        self.pa += other.pa;
        self.hr += other.hr;
    }

    fn report(self, games: u64) -> Value {
        json!({
            "plate_appearances": self.pa,
            "home_runs": self.hr,
            "home_run_rate": (self.pa > 0).then(|| self.hr as f64 / self.pa as f64),
            "home_runs_per_game": (games > 0).then(|| self.hr as f64 / games as f64),
        })
    }
}

fn batting_lines(result: &GameResult) -> Result<[BattingLine; 2]> {
    let halves: BTreeMap<_, _> = result
        .innings
        .iter()
        .flat_map(|inning| inning.counts.iter().map(|count| (count.seq, inning.tb)))
        .collect();
    let mut lines = [BattingLine::default(); 2];
    for batting in &result.player_battings {
        if batting.result.completes_plate_appearance() {
            let side = halves
                .get(&batting.count_seq)
                .context("plate appearance has no half-inning")?;
            let line = &mut lines[match side {
                TB::Top => 0,
                TB::Bottom => 1,
            }];
            line.pa += 1;
            line.hr += u64::from(batting.result == BattingResult::HomeRun);
        }
    }
    ensure!(
        lines.iter().all(|line| line.pa > 0),
        "a batting side has no plate appearances"
    );
    Ok(lines)
}

#[derive(Default)]
struct VenueTotals {
    games: u64,
    clubs: BTreeMap<u16, BattingLine>,
}

impl VenueTotals {
    fn add(&mut self, game: &GameSchedule, [away, home]: [BattingLine; 2]) {
        self.games += 1;
        self.clubs.entry(game.away_team.id).or_default().add(away);
        self.clubs.entry(game.home_team.id).or_default().add(home);
    }

    fn report(&self, stadium: &Stadium) -> Value {
        let mut both = BattingLine::default();
        let clubs: BTreeMap<_, _> = self
            .clubs
            .iter()
            .map(|(&id, &line)| {
                both.add(line);
                (id, line.report(self.games))
            })
            .collect();
        json!({"stadium": stadium, "games": self.games, "both_clubs": both.report(self.games), "clubs": clubs})
    }
}

fn run(args: Args) -> Result<Value> {
    let teams: [u16; 2] = args
        .teams
        .try_into()
        .map_err(|_| anyhow::anyhow!("provide two club IDs"))?;
    ensure!(teams[0] != teams[1], "provide two distinct club IDs");
    ensure!(
        !args.seeds.is_empty()
            && args.seeds.iter().copied().collect::<BTreeSet<_>>().len() == args.seeds.len(),
        "provide at least one master seed and no duplicates"
    );
    let path = std::env::var("SABERBB_DB").context("SABERBB_DB is not set")?;
    ensure!(!path.trim().is_empty(), "SABERBB_DB is blank");
    let path = Path::new(&path);
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.execute_batch("PRAGMA query_only=ON;BEGIN;")?;
    let repo = SqlGameRepository::read_only(path)?;
    let reference = {
        let mut statement = conn.prepare("SELECT * FROM stadium WHERE id=?1")?;
        let mut rows = statement.query([args.reference_stadium])?;
        Stadium::from_row(rows.next()?.context("reference stadium not found")?)?
    };
    let games = load_schedule(&conn, &repo, args.season, teams)?;
    let parks: BTreeMap<_, _> = games
        .iter()
        .map(|game| (game.stadium.id, &game.stadium))
        .collect();
    ensure!(
        parks.len() >= 2,
        "the selected matchups must span at least two saved stadiums"
    );
    let pregame = SqlGameRepository::replay_pregame(&conn, &games)?;
    let settings = repo.replay_simulation_settings()?;
    conn.execute_batch("COMMIT;")?;

    let trials = CONDITIONS.map(|condition| {
        parks
            .iter()
            .map(|(&id, original)| (id, condition.stadium(original, &reference)))
            .collect::<BTreeMap<_, _>>()
    });
    let mut pooled: [BTreeMap<u16, VenueTotals>; 3] = Default::default();
    let mut seed_results: [Vec<Value>; 3] = Default::default();
    for seed in args.seeds {
        let mut seeded_settings = settings.clone();
        seeded_settings.scheduled_game_seed = Some(seed);
        let simulation = ScheduledGameSimulation::new(seeded_settings)?;
        for (i, condition) in CONDITIONS.into_iter().enumerate() {
            let mut by_venue = BTreeMap::<u16, VenueTotals>::new();
            for (game, history) in games.iter().zip(&pregame) {
                let game_seed = derived_seed(seed, game.id);
                let mut fixture = game.clone();
                fixture.stadium.clone_from(&trials[i][&game.stadium.id]);
                let lines = simulation
                    .simulate_with_pregame(
                        fixture,
                        Box::new(RealRng::from_seed(game_seed)),
                        Some(5000),
                        false,
                        history,
                    )
                    .and_then(|result| batting_lines(&result))
                    .with_context(|| {
                        format!("{condition:?}, master seed {seed}, game {}", game.id)
                    })?;
                by_venue
                    .entry(game.stadium.id)
                    .or_default()
                    .add(game, lines);
                pooled[i]
                    .entry(game.stadium.id)
                    .or_default()
                    .add(game, lines);
            }
            let venues: Vec<_> = by_venue
                .iter()
                .map(|(&id, counts)| counts.report(&trials[i][&id]))
                .collect();
            seed_results[i].push(json!({"master_seed": seed.to_string(), "venues": venues}));
            eprintln!("{condition:?}, seed {seed}: {} games complete", games.len());
        }
    }
    let conditions: Vec<_> = CONDITIONS
        .into_iter()
        .zip(seed_results)
        .enumerate()
        .map(|(i, (condition, seeds))| {
            let venues: Vec<_> = pooled[i]
                .iter()
                .map(|(&id, counts)| counts.report(&trials[i][&id]))
                .collect();
            json!({"condition": condition, "pooled_venues": venues, "seeds": seeds})
        })
        .collect();
    let fixtures: Vec<_> = games.iter().map(|game| json!({
        "game_id": game.id, "planned_date": game.planned_date, "stadium_id": game.stadium.id,
        "away_team_id": game.away_team.id, "home_team_id": game.home_team.id,
    })).collect();
    let first_game = &games[0];
    let club_names = BTreeMap::from([
        (first_game.away_team.id, &first_game.away_team.name),
        (first_game.home_team.id, &first_game.home_team.name),
    ]);
    Ok(json!({
        "season": args.season,
        "teams": club_names,
        "games_per_condition_per_seed": games.len(),
        "fixtures": fixtures,
        "reference_stadium": reference,
        "engine_source_sha256": ENGINE,
        "schedule_and_rosters_sha256": sha(&serde_json::to_vec(&games)?),
        "conditions": conditions,
    }))
}

fn main() -> Result<()> {
    let args = Args::parse();
    I18nManager::init("en-US");
    println!("{}", serde_json::to_string_pretty(&run(args)?)?);
    Ok(())
}
