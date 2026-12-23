//! Stable person-level traits and independent learned components of each skill.
use super::{
    Career, Load,
    Skill::{self, *},
};
use rand::{RngExt, SeedableRng, rngs::StdRng};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(crate) struct Traits {
    pub explosiveness: f64,
    pub endurance: f64,
    pub coordination: f64,
    pub vision: f64,
    pub spatial: f64,
    pub learning: f64,
    pub resilience: f64,
    pub flexibility: f64,
    seed: u64,
}
impl Traits {
    pub fn new(seed: u64) -> Self {
        let mut rng = StdRng::seed_from_u64(seed);
        let mut draw = || rng.random::<f64>();
        Self {
            explosiveness: draw(),
            endurance: draw(),
            coordination: draw(),
            vision: draw(),
            spatial: draw(),
            learning: draw(),
            resilience: draw(),
            flexibility: draw(),
            seed,
        }
    }
    pub fn affinity(self, s: Skill) -> f64 {
        match s {
            Speed => self.explosiveness,
            Velocity | Throw => 0.75 * self.explosiveness + 0.25 * self.flexibility,
            Power => 0.8 * self.explosiveness + 0.2 * self.coordination,
            Eye => 0.75 * self.vision + 0.25 * self.learning,
            Command => 0.8 * self.coordination + 0.2 * self.flexibility,
            BatControl => 0.65 * self.coordination + 0.35 * self.spatial,
            Stamina => 0.7 * self.endurance + 0.3 * self.resilience,
            Reaction => 0.6 * self.vision + 0.4 * self.spatial,
        }
    }
    /// Blend independent, centered factory talent and standardized shared traits.
    /// The weighted uniform inputs have variance sum(weight²)/12.
    pub fn blend(self, s: Skill, raw: f64, mean: f64, sd: f64) -> f64 {
        let (weight, primary): (f64, f64) = match s {
            Speed => (0.65, 1.),
            Throw => (0.55, 0.75),
            Power => (0.60, 0.80),
            Eye => (0.40, 0.75),
            BatControl => (0.40, 0.65),
            Stamina => (0.55, 0.70),
            Reaction => (0.50, 0.60),
            Velocity => (0.60, 0.75),
            Command => (0.40, 0.80),
        };
        let z =
            (self.affinity(s) - 0.5) * (12. / (primary.powi(2) + (1. - primary).powi(2))).sqrt();
        let sign = if matches!(s, Reaction) { -1. } else { 1. };
        mean + (1. - weight * weight).sqrt() * (raw - mean) + sign * weight * z * sd
    }
}
/// Storage order in player_development.profile. Append new skills only with a migration.
pub(crate) const SKILLS: [Skill; 9] = [
    Speed, Throw, Power, Eye, BatControl, Stamina, Reaction, Velocity, Command,
];

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(crate) struct Curve {
    pub mastery: f64,
    pub rate: f64,
    pub span: f64,
}

impl Career {
    pub fn individualize(&mut self, traits: Traits, legacy: bool) {
        if self.curves.is_some() {
            return;
        }
        if !legacy {
            self.body = Some(super::body::Body::generate(traits.seed));
        }
        let mut rng = StdRng::seed_from_u64(traits.seed ^ 0xcab7f52);
        self.curves = Some(SKILLS.map(|s| {
            let (_, _, physical, technical, span) = Self::weights(s);
            let cognitive = (1. - physical - technical).max(0.);
            let learned = (technical + cognitive).max(1e-9);
            let gap =
                (technical * (1. - self.technique) + cognitive * (1. - self.cognition)) / learned;
            // Skew toward small remaining gains. Existing saves retain their exact gap.
            let room = if legacy {
                1.
            } else {
                rng.random::<f64>().powi(2)
            };
            let rate = (self.technique_rate * technical + self.cognition_rate * cognitive)
                / learned
                * (0.18
                    + 1.25 * rng.random::<f64>()
                    + 0.35 * traits.learning
                    + 0.22 * traits.affinity(s));
            Curve {
                mastery: 1. - gap * room,
                rate,
                span: span * learned,
            }
        }));
    }
    pub(super) fn advance_skills(&mut self, l: Load) {
        if let Some(curves) = &mut self.curves {
            for (s, c) in SKILLS.into_iter().zip(curves) {
                let (exposure, practice) = match s {
                    Velocity | Command | Stamina => (l.pitches / 2600., 0.55),
                    Eye => (l.batting / 2., 0.15),
                    BatControl | Power => (l.batting / 2., 0.55),
                    Throw | Reaction => (l.fielding / 32., 0.55),
                    Speed => (l.running / 5., 0.7),
                };
                let work = practice * self.trainability + (1. - practice) * exposure.clamp(0., 1.5);
                c.mastery += (1. - c.mastery) * (1. - (-c.rate * work).exp());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::development::Origin;
    #[test]
    fn migration_preserves_ceiling_and_growth_is_independent() {
        let mut a = Career::new(Origin::HighSchool, 18., || 0.5);
        let old = a;
        a.individualize(Traits::new(23), true);
        for s in SKILLS {
            assert!((a.deficit(s) - old.deficit(s)).abs() < 1e-10);
        }
        let mut b = a;
        a.advance(
            Load {
                pitches: 2500.,
                ..Default::default()
            },
            true,
        );
        b.advance(Load::default(), true);
        let curves = a.curves.unwrap();
        assert!(curves[Command as usize].mastery > b.curves.unwrap()[Command as usize].mastery);
        assert_eq!(
            curves[BatControl as usize].mastery,
            b.curves.unwrap()[BatControl as usize].mastery
        );
        assert_ne!(curves[Velocity as usize].rate, curves[Throw as usize].rate);
    }

    #[test]
    fn independent_gaps_include_finished_and_raw_skills_over_twenty_seasons() {
        let mut finished = 0;
        let mut raw = 0;
        for seed in 0..256 {
            let traits = Traits::new(seed);
            let mut career = Career::new(Origin::HighSchool, 18., || 0.5);
            career.individualize(traits, false);
            let command = career.curves.unwrap()[Command as usize];
            finished += usize::from(command.mastery > 0.98);
            raw += usize::from(command.mastery < 0.55);
            for _ in 0..20 {
                career.advance(
                    Load {
                        pitches: 2100.,
                        games: 28.,
                        ..Default::default()
                    },
                    true,
                );
                for (i, s) in SKILLS.into_iter().enumerate() {
                    assert_eq!(s as usize, i);
                    assert!((0.0..=1.0).contains(&career.curves.unwrap()[i].mastery));
                    assert!(career.deficit(s) >= 0.);
                }
            }
        }
        assert!(finished > 10 && raw > 10);
    }
    #[test]
    fn common_talent_changes_related_ceilings_only() {
        let mut t = Traits::new(12);
        let before = t;
        t.explosiveness = 1.;
        for s in [Velocity, Speed, Power, Throw] {
            assert!(t.blend(s, 0., 0., 1.) > before.blend(s, 0., 0., 1.));
        }
        assert_eq!(
            t.blend(Command, 0., 0., 1.),
            before.blend(Command, 0., 0., 1.)
        );
    }
}
