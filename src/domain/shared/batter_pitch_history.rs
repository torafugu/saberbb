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
}

impl BatterPitchHistory {
    pub(crate) fn record(&mut self, pitch_type: PitchType) {
        *self.pitches_seen.entry(pitch_type).or_default() += 1;
    }

    fn seen(&self, pitch_type: PitchType) -> f64 {
        f64::from(self.pitches_seen.get(&pitch_type).copied().unwrap_or(0))
    }

    pub(crate) fn prediction_weight(&self, pitch_type: PitchType, prior: f64) -> f64 {
        // Use the existing repertoire probabilities as six pitches of prior evidence.
        6.0 * prior + self.seen(pitch_type)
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
    fn evidence_changes_predictions_and_familiarity_at_separate_rates() {
        let curve = PitchType::Curveball;
        let fastball = PitchType::FourSeamFastball;
        let mut history = BatterPitchHistory::default();
        assert_eq!(history.prediction_weight(curve, 0.25), 1.5);
        assert_eq!(history.familiarity(curve), 0.0);

        for _ in 0..4 {
            history.record(curve);
        }
        assert_eq!(history.prediction_weight(curve, 0.25), 5.5);
        assert_eq!(history.prediction_weight(fastball, 0.75), 4.5);
        assert_eq!(history.familiarity(curve), 0.15);
        assert_eq!(history.familiarity(PitchType::Slider), 0.0);

        for _ in 0..32 {
            history.record(curve);
            history.record(fastball);
        }
        assert!(history.familiarity(curve) > 0.15);
        assert!(history.familiarity(curve) < 0.30);
        assert_eq!(history.familiarity(fastball), 0.0);
    }
}
