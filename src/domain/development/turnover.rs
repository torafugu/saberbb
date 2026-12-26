//! End-of-season decisions. The talent score is standardized within each role.
use super::super::shared::player::Position;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Review {
    pub id: i64,
    pub team: u16,
    pub number: u8,
    pub position: Position,
    pub age: i32,
    pub seasons: i32,
    pub usage: f64,
    pub ability: f64,
    pub decline: f64,
    pub permanent: f64,
    pub injury_days: f64,
    pub recent_days: f64,
    pub wear: f64,
    pub career_ending: bool,
}

#[derive(Debug, PartialEq, Clone, Copy)]
pub(crate) enum Exit {
    Injury,
    Retirement,
    Release,
}

impl Review {
    fn health_risk(self) -> f64 {
        // Count fresh absences once. The previous two seasons amplify a recurrence
        // but do not independently repeat the same injury draw every winter.
        let prior = (self.injury_days - self.recent_days).max(0.);
        let recovery = ((self.recent_days - 30.).max(0.) / 335.).min(1.);
        let vulnerability = 0.10
            + 0.12 * (prior / 120.).min(1.)
            + 0.08 * ((self.age - 28).max(0) as f64 / 10.).min(1.)
            + 0.08 * (1. - self.usage);
        let chronic = (self.permanent - 0.025).max(0.) * 0.60 + (self.wear - 0.08).max(0.) * 0.10;
        (recovery * vulnerability + chronic).min(0.45)
    }

    fn medical_exit(self) -> bool {
        use crate::domain::random_provider::{RandomProvider, RealRng};
        let seed = (self.id as u64).wrapping_mul(0x9e3779b97f4a7c15) ^ self.age as u64 ^ 0x5ca4;
        self.career_ending || RealRng::from_seed(seed).random_bool(self.health_risk())
    }

    // Stable individual willingness to keep playing and a separate yearly draw.
    fn retires(self) -> bool {
        use crate::domain::random_provider::{RandomProvider, RealRng};
        let seed = (self.id as u64).wrapping_mul(0x9e3779b97f4a7c15);
        let resolve = RealRng::from_seed(seed).range_f64(-2., 2.);
        let effective_age = self.age as f64 - resolve - self.usage * 3. - self.ability
            + self.decline
            + self.permanent * 20.
            + (self.injury_days / 120.).min(2.);
        let chance = 1. / (1. + ((38. - effective_age) / 1.55).exp());
        self.age >= 29 && RealRng::from_seed(seed ^ self.age as u64).random_bool(chance)
    }
    fn keep_score(self) -> f64 {
        self.ability + self.usage * 2.
            - (self.age - 26).max(0) as f64 * 0.08
            - self.decline * 0.3
            - self.permanent * 2.
    }
}

/// Never force a release just to fill a quota. Injury retirements have no cap.
pub(crate) fn departures(club: &[Review]) -> Vec<(Review, Exit)> {
    let mut leaving = Vec::new();
    let mut fringe = Vec::new();
    for &p in club {
        if p.medical_exit() {
            leaving.push((p, Exit::Injury));
        } else if p.retires() {
            leaving.push((p, Exit::Retirement));
        } else if p.seasons >= 3
            && p.age >= 24
            && p.usage < 0.35
            && p.keep_score() < 0.0
            && p.injury_days < 90.
        {
            fringe.push(p);
        }
    }
    fringe.sort_by(|a, b| {
        a.keep_score()
            .total_cmp(&b.keep_score())
            .then(a.id.cmp(&b.id))
    });
    let slots = club.len() / 16;
    leaving.extend(fringe.into_iter().take(slots).map(|p| (p, Exit::Release)));
    leaving
}

#[cfg(test)]
mod tests {
    use super::*;
    fn player(id: i64) -> Review {
        Review {
            id,
            team: 1,
            number: 1,
            position: Position::P,
            age: 27,
            seasons: 4,
            usage: 0.,
            ability: -1.,
            decline: 0.,
            permanent: 0.,
            injury_days: 0.,
            recent_days: 0.,
            wear: 0.,
            career_ending: false,
        }
    }
    #[test]
    fn protect_rookies_regulars_and_rehabbing_players() {
        let mut club: Vec<_> = (1..=48).map(player).collect();
        club[0].seasons = 2;
        club[1].usage = 1.;
        club[2].injury_days = 100.;
        club[3].age = 22;
        club[4].ability = 2.;
        club[5].career_ending = true;
        club[6].age = 60;
        assert_eq!(
            departures(&club)
                .iter()
                .map(|(p, k)| (p.id, *k))
                .collect::<Vec<_>>(),
            [
                (6, Exit::Injury),
                (7, Exit::Retirement),
                (8, Exit::Release),
                (9, Exit::Release),
                (10, Exit::Release)
            ]
        );
    }
    #[test]
    fn heavy_wear_can_end_a_young_career() {
        let mut cases = 0;
        for id in 1..=500 {
            let mut p = player(id);
            assert!(!p.medical_exit());
            p.permanent = 0.2;
            cases += usize::from(p.medical_exit());
        }
        assert!((1..100).contains(&cases));
    }
    #[test]
    fn recovery_and_recurrence_affect_medical_exits_only() {
        let mut p = player(123);
        p.injury_days = 260.;
        assert_eq!(p.health_risk(), 0.);
        p.recent_days = 260.;
        let single = p.health_risk();
        assert!(single > 0. && !p.retires());
        p.injury_days += 100.;
        assert!(p.health_risk() > single);
        let id = (1..1000)
            .find(|&id| Review { id, ..p }.medical_exit())
            .unwrap();
        assert_eq!(departures(&[Review { id, ..p }])[0].1, Exit::Injury);
    }

    #[test]
    fn healthy_regulars_last_longer() {
        let mut regular = 0;
        let mut reserve = 0;
        for id in 1..=500 {
            let mut p = player(id);
            p.age = 37;
            reserve += usize::from(p.retires());
            p.usage = 1.;
            p.ability = 1.;
            regular += usize::from(p.retires());
        }
        assert!(regular < reserve && regular > 0 && reserve < 500);
    }
}
