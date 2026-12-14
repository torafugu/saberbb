use super::common_strategy::RunExpectancyTable;
use crate::domain::resolver::batting_resolver::CountStatus;
use crate::domain::random_provider::RandomProvider;
use crate::domain::resolver::{
    fielding_resolver::{steal_defense_time, steal_pitch_arrival_time},
    pitching_resolver::calculate_flight_time,
    running_resolver::{RunnersOnBase, steal_origin},
};
use crate::domain::shared::{
    player::{CatcherInfo, PitcherInfo},
    stadium::{Base, MOUND_DISTANCE},
};
use crate::domain::util::{FIRST, SECOND, THIRD, sigmoid};
use serde::{Deserialize, Serialize};

// Nominal running times for a strong and a slow second-base steal candidate.
const FAST_STEAL_TIME_SECONDS: f64 = 3.07;
const SLOW_STEAL_TIME_SECONDS: f64 = 3.50;
const MIN_START_WINDOW: f64 = 0.012;
const MAX_START_WINDOW: f64 = 0.24;
const DECISION_UNCERTAINTY: f64 = 0.085;
const JUMP_TIMING_SCALE_SECONDS: f64 = 0.34;
const MAX_JUMP_OFFSET_SECONDS: f64 = 1.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
#[value(rename_all = "snake_case")]
pub enum ManagerStealPolicy {
    Hold,
    Conservative,
    #[default]
    Balanced,
    Aggressive,
}

impl ManagerStealPolicy {
    pub const ALL: [Self; 4] = [
        Self::Hold,
        Self::Conservative,
        Self::Balanced,
        Self::Aggressive,
    ];

    pub(crate) fn is_balanced(&self) -> bool {
        *self == Self::Balanced
    }

    fn start_probability(self, runner_time: f64, chance: f64, break_even: f64) -> f64 {
        let extra_margin = match self {
            Self::Hold => return 0.0,
            Self::Conservative => 0.08,
            Self::Balanced => 0.0,
            Self::Aggressive => -0.05,
        };
        // Quicker steal runners have a larger window in which to get a jump,
        // even when two runners have the same matchup-specific success estimate.
        let quickness = ((SLOW_STEAL_TIME_SECONDS - runner_time)
            / (SLOW_STEAL_TIME_SECONDS - FAST_STEAL_TIME_SECONDS))
            .clamp(0.0, 1.0);
        // Concentrate the extra starts at the quick end of the runner distribution.
        let window = MIN_START_WINDOW + (MAX_START_WINDOW - MIN_START_WINDOW) * quickness.powi(3);
        let willingness = sigmoid((chance - break_even - extra_margin) / DECISION_UNCERTAINTY);
        let manager_signal = if self == Self::Aggressive && chance >= break_even + 0.10 {
            1.5
        } else {
            1.0
        };
        window * willingness * manager_signal
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StealKind {
    Second,
    Third,
    SecondAndThird,
    SecondAndHome,
}

impl StealKind {
    pub(crate) fn targets(self) -> [Option<Base>; 2] {
        match self {
            Self::Second => [Some(Base::Second), None],
            Self::Third => [Some(Base::Third), None],
            Self::SecondAndThird => [Some(Base::Third), Some(Base::Second)],
            Self::SecondAndHome => [Some(Base::Home), Some(Base::Second)],
        }
    }

    fn opportunity_scale(self) -> f64 {
        // Extra attempts need a jump on a shorter throw, or a coordinated break
        // by two runners. These scales leave the established second-base rate intact.
        match self {
            Self::Second => 1.0,
            Self::Third => 0.30,
            Self::SecondAndThird => 0.16,
            Self::SecondAndHome => 0.075,
        }
    }
}

/// Risk tolerance for optional advancement on a ball hit to the outfield.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum ExtraBaseTendency {
    Conservative,
    #[default]
    Balanced,
    Aggressive,
}

impl ExtraBaseTendency {
    pub const ALL: [Self; 3] = [Self::Conservative, Self::Balanced, Self::Aggressive];

    pub fn is_balanced(&self) -> bool {
        *self == Self::Balanced
    }

    /// Per-pitch call probability for a sacrifice, excluding squeeze plays.
    pub(crate) fn bunt_probability(self, bases: u8, outs: u8, strikes: u8) -> f64 {
        if bases == 0 || bases & THIRD != 0 {
            return 0.0;
        }
        let base = match (outs, strikes) {
            (0, 0) => 0.10,
            (0, 1) => 0.05,
            (1, 0) => 0.03,
            (1, 1) => 0.015,
            _ => return 0.0,
        };
        base * match self {
            Self::Conservative => 2.0,
            Self::Balanced => 1.0,
            Self::Aggressive => 0.05,
        }
    }

    pub(crate) fn required_margin(self, runner: Self) -> f64 {
        0.18 + self.margin_adjustment() + runner.margin_adjustment()
    }

    pub(crate) fn margin_adjustment(self) -> f64 {
        match self {
            Self::Conservative => 0.30,
            Self::Balanced => 0.0,
            Self::Aggressive => -0.30,
        }
    }
}

/// The manager can enable hit-and-run calls independently of steal policy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum HitAndRunPolicy {
    #[default]
    Off,
    Selective,
}

impl HitAndRunPolicy {
    pub fn is_off(&self) -> bool {
        *self == Self::Off
    }

    pub(crate) fn calls_play(
        self,
        runners: &RunnersOnBase,
        outs: u8,
        count: CountStatus,
        bat_control: f64,
        rng: &mut dyn RandomProvider,
    ) -> bool {
        self == Self::Selective
            && outs < 2
            && runners.base_mask() == FIRST
            && matches!(count, CountStatus::C10 | CountStatus::C11 | CountStatus::C20 | CountStatus::C21)
            && rng.random() < 0.045 * sigmoid(bat_control)
    }
}

pub(crate) const HIT_AND_RUN_STEAL: StealAttempt = StealAttempt {
    kind: StealKind::Second,
    defended_base: Base::Second,
    // A runner sent to support contact does not wait for a good steal matchup.
    jump_offsets_seconds: [0.12, 0.0],
};

/// A commitment before the pitch, resolved only if the pitch permits a steal.
#[derive(Clone, Copy)]
pub(crate) struct StealAttempt {
    pub(crate) kind: StealKind,
    pub(crate) defended_base: Base,
    pub(crate) jump_offsets_seconds: [f64; 2],
}

pub(crate) fn plan_steal(
    runners: &RunnersOnBase,
    outs: u8,
    policy: ManagerStealPolicy,
    pitcher: &PitcherInfo,
    catcher: &CatcherInfo,
    rng: &mut dyn RandomProvider,
) -> Option<StealAttempt> {
    if policy == ManagerStealPolicy::Hold {
        return None;
    }
    let mask = runners.base_mask();
    let (single, double) = match mask {
        FIRST => (StealKind::Second, None),
        SECOND => (StealKind::Third, None),
        m if m == (FIRST | SECOND) => (StealKind::Third, Some(StealKind::SecondAndThird)),
        m if m == (FIRST | THIRD) => (StealKind::Second, Some(StealKind::SecondAndHome)),
        _ => return None,
    };
    let hold = RunExpectancyTable::MLB_2021_2024.get(outs, mask)?;
    let flight_time = calculate_flight_time(pitcher.velocity, MOUND_DISTANCE - pitcher.extension);
    let evaluate = |kind: StealKind| {
        let targets = kind.targets();
        let timing = |target| {
            let run = runners
                .steal_base_runner_time_against(steal_origin(target)?, target, pitcher.throw_side)
                .ok()?;
            let delay = if target == Base::Home {
                steal_pitch_arrival_time(pitcher, flight_time)
            } else {
                0.0
            };
            (run + delay).is_finite().then_some((run, run + delay))
        };
        let lead = timing(targets[0]?)?;
        let trail = targets[1].and_then(timing);
        if targets[1].is_some() && trail.is_none() {
            return None;
        }
        let quickness_time = trail.map_or(lead.0, |trail| lead.0.max(trail.0));
        // The defense contests one base. It favors the throw with the lowest
        // expected runs allowed, using the same safe/out timing model as the offense.
        let defense = targets
            .into_iter()
            .zip([Some(lead), trail])
            .filter_map(|(target, time)| {
                let target = target?;
                let defense_time = steal_defense_time(target, pitcher, catcher, flight_time);
                let margin = defense_time - time?.1;
                if !margin.is_finite() {
                    return None;
                }
                let chance = sigmoid(margin / JUMP_TIMING_SCALE_SECONDS);
                let score_before_out = if kind == StealKind::SecondAndHome && target == Base::Second
                {
                    sigmoid((defense_time - lead.1) / JUMP_TIMING_SCALE_SECONDS)
                } else {
                    0.0
                };
                let (safe, out) =
                    steal_run_expectancies(kind, target, outs, mask, score_before_out)?;
                Some((target, chance, safe, out))
            })
            .min_by(|a, b| {
                let expected =
                    |&(_, chance, safe, out): &(Base, f64, f64, f64)| out + chance * (safe - out);
                expected(a).total_cmp(&expected(b))
            })?;
        let (defended_base, chance, safe, out) = defense;
        if safe <= out || !chance.is_finite() {
            return None;
        }
        let probability =
            policy.start_probability(quickness_time, chance, (hold - out) / (safe - out))
                * kind.opportunity_scale();
        Some((kind, defended_base, probability))
    };

    let single = evaluate(single);
    let double = double.and_then(evaluate);
    if single.is_none() && double.is_none() {
        return None;
    }
    // One draw per pitch, with disjoint ranges for the single and double steal.
    let mut draw = rng.random();
    for (kind, defended_base, probability) in [double, single].into_iter().flatten() {
        if draw < probability {
            let mut offsets = [0.0; 2];
            for (offset, target) in offsets.iter_mut().zip(kind.targets()) {
                if target.is_some() {
                    let sample = rng.random();
                    *offset = (JUMP_TIMING_SCALE_SECONDS * (sample / (1.0 - sample)).ln())
                        .clamp(-MAX_JUMP_OFFSET_SECONDS, MAX_JUMP_OFFSET_SECONDS);
                }
            }
            return Some(StealAttempt {
                kind,
                defended_base,
                jump_offsets_seconds: offsets,
            });
        }
        draw -= probability;
    }
    None
}

fn steal_run_expectancies(
    kind: StealKind,
    defended_base: Base,
    outs: u8,
    mask: u8,
    score_before_out: f64,
) -> Option<(f64, f64)> {
    let re = RunExpectancyTable::MLB_2021_2024;
    let (safe_mask, out_mask, safe_run, out_run) = match (kind, defended_base) {
        (StealKind::Second, Base::Second) => (mask & !FIRST | SECOND, mask & !FIRST, 0.0, 0.0),
        (StealKind::Third, Base::Third) => (mask & !SECOND | THIRD, mask & !SECOND, 0.0, 0.0),
        (StealKind::SecondAndThird, Base::Second) => (SECOND | THIRD, THIRD, 0.0, 0.0),
        (StealKind::SecondAndThird, Base::Third) => (SECOND | THIRD, SECOND, 0.0, 0.0),
        (StealKind::SecondAndHome, Base::Second) => (
            SECOND,
            0,
            1.0,
            if outs < 2 { 1.0 } else { score_before_out },
        ),
        (StealKind::SecondAndHome, Base::Home) => (SECOND, SECOND, 1.0, 0.0),
        _ => return None,
    };
    Some((
        safe_run + re.get(outs, safe_mask)?,
        out_run + re.get(outs + 1, out_mask).unwrap_or(0.0),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::random_provider::FixedRng;
    use crate::domain::shared::player::{FielderInfo, FielderType};
    use crate::domain::test_support::{active_runner, pitcher_info};

    #[test]
    fn steal_threshold_uses_success_and_failure_states() {
        let re = RunExpectancyTable::MLB_2021_2024;
        for (outs, expected) in [(0, 0.63 / 0.87), (2, 0.23 / 0.33)] {
            let (safe, out) =
                steal_run_expectancies(StealKind::Second, Base::Second, outs, FIRST, 0.0).unwrap();
            assert!(((re.get(outs, FIRST).unwrap() - out) / (safe - out) - expected).abs() < 1e-12);
        }
    }

    #[test]
    fn quicker_steal_runners_get_more_starts_at_equal_success_estimates() {
        let fast = FAST_STEAL_TIME_SECONDS;
        let slow = SLOW_STEAL_TIME_SECONDS;
        let chance = 0.76;
        let break_even = 0.72;
        let balanced = ManagerStealPolicy::Balanced.start_probability(fast, chance, break_even);
        assert!(
            balanced > ManagerStealPolicy::Balanced.start_probability(slow, chance, break_even)
        );
        assert!(
            balanced > ManagerStealPolicy::Conservative.start_probability(fast, chance, break_even)
        );
        assert!(
            balanced < ManagerStealPolicy::Aggressive.start_probability(fast, chance, break_even)
        );
        assert_eq!(
            ManagerStealPolicy::Hold.start_probability(fast, chance, break_even),
            0.0
        );
    }

    #[test]
    fn runner_and_manager_both_affect_a_valid_opportunity() {
        let mut runner = active_runner(11);
        runner.skills.speed = 10.0;
        runner.skills.lead_distance = 4.0;
        let mut runners = RunnersOnBase {
            runner_1st: Some(runner),
            ..Default::default()
        };
        let pitcher = pitcher_info();
        let catcher = CatcherInfo::from_fielder_info(FielderInfo {
            fielder_type: FielderType::Catcher,
            throw_speed: 35.0,
            running_speed: 7.0,
            reaction: 0.5,
            prep_time: 0.65,
            catching: 0.8,
            reach_height: 2.5,
            reach_range: 0.0,
        });
        let plan = |runners: &RunnersOnBase, policy| {
            plan_steal(
                runners,
                0,
                policy,
                &pitcher,
                &catcher,
                &mut FixedRng::new(0.28),
            )
        };
        assert!(plan(&runners, ManagerStealPolicy::Hold).is_none());
        assert!(plan(&runners, ManagerStealPolicy::Balanced).is_none());
        assert!(plan(&runners, ManagerStealPolicy::Aggressive).is_some());
        runners.runner_2nd = Some(active_runner(12));
        assert!(plan(&runners, ManagerStealPolicy::Aggressive).is_none());
        runners.runner_2nd = None;
        runners.runner_1st.as_mut().unwrap().skills.speed = 5.0;
        assert!(plan(&runners, ManagerStealPolicy::Aggressive).is_none());
    }

    #[test]
    fn the_shorter_lead_reduces_second_base_attempts_against_a_lefty() {
        use crate::domain::shared::player::RL;
        use crate::domain::test_support::catcher_info;
        let mut runner = active_runner(11);
        runner.skills.speed = 8.5;
        let runners = RunnersOnBase {
            runner_1st: Some(runner),
            ..Default::default()
        };
        let right = pitcher_info();
        let left = PitcherInfo {
            throw_side: RL::Left,
            ..right.clone()
        };
        let catcher = catcher_info();
        let starts = |pitcher| {
            (0..1000)
                .filter(|&n| {
                    plan_steal(
                        &runners,
                        1,
                        ManagerStealPolicy::Balanced,
                        pitcher,
                        &catcher,
                        &mut FixedRng::new((f64::from(n) + 0.5) / 1000.0),
                    )
                    .is_some()
                })
                .count()
        };
        assert!(starts(&right) > starts(&left));
    }

    #[test]
    fn opportunities_require_an_open_destination_and_home_requires_the_double_steal() {
        use crate::domain::test_support::catcher_info;
        let pitcher = pitcher_info();
        let catcher = catcher_info();
        let mut fast = active_runner(11);
        fast.skills.speed = 11.0;
        for (mask, expected) in [
            (0, None),
            (FIRST, Some(StealKind::Second)),
            (SECOND, Some(StealKind::Third)),
            (THIRD, None),
            (FIRST | SECOND, Some(StealKind::SecondAndThird)),
            (FIRST | THIRD, Some(StealKind::SecondAndHome)),
            (SECOND | THIRD, None),
            (FIRST | SECOND | THIRD, None),
        ] {
            let runners = RunnersOnBase {
                runner_1st: (mask & FIRST != 0).then_some(fast),
                runner_2nd: (mask & SECOND != 0).then_some(fast),
                runner_3rd: (mask & THIRD != 0).then_some(fast),
                ..Default::default()
            };
            let plan = |policy| {
                plan_steal(
                    &runners,
                    1,
                    policy,
                    &pitcher,
                    &catcher,
                    &mut FixedRng::new(0.0),
                )
                .map(|attempt| attempt.kind)
            };
            assert_eq!(
                plan(ManagerStealPolicy::Aggressive),
                expected,
                "mask={mask}"
            );
            assert_eq!(plan(ManagerStealPolicy::Hold), None);
        }
    }
}
