use super::{Margin, PitchCall, TargetZone};
use crate::domain::random_provider::RandomProvider;
use crate::domain::resolver::{batting_resolver::CountStatus, running_resolver::RunnersOnBase};
use crate::domain::shared::{
    ball::PitchedBall,
    player::{PitcherInfo, RL},
    stadium::Base,
};
use serde::{Deserialize, Serialize};

const READY_TO_THROW_BONUS_SECONDS: f64 = 0.15;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
#[value(rename_all = "snake_case")]
pub enum PitchoutPolicy {
    Off,
    #[default]
    Balanced,
    Aggressive,
}

impl PitchoutPolicy {
    pub const ALL: [Self; 3] = [Self::Off, Self::Balanced, Self::Aggressive];

    pub(crate) fn is_balanced(&self) -> bool {
        *self == Self::Balanced
    }

    fn probability(self, runners: &RunnersOnBase, count: CountStatus, pitcher_hand: RL) -> f64 {
        let maximum = match self {
            Self::Off => return 0.0,
            Self::Balanced => 0.025,
            Self::Aggressive => 0.07,
        };
        // The catcher can afford an intentional ball on a pitcher-friendly
        // count. With three balls, protect against giving away a walk.
        let count_weight = match count {
            CountStatus::C30 | CountStatus::C31 | CountStatus::C32 => return 0.0,
            CountStatus::C20 | CountStatus::C21 | CountStatus::C22 => 0.25,
            CountStatus::C10 => 0.45,
            CountStatus::C00 => 0.65,
            CountStatus::C12 => 0.80,
            CountStatus::C11 => 0.90,
            CountStatus::C01 | CountStatus::C02 => 1.0,
        };
        let threat = [(Base::First, Base::Second), (Base::Second, Base::Third)]
            .into_iter()
            .filter(|&(_, to)| !runners.has_runner_on(to))
            .filter_map(|(from, to)| {
                runners
                    .steal_base_runner_time_against(from, to, pitcher_hand)
                    .ok()
                    .filter(|time| time.is_finite())
            })
            .map(|time| ((3.60 - time) / 0.55).clamp(0.0, 1.0))
            .fold(0.0, f64::max);
        maximum * count_weight * threat
    }

    pub(crate) fn call(
        self,
        runners: &RunnersOnBase,
        count: CountStatus,
        previous_call: Option<PitchCall>,
        pitcher: &PitcherInfo,
        batting_side: RL,
        rng: &mut dyn RandomProvider,
    ) -> Option<PitchCall> {
        if previous_call.is_some_and(|call| call.target_zone.is_pitchout()) {
            return None;
        }
        // Read the runners and situation, never the offense's sampled steal decision.
        let probability = self.probability(runners, count, pitcher.throw_side);
        if probability <= 0.0 || rng.random() >= probability {
            return None;
        }
        let pitch = pitcher
            .pitch_skills
            .iter()
            .filter(|skill| skill.velocity.is_finite() && skill.velocity > 0.0)
            .max_by(|a, b| a.velocity.total_cmp(&b.velocity))?;
        Some(PitchCall {
            pitch_type: pitch.pitch_type,
            target_zone: match batting_side {
                RL::Right => TargetZone::PitchoutRight,
                RL::Left => TargetZone::PitchoutLeft,
            },
            margin: Margin::Out,
        })
    }
}

pub(crate) fn pitchout_prep_time(pitch: &PitchedBall, prep_time: f64) -> f64 {
    let actual = pitch.actual_location;
    let aim = pitch.aim_location;
    // The catcher sets up outside the plate. Only an execution near the
    // intended side and height lets the catcher receive it ready to throw.
    if pitch.aim_zone.is_pitchout()
        && (1.0..=2.15).contains(&(actual.x * aim.x.signum()))
        && (-0.35..=1.15).contains(&actual.y)
    {
        (prep_time - READY_TO_THROW_BONUS_SECONDS).max(0.0)
    } else {
        prep_time
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::random_provider::FixedRng;
    use crate::domain::test_support::{active_runner, pitcher_info};

    #[test]
    fn policy_count_and_runner_ability_change_the_probability() {
        let policy = PitchoutPolicy::Balanced;
        let mut fast = active_runner(11);
        fast.skills.speed = 10.0;
        let runners = RunnersOnBase {
            runner_1st: Some(fast),
            ..Default::default()
        };
        let ordinary = policy.probability(&runners, CountStatus::C01, RL::Right);
        assert!(ordinary > 0.0);
        assert!(
            PitchoutPolicy::Aggressive.probability(&runners, CountStatus::C01, RL::Right)
                > ordinary
        );
        assert!(policy.probability(&runners, CountStatus::C21, RL::Right) < ordinary);
        assert_eq!(
            policy.probability(&runners, CountStatus::C32, RL::Right),
            0.0
        );
        assert_eq!(
            PitchoutPolicy::Off.probability(&runners, CountStatus::C01, RL::Right),
            0.0
        );

        let only_third = RunnersOnBase {
            runner_3rd: Some(fast),
            ..Default::default()
        };
        assert_eq!(
            policy.probability(&only_third, CountStatus::C01, RL::Right),
            0.0
        );

        let mut slow = fast;
        slow.skills.speed = 6.5;
        let slow = RunnersOnBase {
            runner_1st: Some(slow),
            ..Default::default()
        };
        assert!(policy.probability(&slow, CountStatus::C01, RL::Right) < ordinary);
    }

    #[test]
    fn pitchout_aims_away_from_the_batter_and_requires_an_accurate_execution() {
        let pitcher = pitcher_info();
        let policy = PitchoutPolicy::Aggressive;
        let mut fast = active_runner(11);
        fast.skills.speed = 10.0;
        let runners = RunnersOnBase {
            runner_2nd: Some(fast),
            ..Default::default()
        };
        for side in [RL::Right, RL::Left] {
            let call = policy
                .call(
                    &runners,
                    CountStatus::C01,
                    None,
                    &pitcher,
                    side,
                    &mut FixedRng::new(0.0),
                )
                .unwrap();
            let location = call.aim_location();
            assert_eq!(
                location.call(side),
                crate::domain::shared::game::PitchResult::Ball
            );
            assert_eq!(location.x.signum(), side.handedness_sign());
            assert!(
                policy
                    .call(
                        &runners,
                        CountStatus::C01,
                        Some(call),
                        &pitcher,
                        side,
                        &mut FixedRng::new(0.0)
                    )
                    .is_none()
            );
            let pitch = crate::domain::resolver::pitching_resolver::create_pitch_for_call(
                &mut FixedRng::new(0.5),
                &pitcher,
                call,
                None,
                40.833,
            )
            .unwrap();
            assert_eq!(pitch.actual_location, location);
            assert!(pitchout_prep_time(&pitch, 0.6) < 0.6);
            let missed = PitchedBall {
                actual_location: crate::domain::shared::ball::BallLocation { x: 0.0, y: 0.0 },
                ..pitch
            };
            assert_eq!(pitchout_prep_time(&missed, 0.6), 0.6);
        }
    }
}
