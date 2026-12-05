//! Explain singles and outs in the hard center-direction liner cell of the singles profile.

use super::{
    GameSchedule,
    bip_audit::band,
    outfield_alignment::PULL_EDGE_DEG,
    single_profile::{HARD_LINER_SPEED_MS, is_center_hard_liner},
};
use saberbb::domain::{
    resolver::fielding_physics::{FielderCandidateDiagnostics, FieldingCatchDiagnostics},
    shared::{
        game::{BattingResult, GameResult},
        game_stats::PlayerGameBatting,
        player::Position,
    },
    util::PolarPosition,
};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Serialize)]
struct AirMargin {
    position: Position,
    margin_sec: f64,
    required_margin_sec: f64,
    net_margin_sec: f64,
    sample_time_sec: Option<f64>,
    sample_height_m: Option<f64>,
}

fn air_opportunity(
    candidates: &[FielderCandidateDiagnostics],
) -> (&'static str, Option<AirMargin>) {
    let mut has_probe = false;
    let mut eligible = false;
    let best = candidates
        .iter()
        .filter_map(|c| {
            let probe = c.air_probe?;
            has_probe = true;
            let margin_sec = probe.max_margin_sec.filter(|m| m.is_finite())?;
            let net_margin_sec = margin_sec - c.required_margin_sec;
            eligible |= net_margin_sec >= 0.0 && c.lane_eligible && c.distance_eligible;
            Some(AirMargin {
                position: c.fielder_position,
                margin_sec,
                required_margin_sec: c.required_margin_sec,
                net_margin_sec,
                sample_time_sec: probe.max_margin_time_sec,
                sample_height_m: probe.max_margin_height_m,
            })
        })
        .max_by(|a, b| a.net_margin_sec.total_cmp(&b.net_margin_sec));
    let category = match best {
        _ if !has_probe => "missing_probe",
        None => "no_height_eligible_sample",
        Some(_) if eligible => "margin_met_in_ordinary_lane",
        Some(m) if m.net_margin_sec >= 0.0 => "margin_met_outside_ordinary_filters",
        Some(_)
            if candidates
                .iter()
                .any(|c| c.air_probe.is_some_and(|p| p.reachable_samples > 0)) =>
        {
            "reachable_below_required_margin"
        }
        Some(_) => "outfielder_could_not_reach",
    };
    (category, best)
}

#[derive(Serialize)]
struct Row {
    seed: String,
    game_id: u32,
    stadium_id: u16,
    count_seq: u16,
    batter_id: i64,
    result: BattingResult,
    exit_speed_ms: f64,
    vertical_angle_deg: f64,
    horizontal_angle_deg: f64,
    projected_first_ground_time_sec: Option<f64>,
    projected_first_ground_position: Option<PolarPosition>,
    projected_fence_impact_time_sec: Option<f64>,
    best_outfield_air_margin: Option<AirMargin>,
    air_opportunity: &'static str,
    actual_interception: Option<FieldingCatchDiagnostics>,
}

impl Row {
    fn new(
        seed: u64,
        game: &GameSchedule,
        batting: &PlayerGameBatting,
        candidates: &[FielderCandidateDiagnostics],
        interception: Option<FieldingCatchDiagnostics>,
    ) -> Self {
        let (air_opportunity, best_outfield_air_margin) = air_opportunity(candidates);
        let ball = &batting.ball;
        Self {
            seed: seed.to_string(),
            game_id: game.id,
            stadium_id: game.stadium.id,
            count_seq: batting.count_seq,
            batter_id: batting.batter_id,
            result: batting.result,
            exit_speed_ms: ball.launch_speed,
            vertical_angle_deg: ball.launch_angle,
            horizontal_angle_deg: batting.final_hla_deg,
            projected_first_ground_time_sec: ball.first_bounce_time,
            projected_first_ground_position: ball.first_bounce_position,
            projected_fence_impact_time_sec: ball.fence_impact_time,
            best_outfield_air_margin,
            air_opportunity,
            actual_interception: interception,
        }
    }
}

fn distribution(mut values: Vec<f64>) -> Value {
    values.retain(|x| x.is_finite());
    values.sort_unstable_by(f64::total_cmp);
    let quantile = |p: f64| {
        let last = values.len().checked_sub(1)?;
        let index = p * last as f64;
        let lo = values[index.floor() as usize];
        let hi = values[index.ceil() as usize];
        Some(lo + (hi - lo) * index.fract())
    };
    json!({"samples": values.len(), "p10": quantile(0.1), "median": quantile(0.5), "p90": quantile(0.9)})
}

fn count_by<K: Ord + Serialize>(rows: &[&Row], key: impl Fn(&Row) -> K) -> Value {
    let mut counts = BTreeMap::<K, u64>::new();
    for row in rows {
        *counts.entry(key(row)).or_default() += 1;
    }
    json!(counts)
}

fn by_result<'a>(rows: impl Iterator<Item = &'a Row>) -> Value {
    let mut groups = BTreeMap::<&str, Vec<_>>::new();
    for row in rows {
        groups.entry(row.result.as_ref()).or_default().push(row);
    }
    let groups: BTreeMap<_, _> = groups
        .into_iter()
        .map(|(result, rows)| {
            let summarize = |value: fn(&Row) -> Option<f64>| {
                distribution(rows.iter().filter_map(|row| value(row)).collect())
            };
            let profile = json!({
                "balls": rows.len(),
                "vertical_angle_deg": summarize(|r| Some(r.vertical_angle_deg)),
                "abs_horizontal_angle_deg": summarize(|r| Some(r.horizontal_angle_deg.abs())),
                "projected_first_ground_distance_m": summarize(|r| r.projected_first_ground_position.map(|p| p.distance)),
                "projected_first_ground_time_sec": summarize(|r| r.projected_first_ground_time_sec),
                "best_outfield_net_air_margin_sec": summarize(|r| r.best_outfield_air_margin.map(|p| p.net_margin_sec)),
                "by_vertical_angle_deg": count_by(&rows, |r| band(r.vertical_angle_deg, &[10.0, 15.0, 20.0, 25.0])),
                "by_projected_first_ground_distance_m": count_by(&rows, |r| r.projected_first_ground_position
                    .map_or_else(|| "unknown".to_owned(), |p| band(p.distance, &[60.0, 70.0, 80.0, 90.0, 100.0]))),
                "by_outfield_air_opportunity": count_by(&rows, |r| r.air_opportunity),
                "by_actual_interception": count_by(&rows, |r| r.actual_interception.map_or_else(
                    || "missing".to_owned(),
                    |c| format!("{}|{:?}|{}", c.fielder_position.as_ref(), c.catch_type, c.selection_path.as_ref())
                )),
            });
            (result, profile)
        })
        .collect();
    json!(groups)
}

#[derive(Default)]
pub(super) struct Audit {
    rows: Vec<Row>,
}

impl Audit {
    pub(super) fn observe(&mut self, seed: u64, game: &GameSchedule, result: &GameResult) {
        let batters: Vec<_> = result
            .player_battings
            .iter()
            .filter(|batting| is_center_hard_liner(batting))
            .collect();
        if batters.is_empty() {
            return;
        }
        let fielding: BTreeMap<_, _> = result
            .player_fieldings
            .iter()
            .filter(|f| f.seq == 1)
            .filter_map(|f| Some((f.count_seq, f.catch_diagnostics?)))
            .collect();
        let mut candidates = BTreeMap::<_, Vec<_>>::new();
        for c in &result.player_fielding_candidates {
            if c.diagnostics.fielder_position.is_outfielder() {
                candidates
                    .entry(c.count_seq)
                    .or_default()
                    .push(c.diagnostics);
            }
        }
        self.rows.extend(batters.into_iter().map(|batting| {
            Row::new(
                seed,
                game,
                batting,
                candidates
                    .get(&batting.count_seq)
                    .map_or(&[], Vec::as_slice),
                fielding.get(&batting.count_seq).copied(),
            )
        }));
    }

    pub(super) fn merge(&mut self, other: Self) {
        self.rows.extend(other.rows);
    }

    pub(super) fn report(&self, tracked_ids: &BTreeSet<i64>, include_plays: bool) -> Value {
        json!({
            "definition": "Hard center-direction liners from the singles profile, grouped by recorded batting result. First ground contact is projected without fielders, even on caught balls. Net airborne margin subtracts reaction and travel time and the fielder's required safety margin from the time of an in-reach-height airborne sample. The best outfield sample is chosen before ordinary lane and distance filters. Actual interceptions are reported separately.",
            "exit_speed_min_ms": HARD_LINER_SPEED_MS.start,
            "exit_speed_max_exclusive_ms": HARD_LINER_SPEED_MS.end,
            "abs_horizontal_angle_max_exclusive_deg": PULL_EDGE_DEG,
            "balls_in_play": self.rows.len(),
            "league_by_result": by_result(self.rows.iter()),
            "batters": tracked_ids.iter().map(|&id| {
                let sample: Vec<_> = self.rows.iter().filter(|r| r.batter_id == id).collect();
                let mut row = json!({
                    "batter_id": id,
                    "balls_in_play": sample.len(),
                    "by_result": by_result(sample.iter().copied()),
                    "league_without_batter_by_result": by_result(self.rows.iter().filter(|r| r.batter_id != id)),
                });
                if include_plays {
                    row["plays"] = json!(sample);
                }
                row
            }).collect::<Vec<_>>(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use saberbb::domain::resolver::fielding_physics::AirCatchProbeDiagnostics;

    #[test]
    fn airborne_margin_distinguishes_model_threshold_from_lane_filters() {
        let candidate = |margin, needed, lane| FielderCandidateDiagnostics {
            fielder_id: 1,
            fielder_position: Position::CF,
            lane_eligible: lane,
            distance_eligible: true,
            required_margin_sec: needed,
            search: None,
            air_probe: Some(AirCatchProbeDiagnostics {
                max_margin_sec: Some(margin),
                reachable_samples: u32::from(margin >= 0.0),
                ..AirCatchProbeDiagnostics::default()
            }),
            air_probe_coarse: None,
            interception_catch_type: None,
            interception_error_type: None,
            interception_time_sec: None,
            selected: false,
            selected_path: None,
        };
        let filtered = candidate(0.3, 0.1, false);
        let late = candidate(-0.2, 0.1, true);
        let tentative = candidate(0.1, 0.2, true);
        let viable = candidate(0.2, 0.1, true);
        assert_eq!(air_opportunity(&[]).0, "missing_probe");
        assert_eq!(air_opportunity(&[late]).0, "outfielder_could_not_reach");
        assert_eq!(
            air_opportunity(&[tentative]).0,
            "reachable_below_required_margin"
        );
        assert_eq!(
            air_opportunity(&[filtered, tentative]).0,
            "margin_met_outside_ordinary_filters"
        );
        let (category, best) = air_opportunity(&[filtered, viable]);
        assert_eq!(category, "margin_met_in_ordinary_lane");
        assert!((best.unwrap().net_margin_sec - 0.2).abs() < 1e-12);
    }
}
