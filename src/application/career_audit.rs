//! Seeded pre-selection cohorts. Never opens a league or advances the game cursor.
pub use crate::domain::development::wear::WearPolicy;
use crate::domain::{
    development::{
        Career, Load, Origin,
        Skill::{self, *},
        aptitude::Traits,
    },
    player_factory::{compress_generated_swing_speed, draft_distribution},
    random_provider::{RandomProvider, RealRng},
    shared::prob::NormalParam,
};
use anyhow::{Result, ensure};
use serde::Serialize;

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Settings {
    pub seed: u64,
    pub players: u32,
    pub years: u8,
    pub pitches: u32,
    pub pitcher_games: u16,
    pub fielder_games: u16,
}

#[derive(Clone)]
pub struct Path {
    pub id: u32,
    pub origin: &'static str,
    pub role: &'static str,
    pub skill: &'static str,
    pub unit: &'static str,
    pub entry_age: u8,
    pub ceiling: f64,
    pub direction: f64,
    pub sd: f64,
    pub values: Vec<f64>,
}

struct Attribute {
    skill: Skill,
    label: &'static str,
    unit: &'static str,
    factor: f64,
    param: NormalParam,
}

fn attributes() -> Result<Vec<Attribute>> {
    let db = rusqlite::Connection::open_in_memory()?;
    db.execute_batch(include_str!("../../migrations/ddl/normal_param_table.sql"))?;
    db.execute_batch(include_str!("../../migrations/dml/normal_param_sample.sql"))?;
    let mut result = Vec::new();
    for (skill, group, key, unit, factor) in [
        (Speed, "running_skills", "running_speed", "m/s", 1.),
        (Throw, "fielder_info", "throw_speed", "m/s", 1.),
        (Reaction, "fielder_info", "reaction", "ms", 1000.),
        (Power, "batter_info", "swing_speed", "m/s", 1.),
        (BatControl, "batter_info", "bat_control", "rating", 1.),
        (Eye, "batter_info", "batting_eye", "rating", 1.),
        (Velocity, "pitcher_info", "velocity", "km/h", 3.6),
        (Command, "pitcher_info", "control", "rating", 1.),
        (Stamina, "pitcher_info", "stamina", "rating", 1.),
    ] {
        let param = db.query_row(
            "SELECT mean,std_dev,skew,coefficient,offset FROM normal_param
            WHERE category1='player' AND category2=? AND name=?",
            [group, key],
            |r| {
                Ok(NormalParam {
                    mean: r.get(0)?,
                    std_dev: r.get(1)?,
                    skew: r.get(2)?,
                    coefficient: r.get(3)?,
                    offset: r.get(4)?,
                })
            },
        )?;
        let label = if matches!(skill, Speed) { "speed" } else { key };
        result.push(Attribute {
            skill,
            label,
            unit,
            factor,
            param,
        });
    }
    Ok(result)
}

impl Settings {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            (6..=100_000).contains(&self.players),
            "players must be 6..100000"
        );
        ensure!((1..=40).contains(&self.years), "years must be 1..40");
        ensure!(
            self.pitcher_games <= 180 && self.fielder_games <= 180 && self.pitches <= 10_000,
            "use at most 180 games and 10000 pitches per year"
        );
        ensure!(
            (self.pitcher_games == 0) == (self.pitches == 0)
                && self.pitches >= u32::from(self.pitcher_games),
            "pitching games and pitches must both be zero or at least one pitch per appearance"
        );
        Ok(())
    }
    fn load(&self, pitcher: bool) -> Load {
        if pitcher {
            Load {
                games: self.pitcher_games.into(),
                pitches: self.pitches.into(),
                ..Load::default()
            }
        } else {
            let games = f64::from(self.fielder_games);
            let share = games / 143.;
            Load {
                games,
                batting: 2. * share,
                fielding: 32. * share,
                running: 5. * share,
                ..Load::default()
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Schedule {
    Standard,
    Light,
    Heavy,
    Early,
    Veteran,
    Rest,
}

impl Schedule {
    fn annual(self, base: Settings, entry: u8, year: u8) -> Settings {
        let heavy = Settings {
            pitches: 3400,
            pitcher_games: 32,
            fielder_games: 143,
            ..base
        };
        match self {
            Self::Light => Settings {
                pitches: 600,
                pitcher_games: 10,
                fielder_games: 35,
                ..base
            },
            Self::Heavy => heavy,
            Self::Early | Self::Rest if year <= 5 => heavy,
            Self::Veteran if (31..=35).contains(&(entry + year - 1)) => heavy,
            Self::Rest if (6..=7).contains(&year) => Settings {
                pitches: 0,
                pitcher_games: 0,
                fielder_games: 0,
                ..base
            },
            _ => base,
        }
    }
}

/// Emit six complete ability paths per player, including entry (year zero).
pub fn simulate(settings: Settings, mut emit: impl FnMut(Path) -> Result<()>) -> Result<()> {
    simulate_cases(
        settings,
        &[(WearPolicy::LIVE, Schedule::Standard)],
        |_, p, _| emit(p.clone()),
    )
}

/// Generate each player once. Start all scenarios from exactly the same unadvanced profile.
pub fn simulate_cases(
    settings: Settings,
    cases: &[(WearPolicy, Schedule)],
    mut emit: impl FnMut(usize, &Path, &[(f64, f64)]) -> Result<()>,
) -> Result<()> {
    settings.validate()?;
    ensure!(
        !cases.is_empty() && cases.iter().all(|(p, _)| p.valid()),
        "invalid wear comparison"
    );
    let attributes = attributes()?;
    for index in 0..settings.players {
        let seed = settings
            .seed
            .wrapping_add(u64::from(index).wrapping_mul(0x9e3779b97f4a7c15));
        let mut rng = RealRng::from_seed(seed);
        let pitcher = index % 2 == 0;
        let (origin, name, age) = match (index / 2) % 3 {
            0 => (Origin::HighSchool, "HighSchool", 18),
            1 => (Origin::University, "University", 22),
            _ => (Origin::Corporate, "Corporate", rng.gen_range(23, 28) as u8),
        };
        let mut career = Career::new(origin, f64::from(age) + rng.random(), || rng.random());
        let traits = Traits::new(seed ^ 0xbd659a84d87c5af2);
        career.apply_traits(traits);
        let mut paths = Vec::with_capacity(6);
        for a in &attributes {
            match a.skill {
                Velocity | Command | Stamina if !pitcher => continue,
                Power | BatControl | Eye if pitcher => continue,
                _ => {}
            }
            let mut raw = rng.normal(a.param);
            if matches!(a.skill, Power) {
                raw = compress_generated_swing_speed(raw);
            }
            let scale = draft_distribution(a.param);
            let cap = career.draft_ceiling(traits, a.skill, raw, scale);
            paths.push((
                a.skill,
                a.factor,
                Path {
                    id: index + 1,
                    origin: name,
                    role: if pitcher { "pitcher" } else { "fielder" },
                    skill: a.label,
                    unit: a.unit,
                    entry_age: age,
                    ceiling: cap * a.factor,
                    direction: a.skill.direction(),
                    sd: scale.1 * a.factor,
                    values: Vec::with_capacity(usize::from(settings.years) + 1),
                },
            ));
        }
        let mut states = Vec::with_capacity(usize::from(settings.years) + 1);
        for (index, &(policy, schedule)) in cases.iter().enumerate() {
            let mut current = career;
            states.clear();
            for (_, _, path) in &mut paths {
                path.values.clear();
            }
            for year in 0..=settings.years {
                if year > 0 {
                    current.advance_with_policy(
                        schedule.annual(settings, age, year).load(pitcher),
                        pitcher,
                        policy,
                    );
                }
                states.push(current.wear_state());
                for (skill, factor, path) in &mut paths {
                    let value = path.ceiling - path.direction * current.deficit(*skill) * *factor;
                    ensure!(
                        value.is_finite(),
                        "invalid {} for sample {}",
                        path.skill,
                        path.id
                    );
                    path.values.push(value);
                }
            }
            for (_, _, path) in &mut paths {
                emit(index, path, &states)?;
            }
        }
    }
    Ok(())
}
