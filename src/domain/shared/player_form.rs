//! Seeded stretches of form that persist across games without mutating roster ratings.
use super::{
    game::GameSchedule,
    player::{BatterInfo, PitcherInfo, SWING_SPEED_AVG},
};
use crate::domain::{
    random_provider::{RandomProvider, RealRng},
    util::sigmoid,
};
use chrono::NaiveDate;
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Form {
    Hot,
    Neutral,
    Cold,
}

impl Form {
    fn intensity(self, ability: f64) -> f64 {
        match self {
            Self::Hot => 1.5 - ability,
            Self::Neutral => 0.0,
            Self::Cold => -(0.5 + ability),
        }
    }

    fn span(self, consistency: f64, rng: &mut dyn RandomProvider) -> usize {
        // The roster's normal distribution is centered at 0.030 with SD 0.012.
        let consistency = if consistency.is_finite() {
            consistency
        } else {
            0.030
        };
        let bias = ((consistency - 0.030) / 0.024).clamp(-1.0, 1.0) * 3.0;
        match self {
            Self::Hot => (5.0 + bias).round() as usize + rng.gen_range(0, 4),
            Self::Cold => (5.0 - bias).round() as usize + rng.gen_range(0, 4),
            Self::Neutral => rng.gen_range(2, 4),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormCycle {
    Hot,
    AfterHot,
    Cold,
    AfterCold,
}

impl FormCycle {
    fn form(self) -> Form {
        match self {
            Self::Hot => Form::Hot,
            Self::Cold => Form::Cold,
            Self::AfterHot | Self::AfterCold => Form::Neutral,
        }
    }
}

pub fn form_cycle_on(
    id: i64,
    season: u16,
    date: NaiveDate,
    seed: Option<u64>,
    consistency: f64,
    pitching: bool,
) -> FormCycle {
    let mut hash = Sha256::new();
    hash.update(b"saberbb:player-form:v1\0");
    hash.update(id.to_le_bytes());
    hash.update(season.to_le_bytes());
    hash.update(seed.unwrap_or(0).to_le_bytes());
    hash.update([u8::from(pitching)]);
    let bytes = hash.finalize();
    let mut rng = RealRng::from_seed(u64::from_le_bytes(bytes[..8].try_into().unwrap()));
    // Warm up before the first scheduled game to avoid an opening-day transition.
    let start = NaiveDate::from_ymd_opt(i32::from(season), 1, 1).unwrap();
    let mut remaining = ((date - start).num_days() + 28).max(0) as usize;
    let mut next = if rng.random_bool(0.5) {
        Form::Hot
    } else {
        Form::Cold
    };

    loop {
        for phase in [next, Form::Neutral] {
            let span = phase.span(consistency, &mut rng);
            if remaining < span {
                return match phase {
                    Form::Hot => FormCycle::Hot,
                    Form::Cold => FormCycle::Cold,
                    Form::Neutral if next == Form::Hot => FormCycle::AfterHot,
                    Form::Neutral => FormCycle::AfterCold,
                };
            }
            remaining -= span;
        }
        next = if next == Form::Hot {
            Form::Cold
        } else {
            Form::Hot
        };
    }
}

/// Batting form scheduled for this player and date, independent of whether its effects are enabled.
pub fn batting_form_on(
    player_id: i64,
    season: u16,
    date: NaiveDate,
    seed: Option<u64>,
    consistency: f64,
) -> Form {
    form_cycle_on(player_id, season, date, seed, consistency, false).form()
}

/// A longer spell overlays the normal cycle without changing the roster or
/// consuming simulation RNG. The final third tapers back to normal.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Spell {
    Slump(f64),
    Yips(f64),
}

pub fn spell_on(
    id: i64,
    season: u16,
    date: NaiveDate,
    seed: Option<u64>,
    consistency: f64,
    pitching: bool,
) -> Option<Spell> {
    let start = NaiveDate::from_ymd_opt(season.into(), 3, 1)?;
    let day = (date - start).num_days();
    let mut hash = Sha256::new();
    hash.update(b"saberbb:spell:v1");
    hash.update(id.to_le_bytes());
    hash.update(season.to_le_bytes());
    hash.update(seed.unwrap_or_default().to_le_bytes());
    hash.update([pitching as u8]);
    let bytes = hash.finalize();
    let risk = if consistency.is_finite() {
        (1. - (consistency - 0.03) * 12.).clamp(0.6, 1.4)
    } else {
        1.
    };
    let roll = u16::from_le_bytes([bytes[0], bytes[1]]) as f64 / 65536.;
    let yips = pitching && roll < 0.025 * risk;
    if !yips && roll >= (if pitching { 0.145 } else { 0.12 }) * risk {
        return None;
    }
    let elapsed = day - (i64::from(bytes[2]) * 184 / 256);
    let span = if yips {
        35 + i64::from(bytes[3] % 50)
    } else {
        21 + i64::from(bytes[3] % 29)
    };
    if !(0..span).contains(&elapsed) {
        return None;
    }
    let strength = (3. * (span - elapsed) as f64 / span as f64).min(1.);
    Some(if yips {
        Spell::Yips(strength)
    } else {
        Spell::Slump(strength)
    })
}

fn apply_batting_form(batter: &mut BatterInfo, form: Form) {
    if form == Form::Neutral {
        return;
    }
    let timing = batter.swing_timing();
    batter.swing_timing = Some(timing + 0.12 * form.intensity(sigmoid(timing)));
    batter.bat_control += 0.12 * form.intensity(sigmoid(batter.bat_control));
    batter.batting_eye += 0.10 * form.intensity(sigmoid(batter.batting_eye));
    let speed = sigmoid((batter.swing_speed - SWING_SPEED_AVG) / 3.0);
    batter.swing_speed *= 1.0 + 0.009 * form.intensity(speed);
}

fn apply_pitching_form(pitcher: &mut PitcherInfo, form: Form, reference_speed: f64) {
    if form == Form::Neutral {
        return;
    }
    pitcher.control += 0.14 * form.intensity(sigmoid(pitcher.control));
    let speed = sigmoid((pitcher.velocity / reference_speed - 1.0) / 0.05);
    pitcher.velocity *= 1.0 + 0.006 * form.intensity(speed);
}

#[cfg(test)]
pub(crate) fn apply_player_form(game: &mut GameSchedule, seed: Option<u64>) {
    apply_with_training(game, seed, &Default::default());
}

pub(crate) fn apply_with_training(
    game: &mut GameSchedule,
    seed: Option<u64>,
    windows: &std::collections::BTreeMap<i64, crate::domain::registration::farm::Window>,
) {
    apply_observed(game, seed, windows, |_, _, _| {});
}

pub(crate) fn apply_observed(
    game: &mut GameSchedule,
    seed: Option<u64>,
    windows: &std::collections::BTreeMap<i64, crate::domain::registration::farm::Window>,
    mut observe: impl FnMut(i64, FormCycle, FormCycle),
) {
    let (season, date) = (game.season, game.planned_date);
    for player in game
        .away_team
        .players
        .iter_mut()
        .chain(&mut game.home_team.players)
    {
        let id = player.info.id;
        let mut adjusted = |cycle| {
            let trained = windows
                .get(&id)
                .map_or(cycle, |w| w.adjust(id, date, seed, cycle));
            observe(id, cycle, trained);
            trained.form()
        };
        if let Some(pitcher) = &mut player.defense_skills.pitcher {
            let form = adjusted(form_cycle_on(
                id,
                season,
                date,
                seed,
                pitcher.consistency,
                true,
            ));
            apply_pitching_form(pitcher, form, game.base_four_seam_speed);
            pitcher.control -= match spell_on(id, season, date, seed, pitcher.consistency, true) {
                Some(Spell::Yips(level)) => 1.25 * level,
                Some(Spell::Slump(level)) => 0.24 * level,
                None => 0.,
            };
        } else if let Some(batter) = &mut player.offense_skills.batter {
            let form = adjusted(form_cycle_on(
                id,
                season,
                date,
                seed,
                batter.consistency,
                false,
            ));
            apply_batting_form(batter, form);
            if let Some(Spell::Slump(level)) =
                spell_on(id, season, date, seed, batter.consistency, false)
            {
                batter.swing_timing = Some(batter.swing_timing() - 0.25 * level);
                batter.batting_eye -= 0.15 * level;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::random_provider::FixedRng;
    use crate::domain::shared::player::RL;
    use crate::domain::test_support::{batter_info, pitcher_info};

    #[test]
    fn spells_are_repeatable_and_recover_without_an_injury() {
        let start = NaiveDate::from_ymd_opt(2026, 3, 1).unwrap();
        for pitching in [false, true] {
            let at = |id, day| {
                spell_on(
                    id,
                    2026,
                    start + chrono::Duration::days(day),
                    Some(42),
                    0.03,
                    pitching,
                )
            };
            let id = (1..5000)
                .find(|&id| {
                    matches!(
                        (pitching, at(id, 105)),
                        (true, Some(Spell::Yips(_))) | (false, Some(Spell::Slump(_)))
                    )
                })
                .unwrap();
            let spell: Vec<_> = (0..300).filter_map(|day| at(id, day)).collect();
            assert!(spell.len() >= 21);
            assert_eq!(
                spell,
                (0..300).filter_map(|day| at(id, day)).collect::<Vec<_>>()
            );
            assert!(matches!(spell.last(), Some(Spell::Slump(x)|Spell::Yips(x)) if *x<0.2));
            assert_eq!(at(id, 290), None);
        }
    }

    #[test]
    fn high_consistency_extends_hot_form_and_shortens_cold_form() {
        let span = |form: Form, consistency| form.span(consistency, &mut FixedRng::new(0.5));
        assert!(span(Form::Hot, 0.054) > span(Form::Hot, 0.006));
        assert!(span(Form::Cold, 0.054) < span(Form::Cold, 0.006));
        assert_eq!(span(Form::Neutral, 0.054), span(Form::Neutral, 0.006));
    }

    #[test]
    fn form_rewards_low_ability_and_penalizes_high_ability_more() {
        let delta = |form, control| {
            let mut batter = batter_info(RL::Right);
            batter.bat_control = control;
            apply_batting_form(&mut batter, form);
            batter.bat_control - control
        };
        assert!(delta(Form::Hot, -1.0) > delta(Form::Hot, 1.0));
        assert!(delta(Form::Cold, 1.0) < delta(Form::Cold, -1.0));

        let mut pitcher = pitcher_info();
        let before = pitcher.clone();
        apply_pitching_form(&mut pitcher, Form::Hot, 40.833);
        assert!(pitcher.control > before.control && pitcher.velocity > before.velocity);
        assert_eq!(pitcher.consistency, before.consistency);
        let mut pitcher = before.clone();
        apply_pitching_form(&mut pitcher, Form::Cold, 40.833);
        assert!(pitcher.control < before.control && pitcher.velocity < before.velocity);
    }

    #[test]
    fn dated_form_is_reproducible_and_hot_cold_stretches_last_multiple_days() {
        let start = NaiveDate::from_ymd_opt(2026, 4, 1).unwrap();
        let phase = |day| {
            form_cycle_on(
                938,
                2026,
                start + chrono::Days::new(day),
                Some(42),
                0.03,
                false,
            )
        };
        use FormCycle::*;
        let cycles: Vec<_> = (0..45).map(phase).collect();
        for pair in cycles.windows(2) {
            assert!(
                pair[0] == pair[1]
                    || matches!(
                        (pair[0], pair[1]),
                        (Hot, AfterHot) | (AfterHot, Cold) | (Cold, AfterCold) | (AfterCold, Hot)
                    )
            );
        }
        let phase = |day| phase(day).form();
        let phases: Vec<_> = (0..45).map(phase).collect();
        assert_eq!(phases, (0..45).map(phase).collect::<Vec<_>>());
        assert!(
            phases
                .windows(5)
                .any(|days| days.iter().all(|&form| form == Form::Hot))
        );
        assert!(
            phases
                .windows(5)
                .any(|days| days.iter().all(|&form| form == Form::Cold))
        );
    }
}
