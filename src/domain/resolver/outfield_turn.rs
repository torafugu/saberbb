//! Scoped first-throw preparation experiment for recovered outfield hits.
use crate::domain::{shared::game_state::ActiveFielder, util::PolarPosition};
use std::cell::Cell;

thread_local! {
    static TRIAL: Cell<(f64,f64)> = const {Cell::new((0.,0.))};
}

pub(crate) struct Restore((f64, f64));
impl Drop for Restore {
    fn drop(&mut self) {
        TRIAL.set(self.0);
    }
}

/// Apply a peak delay (seconds) to games simulated synchronously on this thread.
pub fn with_peak<T>(peak: f64, run: impl FnOnce() -> T) -> T {
    assert!(peak.is_finite() && peak >= 0.);
    let _restore = Restore(TRIAL.replace((peak, 0.)));
    run()
}

pub(crate) fn recovery(wait_sec: f64) -> Option<Restore> {
    let peak = TRIAL.get().0;
    (peak > 0.).then(|| Restore(TRIAL.replace((peak, wait_sec))))
}

pub(super) fn vector(a: PolarPosition, b: PolarPosition) -> (f64, f64) {
    (b.x - a.x, b.y - a.y)
}

pub(super) fn cosine((x, y): (f64, f64), (u, v): (f64, f64)) -> Option<f64> {
    let (a, b) = (x.hypot(y), u.hypot(v));
    (a >= 0.1 && b >= 0.1).then(|| ((x * u + y * v) / (a * b)).clamp(-1., 1.))
}

// No live velocity state. Use mean travel speed, and let pre-catch slack
// absorb the hypothetical cost of braking/reorienting the body.
pub(super) fn delay(peak: f64, speed: f64, turn: Option<f64>, wait: f64) -> f64 {
    (peak * (speed / 8.).clamp(0., 1.) * (1. - turn.unwrap_or(1.)) / 2. - wait.max(0.)).max(0.)
}

pub(super) fn speed(f: &ActiveFielder, movement: (f64, f64), time: f64) -> f64 {
    (movement.0.hypot(movement.1) / (time - f.info.prep_time).max(0.001)).min(f.info.running_speed)
}

pub(super) fn preparation(
    f: &ActiveFielder,
    origin: PolarPosition,
    time: f64,
    target: PolarPosition,
) -> f64 {
    let (peak, wait) = TRIAL.get();
    if peak == 0. {
        return 0.;
    }
    let movement = vector(f.polar_position, origin);
    delay(
        peak,
        speed(f, movement, time),
        cosine(movement, vector(origin, target)),
        wait,
    )
}
