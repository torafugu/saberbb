//! Annual progression. A player's ceiling is anchored once in native units.
//! A deficit is the distance below that ceiling, never a multiplier on a raw rating.
pub(crate) mod aptitude;
mod body;
mod setbacks;
pub(crate) mod turnover;
pub(crate) mod wear;
use wear::WearPolicy;
pub(crate) mod pitches;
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
    #[serde(default)]
    pub setbacks: setbacks::Setbacks,
    #[serde(default)]
    body: Option<[body::Body; 9]>,
    #[serde(default)]
    pub curves: Option<[aptitude::Curve; 9]>,
    // Keep old fixed-size arrays and their RNG streams unchanged.
    #[serde(default)]
    pub timing_curve: Option<aptitude::Curve>,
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
    BatControl,
    Stamina,
    Reaction,
    Velocity,
    Command,
    Timing,
}
impl Skill {
    pub fn direction(self) -> f64 {
        if matches!(self, Skill::Reaction) {
            -1.
        } else {
            1.
        }
    }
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
            setbacks: Default::default(),
            body: None,
            curves: None,
            timing_curve: None,
        }
    }
    pub fn apply_traits(&mut self, traits: aptitude::Traits) {
        self.durability *= 0.9 + 0.2 * traits.resilience;
        self.individualize(traits, false);
    }

    pub fn draft_ceiling(
        &self,
        traits: aptitude::Traits,
        s: Skill,
        raw: f64,
        scale: (f64, f64),
    ) -> f64 {
        let talent = traits.blend(s, raw, scale.0, scale.1);
        if matches!(s, Skill::Timing) {
            // The old factory sampled readiness, not potential. Offset the expected
            // learning gap (E[U²] = 1/3) instead of subtracting it a second time.
            return talent + 0.5 * self.draft_center_shift(s);
        }
        talent - s.direction() * self.draft_center_shift(s)
    }

    #[cfg(test)]
    pub fn advance(&mut self, l: Load, pitcher: bool) {
        self.advance_with_policy(l, pitcher, WearPolicy::LIVE);
    }

    pub fn wear_state(&self) -> (f64, f64) {
        (self.wear, self.permanent)
    }

    pub fn advance_with_policy(&mut self, l: Load, pitcher: bool, policy: WearPolicy) {
        self.setbacks.rebuild = 0.;
        self.setbacks.pitch_adjustment = 0.;
        self.advance_skills(l);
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
        // Consecutive heavy years leave an extra irreversible component.
        let accumulated = (self.wear - 0.02).max(0.) * (strain - 0.8).max(0.);
        self.wear =
            (policy.retention * self.wear + policy.normal * strain + policy.overload * excess)
                .min(1.);
        self.permanent = (self.permanent + policy.permanent * (excess + accumulated)).min(0.6);
        self.age += 1.;
    }
    fn weights(s: Skill) -> (f64, f64, f64, f64, f64) {
        use Skill::*;
        // Peak age, decline onset, physical/technical weights, span in native units.
        match s {
            Speed => (23., 25., 0.95, 0.05, 2.0),
            Throw | Velocity => (24., 26., 0.75, 0.25, 5.0),
            Power => (28., 31., 0.7, 0.3, 4.0),
            Eye => (23., 26., 0.1, 0.1, 1.6),
            Timing => (24., 29., 0.22, 0.36, 1.4),
            BatControl | Command => (24., 27., 0.15, 0.7, 1.5),
            Stamina => (27., 30., 0.8, 0.2, 2.0),
            Reaction => (23., 26., 0.4, 0.1, 0.15),
        }
    }
    // E[U²] = 1/3 in individualize(). Shift the ceiling's center by the
    // other two thirds of the cohort's mean learning gap to keep average
    // draft readiness stable without coupling talent to the player's mastery.
    pub fn draft_center_shift(&self, s: Skill) -> f64 {
        let reference = Self::new(self.origin, self.age, || 0.5);
        let (_, _, p, t, span) = Self::weights(s);
        span * (t * (1. - reference.technique) + (1. - p - t).max(0.) * (1. - reference.cognition))
            * (2. / 3.)
    }

    pub fn deficit(&self, s: Skill) -> f64 {
        let (_, _, p, t, span) = Self::weights(s);
        let body = self.physical_gap(s);
        let penalty = self.setbacks.penalty(s);
        let learned = match s {
            Skill::Timing => self.timing_curve,
            _ => self.curves.as_ref().map(|curves| curves[s as usize]),
        };
        if let Some(curve) = learned {
            return penalty + span * p * body + curve.span * (1. - curve.mastery);
        }
        penalty
            + span
                * (p * body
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
/// Pair rounds at the narrowest available level. Each pair gets a fresh
/// lottery and its exact reverse, independent of the order of positions.
pub(crate) fn draft_orders(
    n: usize,
    rounds: usize,
    mut shuffle: impl FnMut(&mut [usize]),
) -> Vec<Vec<usize>> {
    let mut orders = vec![Vec::new(); rounds];
    for depth in 0..4 {
        for first in 0..rounds {
            if !orders[first].is_empty() {
                continue;
            }
            let other = (first + 1..rounds).find(|&r| {
                orders[r].is_empty() && group(position(first), depth) == group(position(r), depth)
            });
            if other.is_none() && depth < 3 {
                continue;
            }
            let mut order: Vec<_> = (0..n).collect();
            shuffle(&mut order);
            if let Some(second) = other {
                orders[second] = order.iter().copied().rev().collect();
            }
            orders[first] = order;
        }
    }
    orders
}

fn group(pos: Position, depth: u8) -> Position {
    use Position::*;
    match depth {
        0 => pos,
        1 if pos.is_middle_infielder() || pos.is_corner_infielder() => SS,
        1 if pos.is_outfielder() => CF,
        1 => pos,
        2 if pos == P => P,
        _ => DH,
    }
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
    fn draft_balances_each_position_and_pitching_staff() {
        for n in 4..=12 {
            for rounds in 40..=99 {
                let mut seed = 0;
                let orders = draft_orders(n, rounds, |order| {
                    seed += 1;
                    order.rotate_left(seed % n)
                });
                for order in &orders {
                    let mut sorted = order.clone();
                    sorted.sort();
                    assert_eq!(sorted, (0..n).collect::<Vec<_>>());
                }
                for depth in 0..4 {
                    let mut sums = std::collections::HashMap::new();
                    for (r, order) in orders.iter().enumerate() {
                        let entry = sums
                            .entry(group(position(r), depth))
                            .or_insert_with(|| vec![0i32; n]);
                        for (pick, &team) in order.iter().enumerate() {
                            entry[team] += 2 * pick as i32 + 1 - n as i32;
                        }
                    }
                    for ranks in sums.values() {
                        assert!(ranks.iter().all(|v| v.abs() < n as i32));
                    }
                }
            }
        }
    }
}
