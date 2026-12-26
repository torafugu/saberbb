//! Persistent regional damage and one-season changes to motor skills.
//! Kept separate from mastery so a recovered player does not get a new ceiling.
use super::{Career, Skill, Skill::*};
use crate::domain::{
    random_provider::{RandomProvider, RealRng},
    shared::injury::{InjuryRegion, InjurySeverity},
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub(crate) struct Setbacks {
    arm: f64,
    legs: f64,
    trunk: f64,
    pub rebuild: f64,
    pub pitch_adjustment: f64,
}

impl Setbacks {
    pub fn damage(&mut self, region: InjuryRegion, severity: InjurySeverity) {
        use InjuryRegion::*;
        let loss = match severity {
            InjurySeverity::Severe => 0.025,
            InjurySeverity::LongTerm => 0.16,
            _ => return,
        };
        let target = match region {
            Shoulder | Elbow | WristHand => &mut self.arm,
            Knee | Hamstring | AnkleFoot => &mut self.legs,
            Back => &mut self.trunk,
        };
        *target = (*target + loss).min(0.5);
    }

    pub(super) fn penalty(self, skill: Skill) -> f64 {
        match skill {
            Velocity | Throw => 4. * self.arm + self.trunk,
            Command => self.arm + self.pitch_adjustment,
            Power => 2. * (self.arm + self.trunk),
            Speed => 1.5 * self.legs + 0.5 * self.trunk,
            Stamina => self.trunk + 0.5 * self.legs,
            BatControl => self.arm + self.rebuild,
            Timing => 0.5 * self.trunk + self.rebuild,
            Eye | Reaction => 0.,
        }
    }
}

impl Career {
    // A new repertoire can briefly disturb the delivery. Only roll on promotion.
    pub fn promote_pitch(&mut self, id: i64, year: u16) {
        let mut rng = RealRng::from_seed(
            (id as u64).wrapping_mul(0x9e3779b97f4a7c15) ^ u64::from(year) ^ 0x915c,
        );
        if rng.random_bool(0.25) {
            self.setbacks.pitch_adjustment = rng.range_f64(0.08, 0.25);
        }
    }

    pub fn consider_rebuild(&mut self, id: i64, year: u16, pa: i64, strikeouts: i64) -> bool {
        if pa < 100 || strikeouts as f64 / (pa as f64) < 0.35 {
            return false;
        }
        let mut rng = RealRng::from_seed(
            (id as u64).wrapping_mul(0x9e3779b97f4a7c15) ^ u64::from(year) ^ 0xb471,
        );
        if !rng.random_bool(0.20) {
            return false;
        }
        if rng.random_bool(0.35) {
            self.setbacks.rebuild = rng.range_f64(0.10, 0.30);
        } else if let (Some(curves), Some(timing)) = (&mut self.curves, &mut self.timing_curve) {
            for curve in [&mut curves[BatControl as usize], timing] {
                curve.mastery += 0.15 * (1. - curve.mastery);
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::development::{Load, Origin, aptitude::Traits};
    #[test]
    fn localized_damage_persists_but_adjustments_expire() {
        let mut a = Career::new(Origin::University, 22., || 0.5);
        a.individualize(Traits::new(12), false);
        let mut b = a;
        a.setbacks
            .damage(InjuryRegion::Elbow, InjurySeverity::LongTerm);
        a.setbacks.pitch_adjustment = 0.2;
        a.setbacks.rebuild = 0.1;
        assert_eq!(a.deficit(Speed), b.deficit(Speed));
        assert!((a.deficit(Command) - b.deficit(Command) - 0.36).abs() < 1e-9);
        a = serde_json::from_str(&serde_json::to_string(&a).unwrap()).unwrap();
        a.advance(Load::default(), true);
        b.advance(Load::default(), true);
        assert!((a.deficit(Command) - b.deficit(Command) - 0.16).abs() < 1e-9);
        assert!((a.deficit(Timing) - b.deficit(Timing)).abs() < 1e-9);
    }

    #[test]
    fn rebuild_has_upside_and_risk_and_requires_exposure() {
        let mut base = Career::new(Origin::University, 22., || 0.5);
        base.individualize(Traits::new(12), false);
        let mut counts = [0; 3];
        for id in 1..501 {
            let mut a = base;
            a.consider_rebuild(id, 2026, 50, 50);
            assert_eq!(a.deficit(Timing), base.deficit(Timing));
            a.consider_rebuild(id, 2026, 200, 90);
            a.promote_pitch(id, 2026);
            counts[0] += i32::from(a.deficit(Timing) < base.deficit(Timing));
            counts[1] += i32::from(a.deficit(Timing) > base.deficit(Timing));
            counts[2] += i32::from(a.deficit(Command) > base.deficit(Command));
        }
        assert!(counts.iter().all(|&n| n > 0 && n < 250));
    }
}
