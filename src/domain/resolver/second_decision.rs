//! Opt-in batter-runner forecast for the scheduled-game sensitivity grid.
use rand::{SeedableRng, rngs::StdRng};
use rand_distr::{Distribution, StandardNormal};
use std::cell::Cell;

#[derive(Clone, Copy)]
struct Trial {
    seed: u64,
    margin: f64,
    sigma: f64,
    error: f64,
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

/// The control bypasses both the forecast and its independent RNG.
pub fn with_trial<T>(seed: u64, margin: f64, sigma: f64, run: impl FnOnce() -> T) -> T {
    assert!(margin.is_finite() && margin >= 0. && sigma.is_finite() && sigma >= 0.);
    let trial = (margin != 0. || sigma != 0.).then_some(Trial {
        seed,
        margin,
        sigma,
        error: 0.,
    });
    let _restore = Restore(ACTIVE.replace(trial));
    run()
}

// One common standard normal per game/pitch, including any retries and scoring replays.
pub(crate) fn for_count(seq: u16) -> Option<Restore> {
    let mut trial = ACTIVE.get()?;
    if trial.sigma > 0. {
        let mut rng = StdRng::seed_from_u64(
            trial.seed ^ 0x53ec_0d00_7091_4baf ^ u64::from(seq).wrapping_mul(0x9e37_79b9_7f4a_7c15),
        );
        let z: f64 = StandardNormal.sample(&mut rng);
        trial.error = z * trial.sigma;
    }
    Some(Restore(ACTIVE.replace(Some(trial))))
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
    fn errors_are_shared_across_arms_and_retries_and_scoped_by_pitch() {
        let sample = |sigma, count| {
            with_trial(7, 0.2, sigma, || {
                let _pitch = for_count(count);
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
