use super::common_strategy::RunExpectancyTable;
use crate::domain::random_provider::RandomProvider;
use crate::domain::resolver::{
    fielding_resolver::steal_defense_time, pitching_resolver::calculate_flight_time,
    running_resolver::RunnersOnBase,
};
use crate::domain::shared::{
    player::{CatcherInfo, PitcherInfo},
    stadium::{Base, MOUND_DISTANCE},
};
use crate::domain::util::sigmoid;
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

/// A runner has committed before the pitch. The play still needs a live pitch
/// without a batting or award outcome that supersedes the attempt.
#[derive(Clone, Copy)]
pub(crate) struct SecondBaseSteal {
    pub(crate) jump_offset_seconds: f64,
}

pub(crate) fn plan_second_base_steal(
    runners: &RunnersOnBase,
    outs: u8,
    policy: ManagerStealPolicy,
    pitcher: &PitcherInfo,
    catcher: &CatcherInfo,
    rng: &mut dyn RandomProvider,
) -> Option<SecondBaseSteal> {
    if policy == ManagerStealPolicy::Hold || runners.has_runner_on(Base::Second) {
        return None;
    }
    let runner_time = runners
        .steal_base_runner_time(Base::First, Base::Second)
        .ok()?;
    let flight_time = calculate_flight_time(pitcher.velocity, MOUND_DISTANCE - pitcher.extension);
    let expected_defense = steal_defense_time(Base::Second, pitcher, catcher, flight_time);
    let margin = expected_defense - runner_time;
    if !margin.is_finite() {
        return None;
    }

    // The estimate uses a reference delivery. The actual pitch and the sampled
    // start timing are only known when the play is resolved.
    let chance = sigmoid(margin / JUMP_TIMING_SCALE_SECONDS);
    let break_even = second_base_break_even(outs, runners.base_mask())?;
    if rng.random() >= policy.start_probability(runner_time, chance, break_even) {
        return None;
    }

    // Sample the same logistic timing model used by the success estimate and cap extreme jumps.
    let draw = rng.random();
    let jump_offset_seconds = (JUMP_TIMING_SCALE_SECONDS * (draw / (1.0 - draw)).ln())
        .clamp(-MAX_JUMP_OFFSET_SECONDS, MAX_JUMP_OFFSET_SECONDS);
    Some(SecondBaseSteal {
        jump_offset_seconds,
    })
}

fn second_base_break_even(outs: u8, base_mask: u8) -> Option<f64> {
    let re = RunExpectancyTable::MLB_2021_2024;
    let hold = re.get(outs, base_mask)?;
    let other_bases = base_mask & !0b001;
    let safe = re.get(outs, other_bases | 0b010)?;
    let out = re.get(outs + 1, other_bases).unwrap_or(0.0);
    Some((hold - out) / (safe - out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::random_provider::FixedRng;
    use crate::domain::shared::player::{FielderInfo, FielderType};
    use crate::domain::test_support::{active_runner, pitcher_info};

    #[test]
    fn steal_threshold_uses_success_and_failure_states() {
        assert!((second_base_break_even(0, 0b001).unwrap() - 0.63 / 0.87).abs() < 1e-12);
        assert!((second_base_break_even(2, 0b001).unwrap() - 0.23 / 0.33).abs() < 1e-12);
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
            plan_second_base_steal(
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
}
