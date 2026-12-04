use super::bip_audit::{band, is_bip};
use saberbb::domain::shared::{game::BattingResult, game_stats::PlayerGameBatting};
use serde::{Serialize, Serializer};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const EXIT_SPEED_EDGES_MS: &[f64] = &[25.0, 35.0, 40.0, 45.0, 50.0];
const VERTICAL_ANGLE_EDGES_DEG: &[f64] = &[0.0, 10.0, 20.0, 35.0, 50.0];
const HORIZONTAL_ANGLE_EDGES_DEG: &[f64] = &[-30.0, -15.0, 15.0, 30.0];
const UNKNOWN: &str = "unknown";

#[derive(Clone, Copy, Default)]
struct Outcomes {
    balls_in_play: u64,
    hits: u64,
    home_runs: u64,
}

impl Outcomes {
    fn observe(&mut self, result: BattingResult) {
        self.balls_in_play += u64::from(is_bip(result));
        self.hits += u64::from(matches!(
            result,
            BattingResult::Single | BattingResult::Double | BattingResult::Triple
        ));
        self.home_runs += u64::from(result == BattingResult::HomeRun);
    }

    fn merge(&mut self, other: Self) {
        self.balls_in_play += other.balls_in_play;
        self.hits += other.hits;
        self.home_runs += other.home_runs;
    }

    fn without(self, batter: Self) -> Self {
        Self {
            balls_in_play: self.balls_in_play - batter.balls_in_play,
            hits: self.hits - batter.hits,
            home_runs: self.home_runs - batter.home_runs,
        }
    }
}

impl Serialize for Outcomes {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        json!({
            "balls_in_play": self.balls_in_play,
            "hits": self.hits,
            "hit_rate": rate(self.hits as f64, self.balls_in_play),
            "home_runs": self.home_runs,
        })
        .serialize(serializer)
    }
}

fn rate(numerator: f64, denominator: u64) -> Option<f64> {
    (denominator > 0).then(|| numerator / denominator as f64)
}

#[derive(Default)]
struct Profile {
    total: Outcomes,
    bands: BTreeMap<String, Outcomes>,
}

impl Profile {
    fn observe(&mut self, key: &str, result: BattingResult) {
        self.total.observe(result);
        self.bands
            .entry(key.to_owned())
            .or_default()
            .observe(result);
    }

    fn merge(&mut self, other: Self) {
        self.total.merge(other.total);
        for (key, outcomes) in other.bands {
            self.bands.entry(key).or_default().merge(outcomes);
        }
    }

    fn report(&self, include_bands: bool) -> Value {
        let mut report = json!({
            "total": self.total,
            "unknown_launch": self.bands.get(UNKNOWN).copied().unwrap_or_default(),
        });
        if include_bands {
            report["bands"] = json!(self.bands);
        }
        report
    }

    fn compare_with_rest_of_league(&self, league: &Self) -> Value {
        let mut common_batter = Outcomes::default();
        let mut common_reference = Outcomes::default();
        let mut expected_hits = 0.0;
        for (key, &batter) in &self.bands {
            if key == UNKNOWN || batter.balls_in_play == 0 {
                continue;
            }
            let reference = league.bands[key].without(batter);
            if let Some(reference_rate) = rate(reference.hits as f64, reference.balls_in_play) {
                common_batter.merge(batter);
                common_reference.merge(reference);
                expected_hits += batter.balls_in_play as f64 * reference_rate;
            }
        }
        let actual = rate(common_batter.hits as f64, common_batter.balls_in_play);
        let standardized = rate(expected_hits, common_batter.balls_in_play);
        let reference = rate(common_reference.hits as f64, common_reference.balls_in_play);
        json!({
            "league_without_batter": league.total.without(self.total),
            "batter_bip_in_common_bands": common_batter.balls_in_play,
            "league_bip_in_common_bands": common_reference.balls_in_play,
            "batter_bip_coverage": rate(common_batter.balls_in_play as f64, self.total.balls_in_play),
            "batter_hit_rate_in_common_bands": actual,
            "league_hit_rate_in_common_bands": reference,
            "league_hit_rate_weighted_by_batter_mix": standardized,
            "batted_ball_mix_difference": standardized.zip(reference).map(|(s, r)| s - r),
            "within_band_conversion_difference": actual.zip(standardized).map(|(a, s)| a - s),
        })
    }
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
        if !is_bip(batting.result) && batting.result != BattingResult::HomeRun {
            return;
        }
        let ball = &batting.ball;
        let key = if ball.launch_speed.is_finite()
            && ball.launch_speed > 0.0
            && ball.launch_angle.is_finite()
            && batting.hla_model_version == Some(2)
            && batting.final_hla_deg.is_finite()
        {
            let ev = band(ball.launch_speed, EXIT_SPEED_EDGES_MS);
            let vla = band(ball.launch_angle, VERTICAL_ANGLE_EDGES_DEG);
            let hla = band(batting.final_hla_deg, HORIZONTAL_ANGLE_EDGES_DEG);
            format!("EV_ms:{ev}|VLA_deg:{vla}|HLA_deg:{hla}")
        } else {
            UNKNOWN.to_owned()
        };
        self.league.observe(&key, batting.result);
        if let Some(profile) = self.batters.get_mut(&batting.batter_id) {
            profile.observe(&key, batting.result);
        }
    }

    pub(super) fn merge(&mut self, other: Self) {
        self.league.merge(other.league);
        for (id, profile) in other.batters {
            self.batters.entry(id).or_default().merge(profile);
        }
    }

    pub(super) fn report(&self, include_bands: bool) -> Value {
        let batters = self
            .batters
            .iter()
            .map(|(&id, profile)| {
                let mut row = profile.report(include_bands);
                row["batter_id"] = json!(id);
                row["comparison"] = profile.compare_with_rest_of_league(&self.league);
                row
            })
            .collect::<Vec<_>>();
        json!({
            "exit_speed_edges_ms": EXIT_SPEED_EDGES_MS,
            "vertical_angle_edges_deg": VERTICAL_ANGLE_EDGES_DEG,
            "horizontal_angle_edges_deg": HORIZONTAL_ANGLE_EDGES_DEG,
            "league": self.league.report(include_bands),
            "batters": batters,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversion_excludes_the_batter_home_runs_and_unsupported_bands() {
        let mut batter = Profile::default();
        batter.observe("a", BattingResult::Single);
        batter.observe("a", BattingResult::Out);
        batter.observe("a", BattingResult::Out);
        batter.observe("b", BattingResult::Single);
        batter.observe("a", BattingResult::HomeRun);
        batter.observe("unmatched", BattingResult::Single);
        batter.observe(UNKNOWN, BattingResult::Single);
        let mut league = Profile::default();
        for (key, result) in [
            ("a", BattingResult::Out),
            ("b", BattingResult::Double),
            ("b", BattingResult::Triple),
            ("c", BattingResult::Out),
        ] {
            league.observe(key, result);
        }
        let mut batter_in_league = Profile::default();
        batter_in_league.total = batter.total;
        batter_in_league.bands.clone_from(&batter.bands);
        league.merge(batter_in_league);

        let comparison = batter.compare_with_rest_of_league(&league);
        assert_eq!(comparison["league_without_batter"]["balls_in_play"], 4);
        assert_eq!(comparison["league_without_batter"]["home_runs"], 0);
        assert_eq!(comparison["batter_bip_in_common_bands"], 4);
        assert_eq!(comparison["league_bip_in_common_bands"], 3);
        assert_eq!(comparison["batter_hit_rate_in_common_bands"], 0.5);
        assert_eq!(comparison["league_hit_rate_weighted_by_batter_mix"], 0.25);
        assert_eq!(comparison["within_band_conversion_difference"], 0.25);
        let reference = 2.0 / 3.0;
        assert_eq!(comparison["league_hit_rate_in_common_bands"], reference);
        assert_eq!(comparison["batted_ball_mix_difference"], 0.25 - reference);
    }
}
