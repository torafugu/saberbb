//! Singles by batted-ball type, batter-relative direction and exit speed.

use super::{
    bip_audit::{band, is_bip},
    outfield_alignment::{PULL_EDGE_DEG, side},
};
use saberbb::domain::shared::{
    ball::TrajectoryType, game::BattingResult, game_stats::PlayerGameBatting,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::{AddAssign, Sub},
};

const SPEED_EDGES_MS: &[f64] = &[25.0, 35.0, 40.0, 45.0, 50.0];
pub(super) const HARD_LINER_SPEED_MS: std::ops::Range<f64> = 45.0..50.0;
const UNKNOWN: &str = "unknown";

type Cell = (&'static str, &'static str);
type SpeedCell = (Cell, String);

#[derive(Clone, Copy, Default)]
struct Outcomes {
    bip: u64,
    singles: u64,
    infield_singles: u64,
    outfield_singles: u64,
}

impl AddAssign for Outcomes {
    fn add_assign(&mut self, other: Self) {
        self.bip += other.bip;
        self.singles += other.singles;
        self.infield_singles += other.infield_singles;
        self.outfield_singles += other.outfield_singles;
    }
}

impl Sub for Outcomes {
    type Output = Self;
    fn sub(self, other: Self) -> Self {
        Self {
            bip: self.bip - other.bip,
            singles: self.singles - other.singles,
            infield_singles: self.infield_singles - other.infield_singles,
            outfield_singles: self.outfield_singles - other.outfield_singles,
        }
    }
}

fn rate(count: f64, total: u64) -> Option<f64> {
    (total > 0).then(|| count / total as f64)
}

impl Outcomes {
    fn report(self) -> Value {
        json!({
            "balls_in_play": self.bip,
            "singles": self.singles,
            "single_rate": rate(self.singles as f64, self.bip),
            "infield_singles": self.infield_singles,
            "outfield_singles": self.outfield_singles,
            "singles_without_fielder_group": self.singles - self.infield_singles - self.outfield_singles,
        })
    }
}

#[derive(Default)]
struct Profile {
    total: Outcomes,
    by_cell: BTreeMap<Cell, Outcomes>,
    by_speed_cell: BTreeMap<SpeedCell, Outcomes>,
}

impl Profile {
    fn observe(&mut self, cell: Cell, speed: &str, result: Outcomes) {
        self.total += result;
        *self.by_cell.entry(cell).or_default() += result;
        *self
            .by_speed_cell
            .entry((cell, speed.to_owned()))
            .or_default() += result;
    }

    fn merge(&mut self, other: Self) {
        self.total += other.total;
        for (key, counts) in other.by_cell {
            *self.by_cell.entry(key).or_default() += counts;
        }
        for (key, counts) in other.by_speed_cell {
            *self.by_speed_cell.entry(key).or_default() += counts;
        }
    }
}

fn launch_cell(batting: &PlayerGameBatting) -> Cell {
    let ball = &batting.ball;
    let kind = if ball.launch_speed.is_finite()
        && ball.launch_speed > 0.0
        && ball.launch_angle.is_finite()
        && ball.spin_rate.is_finite()
        && ball.spin_angle.is_finite()
    {
        match ball.trajectory() {
            TrajectoryType::Grounder => "grounder",
            TrajectoryType::Liner => "liner",
            TrajectoryType::Fly => "fly",
            TrajectoryType::PopUp => "popup",
            TrajectoryType::NA => UNKNOWN,
        }
    } else {
        UNKNOWN
    };
    let direction = batting
        .hla_handedness_sign
        .filter(|&h| (h == 1.0 || h == -1.0) && batting.hla_model_version == Some(2))
        .map_or(UNKNOWN, |h| side(-h * batting.final_hla_deg));
    (kind, direction)
}

pub(super) fn is_center_hard_liner(batting: &PlayerGameBatting) -> bool {
    is_bip(batting.result)
        && HARD_LINER_SPEED_MS.contains(&batting.ball.launch_speed)
        && launch_cell(batting) == ("liner", "middle")
}

fn known((kind, direction): Cell) -> bool {
    kind != UNKNOWN && direction != UNKNOWN
}

fn compare(matched: impl Iterator<Item = (Outcomes, Outcomes)>, total: Outcomes) -> Value {
    let mut batter = Outcomes::default();
    let mut reference = Outcomes::default();
    let mut expected = 0.0;
    for (sample, league_without_batter) in matched {
        if let Some(r) = rate(
            league_without_batter.singles as f64,
            league_without_batter.bip,
        ) {
            batter += sample;
            reference += league_without_batter;
            expected += sample.bip as f64 * r;
        }
    }
    let actual_rate = rate(batter.singles as f64, batter.bip);
    let reference_rate = rate(reference.singles as f64, reference.bip);
    let expected_rate = rate(expected, batter.bip);
    json!({
        "matched_batter": batter.report(),
        "matched_league_without_batter": reference.report(),
        "batter_bip_coverage": rate(batter.bip as f64, total.bip),
        "expected_singles_at_league_rates": expected_rate.map(|_| expected),
        "league_single_rate_weighted_by_batter_mix": expected_rate,
        "mix_difference": expected_rate.zip(reference_rate).map(|(b, r)| b - r),
        "within_cell_difference": actual_rate.zip(expected_rate).map(|(a, b)| a - b),
    })
}

fn describe_cell(
    kind: &str,
    direction: &str,
    sample: Outcomes,
    league: Outcomes,
    exclude_sample: bool,
) -> Value {
    let mut row = sample.report();
    row["trajectory"] = json!(kind);
    row["direction"] = json!(direction);
    if exclude_sample {
        let reference = league - sample;
        row["league_without_batter"] = reference.report();
        row["excess_singles"] = json!(
            rate(reference.singles as f64, reference.bip)
                .map(|reference_rate| sample.singles as f64 - sample.bip as f64 * reference_rate)
        );
    }
    row
}

fn profile_report(sample: &Profile, league: &Profile, tracked: bool, detailed: bool) -> Value {
    let mut report = json!({
        "total": sample.total.report(),
        "by_trajectory_and_direction": sample.by_cell.iter().map(|(&(kind, direction), &counts)| {
            describe_cell(kind, direction, counts, league.by_cell[&(kind, direction)], tracked)
        }).collect::<Vec<_>>(),
    });
    if tracked {
        report["league_without_batter"] = (league.total - sample.total).report();
        report["matched_trajectory_and_direction"] = compare(
            sample
                .by_cell
                .iter()
                .filter(|(key, _)| known(**key))
                .map(|(key, &counts)| (counts, league.by_cell[key] - counts)),
            sample.total,
        );
        report["matched_trajectory_direction_and_speed"] = compare(
            sample
                .by_speed_cell
                .iter()
                .filter(|((key, speed), _)| known(*key) && speed != UNKNOWN)
                .map(|(key, &counts)| (counts, league.by_speed_cell[key] - counts)),
            sample.total,
        );
    }
    if detailed {
        report["by_trajectory_direction_and_speed"] = json!(
            sample
                .by_speed_cell
                .iter()
                .map(|(key @ ((kind, direction), speed), &counts)| {
                    let mut row =
                        describe_cell(kind, direction, counts, league.by_speed_cell[key], tracked);
                    row["exit_speed_band_ms"] = json!(speed);
                    row
                })
                .collect::<Vec<_>>()
        );
    }
    report
}

pub(super) struct Audit {
    league: Profile,
    batters: BTreeMap<i64, Profile>,
}

impl Audit {
    pub(super) fn new(ids: &BTreeSet<i64>) -> Self {
        Self {
            league: Profile::default(),
            batters: ids.iter().map(|&id| (id, Profile::default())).collect(),
        }
    }

    pub(super) fn observe(&mut self, batting: &PlayerGameBatting) {
        if !is_bip(batting.result) {
            return;
        }
        let ball = &batting.ball;
        let has_speed = ball.launch_speed.is_finite() && ball.launch_speed > 0.0;
        let cell = launch_cell(batting);
        let speed = if has_speed {
            band(ball.launch_speed, SPEED_EDGES_MS)
        } else {
            UNKNOWN.to_owned()
        };
        let single = batting.result == BattingResult::Single;
        let result = Outcomes {
            bip: 1,
            singles: u64::from(single),
            infield_singles: u64::from(
                single && batting.fielder_position.is_some_and(|p| p.is_infielder()),
            ),
            outfield_singles: u64::from(
                single && batting.fielder_position.is_some_and(|p| p.is_outfielder()),
            ),
        };
        self.league.observe(cell, &speed, result);
        if let Some(profile) = self.batters.get_mut(&batting.batter_id) {
            profile.observe(cell, &speed, result);
        }
    }

    pub(super) fn merge(&mut self, other: Self) {
        self.league.merge(other.league);
        for (id, profile) in other.batters {
            self.batters.entry(id).or_default().merge(profile);
        }
    }

    pub(super) fn report(&self, detailed: bool) -> Value {
        json!({
            "definition": "Singles per fair ball in play, excluding home runs. Direction uses the initial horizontal angle relative to batting side. Fielder groups identify the recorded handling position. Matched comparisons omit unknown or unsupported cells and exclude the tracked batter from the reference.",
            "side_edge_deg": PULL_EDGE_DEG,
            "exit_speed_edges_ms": SPEED_EDGES_MS,
            "league": profile_report(&self.league, &self.league, false, detailed),
            "batters": self.batters.iter().map(|(&id, sample)| {
                let mut row = profile_report(sample, &self.league, true, detailed);
                row["batter_id"] = json!(id);
                row
            }).collect::<Vec<_>>(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching_excludes_the_batter_and_separates_mix_from_within_cell_effects() {
        let counts = |bip, singles| Outcomes {
            bip,
            singles,
            ..Outcomes::default()
        };
        let mut batter = Profile::default();
        let mut league = Profile::default();
        for (cell, sample, rest) in [
            (("grounder", "middle"), counts(3, 2), counts(2, 0)),
            (("liner", "pull"), counts(1, 1), counts(2, 1)),
            (("fly", "middle"), counts(1, 0), counts(0, 0)),
            ((UNKNOWN, UNKNOWN), counts(1, 1), counts(2, 1)),
        ] {
            batter.observe(cell, "[40,45)", sample);
            league.observe(cell, "[40,45)", sample);
            league.observe(cell, "[40,45)", rest);
        }
        let report = profile_report(&batter, &league, true, true);
        let coarse = &report["matched_trajectory_and_direction"];
        assert_eq!(report["total"]["singles"], 4);
        assert_eq!(coarse["matched_batter"]["balls_in_play"], 4);
        assert_eq!(coarse["matched_league_without_batter"]["singles"], 1);
        assert_eq!(coarse["expected_singles_at_league_rates"], 0.5);
        assert_eq!(coarse["mix_difference"], -0.125);
        assert_eq!(coarse["within_cell_difference"], 0.625);
        assert_eq!(coarse, &report["matched_trajectory_direction_and_speed"]);
    }
}
