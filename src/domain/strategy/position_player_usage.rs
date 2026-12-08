use crate::domain::shared::{
    game::GameResult,
    game_state::ActivePlayer,
    player::{Player, Position},
    team::{Lineup, Team},
};
use crate::domain::util::sigmoid;
use serde::{Deserialize, Serialize};
use std::{cell::Cell, collections::BTreeMap};

pub(crate) const DEFENSIVE_CHANGE_FIRST_INNING: u8 = 4;
pub(crate) const DEFENSIVE_CHANGE_MIN_FATIGUE: f64 = 0.80;
pub(crate) const DEFENSIVE_CHANGE_MIN_FATIGUE_DROP: f64 = 0.20;
pub(crate) const DEFENSIVE_CHANGE_MIN_GAIN: f64 = 0.04;
pub(crate) const REPLACEMENT_MAX_FATIGUE: f64 = 0.65;
pub(crate) const PINCH_HIT_FIRST_INNING: u8 = 7;
pub(crate) const PINCH_HIT_MAX_RUN_DIFFERENCE: u8 = 3;
pub(crate) const PINCH_HIT_MAX_FATIGUE: f64 = 1.0;
pub(crate) const PINCH_HIT_MIN_GAIN: f64 = 0.05;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
#[value(rename_all = "snake_case")]
pub enum ManagerLineupStrategy {
    #[default]
    Balanced,
    BattingFirst,
    DefenseFirst,
    ConditionFirst,
}

impl ManagerLineupStrategy {
    pub const ALL: [Self; 4] = [
        Self::Balanced,
        Self::BattingFirst,
        Self::DefenseFirst,
        Self::ConditionFirst,
    ];

    pub fn is_balanced(&self) -> bool {
        *self == Self::Balanced
    }

    pub(crate) fn defensive_weight(self, position: Position) -> f64 {
        let baseline = match position {
            Position::FB | Position::TB | Position::LF | Position::RF => 0.30,
            Position::C => 0.55,
            Position::DH => return 0.0,
            _ => 0.40,
        };
        baseline
            + match self {
                Self::BattingFirst => -0.15,
                Self::DefenseFirst => 0.15,
                Self::Balanced | Self::ConditionFirst => 0.0,
            }
    }
}

thread_local! {
    static CATCHER_LINEUP_FATIGUE_SCALE: Cell<f64> = const { Cell::new(1.0) };
}

/// Temporarily scale only the opening-lineup fatigue deduction for catchers.
pub fn with_catcher_lineup_fatigue_scale<T>(scale: f64, run: impl FnOnce() -> T) -> T {
    struct Restore(f64);
    impl Drop for Restore {
        fn drop(&mut self) {
            CATCHER_LINEUP_FATIGUE_SCALE.set(self.0);
        }
    }

    let _restore = Restore(CATCHER_LINEUP_FATIGUE_SCALE.replace(scale));
    run()
}

/// History available before the opening lineup is selected.
#[derive(Clone, Copy)]
pub struct PositionPlayerPregame<'a> {
    pub fatigue: &'a BTreeMap<i64, f64>,
    pub batting_form: Option<&'a BTreeMap<i64, f64>>,
}

impl PositionPlayerPregame<'_> {
    pub(crate) fn score(
        self,
        strategy: ManagerLineupStrategy,
        player: &Player,
        position: Position,
    ) -> f64 {
        let fatigue = self
            .fatigue
            .get(&player.info.id)
            .copied()
            .unwrap_or_default();
        let form = self
            .batting_form
            .and_then(|form| form.get(&player.info.id))
            .copied()
            .unwrap_or_default();
        let (fatigue_scale, form_weight) = match strategy {
            ManagerLineupStrategy::ConditionFirst => (1.6, 0.25),
            _ => (1.0, 0.05),
        };
        let catcher_scale = if position == Position::C {
            CATCHER_LINEUP_FATIGUE_SCALE.get()
        } else {
            1.0
        };
        score(
            player,
            position,
            strategy.defensive_weight(position),
            fatigue * fatigue_scale * catcher_scale,
        ) + form_weight * form
    }
}

/// Fraction of position-player fatigue that remains after one calendar day.
pub const POSITION_PLAYER_DAILY_FATIGUE_RETENTION: f64 = 0.45;

/// Load accumulated during one game, on the same scale as pregame fatigue.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct PositionPlayerWorkload {
    pub fielding: f64,
    pub running: f64,
    pub batting: f64,
}

impl PositionPlayerWorkload {
    pub fn total(self) -> f64 {
        self.fielding + self.running + self.batting
    }

    pub(crate) fn remaining(self, elapsed_days: i64) -> f64 {
        self.total() * POSITION_PLAYER_DAILY_FATIGUE_RETENTION.powf(elapsed_days as f64)
    }
}

pub(crate) fn position_player_fatigue(
    entering: &BTreeMap<i64, f64>,
    game: &GameResult,
    id: i64,
) -> f64 {
    entering.get(&id).copied().unwrap_or_default()
        + game
            .position_player_workloads
            .get(&id)
            .copied()
            .unwrap_or_default()
            .total()
}

/// Midgame replacements use the existing fatigue and ability thresholds.
fn replacement_score(player: &Player, position: Position, fatigue: f64) -> f64 {
    let defensive_weight = if position == Position::C { 0.55 } else { 0.40 };
    score(player, position, defensive_weight, fatigue)
}

fn score(player: &Player, position: Position, defensive_weight: f64, fatigue: f64) -> f64 {
    let bat = batting_score(player);
    if position == Position::DH {
        return bat - 0.25 * fatigue;
    }
    let Ok(field) = player.fielder() else {
        return f64::NEG_INFINITY;
    };
    let defense = (sigmoid(field.catching)
        + sigmoid((field.running_speed - 7.0) / 0.75)
        + sigmoid((0.5 - field.reaction) / 0.15)
        + sigmoid((field.throw_speed - 35.0) / 5.0)
        + sigmoid((0.65 - field.prep_time) / 0.15))
        / 5.0;
    (1.0 - defensive_weight) * bat + defensive_weight * defense - 0.45 * fatigue
}

fn batting_score(player: &Player) -> f64 {
    player
        .batter()
        .map_or(f64::NEG_INFINITY, |batter| batter.score())
}

pub(crate) struct PinchHit<'a> {
    pub hitter: &'a Player,
    pub defender: &'a Player,
    pub position: Position,
}

pub(crate) struct PositionPlayers<'a> {
    pub team: &'a Team,
    pub entering: &'a BTreeMap<i64, f64>,
    pub pending: Option<PinchHit<'a>>,
}

impl<'a> PositionPlayers<'a> {
    fn fatigue(&self, id: i64, game: &GameResult) -> f64 {
        position_player_fatigue(self.entering, game, id)
    }

    fn bench(&self, game: &GameResult) -> impl Iterator<Item = &'a Player> {
        self.team.players.iter().filter(|p| {
            p.defense_skills.position != Position::P
                && p.offense_skills.batter.is_some()
                && !game
                    .player_entries
                    .iter()
                    .any(|entry| entry.player_id == p.info.id)
        })
    }

    fn best_replacement(
        &self,
        game: &GameResult,
        position: Position,
        exclude: i64,
    ) -> Option<&'a Player> {
        self.bench(game)
            .filter(|p| p.info.id != exclude)
            .filter(|p| position == Position::DH || p.defense_skills.position == position)
            .filter(|p| self.fatigue(p.info.id, game) < REPLACEMENT_MAX_FATIGUE)
            .max_by(|a, b| {
                replacement_score(a, position, self.fatigue(a.info.id, game))
                    .total_cmp(&replacement_score(
                        b,
                        position,
                        self.fatigue(b.info.id, game),
                    ))
                    .then_with(|| b.info.id.cmp(&a.info.id))
            })
    }

    pub fn defensive_change(
        &self,
        game: &GameResult,
        lineup: &Lineup,
    ) -> Option<(i64, &'a Player, Position)> {
        lineup
            .players
            .iter()
            .filter_map(|active| {
                let position = active.fielding_position?;
                let fatigue = self.fatigue(active.id, game);
                if position == Position::P || fatigue < DEFENSIVE_CHANGE_MIN_FATIGUE {
                    return None;
                }
                let outgoing = self.team.players.iter().find(|p| p.info.id == active.id)?;
                let replacement = self.best_replacement(game, position, active.id)?;
                let incoming_fatigue = self.fatigue(replacement.info.id, game);
                let gain = replacement_score(replacement, position, incoming_fatigue)
                    - replacement_score(outgoing, position, fatigue);
                (incoming_fatigue + DEFENSIVE_CHANGE_MIN_FATIGUE_DROP < fatigue
                    && gain > DEFENSIVE_CHANGE_MIN_GAIN)
                    .then_some((active.id, replacement, position, gain))
            })
            .max_by(|a, b| a.3.total_cmp(&b.3))
            .map(|(id, replacement, position, _)| (id, replacement, position))
    }

    pub fn pinch_hit(&self, game: &GameResult, active: &ActivePlayer) -> Option<PinchHit<'a>> {
        let outgoing = self.team.players.iter().find(|p| p.info.id == active.id)?;
        let position = active.fielding_position.unwrap_or(Position::DH);
        let score = |p: &Player| batting_score(p) - 0.12 * self.fatigue(p.info.id, game);
        let hitter = self
            .bench(game)
            .filter(|p| self.fatigue(p.info.id, game) < PINCH_HIT_MAX_FATIGUE)
            .filter(|p| score(p) > score(outgoing) + PINCH_HIT_MIN_GAIN)
            // A hitter can be rested from defense only if another unused player can take the slot.
            .filter_map(|hitter| {
                let defender = self.best_replacement(game, position, hitter.info.id)?;
                Some(PinchHit {
                    hitter,
                    defender,
                    position,
                })
            })
            .max_by(|a, b| {
                score(a.hitter)
                    .total_cmp(&score(b.hitter))
                    .then_with(|| b.hitter.info.id.cmp(&a.hitter.info.id))
            });
        hitter
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::test_support::player;

    #[test]
    fn catcher_lineup_trial_only_scales_catchers_pregame_fatigue_deduction() {
        let catcher = player(7, Position::C, None);
        let history = PositionPlayerPregame {
            fatigue: &BTreeMap::from([(7, 0.50)]),
            batting_form: None,
        };
        for strategy in ManagerLineupStrategy::ALL {
            let baseline = history.score(strategy, &catcher, Position::C);
            let dh = history.score(strategy, &catcher, Position::DH);
            let replacement = replacement_score(&catcher, Position::C, 0.50);
            let rested = PositionPlayerPregame {
                fatigue: &BTreeMap::new(),
                batting_form: None,
            }
            .score(strategy, &catcher, Position::C);
            for scale in [0.50, 0.25] {
                with_catcher_lineup_fatigue_scale(scale, || {
                    let adjusted = history.score(strategy, &catcher, Position::C);
                    assert!((rested - adjusted - scale * (rested - baseline)).abs() < 1e-12);
                    assert_eq!(history.score(strategy, &catcher, Position::DH), dh);
                    assert_eq!(replacement_score(&catcher, Position::C, 0.50), replacement);
                });
                assert_eq!(history.score(strategy, &catcher, Position::C), baseline);
            }
        }
    }
}
