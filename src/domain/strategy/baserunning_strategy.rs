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
use serde::{Deserialize, Serialize};

const JUMP_VARIATION_SECONDS: f64 = 0.28;
const DELEGATED_START_WINDOW: f64 = 0.04;
const CALLED_START_WINDOW: f64 = 0.06;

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

    fn instruction(self, chance: f64, break_even: f64) -> StealInstruction {
        match self {
            Self::Hold => StealInstruction::Hold,
            Self::Conservative if chance >= break_even + 0.08 => StealInstruction::Delegate,
            Self::Balanced if chance >= break_even => StealInstruction::Delegate,
            Self::Aggressive if chance >= break_even + 0.10 => StealInstruction::Send,
            Self::Aggressive if chance >= break_even - 0.05 => StealInstruction::Delegate,
            _ => StealInstruction::Hold,
        }
    }
}

#[derive(Clone, Copy)]
enum StealInstruction {
    Hold,
    Delegate,
    Send,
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

    // The runner estimates the play using a reference delivery and a range of
    // possible jumps. Actual flight and jump are only used to resolve the play.
    let chance = (0.5 + margin / (2.0 * JUMP_VARIATION_SECONDS)).clamp(0.0, 1.0);
    let break_even = second_base_break_even(outs, runners.base_mask())?;
    let start_window = match policy.instruction(chance, break_even) {
        StealInstruction::Hold => return None,
        StealInstruction::Delegate => DELEGATED_START_WINDOW,
        StealInstruction::Send => CALLED_START_WINDOW,
    };
    if rng.random() >= start_window {
        return None;
    }

    Some(SecondBaseSteal {
        jump_offset_seconds: (2.0 * rng.random() - 1.0) * JUMP_VARIATION_SECONDS,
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
                &mut FixedRng::new(0.05),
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
