//! The pitches one batter has seen from one pitcher in the current game.
use super::player::PitchType;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PitchAdaptationMode {
    #[default]
    Off,
    Prediction,
    Familiarity,
    Both,
}

impl PitchAdaptationMode {
    pub(crate) fn learns_prediction(self) -> bool {
        matches!(self, Self::Prediction | Self::Both)
    }

    pub(crate) fn learns_familiarity(self) -> bool {
        matches!(self, Self::Familiarity | Self::Both)
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct BatterPitchHistory {
    pitches_seen: HashMap<PitchType, u32>,
    transitions: HashMap<PitchType, HashMap<PitchType, u32>>,
}

impl BatterPitchHistory {
    pub(crate) fn record(&mut self, pitch_type: PitchType, previous: Option<PitchType>) {
        *self.pitches_seen.entry(pitch_type).or_default() += 1;
        if let Some(previous) = previous {
            *self
                .transitions
                .entry(previous)
                .or_default()
                .entry(pitch_type)
                .or_default() += 1;
        }
    }

    fn seen(&self, pitch_type: PitchType) -> f64 {
        f64::from(self.pitches_seen.get(&pitch_type).copied().unwrap_or(0))
    }

    pub(crate) fn prediction_weight(&self, pitch_type: PitchType, prior: f64) -> f64 {
        // Use the existing repertoire probabilities as six pitches of prior evidence.
        6.0 * prior + self.seen(pitch_type)
    }

    pub(crate) fn contextual_prediction_weight(
        &self,
        pitch_type: PitchType,
        prior: f64,
        previous: Option<PitchType>,
    ) -> f64 {
        let baseline = self.prediction_weight(pitch_type, prior);
        let Some(previous) = previous else {
            return baseline;
        };
        let following = self.transitions.get(&previous);
        let samples = following.map_or(0, |counts| counts.values().sum::<u32>());
        let observed = following
            .and_then(|counts| counts.get(&pitch_type))
            .copied()
            .unwrap_or(0);
        // Recency pulls the initial guess toward the last pitch. Learned sequences
        // can reverse that pull, while the overall mix keeps the estimate stable.
        let contextual = (2.0 * f64::from(pitch_type == previous) + f64::from(observed))
            / (2.0 + f64::from(samples));
        baseline + (2.0 + 0.4 * f64::from(self.pitches_seen.values().sum::<u32>())) * contextual
    }

    pub(crate) fn familiarity(&self, pitch_type: PitchType) -> f64 {
        if !matches!(
            pitch_type,
            PitchType::Cutter | PitchType::Curveball | PitchType::Slider | PitchType::Splitter
        ) {
            return 0.0;
        }
        let seen = self.seen(pitch_type);
        // Four pitches get halfway to the maximum correction.
        0.30 * seen / (seen + 4.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observed_transitions_can_reverse_the_last_pitch_bias() {
        let curve = PitchType::Curveball;
        let fastball = PitchType::FourSeamFastball;
        let mut history = BatterPitchHistory::default();
        let fastball_bias = |history: &BatterPitchHistory| {
            history.contextual_prediction_weight(fastball, 0.5, Some(curve))
                - history.prediction_weight(fastball, 0.5)
        };
        assert_eq!(fastball_bias(&history), 0.0);
        for _ in 0..8 {
            history.record(curve, None);
            history.record(fastball, Some(curve));
        }
        let curve_bias = history.contextual_prediction_weight(curve, 0.5, Some(curve))
            - history.prediction_weight(curve, 0.5);
        assert!(fastball_bias(&history) > curve_bias);
    }

    #[test]
    fn evidence_changes_predictions_and_familiarity_at_separate_rates() {
        let curve = PitchType::Curveball;
        let fastball = PitchType::FourSeamFastball;
        let mut history = BatterPitchHistory::default();
        assert_eq!(history.prediction_weight(curve, 0.25), 1.5);
        assert_eq!(history.familiarity(curve), 0.0);

        for _ in 0..4 {
            history.record(curve, None);
        }
        assert_eq!(history.prediction_weight(curve, 0.25), 5.5);
        assert_eq!(history.prediction_weight(fastball, 0.75), 4.5);
        assert_eq!(history.familiarity(curve), 0.15);
        assert_eq!(history.familiarity(PitchType::Slider), 0.0);

        for _ in 0..32 {
            history.record(curve, None);
            history.record(fastball, None);
        }
        assert!(history.familiarity(curve) > 0.15);
        assert!(history.familiarity(curve) < 0.30);
        assert_eq!(history.familiarity(fastball), 0.0);
    }
}
