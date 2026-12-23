//! Run matched, synthetic careers without a save file or pitch simulation.
use anyhow::{Result, ensure};
use clap::Parser;
use saberbb::application::career_audit::{Path, Settings, simulate};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, BufWriter, Write},
    path::PathBuf,
};

#[derive(Parser)]
#[command(about = "Simulate player development only, with fixed annual workloads")]
struct Args {
    #[arg(long, default_value_t = 12000)]
    players: u32,
    #[arg(long, default_value_t = 25)]
    years: u8,
    #[arg(long, default_value_t = 527)]
    seed: u64,
    #[arg(long, default_value_t = 2400)]
    pitches: u32,
    #[arg(long, default_value_t = 26)]
    pitcher_games: u16,
    #[arg(long, default_value_t = 125)]
    fielder_games: u16,
    /// JSON summary. Defaults to stdout.
    #[arg(long)]
    output: Option<PathBuf>,
    /// One row per simulated player and ability including every annual value.
    #[arg(long)]
    csv_output: Option<PathBuf>,
}

#[derive(Default)]
struct Group {
    ages: BTreeMap<u8, Vec<f64>>,
    peaks: Vec<f64>,
    gains: Vec<f64>,
    declines: Vec<f64>,
    remaining: Vec<f64>,
    closed: Vec<f64>,
    first: usize,
    last: usize,
    near: usize,
    reached: usize,
    unit: &'static str,
}

#[derive(Serialize)]
struct Summary {
    n: usize,
    mean: f64,
    p10: f64,
    median: f64,
    p90: f64,
}
fn summary(mut data: Vec<f64>) -> Option<Summary> {
    if data.is_empty() {
        return None;
    }
    data.sort_unstable_by(f64::total_cmp);
    let n = data.len();
    let q = |p: f64| {
        let x = p * (n - 1) as f64;
        let lo = data[x.floor() as usize];
        lo + (data[x.ceil() as usize] - lo) * x.fract()
    };
    Some(Summary {
        n,
        mean: data.iter().sum::<f64>() / n as f64,
        p10: q(0.1),
        median: q(0.5),
        p90: q(0.9),
    })
}

impl Group {
    fn add(&mut self, path: &Path) -> usize {
        self.unit = path.unit;
        let mut best = 0;
        for (year, &v) in path.values.iter().enumerate() {
            self.ages
                .entry(path.entry_age + year as u8)
                .or_default()
                .push(v);
            if (v - path.values[best]) * path.direction > 0. {
                best = year;
            }
        }
        let peak = path.values[best];
        let gap = (path.ceiling - peak) * path.direction;
        self.first += usize::from(best == 0);
        self.last += usize::from(best + 1 == path.values.len());
        self.peaks.push(f64::from(path.entry_age) + best as f64);
        self.gains.push((peak - path.values[0]) * path.direction);
        self.remaining.push(gap);
        let initial_gap = (path.ceiling - path.values[0]) * path.direction;
        if initial_gap >= 0.05 * path.sd {
            self.closed.push(1. - gap / initial_gap);
        }
        self.near += usize::from(gap <= 0.1 * path.sd);
        self.reached += usize::from(gap <= 1e-9);
        if let Some(&later) = path.values.get(best + 5) {
            self.declines.push((peak - later) * path.direction);
        }
        best
    }
    fn report(self) -> Value {
        let n = self.peaks.len();
        let mut histogram = BTreeMap::<u8, usize>::new();
        for &age in &self.peaks {
            *histogram.entry(age as u8).or_default() += 1;
        }
        let ages: BTreeMap<_, _> = self
            .ages
            .into_iter()
            .map(|(age, v)| (age, summary(v)))
            .collect();
        json!({
            "unit":self.unit,"n":n,"by_age":ages,"peak_age":summary(self.peaks),
            "peak_age_counts":histogram,"peak_at_entry":self.first,"peak_at_end":self.last,
            "gain_to_peak":summary(self.gains),"loss_after_5_years":summary(self.declines),
            "gap_at_peak":summary(self.remaining),"within_0_1_sd_rate":self.near as f64/n as f64,
            "ceiling_reached_rate":self.reached as f64/n as f64,
            "fraction_of_initial_gap_closed":summary(self.closed)
        })
    }
}

fn audit(settings: Settings, mut csv: Option<&mut csv::Writer<File>>) -> Result<Value> {
    let mut groups = BTreeMap::<_, Group>::new();
    if let Some(w) = csv.as_deref_mut() {
        let mut header: Vec<String> = [
            "id",
            "role",
            "origin",
            "skill",
            "unit",
            "entry_age",
            "ceiling",
            "peak_age",
            "peak",
            "gap_at_peak",
            "loss_after_5_years",
        ]
        .map(String::from)
        .into();
        header.extend((0..=settings.years).map(|y| format!("year_{y}")));
        w.write_record(header)?;
    }
    simulate(settings, |path| {
        let key = (path.role, path.origin, path.skill);
        let best = groups.entry(key).or_default().add(&path);
        if let Some(w) = csv.as_deref_mut() {
            let peak = path.values[best];
            let loss = path
                .values
                .get(best + 5)
                .map(|v| ((peak - v) * path.direction).to_string())
                .unwrap_or_default();
            let fields = [
                path.id.to_string(),
                path.role.into(),
                path.origin.into(),
                path.skill.into(),
                path.unit.into(),
                path.entry_age.to_string(),
                path.ceiling.to_string(),
                (path.entry_age + best as u8).to_string(),
                peak.to_string(),
                ((path.ceiling - peak) * path.direction).to_string(),
                loss,
            ];
            w.write_record(
                fields
                    .into_iter()
                    .chain(path.values.iter().map(ToString::to_string)),
            )?;
        }
        Ok(())
    })?;
    let mut cohorts = json!({});
    for ((role, origin, skill), group) in groups {
        cohorts[role][origin][skill] = group.report();
    }
    Ok(
        json!({"settings":settings,"scope":"Synthetic pre-draft cohorts, fixed usage, no retirement or games. Reaction time is lower-is-better.","cohorts":cohorts}),
    )
}

fn run(args: Args) -> Result<()> {
    let settings = Settings {
        players: args.players,
        years: args.years,
        seed: args.seed,
        pitches: args.pitches,
        pitcher_games: args.pitcher_games,
        fielder_games: args.fielder_games,
    };
    settings.validate()?;
    // New files only: never overwrite the user's database, even via a link.
    for path in args.output.iter().chain(args.csv_output.iter()) {
        ensure!(
            !path.try_exists()?,
            "Output already exists: {}",
            path.display()
        );
    }
    ensure!(
        args.output.is_none() || args.output != args.csv_output,
        "Use distinct output files"
    );
    let mut csv = if let Some(path) = args.csv_output {
        let mut file = File::create_new(path)?;
        file.write_all(&[0xef, 0xbb, 0xbf])?;
        Some(csv::Writer::from_writer(file))
    } else {
        None
    };
    let result = audit(settings, csv.as_mut())?;
    if let Some(mut w) = csv {
        w.flush()?;
    }
    let mut out: Box<dyn Write> = match args.output {
        Some(path) => Box::new(BufWriter::new(File::create_new(path)?)),
        None => Box::new(io::stdout().lock()),
    };
    serde_json::to_writer_pretty(&mut out, &result)?;
    writeln!(out)?;
    out.flush()?;
    Ok(())
}
fn main() -> Result<()> {
    run(Args::parse())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn settings() -> Settings {
        Settings {
            players: 60,
            years: 25,
            seed: 527,
            pitches: 2400,
            pitcher_games: 26,
            fielder_games: 125,
        }
    }
    #[test]
    fn matched_cohorts_reproduce_and_respond_to_load() -> Result<()> {
        let s = settings();
        let a = audit(s, None)?;
        assert_eq!(a, audit(s, None)?);
        let b = audit(
            Settings {
                pitches: 0,
                pitcher_games: 0,
                ..s
            },
            None,
        )?;
        assert_eq!(a["cohorts"]["fielder"], b["cohorts"]["fielder"]);
        let pitching = |v: &Value| v["cohorts"]["pitcher"]["HighSchool"]["control"].clone();
        assert_eq!(pitching(&a)["by_age"]["18"]["n"], 10);
        assert_eq!(pitching(&a)["by_age"]["18"], pitching(&b)["by_age"]["18"]);
        assert_ne!(pitching(&a)["by_age"]["22"], pitching(&b)["by_age"]["22"]);
        assert_eq!(pitching(&a)["by_age"]["43"]["n"], 10);
        let mut paths = 0;
        simulate(s, |p| {
            paths += 1;
            assert!(
                p.values
                    .iter()
                    .all(|x| (p.ceiling - x) * p.direction >= -1e-9)
            );
            Ok(())
        })?;
        assert_eq!(paths, 360);
        Ok(())
    }
    #[test]
    fn reaction_uses_earliest_minimum_and_requires_five_followup_years() {
        let mut g = Group::default();
        let mut p = Path {
            id: 1,
            origin: "University",
            role: "fielder",
            skill: "reaction",
            unit: "ms",
            entry_age: 22,
            direction: -1.,
            ceiling: 400.,
            sd: 50.,
            values: vec![450., 404., 404., 430.],
        };
        assert_eq!(g.add(&p), 1);
        assert_eq!(g.near, 1);
        assert!(g.declines.is_empty());
        p.values.extend([425., 431., 441.]);
        g.add(&p);
        assert_eq!(g.declines, vec![37.]);
        assert_eq!(g.gains[0], 46.);
        assert!((g.closed[0] - 0.92).abs() < 1e-10);
    }
}
