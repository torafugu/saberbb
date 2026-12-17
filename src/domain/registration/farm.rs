//! Rolling development-league estimates. Never write these lines into official stats.
use super::{Player, Position, ability};
use crate::domain::shared::player_form::FormCycle;
use chrono::{Datelike, NaiveDate};
use sha2::{Digest, Sha256};

#[derive(Clone, Default, Debug)]
pub(crate) struct Window {
    pub dates: Vec<NaiveDate>,
    pub days_since_call: i64,
}

// One independent stream per player and date. Dropping a day from the window
// never redraws the retained games or consumes any first-team random numbers.
fn draw(id: i64, day: i32, seed: Option<u64>, kind: u8) -> [u8; 32] {
    Sha256::new()
        .chain_update(b"saberbb:farm:v1")
        .chain_update(id.to_le_bytes())
        .chain_update(day.to_le_bytes())
        .chain_update(seed.unwrap_or_default().to_le_bytes())
        .chain_update([kind])
        .finalize()
        .into()
}

impl Window {
    pub fn adjust(
        &self,
        id: i64,
        date: NaiveDate,
        seed: Option<u64>,
        phase: FormCycle,
    ) -> FormCycle {
        // Give a stable chance of moving up a single step. Never turn cold directly into hot.
        let training = self.dates.len().min(10) as f64 / 10.;
        let carry = (1. - self.days_since_call as f64 / 5.).clamp(0., 1.);
        let roll = draw(id, date.num_days_from_ce() / 4, seed, 0)[0] as f64 / 256.;
        if roll >= 0.25 * training * carry {
            return phase;
        }
        match phase {
            FormCycle::Cold => FormCycle::AfterCold,
            FormCycle::AfterHot | FormCycle::AfterCold => FormCycle::Hot,
            FormCycle::Hot => phase,
        }
    }

    pub fn line(&self, player: &Player, seed: Option<u64>) -> Line {
        let talent = (ability(player) - 0.5).clamp(-0.3, 0.3);
        let mut line = Line::default();
        let pitching = player.defense_skills.position == Position::P;
        for &date in &self.dates {
            let bytes = draw(player.info.id, date.num_days_from_ce(), seed, 1);
            if pitching {
                // Roughly one three-inning outing every four team dates.
                if bytes[0] >= 64 {
                    continue;
                }
                line.innings += 3;
                for b in &bytes[1..13] {
                    if (*b as f64 / 256.) < 0.11 - talent * 0.18 {
                        line.runs += 1;
                    }
                }
            } else {
                for b in &bytes[..4] {
                    let x = *b as f64 / 256.;
                    if x < 0.09 {
                        line.walks += 1;
                        continue;
                    }
                    line.ab += 1;
                    if x < 0.33 + talent * 0.25 {
                        line.hits += 1;
                        line.bases += if x < 0.115 {
                            4
                        } else if x < 0.120 {
                            3
                        } else if x < 0.165 {
                            2
                        } else {
                            1
                        };
                    }
                }
            }
        }
        line
    }
}

#[derive(Default, Clone, Copy, Debug, serde::Serialize)]
pub(crate) struct Line {
    pub ab: u32,
    pub hits: u32,
    pub walks: u32,
    pub bases: u32,
    pub innings: u32,
    pub runs: u32,
}

impl Line {
    pub fn pa(self) -> u32 {
        self.ab + self.walks
    }
    pub fn ops(self) -> f64 {
        (self.hits + self.walks) as f64 / self.pa().max(1) as f64
            + self.bases as f64 / self.ab.max(1) as f64
    }
    pub fn ra9(self) -> f64 {
        9. * self.runs as f64 / self.innings.max(1) as f64
    }

    // Shrink small samples and cap the effect below major changes in ability.
    pub fn adjustment(self) -> f64 {
        let value = if self.innings > 0 {
            (4. - self.ra9()) * 0.02 * self.innings as f64 / (self.innings + 12) as f64
        } else {
            (self.ops() - 0.76) * 0.3 * self.pa() as f64 / (self.pa() + 40) as f64
        };
        value.clamp(-0.06, 0.06)
    }

    pub fn breakout(self) -> bool {
        (self.innings >= 12 || self.pa() >= 40) && self.adjustment() >= 0.03
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::test_support::{player, test_date};
    #[test]
    fn daily_lines_are_repeatable_and_separate_by_role() {
        let w = Window {
            dates: (0..28)
                .map(|d| test_date() - chrono::Days::new(d))
                .collect(),
            ..Default::default()
        };
        let bat = player(12, Position::LF, None);
        let a = w.line(&bat, Some(42));
        assert_eq!(a.pa(), 112);
        assert_eq!(a.innings, 0);
        assert_eq!(a.ops(), w.line(&bat, Some(42)).ops());
        let arm = w.line(&player(1, Position::P, None), Some(42));
        assert_eq!(arm.pa(), 0);
        assert!(arm.innings > 0);
        assert!(arm.adjustment().abs() <= 0.06);
    }

    #[test]
    fn training_only_moves_one_step_and_expires_after_promotion() {
        use FormCycle::*;
        let mut w = Window::default();
        let date = test_date();
        let id = (1..1000)
            .find(|&i| draw(i, date.num_days_from_ce() / 4, None, 0)[0] < 64)
            .unwrap();
        assert_eq!(w.adjust(id, date, None, Cold), Cold);
        w.dates = vec![date; 10];
        assert_eq!(w.adjust(id, date, None, Cold), AfterCold);
        assert_eq!(w.adjust(id, date, None, AfterCold), Hot);
        assert_eq!(w.adjust(id, date, None, Hot), Hot);
        w.days_since_call = 5;
        assert_eq!(w.adjust(id, date, None, AfterHot), AfterHot);
    }
}
