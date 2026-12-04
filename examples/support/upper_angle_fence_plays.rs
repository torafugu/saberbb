use super::{
    bip_audit::{band, is_bip},
    upper_angle_batted_ball::launch_spin_stadium_band,
};
use anyhow::{Context, Result};
use saberbb::domain::{
    resolver::fielding_physics::{CatchType, FielderCandidateDiagnostics},
    shared::{
        game::{BattingResult, GameResult, GameSchedule},
        game_state::{FencePlayAudit, FencePlayFlight, NEAR_FENCE_BOUNCE_GAP_M},
    },
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const MIN_REFERENCE_PLAYS: u64 = 5;
const FENCE_HEIGHT_EDGES_M: &[f64] = &[-5.0, -2.0, -1.0, 0.0, 1.0, 2.0, 5.0];

#[derive(Default)]
struct Counts {
    plays: u64,
    counts: BTreeMap<String, u64>,
}

impl Counts {
    fn observe(&mut self, tags: &[String]) {
        self.plays += 1;
        for tag in tags {
            *self.counts.entry(tag.clone()).or_default() += 1;
        }
    }

    fn merge(&mut self, other: Self) {
        self.plays += other.plays;
        for (tag, n) in other.counts {
            *self.counts.entry(tag).or_default() += n;
        }
    }
}

#[derive(Default)]
struct Profile {
    total: Counts,
    bands: BTreeMap<String, Counts>,
    plays: Vec<Value>,
}

impl Profile {
    fn observe(&mut self, key: Option<&str>, tags: &[String]) {
        self.total.observe(tags);
        if let Some(key) = key {
            self.bands.entry(key.to_string()).or_default().observe(tags);
        }
    }

    fn merge(&mut self, other: Self) {
        self.total.merge(other.total);
        for (key, counts) in other.bands {
            self.bands.entry(key).or_default().merge(counts);
        }
        self.plays.extend(other.plays);
    }

    fn matched(&self, league: &Self) -> Value {
        let mut actual = 0;
        let mut reference = 0;
        let mut observed_counts = BTreeMap::<&str, u64>::new();
        let mut expected_counts = BTreeMap::<&str, f64>::new();
        for (key, batter) in &self.bands {
            let combined = &league.bands[key];
            let n = combined.plays - batter.plays;
            if n < MIN_REFERENCE_PLAYS {
                continue;
            }
            actual += batter.plays;
            reference += n;
            for (tag, count) in &combined.counts {
                let observed = batter.counts.get(tag).copied().unwrap_or(0);
                *observed_counts.entry(tag).or_default() += observed;
                *expected_counts.entry(tag).or_default() +=
                    (count - observed) as f64 * batter.plays as f64 / n as f64;
            }
        }
        json!({
            "batter_plays": actual,
            "reference_plays": reference,
            "batter_coverage": (self.total.plays > 0).then(|| actual as f64 / self.total.plays as f64),
            "observed_counts": observed_counts,
            "expected_counts": expected_counts,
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

    pub(super) fn observe(
        &mut self,
        seed: u64,
        game: &GameSchedule,
        result: &GameResult,
        plays: Vec<FencePlayAudit>,
    ) -> Result<()> {
        let battings: BTreeMap<_, _> = result
            .player_battings
            .iter()
            .map(|b| ((b.count_seq, b.batter_id), b))
            .collect();
        let fieldings: BTreeMap<_, _> = result
            .player_fieldings
            .iter()
            .filter(|f| f.seq == 1)
            .map(|f| (f.count_seq, f))
            .collect();
        let mut candidates = BTreeMap::<_, Vec<_>>::new();
        for c in &result.player_fielding_candidates {
            if c.diagnostics.fielder_position.is_outfielder() {
                candidates
                    .entry(c.count_seq)
                    .or_default()
                    .push(&c.diagnostics);
            }
        }
        for play in plays {
            let batting = battings
                .get(&(play.count_seq, play.batter_id))
                .with_context(|| {
                    format!(
                        "missing batting record for fence play in game {}, count {}",
                        game.id, play.count_seq
                    )
                })?;
            if !(is_bip(batting.result) || batting.result == BattingResult::HomeRun) {
                continue;
            }
            let selected_fielding = fieldings.get(&play.count_seq).copied();
            let live_candidates = candidates
                .get(&play.count_seq)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let caught = selected_fielding
                .and_then(|f| f.catch_diagnostics)
                .filter(|c| {
                    batting.result == BattingResult::Out
                        && c.catch_type == CatchType::DirectFly
                        && c.error_type.is_none()
                });
            let path = if batting.result == BattingResult::HomeRun {
                "home_run"
            } else if let Some(catch) = caught {
                if catch.fielder_position.is_outfielder() {
                    "outfield_air_catch"
                } else {
                    "other_air_catch"
                }
            } else {
                uncaught_path(play.flight.as_ref(), live_candidates)
            };
            let height = play
                .flight
                .as_ref()
                .and_then(|flight| flight.first_fence_event)
                .filter(|event| event.bounce_count == 0)
                .map(|event| event.height_above_fence_m);
            let height_band = match (height, &play.flight) {
                (Some(height), _) => band(height, FENCE_HEIGHT_EDGES_M),
                (None, Some(_)) => "no_airborne_fence_event".into(),
                (None, None) => "unreconstructed".into(),
            };
            let tags = [
                format!("result:{}", batting.result.as_ref()),
                format!("air_path:{path}"),
                format!("fence_height_relative_m:{height_band}"),
            ];
            let key = launch_spin_stadium_band(game.stadium.id, batting);
            self.league.observe(key.as_deref(), &tags);
            if let Some(profile) = self.batters.get_mut(&play.batter_id) {
                profile.observe(key.as_deref(), &tags);
                profile.plays.push(json!({
                    "seed": seed.to_string(),
                    "game_id": game.id,
                    "stadium_id": game.stadium.id,
                    "pitcher_id": batting.pitcher_id,
                    "result": batting.result,
                    "matched_band": key,
                    "launch": {
                        "exit_speed_ms": batting.ball.launch_speed,
                        "vertical_angle_deg": batting.ball.launch_angle,
                        "horizontal_angle_deg": (batting.hla_model_version == Some(2)).then_some(batting.final_hla_deg),
                        "spin_rate_rpm": batting.ball.spin_rate,
                        "spin_axis_deg": batting.ball.spin_angle,
                        "first_bounce_position": batting.ball.first_bounce_position,
                        "first_bounce_time_sec": batting.ball.first_bounce_time,
                        "fence_impact_time_sec": batting.ball.fence_impact_time,
                        "outbound_result": batting.ball.outbound_result,
                    },
                    "air_path": path,
                    "fence_height_band": height_band,
                    "selected_fielding": selected_fielding,
                    "live_outfield_candidates": live_candidates,
                    "geometry": play,
                }));
            }
        }
        Ok(())
    }

    pub(super) fn merge(&mut self, other: Self) {
        self.league.merge(other.league);
        for (id, batter) in other.batters {
            self.batters.entry(id).or_default().merge(batter);
        }
    }

    pub(super) fn report(&self, include_plays: bool) -> Value {
        let batters = self
            .batters
            .iter()
            .map(|(&id, profile)| {
                let mut row = json!({
                    "batter_id": id,
                    "near_fence_plays": profile.total.plays,
                    "counts": profile.total.counts,
                    "matched_launch_spin_stadium": profile.matched(&self.league),
                });
                if include_plays {
                    row["plays"] = json!(profile.plays);
                }
                row
            })
            .collect::<Vec<_>>();
        json!({
            "max_first_bounce_gap_from_fence_m": NEAR_FENCE_BOUNCE_GAP_M,
            "fence_height_edges_relative_m": FENCE_HEIGHT_EDGES_M,
            "min_reference_plays_per_band": MIN_REFERENCE_PLAYS,
            "league": {"near_fence_plays": self.league.total.plays, "counts": self.league.total.counts},
            "batters": batters,
        })
    }
}

fn uncaught_path(
    flight: Option<&FencePlayFlight>,
    live: &[&FielderCandidateDiagnostics],
) -> &'static str {
    let Some(flight) = flight else {
        return "unreconstructed";
    };
    if !flight
        .outfielders
        .iter()
        .any(|f| f.integrated_air_probe.air_samples > 0)
    {
        return "no_airborne_samples";
    }
    if !flight
        .outfielders
        .iter()
        .any(|f| f.integrated_air_probe.height_ok_samples > 0)
    {
        return "above_outfield_reach";
    }
    if !flight
        .outfielders
        .iter()
        .any(|f| f.integrated_air_probe.reachable_samples > 0)
    {
        return "outfield_arrives_late";
    }
    let mut viable = flight
        .outfielders
        .iter()
        .filter(|f| f.integrated_air_probe.risk_ok_samples > 0)
        .peekable();
    if viable.peek().is_none() {
        return "outfield_margin_below_risk";
    }
    if live.is_empty() {
        return "viable_no_live_candidate_records";
    }
    let mut live_search_opportunity = false;
    let mut ordinary_eligible = false;
    for fielder in viable {
        let Some(candidate) = live
            .iter()
            .find(|candidate| candidate.fielder_id == fielder.id)
        else {
            return "viable_incomplete_live_candidates";
        };
        live_search_opportunity |= candidate
            .search
            .is_some_and(|search| search.risk_ok_samples > 0);
        ordinary_eligible |= candidate.lane_eligible && candidate.distance_eligible;
    }
    if live_search_opportunity {
        "viable_with_live_opportunity"
    } else if ordinary_eligible {
        "viable_eligible_but_no_live_opportunity"
    } else {
        "viable_outside_ordinary_filters"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn near_fence_estimates_exclude_the_batter_and_drop_sparse_bands() {
        let home_run = ["result:HomeRun".to_string()];
        let caught = ["result:Out".to_string()];
        let mut batter = Profile::default();
        let mut league = Profile::default();
        for key in ["supported", "sparse"] {
            batter.observe(Some(key), &home_run);
            league.observe(Some(key), &home_run);
        }
        for _ in 0..4 {
            league.observe(Some("supported"), &caught);
            league.observe(Some("sparse"), &caught);
        }
        league.observe(Some("supported"), &home_run);

        let report = batter.matched(&league);
        assert_eq!(report["batter_plays"], 1);
        assert_eq!(report["reference_plays"], 5);
        assert_eq!(report["batter_coverage"], 0.5);
        assert_eq!(report["observed_counts"]["result:HomeRun"], 1);
        assert_eq!(report["expected_counts"]["result:HomeRun"], 0.2);
        assert_eq!(report["expected_counts"]["result:Out"], 0.8);
    }
}
