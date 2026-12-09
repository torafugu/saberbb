use crate::domain::resolver::pitching_resolver::PitchTimingObservation;

#[derive(Clone, Copy, Debug)]
pub struct BattingTimingOrReference {
    pub(crate) eye: AbilityUpperTail,
    pub(crate) timing: AbilityUpperTail,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct AbilityUpperTail {
    pub median: f64,
    pub p80: f64,
}

impl AbilityUpperTail {
    pub(crate) fn from_roster(mut ratings: Vec<f64>) -> Option<Self> {
        let len = ratings.len();
        if len == 0 {
            return None;
        }
        ratings.sort_by(f64::total_cmp);
        Some(Self {
            median: ratings[(len - 1) / 2].midpoint(ratings[len / 2]),
            p80: ratings[(4 * len).div_ceil(5) - 1],
        })
    }

    pub fn excess(self, rating: f64) -> f64 {
        (rating - self.p80) / (self.p80 - self.median).max(f64::EPSILON)
    }

    pub fn reduced_rating(self, rating: f64) -> f64 {
        rating - 0.5 * (rating - self.p80).max(0.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum TimingCorrection {
    Eye(f64),
    SwingTiming(f64),
}

impl BattingTimingOrReference {
    pub(super) fn select(
        self,
        eye: f64,
        timing: f64,
        observation: PitchTimingObservation,
        individual_timing_rating: f64,
    ) -> Option<TimingCorrection> {
        let reduced_eye = self.eye.reduced_rating(eye);
        let eye_observation = PitchTimingObservation {
            batting_eye_override: Some(reduced_eye),
            ..observation
        };
        let eye_eligible = eye > self.eye.p80
            && observation.enabled
            && eye_observation.position_sigma(eye) > observation.position_sigma(eye);
        let reduced_timing = self.timing.reduced_rating(timing);
        let timing_eligible = timing > self.timing.p80 && reduced_timing < individual_timing_rating;

        if eye_eligible && (!timing_eligible || self.eye.excess(eye) >= self.timing.excess(timing))
        {
            Some(TimingCorrection::Eye(reduced_eye))
        } else if timing_eligible {
            Some(TimingCorrection::SwingTiming(reduced_timing))
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REFERENCE: BattingTimingOrReference = BattingTimingOrReference {
        eye: AbilityUpperTail {
            median: 0.0,
            p80: 1.0,
        },
        timing: AbilityUpperTail {
            median: 0.0,
            p80: 1.0,
        },
    };

    #[test]
    fn selects_at_most_one_axis_and_accepts_either_tail() {
        let observation = PitchTimingObservation {
            enabled: true,
            ..Default::default()
        };
        assert_eq!(REFERENCE.select(1.0, 1.0, observation, 1.0), None);
        assert_eq!(
            REFERENCE.select(2.0, 0.0, observation, 0.0),
            Some(TimingCorrection::Eye(1.5))
        );
        assert_eq!(
            REFERENCE.select(0.0, 2.0, observation, 2.0),
            Some(TimingCorrection::SwingTiming(1.5))
        );
        assert_eq!(
            REFERENCE.select(2.0, 2.0, observation, 2.0),
            Some(TimingCorrection::Eye(1.5))
        );
        assert_eq!(
            REFERENCE.select(2.0, 3.0, observation, 3.0),
            Some(TimingCorrection::SwingTiming(2.0))
        );
    }

    #[test]
    fn falls_back_when_a_correction_has_no_additional_effect() {
        let masked = PitchTimingObservation {
            enabled: true,
            position_noise_floor_m: 0.1,
            ..Default::default()
        };
        assert_eq!(
            REFERENCE.select(3.0, 2.0, masked, 2.0),
            Some(TimingCorrection::SwingTiming(1.5))
        );
        assert_eq!(REFERENCE.select(3.0, 2.0, masked, 1.4), None);
        let individual_eye = PitchTimingObservation {
            enabled: true,
            batting_eye_override: Some(0.5),
            ..Default::default()
        };
        assert_eq!(REFERENCE.select(3.0, 2.0, individual_eye, 1.4), None);
    }
}
