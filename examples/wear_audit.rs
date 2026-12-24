//! Compare annual wear policies and workload histories on matched careers.
use anyhow::{Result, ensure};
use clap::Parser;
use saberbb::application::career_audit::{Path, Schedule, Settings, WearPolicy, simulate_cases};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, BufWriter, Write},
    path::PathBuf,
};

#[derive(Parser)]
#[command(about = "Compare recoverable and permanent wear on identical synthetic careers")]
struct Args {
    #[arg(long, default_value_t = 12000)]
    players: u32,
    #[arg(long, default_value_t = 527)]
    seed: u64,
    #[arg(long, default_value_t = 25)]
    years: u8,
    /// Additional policy: retention,normal,overload,permanent
    #[arg(long, value_delimiter = ',', value_name = "R,N,O,P")]
    custom: Option<Vec<f64>>,
    /// Write a new UTF-8 JSON file instead of stdout.
    #[arg(long)]
    output: Option<PathBuf>,
}

const SCHEDULES: [Schedule; 6] = [
    Schedule::Standard,
    Schedule::Light,
    Schedule::Heavy,
    Schedule::Early,
    Schedule::Veteran,
    Schedule::Rest,
];

#[derive(Default)]
struct Stats {
    peak_ages: Vec<f64>,
    gains: Vec<f64>,
    closed: Vec<f64>,
    entry_peaks: usize,
    last_peaks: usize,
    annual: Vec<f64>,
    unit: &'static str,
}

fn median(v: &mut [f64]) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    v.sort_unstable_by(f64::total_cmp);
    Some((v[(v.len() - 1) / 2] + v[v.len() / 2]) / 2.)
}

impl Stats {
    fn add(&mut self, p: &Path) {
        self.unit = p.unit;
        let mut best = 0;
        self.annual.resize(p.values.len(), 0.);
        for (year, &x) in p.values.iter().enumerate() {
            self.annual[year] += x;
            if (x - p.values[best]) * p.direction > 0. {
                best = year;
            }
        }
        let gain = (p.values[best] - p.values[0]) * p.direction;
        let room = (p.ceiling - p.values[0]) * p.direction;
        if room >= 0.05 * p.sd {
            self.closed.push(gain / room);
        }
        self.gains.push(gain);
        self.entry_peaks += usize::from(best == 0);
        self.last_peaks += usize::from(best + 1 == p.values.len());
        self.peak_ages.push(f64::from(p.entry_age) + best as f64);
    }

    fn finish(mut self) -> Value {
        let n = self.gains.len();
        for x in &mut self.annual {
            *x /= n as f64;
        }
        json!({"unit":self.unit,"n":n,"annual_mean":self.annual,
          "peak_age_median":median(&mut self.peak_ages),"gain_median":median(&mut self.gains),
          "peak_at_entry":self.entry_peaks,"peak_at_end":self.last_peaks,
          "fraction_closed_median":median(&mut self.closed),"fraction_closed_n":self.closed.len()})
    }
}

#[derive(Default)]
struct Cohort {
    n: usize,
    wear: Vec<f64>,
    permanent: Vec<f64>,
    damaged: Vec<usize>,
    skills: BTreeMap<&'static str, Stats>,
}

impl Cohort {
    fn record(&mut self, states: &[(f64, f64)]) {
        self.n += 1;
        self.wear.resize(states.len(), 0.);
        self.permanent.resize(states.len(), 0.);
        self.damaged.resize(states.len(), 0);
        for (i, &(wear, permanent)) in states.iter().enumerate() {
            self.wear[i] += wear;
            self.permanent[i] += permanent;
            self.damaged[i] += usize::from(permanent > 0.);
        }
    }
    fn finish(mut self) -> Value {
        for x in self.wear.iter_mut().chain(&mut self.permanent) {
            *x /= self.n as f64;
        }
        let skills: BTreeMap<_, _> = self
            .skills
            .into_iter()
            .map(|(key, v)| (key, v.finish()))
            .collect();
        json!({"n":self.n,"mean_wear":self.wear,"mean_permanent":self.permanent,
               "players_with_permanent":self.damaged,"skills":skills})
    }
}

fn report(args: &Args) -> Result<Value> {
    ensure!(
        args.years >= 18,
        "at least 18 years required to include ages 31 through 35"
    );
    let settings = Settings {
        players: args.players,
        seed: args.seed,
        years: args.years,
        pitches: 2400,
        pitcher_games: 26,
        fielder_games: 125,
    };
    let mut policies = vec![
        ("legacy", WearPolicy::LEGACY),
        ("A", WearPolicy::A),
        ("B", WearPolicy::B),
        ("C", WearPolicy::C),
        ("live", WearPolicy::LIVE),
    ];
    if let Some(params) = &args.custom {
        let &[retention, normal, overload, permanent] = params.as_slice() else {
            anyhow::bail!("--custom expects retention,normal,overload,permanent")
        };
        let policy = WearPolicy {
            retention,
            normal,
            overload,
            permanent,
        };
        ensure!(
            policy.valid(),
            "coefficients must be in [0,1] with retention below 1"
        );
        policies.push(("custom", policy));
    }
    let cases: Vec<_> = policies
        .iter()
        .flat_map(|&(_, policy)| SCHEDULES.map(|s| (policy, s)))
        .collect();
    let mut groups = BTreeMap::<_, Cohort>::new();
    simulate_cases(settings, &cases, |i, p, states| {
        let cohort = groups.entry((i, p.role, p.origin)).or_default();
        // Each simulated player contributes one speed series, regardless of role.
        if p.skill == "speed" {
            cohort.record(states);
        }
        cohort.skills.entry(p.skill).or_default().add(p);
        Ok(())
    })?;
    let mut result = json!({"standard":settings,"live":WearPolicy::LIVE,
        "scope":"Matched pre-selection cohorts. Annual arrays start at entry (index 0). No games, injuries or retirements.",
        "schedules":{"light":[600,10,35],"standard":[2400,26,125],"heavy":[3400,32,143],
          "early":"heavy in years 1-5, then standard",
          "veteran":"heavy at season-start ages 31-35, otherwise standard",
          "rest":"heavy in years 1-5, practice only in years 6-7, then standard"},
        "load_columns":["pitches","pitcher_games","fielder_games"]});
    for &(name, policy) in &policies {
        result["policies"][name]["coefficients"] = json!(policy);
    }
    for ((i, role, origin), cohort) in groups {
        let model = policies[i / SCHEDULES.len()].0;
        let schedule = serde_json::to_value(cases[i].1)?;
        result["policies"][model]["scenarios"][schedule.as_str().unwrap()][role][origin] =
            cohort.finish();
    }
    Ok(result)
}

fn main() -> Result<()> {
    let args = Args::parse();
    if let Some(path) = &args.output {
        ensure!(
            !path.try_exists()?,
            "Output already exists: {}",
            path.display()
        );
    }
    let data = report(&args)?;
    let mut out: Box<dyn Write> = match args.output {
        Some(path) => Box::new(BufWriter::new(File::create_new(path)?)),
        None => Box::new(io::stdout().lock()),
    };
    serde_json::to_writer_pretty(&mut out, &data)?;
    writeln!(out)?;
    out.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matched_profiles_and_windows() -> Result<()> {
        let args = Args::parse_from([
            "wear_audit",
            "--players",
            "120",
            "--custom",
            "0.50,0.005,0.20,0.035",
        ]);
        let result = report(&args)?;
        let policies = &result["policies"];
        assert_eq!(policies["custom"], policies["B"]);
        for policy in policies.as_object().unwrap().values() {
            let groups = &policy["scenarios"];
            let cohort = |name: &str| &groups[name]["pitcher"]["HighSchool"];
            let values = |name: &str| {
                cohort(name)["skills"]["velocity"]["annual_mean"]
                    .as_array()
                    .unwrap()
            };
            assert_eq!(cohort("rest")["n"], 20);
            assert_eq!(values("heavy").len(), 26);
            assert_eq!(&values("rest")[..6], &values("heavy")[..6]);
            assert_eq!(&values("early")[..6], &values("rest")[..6]);
            assert_eq!(&values("veteran")[..14], &values("standard")[..14]);
            assert_ne!(values("veteran")[14], values("standard")[14]);
            assert_eq!(
                cohort("rest")["mean_permanent"][5],
                cohort("rest")["mean_permanent"][7]
            );
            assert!(
                cohort("rest")["mean_wear"][7].as_f64().unwrap()
                    < cohort("rest")["mean_wear"][5].as_f64().unwrap()
            );
            for name in ["light", "standard", "heavy", "early", "veteran", "rest"] {
                assert_eq!(
                    values(name)[0],
                    policies["legacy"]["scenarios"]["standard"]["pitcher"]["HighSchool"]["skills"]
                        ["velocity"]["annual_mean"][0]
                );
            }
        }
        Ok(())
    }

    #[test]
    fn invalid_comparisons_are_rejected() {
        for args in [
            ["--custom", "0.2,0.1"],
            ["--custom", "1,0,0,0"],
            ["--custom", "0.5,NaN,0,0"],
            ["--years", "17"],
        ] {
            assert!(report(&Args::parse_from(["audit", args[0], args[1]])).is_err());
        }
    }
}
