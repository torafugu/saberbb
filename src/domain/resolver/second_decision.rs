//! Batter-runner forecasts for scheduled games and fixed-parameter comparisons.
use crate::domain::strategy::baserunning_strategy::ExtraBaseTendency;

use rand::{SeedableRng, rngs::StdRng};
use rand_distr::{Distribution, StandardNormal};
use std::cell::Cell;

pub const REQUIRED_MARGIN_SEC: f64 = 0.4;
pub const FORECAST_SIGMA_SEC: f64 = 0.30;

#[derive(Clone, Copy)]
struct Trial {
    seed: u64,
    margin: f64,
    sigma: f64,
    error: f64,
    apply_tendencies: bool,
}

thread_local! {
    static ACTIVE: Cell<Option<Trial>> = const { Cell::new(None) };
}

pub(crate) struct Restore(Option<Trial>);
impl Drop for Restore {
    fn drop(&mut self) {
        ACTIVE.set(self.0);
    }
}

/// Explicit comparison arms, including the zero control, take precedence.
pub(crate) fn scheduled(seed: u64) -> Option<Restore> {
    if ACTIVE.get().is_some() {
        return None;
    }
    Some(Restore(ACTIVE.replace(Some(Trial {
        seed,
        margin: REQUIRED_MARGIN_SEC,
        sigma: FORECAST_SIGMA_SEC,
        error: 0.,
        apply_tendencies: true,
    }))))
}

/// Fix the threshold for all batters in a comparison arm.
pub fn with_trial<T>(seed: u64, margin: f64, sigma: f64, run: impl FnOnce() -> T) -> T {
    assert!(margin.is_finite() && margin >= 0. && sigma.is_finite() && sigma >= 0.);
    let trial = Some(Trial {
        apply_tendencies: false,
        seed,
        margin,
        sigma,
        error: 0.,
    });
    let _restore = Restore(ACTIVE.replace(trial));
    run()
}

// One common standard normal per game/pitch, including any retries and scoring replays.
pub(crate) fn for_count(
    seq: u16,
    manager: ExtraBaseTendency,
    batter: ExtraBaseTendency,
) -> Option<Restore> {
    let mut trial = ACTIVE.get()?;
    if trial.apply_tendencies {
        trial.margin += manager.margin_adjustment() + batter.margin_adjustment();
    }
    if trial.sigma > 0. {
        let mut rng = StdRng::seed_from_u64(
            trial.seed ^ 0x53ec_0d00_7091_4baf ^ u64::from(seq).wrapping_mul(0x9e37_79b9_7f4a_7c15),
        );
        let z: f64 = StandardNormal.sample(&mut rng);
        trial.error = z * trial.sigma;
    }
    Some(Restore(ACTIVE.replace(Some(trial))))
}

pub(crate) fn forecast() -> (f64, f64) {
    ACTIVE.get().map_or((0., 0.), |t| (t.margin, t.error))
}

pub(crate) fn take_second(defense: f64, arrival: f64) -> bool {
    match ACTIVE.get() {
        None => defense > arrival,
        Some(trial) => defense - arrival + trial.error > trial.margin,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scheduled_forecast_matches_candidate_a_and_respects_explicit_controls() {
        use ExtraBaseTendency::*;
        let sample = |manager, batter| {
            let _scheduled = scheduled(17);
            let _pitch = for_count(24, manager, batter);
            let t = ACTIVE.get().unwrap();
            (t.margin, t.error)
        };
        let a = with_trial(17, 0.4, 0.30, || sample(Conservative, Conservative));
        assert_eq!(a, sample(Balanced, Balanced));
        assert_eq!(a, sample(Aggressive, Conservative));
        assert!((sample(Aggressive, Balanced).0 - 0.1).abs() < 1e-9);
        assert!((sample(Balanced, Conservative).0 - 0.7).abs() < 1e-9);
        assert_eq!(sample(Conservative, Conservative).0, 1.);
        assert_eq!(
            with_trial(17, 0., 0., || sample(Aggressive, Aggressive)),
            (0., 0.)
        );
        assert!(ACTIVE.get().is_none());
    }

    #[test]
    fn errors_are_shared_across_arms_and_retries_and_scoped_by_pitch() {
        let sample = |sigma, count| {
            with_trial(7, 0.2, sigma, || {
                let _pitch = for_count(
                    count,
                    ExtraBaseTendency::Balanced,
                    ExtraBaseTendency::Balanced,
                );
                ACTIVE.get().unwrap().error
            })
        };
        let e = sample(0.15, 45);
        assert_eq!(e, sample(0.15, 45));
        assert_eq!(2. * e, sample(0.30, 45));
        assert_ne!(e, sample(0.15, 46));
        assert_eq!(0., sample(0., 45));
        assert!(ACTIVE.get().is_none());
    }

    #[test]
    fn decision_is_strict_and_control_restores_outer_trial() {
        with_trial(7, 0.25, 0., || {
            assert!(!take_second(8.25, 8.));
            assert!(take_second(8.26, 8.));
            with_trial(7, 0., 0., || assert!(take_second(8.25, 8.)));
            assert!(!take_second(8.25, 8.));
        });
        assert!(take_second(8.25, 8.));
    }
}
