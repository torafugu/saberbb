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
#[command(about = "Compare fence conditions on the same completed regular-season matchups")]
struct Args {
    #[arg(long)]
    season: u16,
    /// The two club IDs, in either order.
    #[arg(long, num_args = 2, required_unless_present = "home_team", conflicts_with = "home_team",
          value_names = ["TEAM", "OPPONENT"])]
    teams: Vec<u16>,
    /// Replay this club's home games against every scheduled opponent at the selected park.
    #[arg(long, requires = "home_stadium")]
    home_team: Option<u16>,
    /// Use only completed games hosted by the selected club at this stadium ID.
    #[arg(long, requires = "home_team")]
    home_stadium: Option<u16>,
    /// Use this saved stadium as the source of the comparison fence dimensions.
    #[arg(long)]
    reference_stadium: u16,
    /// Add a condition with the original horizontal fence and the reference height.
    #[arg(long)]
    include_height_only: bool,
    #[arg(long, value_delimiter = ',', default_value = "7,42,20261108")]
    seeds: Vec<u64>,
}

#[derive(Clone, Copy)]
enum Scope {
    HeadToHead([u16; 2]),
    HomePark { team: u16, stadium: u16 },
}

impl Scope {
    fn from_args(args: &Args) -> Result<Self> {
        if let (Some(team), Some(stadium)) = (args.home_team, args.home_stadium) {
            return Ok(Self::HomePark { team, stadium });
        }
        let [first, second] = args.teams.as_slice() else {
            anyhow::bail!("provide two club IDs or a home club and stadium");
        };
        ensure!(first != second, "provide two distinct club IDs");
        Ok(Self::HeadToHead([*first, *second]))
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum Condition {
    Current,
    CommonShape,
    CommonShapeAndHeight,
    HeightOnly,
}

impl Condition {
    fn stadium(self, original: &Stadium, reference: &Stadium) -> Stadium {
        match self {
            Self::Current => original.clone(),
            Self::CommonShape => original.with_fence_from(reference, false),
            Self::CommonShapeAndHeight => original.with_fence_from(reference, true),
            Self::HeightOnly => original.with_fence_height_from(reference),
        }
    }
}

const STANDARD_CONDITIONS: [Condition; 3] = [
    Condition::Current,
    Condition::CommonShape,
    Condition::CommonShapeAndHeight,
];

fn load_schedule(
    conn: &Connection,
    repo: &SqlGameRepository,
    season: u16,
    scope: Scope,
) -> Result<Vec<GameSchedule>> {
    let (selection, first, second) = match scope {
        Scope::HeadToHead([first, second]) => (
            "((g.away_team_id=?2 AND g.home_team_id=?3) OR (g.away_team_id=?3 AND g.home_team_id=?2))",
            first,
            second,
        ),
        Scope::HomePark { team, stadium } => {
            ("(g.home_team_id=?2 AND g.stadium_id=?3)", team, stadium)
        }
    };
    let mut statement = conn.prepare(&format!(
        "SELECT g.id AS game_id,g.season,g.round_seq,g.seq,g.planned_date,g.away_team_id,
                g.home_team_id AS game_home_team_id,a.name AS away_team_name,h.name AS home_team_name,
                g.game_type,g.stadium_id,st.*,COALESCE(l.max_inning,12) AS max_inning,
                COALESCE(l.base_four_seam_speed,40.833) AS base_four_seam_speed
         FROM game g JOIN team a ON a.id=g.away_team_id JOIN team h ON h.id=g.home_team_id
         LEFT JOIN stadium st ON st.id=g.stadium_id LEFT JOIN league l ON l.id=a.league_id
         WHERE g.season=?1 AND g.game_type='Regular' AND g.actual_date>'1900-01-01'
           AND {selection}
         ORDER BY g.planned_date,g.seq,g.id",
    ))?;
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
    match scope {
        Scope::HeadToHead([first, second]) => {
            ensure!(
                !games.is_empty(),
                "no completed regular-season matchups in {season} for teams {first} and {second}"
            );
            ensure!(
                games.iter().any(|g| g.home_team.id == first)
                    && games.iter().any(|g| g.home_team.id == second),
                "the selected season must contain completed matchups hosted by both clubs"
            );
        }
        Scope::HomePark { team, stadium } => ensure!(
            !games.is_empty(),
            "team {team} has no completed regular-season home games at stadium {stadium} in {season}"
        ),
    }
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

#[derive(Clone, Copy, Default)]
struct HomeTotals {
    games: u64,
    own: BattingLine,
    allowed: BattingLine,
}

impl HomeTotals {
    fn record(&mut self, [away, home]: [BattingLine; 2]) {
        self.games += 1;
        self.own.add(home);
        self.allowed.add(away);
    }

    fn add(&mut self, other: Self) {
        self.games += other.games;
        self.own.add(other.own);
        self.allowed.add(other.allowed);
    }
}

fn home_conditions(conditions: &[Condition], totals: &[HomeTotals]) -> Vec<Value> {
    conditions
        .iter()
        .zip(totals)
        .map(|(condition, line)| {
            json!({
                "condition": condition,
                "games": line.games,
                "own": line.own.report(line.games),
                "allowed": line.allowed.report(line.games),
            })
        })
        .collect()
}

fn home_summary(
    team: u16,
    stadium: u16,
    club_names: &BTreeMap<u16, &str>,
    conditions: &[Condition],
    opponents: BTreeMap<u16, Vec<HomeTotals>>,
) -> Value {
    let mut all = vec![HomeTotals::default(); conditions.len()];
    let by_opponent: Vec<_> = opponents
        .into_iter()
        .map(|(id, totals)| {
            for (total, opponent) in all.iter_mut().zip(&totals) {
                total.add(*opponent);
            }
            json!({
                "opponent_id": id,
                "opponent_name": club_names[&id],
                "conditions": home_conditions(conditions, &totals),
            })
        })
        .collect();
    json!({
        "team_id": team,
        "team_name": club_names[&team],
        "stadium_id": stadium,
        "total": home_conditions(conditions, &all),
        "by_opponent": by_opponent,
    })
}

fn run(args: Args) -> Result<Value> {
    let scope = Scope::from_args(&args)?;
    let mut conditions = STANDARD_CONDITIONS.to_vec();
    if args.include_height_only {
        conditions.push(Condition::HeightOnly);
    }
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
    let games = load_schedule(&conn, &repo, args.season, scope)?;
    let parks: BTreeMap<_, _> = games
        .iter()
        .map(|game| (game.stadium.id, &game.stadium))
        .collect();
    ensure!(
        !matches!(scope, Scope::HeadToHead(_)) || parks.len() >= 2,
        "the selected matchups must span at least two saved stadiums"
    );
    let pregame = SqlGameRepository::replay_pregame(&conn, &games)?;
    let settings = repo.replay_simulation_settings()?;
    conn.execute_batch("COMMIT;")?;

    let trials: Vec<_> = conditions
        .iter()
        .map(|condition| {
            parks
                .iter()
                .map(|(&id, original)| (id, condition.stadium(original, &reference)))
                .collect::<BTreeMap<_, _>>()
        })
        .collect();
    let mut pooled: Vec<BTreeMap<u16, VenueTotals>> =
        (0..conditions.len()).map(|_| BTreeMap::new()).collect();
    let mut seed_results = vec![Vec::new(); conditions.len()];
    let mut home_opponents = BTreeMap::<u16, Vec<HomeTotals>>::new();
    for seed in args.seeds {
        let mut seeded_settings = settings.clone();
        seeded_settings.scheduled_game_seed = Some(seed);
        let simulation = ScheduledGameSimulation::new(seeded_settings)?;
        for (i, condition) in conditions.iter().enumerate() {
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
                if matches!(scope, Scope::HomePark { .. }) {
                    home_opponents
                        .entry(game.away_team.id)
                        .or_insert_with(|| vec![HomeTotals::default(); conditions.len()])[i]
                        .record(lines);
                }
            }
            let venues: Vec<_> = by_venue
                .iter()
                .map(|(&id, counts)| counts.report(&trials[i][&id]))
                .collect();
            seed_results[i].push(json!({"master_seed": seed.to_string(), "venues": venues}));
            eprintln!("{condition:?}, seed {seed}: {} games complete", games.len());
        }
    }
    let condition_reports: Vec<_> = conditions
        .iter()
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
    let club_names: BTreeMap<_, _> = games
        .iter()
        .flat_map(|game| [&game.away_team, &game.home_team])
        .map(|team| (team.id, team.name.as_ref()))
        .collect();
    let mut report = json!({
        "season": args.season,
        "teams": club_names,
        "games_per_condition_per_seed": games.len(),
        "fixtures": fixtures,
        "reference_stadium": reference,
        "engine_source_sha256": ENGINE,
        "schedule_and_rosters_sha256": sha(&serde_json::to_vec(&games)?),
        "conditions": condition_reports,
    });
    if let Scope::HomePark { team, stadium } = scope {
        report["home_team_comparison"] =
            home_summary(team, stadium, &club_names, &conditions, home_opponents);
    }
    Ok(report)
}

fn main() -> Result<()> {
    let args = Args::parse();
    I18nManager::init("en-US");
    println!("{}", serde_json::to_string_pretty(&run(args)?)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_either_a_head_to_head_pair_or_a_home_club_and_stadium() {
        let parse = |extra: &[&str]| {
            Args::try_parse_from(
                [
                    "fence_comparison",
                    "--season",
                    "2056",
                    "--reference-stadium",
                    "7",
                ]
                .into_iter()
                .chain(extra.iter().copied()),
            )
        };
        let pair = parse(&["--teams", "2", "1"]).unwrap();
        assert!(matches!(
            Scope::from_args(&pair).unwrap(),
            Scope::HeadToHead([2, 1])
        ));
        let home = parse(&["--home-team", "1", "--home-stadium", "2"]).unwrap();
        assert!(matches!(
            Scope::from_args(&home).unwrap(),
            Scope::HomePark {
                team: 1,
                stadium: 2
            }
        ));
        assert!(!home.include_height_only);
        let height_only = parse(&[
            "--home-team",
            "1",
            "--home-stadium",
            "2",
            "--include-height-only",
        ])
        .unwrap();
        assert!(height_only.include_height_only);
        assert!(parse(&[]).is_err());
        assert!(parse(&["--home-team", "1"]).is_err());
        assert!(parse(&["--home-stadium", "2"]).is_err());
        assert!(
            parse(&[
                "--teams",
                "2",
                "1",
                "--home-team",
                "1",
                "--home-stadium",
                "2"
            ])
            .is_err()
        );
    }

    #[test]
    fn home_comparison_preserves_batting_direction_and_pools_counts_by_condition() {
        let conditions = [
            Condition::Current,
            Condition::CommonShape,
            Condition::CommonShapeAndHeight,
            Condition::HeightOnly,
        ];
        let mut first = vec![HomeTotals::default(); conditions.len()];
        first[0].record([BattingLine { pa: 30, hr: 3 }, BattingLine { pa: 40, hr: 1 }]);
        first[1].record([BattingLine { pa: 32, hr: 2 }, BattingLine { pa: 42, hr: 3 }]);
        first[3].record([BattingLine { pa: 35, hr: 1 }, BattingLine { pa: 37, hr: 2 }]);
        let mut second = vec![HomeTotals::default(); conditions.len()];
        second[0].record([BattingLine { pa: 50, hr: 4 }, BattingLine { pa: 30, hr: 2 }]);
        second[1].record([BattingLine { pa: 51, hr: 1 }, BattingLine { pa: 31, hr: 4 }]);
        second[3].record([BattingLine { pa: 52, hr: 4 }, BattingLine { pa: 29, hr: 6 }]);
        let names = BTreeMap::from([(1, "Kawasaki"), (2, "Sendai"), (3, "Tokyo")]);
        let opponents = BTreeMap::from([(2, first), (3, second)]);

        let result = home_summary(1, 2, &names, &conditions, opponents);
        let total = &result["total"];
        assert_eq!(total[0]["games"], 2);
        assert_eq!(total[0]["own"]["home_runs"], 3);
        assert_eq!(total[0]["allowed"]["home_runs"], 7);
        assert_eq!(total[0]["own"]["home_run_rate"], json!(3.0 / 70.0));
        assert_eq!(total[1]["condition"], "common_shape");
        assert_eq!(total[1]["own"]["home_runs"], 7);
        assert_eq!(total[1]["allowed"]["home_runs"], 3);
        assert_eq!(total[3]["condition"], "height_only");
        assert_eq!(total[3]["games"], 2);
        assert_eq!(total[3]["own"]["home_runs"], 8);
        assert_eq!(total[3]["allowed"]["home_runs"], 5);
        let sendai = &result["by_opponent"][0];
        assert_eq!(sendai["opponent_name"], "Sendai");
        assert_eq!(sendai["conditions"][0]["games"], 1);
        assert_eq!(sendai["conditions"][0]["own"]["home_runs"], 1);
        assert_eq!(sendai["conditions"][0]["allowed"]["home_runs"], 3);
        assert_eq!(sendai["conditions"][3]["own"]["home_runs"], 2);
        assert_eq!(sendai["conditions"][3]["allowed"]["home_runs"], 1);
    }
}
