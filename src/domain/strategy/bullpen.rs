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

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Parameters {
    pub fatigue_limit: f64,
    pub close_fatigue_limit: f64,
    pub candidate_limit: f64,
    pub emergency_limit: f64,
    pub short_relief_pitches: f64,
    pub long_relief_pitches: f64,
    pub long_handoff_pitches: f64,
    pub close_inning: u8,
    pub close_min_lead: i16,
    pub close_max_lead: i16,
    pub streak_min_lead: i16,
    pub streak_max_lead: i16,
    pub fatigue_scale: f64,
    pub close_fatigue_scale: f64,
    pub fatigue_bands: [f64; 4],
    pub streak_bands: [u8; 4],
    pub rest_tier: u8,
    pub emergency_tier: u8,
    pub tier_penalties: [f64; 5],
    pub starter_bulk_inning: u8,
    pub starter_bulk_pitches: f64,
    pub starter_close_inning: u8,
    pub starter_close_pitches: f64,
    pub starter_late_inning: u8,
    pub starter_late_margin: u16,
    pub hook_in_close_game: bool,
    pub setup_inning: u8,
    pub closer_inning: u8,
    pub specialist_lead: [i16; 2],
    pub mop_up_deficit: u16,
    pub long_through_inning: u8,
    pub closer_when_tied: bool,
    pub setup_when_one_behind: bool,
    pub development_inning: u8,
    pub development_margin: u16,
    pub development_age: u8,
    pub development_tier: u8,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Settings {
    pub preset: Policy,
    pub params: Parameters,
}

impl Default for Parameters {
    fn default() -> Self {
        Self {
            fatigue_limit: 0.90,
            close_fatigue_limit: 0.90,
            candidate_limit: 1.0,
            emergency_limit: 1.0,
            short_relief_pitches: 30.,
            long_relief_pitches: 50.,
            long_handoff_pitches: 35.,
            close_inning: 7,
            close_min_lead: -1,
            close_max_lead: 3,
            streak_min_lead: -1,
            streak_max_lead: 1,
            fatigue_scale: 1.,
            close_fatigue_scale: 1.,
            fatigue_bands: [0.25, 0.40, 0.50, 0.70],
            streak_bands: [0, 4, 2, 4],
            rest_tier: 3,
            emergency_tier: 4,
            tier_penalties: [0., 0.025, 0.12, 0.30, 0.60],
            starter_bulk_inning: 6,
            starter_bulk_pitches: 85.,
            starter_close_inning: 7,
            starter_close_pitches: 65.,
            starter_late_inning: 8,
            starter_late_margin: 3,
            hook_in_close_game: false,
            setup_inning: 7,
            closer_inning: 9,
            specialist_lead: [1, 3],
            mop_up_deficit: 4,
            long_through_inning: 5,
            closer_when_tied: false,
            setup_when_one_behind: false,
            development_inning: 7,
            development_margin: 5,
            development_age: 25,
            development_tier: 1,
        }
    }
}

impl Policy {
    pub fn settings(self) -> Settings {
        let defaults = Parameters::default();
        let params = match self {
            Self::Balanced => defaults,
            Self::WinNow => Parameters {
                close_fatigue_limit: 0.85,
                close_fatigue_scale: 0.82,
                streak_max_lead: 3,
                streak_bands: [0, 4, 1, 4],
                hook_in_close_game: true,
                closer_when_tied: true,
                setup_when_one_behind: true,
                ..defaults
            },
            Self::Protect => Parameters {
                fatigue_limit: 0.80,
                close_fatigue_limit: 0.80,
                fatigue_scale: 1.25,
                close_fatigue_scale: 1.25,
                streak_max_lead: 3,
                streak_bands: [2, 4, 4, 4],
                ..defaults
            },
        };
        Settings {
            preset: self,
            params,
        }
    }
}

impl Parameters {
    pub fn close(&self, inning: u8, lead: i16) -> bool {
        inning >= self.close_inning && (self.close_min_lead..=self.close_max_lead).contains(&lead)
    }

    pub fn tier(&self, fatigue: f64, streak: u8, close: bool, streak_exception: bool) -> u8 {
        let load = fatigue
            * if close {
                self.close_fatigue_scale
            } else {
                self.fatigue_scale
            };
        let [first, second, third, fourth] = self.fatigue_bands;
        let rest = if load >= fourth {
            4
        } else if load >= third {
            3
        } else if load >= second {
            2
        } else if load > first {
            1
        } else {
            0
        };
        let days = match streak {
            0 => 0,
            1 => self.streak_bands[0],
            2 if streak_exception => self.streak_bands[2],
            2 => self.streak_bands[1],
            _ => self.streak_bands[3],
        };
        rest.max(days)
    }

    pub fn valid(&self) -> bool {
        let loads = [
            self.fatigue_limit,
            self.close_fatigue_limit,
            self.candidate_limit,
            self.emergency_limit,
            self.short_relief_pitches,
            self.long_relief_pitches,
            self.long_handoff_pitches,
            self.starter_bulk_pitches,
            self.starter_close_pitches,
            self.fatigue_scale,
            self.close_fatigue_scale,
        ];
        loads.into_iter().all(|n| n.is_finite() && n >= 0.0)
            && self
                .fatigue_bands
                .into_iter()
                .all(|n| n.is_finite() && n >= 0.0)
            && self.fatigue_bands.windows(2).all(|pair| pair[0] <= pair[1])
            && self
                .tier_penalties
                .into_iter()
                .all(|n| n.is_finite() && n >= 0.0)
            && self.streak_bands.into_iter().all(|tier| tier <= 4)
            && self.rest_tier <= self.emergency_tier
            && self.emergency_tier <= 4
            && self.development_tier <= 4
            && self.close_min_lead <= self.close_max_lead
            && self.streak_min_lead <= self.streak_max_lead
            && self.specialist_lead[0] <= self.specialist_lead[1]
            && self.setup_inning > 0
            && self.closer_inning > 0
            && self.close_inning > 0
            && self.starter_bulk_inning > 0
            && self.starter_close_inning > 0
            && self.starter_late_inning > 0
            && self.mop_up_deficit > 0
            && self.development_inning > 0
    }
}

#[derive(Clone, Default)]
pub struct History {
    pub development_teams: std::collections::BTreeSet<u16>,
    pub policies: BTreeMap<u16, Settings>,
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
        let tier = |policy: Policy, fatigue, streak, close| {
            policy.settings().params.tier(fatigue, streak, close, close)
        };
        assert_eq!(tier(Balanced, 0., 0, false), tier(Balanced, 0.24, 0, false));
        assert_eq!(tier(Balanced, 0.15, 1, false), 0);
        assert_eq!(tier(Balanced, 0.15, 2, false), 4);
        assert!(tier(WinNow, 0.45, 2, true) < tier(Balanced, 0.45, 2, true));
        assert!(tier(Balanced, 0.45, 2, true) < tier(Protect, 0.45, 2, true));
        for policy in [WinNow, Balanced, Protect] {
            assert!(policy.settings().params.valid());
            assert_eq!(tier(policy, 0.1, 3, true), 4);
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
