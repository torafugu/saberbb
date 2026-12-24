//! Manager decisions and non-official workload. All constants are game tuning values.
use super::pitching_usage::PitcherRole;
use chrono::NaiveDate;
use std::collections::BTreeMap;

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, strum_macros::EnumString, strum_macros::AsRefStr,
)]
pub enum Policy {
    WinNow,
    #[default]
    Balanced,
    Protect,
}

impl Policy {
    // Lower is better. Fatigue inside the rested band never breaks ties.
    pub fn tier(self, fatigue: f64, streak: u8, close: bool) -> u8 {
        let load = match self {
            Self::WinNow if close => fatigue * 0.82,
            Self::Protect => fatigue * 1.25,
            _ => fatigue,
        };
        let rest = if load >= 0.70 {
            4
        } else if load >= 0.50 {
            3
        } else if load >= 0.40 {
            2
        } else if load > 0.25 {
            1
        } else {
            0
        };
        let days = match (self, streak, close) {
            (_, 0, _) => 0,
            (Self::Protect, 1, _) => 2,
            (_, 1, _) => 0,
            (Self::Protect, _, _) => 4,
            (Self::WinNow, 2, true) => 1,
            (Self::Balanced, 2, true) => 2,
            _ => 4,
        };
        rest.max(days)
    }
}

#[derive(Clone, Default)]
pub struct History {
    pub development_teams: std::collections::BTreeSet<u16>,
    pub policies: BTreeMap<u16, Policy>,
    pub previous: BTreeMap<i64, (NaiveDate, PitcherRole)>,
    pub streak: BTreeMap<i64, u8>,
    pub today: NaiveDate,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Usage {
    pub team: u16,
    pub manager: i64,
    pub role: PitcherRole,
    pub streak: u8,
    pub reference: f64,
    pub entering: f64,
    pub warmup: u8,
}

impl Usage {
    pub fn prepare(&mut self) {
        self.warmup = self.warmup.max(6);
    }
    pub fn enter(&mut self) {
        self.warmup = 10;
    }
    // Repeated outings shift a bounded share of the day's load into slower recovery.
    pub fn slow_share(&self) -> f64 {
        (0.15 * f64::from(self.streak) + 0.5 * (self.entering / self.reference - 0.20).max(0.))
            .min(0.6)
    }
    pub fn risk_multiplier(&self) -> f64 {
        1. + self.slow_share() * 1.5
    }
}

pub fn extra_ratio(days: i64, reference: f64, actual: f64, warmup: f64, share: f64) -> f64 {
    let fast = (-(days as f64) * reference / 100.).exp2();
    let slow = (-(days as f64) * reference / 250.).exp2();
    (warmup * fast + (actual + warmup) * share * (slow - fast)) / reference
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn managers_trade_rest_for_close_games() {
        use Policy::*;
        assert_eq!(Balanced.tier(0., 0, false), Balanced.tier(0.24, 0, false));
        assert_eq!(Balanced.tier(0.15, 1, false), 0);
        assert_eq!(Balanced.tier(0.15, 2, false), 4);
        assert!(WinNow.tier(0.45, 2, true) < Balanced.tier(0.45, 2, true));
        assert!(Balanced.tier(0.45, 2, true) < Protect.tier(0.45, 2, true));
        for policy in [WinNow, Balanced, Protect] {
            assert_eq!(policy.tier(0.1, 3, true), 4);
        }
    }
    #[test]
    fn preparation_is_not_double_counted_and_repeat_work_recovers_more_slowly() {
        let mut u = Usage {
            team: 1,
            manager: 2,
            role: PitcherRole::Setup,
            streak: 0,
            reference: 100.,
            entering: 0.,
            warmup: 0,
        };
        u.prepare();
        u.prepare();
        assert_eq!(u.warmup, 6);
        assert_eq!(extra_ratio(1, 100., 0., 6., 0.), 0.03);
        u.enter();
        u.enter();
        assert_eq!(u.warmup, 10);
        assert_eq!(u.risk_multiplier(), 1.);
        u.streak = 2;
        assert!(u.risk_multiplier() > 1.);
        assert_eq!(extra_ratio(0, 100., 20., 10., u.slow_share()), 0.1);
        assert!(extra_ratio(1, 100., 20., 10., u.slow_share()) > 0.05);
        assert!(extra_ratio(40, 100., 20., 10., u.slow_share()) < 0.00001);
    }
}
