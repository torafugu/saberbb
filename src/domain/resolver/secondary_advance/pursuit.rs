//! Fixed-route sensitivity on provisional doubles, before errors and official scoring.
use super::*;
use crate::domain::util::{PolarPosition, calculate_polar_distance};
use serde::Serialize;
use std::collections::BTreeMap;

type Histogram = BTreeMap<&'static str, u64>;
type Decisions = BTreeMap<Decision, u64>;

#[derive(Default, Serialize)]
pub(crate) struct Audit {
    provisional_doubles: u64,
    control_sec: Histogram,
    approach: Histogram,
    wait_sec: Histogram,
    mean_travel_speed_mps: Histogram,
    turn_deg: Histogram,
    throw_origin_gap_m: Histogram,
    first_leg_vs_from_catch: Histogram,
    missing_throw: u64,
    live: Decisions,
    by_peak_delay: BTreeMap<&'static str, Decisions>,
    replay_errors: u64,
}

fn bin(hist: &mut Histogram, name: &'static str) {
    *hist.entry(name).or_default() += 1;
}

fn bucket(
    hist: &mut Histogram,
    value: f64,
    thresholds: &[(f64, &'static str)],
    last: &'static str,
) {
    bin(
        hist,
        thresholds
            .iter()
            .find(|(limit, _)| value < *limit)
            .map_or(last, |(_, name)| *name),
    );
}

fn vector(a: PolarPosition, b: PolarPosition) -> (f64, f64) {
    (b.x - a.x, b.y - a.y)
}

fn cosine((x, y): (f64, f64), (u, v): (f64, f64)) -> Option<f64> {
    let (a, b) = (x.hypot(y), u.hypot(v));
    (a >= 0.1 && b >= 0.1).then(|| ((x * u + y * v) / (a * b)).clamp(-1., 1.))
}

fn direction(c: Option<f64>) -> &'static str {
    match c {
        None => "stationary",
        Some(x) if x > 0.5 => "in",
        Some(x) if x < -0.5 => "back",
        _ => "lateral",
    }
}

// No live velocity state. Use mean travel speed, and let pre-catch slack
// absorb the hypothetical cost of braking/reorienting the body.
fn delay(peak: f64, speed: f64, turn: Option<f64>, wait: f64) -> f64 {
    (peak * (speed / 8.).clamp(0., 1.) * (1. - turn.unwrap_or(1.)) / 2. - wait.max(0.)).max(0.)
}

impl Audit {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn observe(
        &mut self,
        ctx: &PlayContext,
        original: &DefensePlayResult,
        advance: &RunnerAdvanceResult,
        throws: ThrowPlan,
        side: RL,
        policy: ExtraBaseTendency,
        wait: f64,
        live: Decision,
    ) {
        self.provisional_doubles += 1;
        *self.live.entry(live).or_default() += 1;
        let f = ctx.try_catch_fielder;
        let start = f.polar_position;
        let end = ctx.fielded_ball.catch_position;
        let movement = vector(start, end);
        let time = original.time_to_field;
        let speed = (movement.0.hypot(movement.1) / (time - f.info.prep_time).max(0.001))
            .min(f.info.running_speed);
        bucket(
            &mut self.control_sec,
            time,
            &[
                (4., "lt4"),
                (5., "4_5"),
                (6., "5_6"),
                (7., "6_7"),
                (8., "7_8"),
            ],
            "ge8",
        );
        bucket(
            &mut self.wait_sec,
            wait,
            &[(0.05, "lt0.05"), (0.3, "0.05_0.3"), (1., "0.3_1")],
            "ge1",
        );
        bucket(
            &mut self.mean_travel_speed_mps,
            speed,
            &[(2., "lt2"), (4., "2_4"), (6., "4_6")],
            "ge6",
        );
        bin(
            &mut self.approach,
            direction(cosine(movement, vector(start, Base::Home.polar_position()))),
        );
        let turn = if let Some(first) = throws[0] {
            let gap = calculate_polar_distance(&end, &first.from);
            bucket(
                &mut self.throw_origin_gap_m,
                gap,
                &[(0.1, "lt0.1"), (1., "0.1_1"), (5., "1_5")],
                "ge5",
            );
            let difference = first.distance_m - calculate_polar_distance(&end, &first.to);
            bucket(
                &mut self.first_leg_vs_from_catch,
                difference,
                &[(-1., "shorter_over_1m"), (1., "within_1m")],
                "longer_ge_1m",
            );
            cosine(movement, vector(first.from, first.to))
        } else {
            self.missing_throw += 1;
            None
        };
        bin(
            &mut self.turn_deg,
            match turn.map(|x| x.acos().to_degrees()) {
                None => "undefined",
                Some(x) if x < 45. => "lt45",
                Some(x) if x < 90. => "45_90",
                Some(x) if x < 135. => "90_135",
                _ => "ge135",
            },
        );
        for (label, peak) in [("200ms", 0.2), ("400ms", 0.4), ("600ms", 0.6)] {
            let extra = delay(peak, speed, turn, wait);
            let outcome = if extra == 0.
                || !matches!(
                    live,
                    Decision::AlreadyReceived
                        | Decision::InsufficientLead
                        | Decision::AttemptSafe
                        | Decision::AttemptOut
                ) {
                live
            } else {
                match replay(ctx, original, advance, throws, side, policy, extra) {
                    Ok(d) => d,
                    Err(_) => {
                        self.replay_errors += 1;
                        continue;
                    }
                }
            };
            *self
                .by_peak_delay
                .entry(label)
                .or_default()
                .entry(outcome)
                .or_default() += 1;
        }
    }
}

// Keep the original route and runner plan. Cutoff/cover waits can absorb
// part of the delay. Only the secondary decision is reconsidered.
fn replay(
    ctx: &PlayContext,
    original: &DefensePlayResult,
    advance: &RunnerAdvanceResult,
    mut throws: ThrowPlan,
    side: RL,
    policy: ExtraBaseTendency,
    extra: f64,
) -> Result<Decision, GameError> {
    let first = throws[0]
        .as_mut()
        .expect("eligible return has a first throw");
    first.thrower_prep_sec += extra;
    let clock = DefenseTimeCalculator::default();
    let second = find_fielder_by_position(ctx.fielders, original.final_fielder_position)?;
    let mut receipt = original.time_to_field
        + first.thrower_prep_sec
        + clock.ball_flight_time(first.distance_m, ctx.try_catch_fielder.info.throw_speed);
    let point = first.to;
    if let Some(next) = throws[1] {
        let cut = find_fielder_by_position(ctx.fielders, next.thrower.position)?;
        receipt = receipt.max(FieldingFormation::arrival_at(cut, &point))
            + clock.direct_throw_time(cut, &next.from, &next.to);
    }
    let mut defense = original.clone();
    defense.defense_time =
        receipt.max(clock.cover_arrival_time(second, Base::Second)) + TOUCH_PENALTY_TIME;
    Ok(decide(ctx, &defense, advance, throws, side, policy, false)?.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direction_uses_local_home_axis_even_across_angle_wrap() {
        let start = PolarPosition::new(80., 359.);
        let home = vector(start, Base::Home.polar_position());
        let class = |r, a| direction(cosine(vector(start, PolarPosition::new(r, a)), home));
        assert_eq!(class(80., 359.), "stationary");
        assert_eq!(class(80., 1.), "lateral");
        assert_eq!(class(90., 359.), "back");
        assert_eq!(class(70., 359.), "in");
    }

    #[test]
    fn turn_cost_is_bounded_and_can_be_absorbed_by_waiting() {
        assert_eq!(delay(0.6, 10., Some(-1.), 0.), 0.6);
        assert_eq!(delay(0.6, 4., Some(0.), 0.), 0.15);
        assert_eq!(delay(0.6, 8., Some(1.), 0.), 0.);
        assert_eq!(delay(0.6, 8., None, 0.), 0.);
        assert_eq!(delay(0.6, 8., Some(-1.), 0.8), 0.);
    }
}
