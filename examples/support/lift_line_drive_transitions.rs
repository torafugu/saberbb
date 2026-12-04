use super::paired_airborne_lift::verified_play;
use saberbb::domain::{
    resolver::fielding_physics::CatchType,
    shared::{
        game::BattingResult,
        game_state::{LiftPlay, LineDriveArm, LineDriveTrace},
    },
};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Serialize)]
struct Row {
    seed: String,
    game_id: u32,
    stadium_id: u16,
    batter_id: i64,
    exit_speed_ms: f64,
    vertical_angle_deg: f64,
    backspin_rpm: f64,
    trace: LineDriveTrace,
}

fn distribution(mut values: Vec<f64>) -> Value {
    values.retain(|x| x.is_finite());
    if values.is_empty() {
        return json!({"paired": 0});
    }
    values.sort_unstable_by(f64::total_cmp);
    let quantile = |p: f64| {
        let i = p * (values.len() - 1) as f64;
        values[i.floor() as usize]
            + (values[i.ceil() as usize] - values[i.floor() as usize]) * i.fract()
    };
    json!({"paired": values.len(), "p10": quantile(0.1), "median": quantile(0.5), "p90": quantile(0.9)})
}

fn delta(rows: &[&Row], measure: impl Fn(&LineDriveArm) -> Option<f64>) -> Value {
    distribution(
        rows.iter()
            .filter_map(|row| {
                Some(measure(&row.trace.published_strength)? - measure(&row.trace.current)?)
            })
            .collect(),
    )
}

fn direct_air_time(arm: &LineDriveArm) -> Option<f64> {
    arm.ball
        .first_bounce_time
        .into_iter()
        .chain(arm.ball.fence_impact_time)
        .min_by(f64::total_cmp)
}

fn air_margin(arm: &LineDriveArm, outfield: bool) -> Option<f64> {
    let best = if outfield {
        &arm.best_outfield_air
    } else {
        &arm.best_other_air
    };
    let best = best.as_ref()?;
    Some(best.margin_sec - best.required_margin_sec)
}

fn out_type(arm: &LineDriveArm) -> &'static str {
    match arm.primary_fielding.and_then(|f| f.catch_diagnostics) {
        Some(c) if c.catch_type == CatchType::DirectFly && c.error_type.is_none() => {
            if c.fielder_position.is_outfielder() {
                "outfield_air_catch"
            } else {
                "other_air_catch"
            }
        }
        Some(_) => "other_fielded_out",
        None => "no_recorded_interception",
    }
}

fn summarize(rows: &[Row], selects: impl Fn(&Row) -> bool) -> Value {
    let mut forward = Vec::new();
    let mut reverse = Vec::new();
    for row in rows.iter().filter(|row| selects(row)) {
        if row.trace.current.batting_result == BattingResult::Out {
            forward.push(row);
        } else {
            reverse.push(row);
        }
    }
    let direction = |rows: &[&Row], out_on_current: bool| {
        let mut out_types = BTreeMap::new();
        let mut geometry_complete = 0;
        let mut outfield_air_opportunity = BTreeMap::new();
        for row in rows {
            let (current, trial) = (&row.trace.current, &row.trace.published_strength);
            let out = if out_on_current { current } else { trial };
            *out_types.entry(out_type(out)).or_insert(0_u64) += 1;
            if current.trajectory_reproduced && trial.trajectory_reproduced {
                geometry_complete += 1;
                let feasible = |arm: &LineDriveArm| {
                    arm.best_outfield_air
                        .as_ref()
                        .is_some_and(|best| best.met_risk_margin)
                };
                let change = match (feasible(current), feasible(trial)) {
                    (true, false) => "lost",
                    (false, true) => "gained",
                    (true, true) => "both",
                    (false, false) => "neither",
                };
                *outfield_air_opportunity.entry(change).or_insert(0_u64) += 1;
            }
        }
        json!({
            "transitions": rows.len(),
            "out_types": out_types,
            "reproduced_trajectory_pairs": geometry_complete,
            "outfield_air_opportunity": outfield_air_opportunity,
            "published_strength_minus_current": {
                "time_to_first_ground_or_wall_sec": delta(rows, direct_air_time),
                "first_bounce_time_sec": delta(rows, |arm| arm.ball.first_bounce_time),
                "first_bounce_distance_m": delta(rows, |arm| arm.ball.first_bounce_position.map(|p| p.distance)),
                "first_bounce_shift_m": distribution(rows.iter().filter_map(|r| {
                    let a = r.trace.current.ball.first_bounce_position?;
                    let b = r.trace.published_strength.ball.first_bounce_position?;
                    Some((b.x - a.x).hypot(b.y - a.y))
                }).collect()),
                "best_outfield_margin_above_risk_sec": delta(rows, |arm| air_margin(arm, true)),
                "best_other_margin_above_risk_sec": delta(rows, |arm| air_margin(arm, false)),
                "fielding_control_time_sec": delta(rows, |arm| {
                    arm.primary_fielding.and_then(|f| f.catch_diagnostics).map(|d| d.catch_time_sec)
                }),
                "throw_vs_batter_at_first_margin_sec": delta(rows, |arm| {
                    let r = arm.throw_against_batter_at_first?;
                    Some(r.runner_time - r.defense_time)
                }),
            }
        })
    };
    json!({
        "out_to_single": direction(&forward, true),
        "single_to_out": direction(&reverse, false),
    })
}

pub(super) struct Audit {
    ids: BTreeSet<i64>,
    rows: Vec<Row>,
}

impl Audit {
    pub(super) fn new(ids: &BTreeSet<i64>) -> Self {
        Self {
            ids: ids.clone(),
            rows: Vec::new(),
        }
    }

    pub(super) fn observe(
        &mut self,
        seed: u64,
        game_id: u32,
        stadium_id: u16,
        plays: Vec<LiftPlay>,
    ) {
        for mut play in plays {
            if play.line_drive_trace.is_none() || verified_play(&play).is_err() {
                continue;
            }
            if let Some(trace) = play.line_drive_trace.take() {
                self.rows.push(Row {
                    seed: seed.to_string(),
                    game_id,
                    stadium_id,
                    batter_id: play.batter_id,
                    exit_speed_ms: play.exit_speed_ms,
                    vertical_angle_deg: play.vertical_angle_deg,
                    backspin_rpm: play.backspin_rpm,
                    trace: *trace,
                });
            }
        }
    }

    pub(super) fn merge(&mut self, other: Self) {
        self.rows.extend(other.rows);
    }

    pub(super) fn report(&self, detailed: bool) -> Value {
        let batters = self
            .ids
            .iter()
            .map(|&id| {
                let mut summary = summarize(&self.rows, |row| row.batter_id == id);
                summary["batter_id"] = json!(id);
                summary
            })
            .collect::<Vec<_>>();
        let mut data = json!({
            "definition": "Verified paired top-spun launches in [10,20) degrees whose observed outcome changes between Out and Single under the published lift-strength arm. First-bounce values describe the unfielded trajectory. Air margin is arrival slack above each fielder's required risk margin; each group reports the fielder with the greatest slack. The integrated probe is geometric and does not apply the live candidate filters. Counts for numerical differences include only rows with both measurements.",
            "league": summarize(&self.rows, |_| true),
            "batters": batters,
        });
        if detailed {
            data["plays"] = json!(self.rows);
        }
        data
    }
}
