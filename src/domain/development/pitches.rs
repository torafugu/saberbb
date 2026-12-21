//! Pitch-specific technique. Control stays in the native units of pitch_skill.
use super::Career;
use crate::domain::shared::player::PitchType::{self, *};
use strum::IntoEnumIterator;

// Calibration of the shipped pitch_type control distributions.
fn scale(kind: PitchType) -> (f64, f64) {
    match kind {
        FourSeamFastball => (0., 1.),
        Curveball => (0.8, 0.016),
        Cutter | Slider | Splitter | Changeup => (0.9, 0.018),
    }
}
fn relative(kind: PitchType, control: f64) -> f64 {
    let (mean, sd) = scale(kind);
    (control - mean) / sd
}

pub(crate) fn error_scale(kind: PitchType, control: f64) -> f64 {
    1. - 0.10 * relative(kind, control).tanh()
}

#[derive(Default, Clone, Copy)]
pub(crate) struct Record {
    pub thrown: u32,
    pub hbp: u32,
    pub whiffs: u32,
    pub homers: u32,
    pub mean_square_error: Option<f64>,
}
impl Record {
    // Shrink evidence from small samples. Never reward raw innings indefinitely.
    fn feedback(self) -> f64 {
        ((self.whiffs as f64
            - 0.18 * self.thrown as f64
            - 3. * self.homers as f64
            - 2. * self.hbp as f64)
            / (200. + self.thrown as f64))
            .clamp(-0.10, 0.10)
    }
}
#[derive(Clone, Copy)]
pub(crate) struct Pitch {
    pub kind: PitchType,
    pub mastery: f64,
    pub cap: f64,
    pub base_control: f64,
    pub base_usage: f64,
    pub learned: bool,
    pub record: Record,
}

// Fixed affinity per pitcher and pitch, independent of simulation order.
fn aptitude(id: i64, kind: PitchType) -> f64 {
    let mut x = kind
        .as_ref()
        .bytes()
        .fold(id as u64, |n, b| n.wrapping_mul(31).wrapping_add(b as u64));
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
    ((x ^ (x >> 31)) >> 11) as f64 / (1u64 << 53) as f64
}
fn initial(kind: PitchType, control: f64) -> f64 {
    (60. + 12. * relative(kind, control)).clamp(40., 90.)
}
impl Pitch {
    pub fn existing(id: i64, kind: PitchType, control: f64, usage: f64) -> Self {
        let mastery = initial(kind, control);
        Self {
            kind,
            mastery,
            cap: mastery + (100. - mastery) * (0.15 + 0.8 * aptitude(id, kind)),
            base_control: control,
            base_usage: usage,
            learned: false,
            record: Record::default(),
        }
    }
    pub fn control(self) -> f64 {
        let start = if self.learned {
            60.
        } else {
            initial(self.kind, self.base_control)
        };
        self.base_control + (self.mastery - start) * scale(self.kind).1 / 12.
    }
    pub fn usage(self) -> f64 {
        let adjustment = if self.learned {
            -0.5 - 2.5 * ((60. - self.mastery) / 20.).clamp(0., 1.)
        } else {
            (self.mastery - initial(self.kind, self.base_control)) / 60.
        };
        self.base_usage + adjustment + 3. * self.record.feedback()
    }
}

pub(crate) fn advance(id: i64, career: Career, pitches: &mut Vec<Pitch>) {
    if pitches.is_empty() {
        return;
    }
    // A shallow repertoire or a struggling secondary pitch can motivate a project.
    let need = pitches.len() <= 2 || pitches.iter().any(|p| p.record.feedback() < -0.035);
    if pitches.len() < 5 && !pitches.iter().any(|p| p.learned && p.mastery < 60.) {
        let score = |kind: PitchType| {
            let similar = matches!(kind, Changeup | Splitter)
                && pitches
                    .iter()
                    .any(|p| matches!(p.kind, Changeup | Splitter))
                || matches!(kind, Cutter | Slider)
                    && pitches.iter().any(|p| matches!(p.kind, Cutter | Slider));
            aptitude(id, kind) - if similar { 0.16 } else { 0. }
        };
        if let Some(kind) = PitchType::iter()
            .filter(|&k| k != FourSeamFastball && !pitches.iter().any(|p| p.kind == k))
            .max_by(|&a, &b| score(a).total_cmp(&score(b)))
            && score(kind) > (if need { 0.38 } else { 0.83 }) + 0.018 * (career.age - 27.).max(0.)
        {
            let usage = pitches.iter().map(|p| p.base_usage).sum::<f64>() / pitches.len() as f64;
            pitches.push(Pitch {
                kind,
                mastery: 0.,
                cap: 62. + 35. * aptitude(id, kind),
                base_control: scale(kind).0,
                base_usage: usage,
                learned: true,
                record: Record::default(),
            });
        }
    }
    let weight = |p: &Pitch| {
        if p.learned && p.mastery < 60. {
            4.
        } else {
            1. - 3. * p.record.feedback()
        }
    };
    let total: f64 = pitches.iter().map(weight).sum();
    let workload: u32 = pitches.iter().map(|p| p.record.thrown).sum();
    let practice = career.trainability * (1. - 0.025 * (career.age - 29.).max(0.)).max(0.45);
    for p in pitches {
        let share = weight(p) / total;
        let experience = 1. - (-(p.record.thrown as f64) / 350.).exp();
        let rate = 0.55 * practice * share + career.technique_rate * experience;
        let fade = if workload >= 300 && p.record.thrown < 10 && p.mastery >= 60. {
            2.
        } else {
            0.
        };
        // Once cleared for games a pitch stays available, even after disuse.
        p.mastery = (p.mastery + (p.cap - p.mastery) * (1. - (-rate).exp()) - fade).min(p.cap);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::development::Origin;
    #[test]
    fn relative_command_is_bounded_and_comparable() {
        for kind in PitchType::iter() {
            let (mean, sd) = scale(kind);
            assert_eq!(error_scale(kind, mean), 1.);
            assert!(
                (error_scale(kind, mean + sd) - error_scale(FourSeamFastball, 1.)).abs() < 1e-12
            );
            assert!(error_scale(kind, mean - sd) > 1.);
            assert!(error_scale(kind, mean + 100. * sd) >= 0.9);
        }
    }
    #[test]
    fn practice_competes_with_new_projects_and_exposure_saturates() {
        let career = Career::new(Origin::HighSchool, 18., || 0.5);
        let fastball = Pitch::existing(1, FourSeamFastball, 0., 0.);
        let mut trained = vec![fastball; 5];
        trained[1].record.thrown = 600;
        trained[1].record.whiffs = 108;
        trained[2].mastery = trained[2].cap;
        let mut project = trained.clone();
        project[4].learned = true;
        project[4].mastery = 0.;
        advance(1, career, &mut trained);
        advance(1, career, &mut project);
        assert!(trained[1].mastery > trained[0].mastery);
        assert!(trained[2].mastery < trained[2].cap);
        assert!(project[0].mastery < trained[0].mastery);
        for _ in 0..80 {
            advance(1, career, &mut project);
        }
        assert!(project[4].mastery >= 60.);
        assert!(project.iter().all(|p| p.mastery <= p.cap));
    }
}
