//! Each player shares a maturation clock, with separate physical systems and
//! a smaller skill-specific component. Persist the draws, never reroll on load.
use super::{Career, Skill, Skill::*};
use rand::{RngExt, SeedableRng, rngs::StdRng};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(super) struct Body {
    peak: f64,
    plateau: f64,
    maturation: f64,
    decline: f64,
    strain: f64,
}

impl Body {
    pub(super) fn generate(seed: u64) -> [Self; 9] {
        let mut rng = StdRng::seed_from_u64(seed ^ 0x967f10);
        let mut draw = || std::array::from_fn::<_, 5, _>(|_| rng.random::<f64>() * 2. - 1.);
        let [burst, strength, endurance, neural] = std::array::from_fn(|_| draw());
        super::aptitude::SKILLS.map(|s| {
            let (a, b, mix) = match s {
                Speed => (burst, neural, 0.85),
                Velocity => (burst, strength, 0.45),
                Throw => (strength, burst, 0.75),
                Power => (strength, burst, 0.85),
                Stamina => (endurance, strength, 0.9),
                Reaction | Eye | Command | BatControl | Timing => (neural, burst, 0.9),
            };
            let specific = draw();
            let factor = |i: usize| 0.7 * (mix * a[i] + (1. - mix) * b[i]) + 0.3 * specific[i];
            Self {
                peak: 3.5 * factor(0),
                plateau: 1.8 * factor(1),
                maturation: 1. + 0.55 * factor(2),
                decline: 1. + 0.6 * factor(3),
                strain: 1. + 0.6 * factor(4),
            }
        })
    }
}

impl Career {
    pub(super) fn physical_gap(&self, s: Skill) -> f64 {
        let (peak, onset, ..) = Self::weights(s);
        let (age, plateau, maturation, decline, strain) = match &self.body {
            Some(body) => {
                // Timing and bat path rely on the same motor aging clock.
                let clock = if matches!(s, Timing) { BatControl } else { s };
                let b = body[clock as usize];
                (
                    self.age - 0.55 * self.maturity - b.peak,
                    b.plateau,
                    b.maturation,
                    b.decline,
                    b.strain,
                )
            }
            None => (self.age - self.maturity, 0., 1., 1., 1.),
        };
        let gap = 0.004 * maturation * (peak - age).max(0.).powi(2)
            + 0.003 * self.decline * decline * (age - onset - plateau).max(0.).powi(2);
        // Reading a pitch and correcting the bat path share neural aging.
        // Keep learned technique intact. The additional deficit starts after 31.
        let tracking = match s {
            Eye | BatControl | Timing => {
                0.008 * self.decline * decline * (age - 31. - plateau).max(0.).powi(2)
            }
            _ => 0.,
        };
        (gap.min(1.) + tracking.min(0.75)) + strain * (self.wear + self.permanent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::development::{Load, Origin, aptitude::Traits};

    #[test]
    fn new_curves_diverge_and_survive_save_load() {
        let mut opposite = 0;
        for seed in 1..=256 {
            let mut c = Career::new(Origin::University, 22., || 0.5);
            c.individualize(Traits::new(seed), false);
            let mut restored: Career =
                serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
            for _ in 0..4 {
                restored.advance(Load::default(), true);
            }
            let speed = c.deficit(Speed) - restored.deficit(Speed);
            let arm = c.deficit(Velocity) - restored.deficit(Velocity);
            if speed * arm < 0. {
                opposite += 1;
            }
            for _ in 0..4 {
                c.advance(Load::default(), true);
            }
            assert!((c.deficit(Velocity) - restored.deficit(Velocity)).abs() < 1e-10);
        }
        assert!(opposite > 5);
    }

    #[test]
    fn tracking_decline_is_specific_to_batting() {
        let mut c = Career::new(Origin::University, 30., || 0.5);
        assert_eq!(c.physical_gap(BatControl), c.physical_gap(Command));
        c.age = 38.;
        assert!(c.physical_gap(BatControl) > c.physical_gap(Command));
        assert!(c.physical_gap(Eye) > c.physical_gap(Command));
    }

    #[test]
    fn serialized_legacy_curve_remains_unchanged() {
        let mut c = Career::new(Origin::University, 22., || 0.5);
        c.individualize(Traits::new(4), true);
        let mut json = serde_json::to_value(c).unwrap();
        json.as_object_mut().unwrap().remove("body");
        let mut loaded: Career = serde_json::from_value(json).unwrap();
        loaded.individualize(Traits::new(4), false);
        assert!(loaded.body.is_none());
        assert!((loaded.deficit(Speed) - c.deficit(Speed)).abs() < 1e-10);
    }
}
