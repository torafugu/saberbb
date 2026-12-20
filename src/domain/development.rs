//! Annual progression. A player's ceiling is anchored once in native units.
//! A deficit is the distance below that ceiling, never a multiplier on a raw rating.
use super::shared::player::Position;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub(crate) enum Origin {
    HighSchool,
    University,
    Corporate,
    Existing,
}

#[derive(Clone, Copy, Serialize, Deserialize, Debug)]
pub(crate) struct Career {
    pub origin: Origin,
    pub age: f64,
    pub maturity: f64,
    pub decline: f64,
    pub durability: f64,
    technique_rate: f64,
    cognition_rate: f64,
    trainability: f64,
    technique: f64,
    cognition: f64,
    wear: f64,
    permanent: f64,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Load {
    pub pitches: f64,
    pub games: f64,
    pub batting: f64,
    pub fielding: f64,
    pub running: f64,
}

#[derive(Clone, Copy)]
pub(crate) enum Skill {
    Speed,
    Throw,
    Power,
    Eye,
    Precision,
    Stamina,
    Reaction,
}
impl Career {
    pub fn new(origin: Origin, age: f64, mut draw: impl FnMut() -> f64) -> Self {
        let years = match origin {
            Origin::HighSchool => 0.,
            Origin::University => 3.,
            Origin::Corporate => 4.5,
            Origin::Existing => (age - 18.).clamp(0., 16.),
        };
        Self {
            origin,
            age,
            maturity: 4. * draw() - 2.,
            decline: 0.65 + 0.7 * draw(),
            durability: 0.8 + 0.4 * draw(),
            technique_rate: 0.12 + 0.24 * draw(),
            cognition_rate: 0.09 + 0.21 * draw(),
            trainability: 0.7 + 0.6 * draw(),
            technique: 1. - (0.45 + 0.4 * draw()) * (-0.14 * years).exp(),
            cognition: 1. - (0.55 + 0.4 * draw()) * (-0.1 * years).exp(),
            wear: 0.,
            permanent: 0.,
        }
    }
    pub fn advance(&mut self, l: Load, pitcher: bool) {
        let exposure = if pitcher {
            l.pitches / 2600.
        } else {
            l.batting / 2.0
        };
        let practice = self.trainability;
        self.technique += (1. - self.technique)
            * (1. - (-self.technique_rate * (0.55 * practice + 0.45 * exposure.min(1.5))).exp());
        self.cognition += (1. - self.cognition)
            * (1. - (-self.cognition_rate * (0.15 * practice + 0.85 * exposure.min(1.5))).exp());
        let load = if pitcher {
            l.pitches / 3100. + (l.games - 50.).max(0.) / 65.
        } else {
            0.45 * l.games / 143.
                + 0.25 * l.batting / 2.0
                + 0.2 * l.fielding / 32.
                + 0.10 * l.running / 5.
        };
        let strain = load / self.durability;
        let excess = (strain - 1.).max(0.).powi(2);
        self.wear = (0.72 * self.wear + 0.025 * strain + 0.16 * excess).min(1.);
        self.permanent = (self.permanent + 0.035 * excess).min(0.6);
        self.age += 1.;
    }
    pub fn deficit(&self, s: Skill) -> f64 {
        use Skill::*;
        // Peak age, decline onset, physical/technical weights, span in native units.
        let (peak, onset, p, t, span) = match s {
            Speed => (23., 25., 0.95, 0.05, 2.0),
            Throw => (24., 26., 0.75, 0.25, 5.0),
            Power => (28., 31., 0.7, 0.3, 4.0),
            Eye => (23., 26., 0.1, 0.1, 1.6),
            Precision => (24., 27., 0.15, 0.7, 1.5),
            Stamina => (27., 30., 0.8, 0.2, 2.0),
            Reaction => (23., 26., 0.4, 0.1, 0.15),
        };
        let a = self.age - self.maturity;
        let body = (0.004 * (peak - a).max(0.).powi(2)
            + 0.003 * self.decline * (a - onset).max(0.).powi(2))
        .min(1.);
        span * (p * (body + self.wear + self.permanent)
            + t * (1. - self.technique)
            + (1_f64 - p - t).max(0.) * (1. - self.cognition))
    }
}

// Each full 20 rounds supplies nine pitchers, two catchers and all field positions.
pub(crate) fn position(round: usize) -> Position {
    use Position::*;
    [
        P, C, SS, CF, P, FB, SB, P, LF, TB, P, RF, P, C, P, SS, P, CF, P, P,
    ][round % 20]
}
pub(crate) fn team_index(round: usize, pick: usize, n: usize) -> usize {
    if round % 2 == 0 { pick } else { n - 1 - pick }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn experience_caps_and_aging() {
        let mut bench = Career::new(Origin::HighSchool, 18., || 0.5);
        let mut starter = bench;
        for _ in 0..8 {
            bench.advance(Load::default(), false);
            starter.advance(
                Load {
                    batting: 2.,
                    games: 120.,
                    ..Default::default()
                },
                false,
            );
        }
        assert!(starter.deficit(Skill::Eye) < bench.deficit(Skill::Eye));
        let prime = starter.deficit(Skill::Speed);
        for _ in 0..15 {
            starter.advance(Load::default(), false);
        }
        assert!(starter.deficit(Skill::Speed) > prime);
        assert!(starter.technique <= 1. && starter.cognition <= 1.);
    }
    #[test]
    fn overload_and_rest() {
        let mut p = Career::new(Origin::University, 22., || 0.5);
        p.advance(
            Load {
                pitches: 4100.,
                games: 75.,
                ..Default::default()
            },
            true,
        );
        let w = p.wear;
        p.advance(Load::default(), true);
        assert!(p.wear < w && p.permanent > 0.);
    }
    #[test]
    fn snake_draft() {
        for n in 4..=12 {
            for i in 0..n {
                assert_eq!(team_index(0, i, n) + team_index(1, i, n), n - 1);
            }
        }
    }
}
