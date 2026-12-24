//! Annual wear is distinct from daily fatigue. Only overload causes lasting loss.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WearPolicy {
    pub retention: f64,
    pub normal: f64,
    pub overload: f64,
    pub permanent: f64,
}

impl WearPolicy {
    pub const LEGACY: Self = Self {
        retention: 0.72,
        normal: 0.025,
        overload: 0.16,
        permanent: 0.035,
    };
    pub const A: Self = Self {
        retention: 0.60,
        normal: 0.010,
        ..Self::LEGACY
    };
    pub const B: Self = Self {
        retention: 0.50,
        normal: 0.005,
        overload: 0.20,
        ..Self::LEGACY
    };
    pub const C: Self = Self {
        retention: 0.60,
        normal: 0.,
        overload: 0.20,
        ..Self::LEGACY
    };
    pub const LIVE: Self = Self {
        normal: 0.002,
        ..Self::B
    };

    pub fn valid(self) -> bool {
        (0.0..1.).contains(&self.retention)
            && [self.normal, self.overload, self.permanent]
                .iter()
                .all(|x| (0.0..=1.).contains(x))
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Career, Load, Origin};
    use super::WearPolicy;

    #[test]
    fn recovery_spares_permanent_damage_and_depends_on_retention() {
        let mut c = Career::new(Origin::HighSchool, 18., || 0.5);
        c.durability = 1.;
        c.advance(
            Load {
                pitches: 4650.,
                ..Load::default()
            },
            true,
        );
        let (wear, damage) = c.wear_state();
        assert!((wear - 0.053).abs() < 1e-12);
        assert_eq!(damage, WearPolicy::LIVE.permanent * 0.25);
        c.advance(Load::default(), true);
        c.advance(Load::default(), true);
        assert_eq!(c.wear_state(), (wear * 0.25, damage));
    }
}
