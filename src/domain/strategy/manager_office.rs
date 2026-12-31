use super::pitching_usage::PitcherRole;
use crate::domain::shared::{coverage, player::Position};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub(crate) const REST_DAYS: i64 = 4;
pub(crate) const ROTATION_SIZE: usize = 6;
pub(crate) const SETUP_SLOTS: usize = 2;
pub(crate) const PINCH_HITTERS: usize = 3;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Rotation {
    pub starters: Vec<i64>,
    pub setups: Vec<i64>,
    pub closer: Option<i64>,
    pub others: BTreeMap<i64, PitcherRole>,
}

impl Rotation {
    #[cfg(feature = "gui")]
    pub fn required(&self) -> impl Iterator<Item = i64> + '_ {
        self.starters
            .iter()
            .chain(&self.setups)
            .copied()
            .chain(self.closer)
    }

    pub fn complete(&self) -> bool {
        self.starters.len() == ROTATION_SIZE
            && self.setups.len() == SETUP_SLOTS
            && self.closer.is_some()
    }

    pub fn role(&self, id: i64) -> PitcherRole {
        if self.starters.contains(&id) {
            PitcherRole::Starter
        } else if self.setups.contains(&id) {
            PitcherRole::Setup
        } else if self.closer == Some(id) {
            PitcherRole::Closer
        } else {
            self.others.get(&id).copied().unwrap_or(PitcherRole::Middle)
        }
    }

    pub fn next(&self, last_primary: Option<i64>, available: impl Fn(i64) -> bool) -> Option<i64> {
        let next = last_primary
            .and_then(|id| self.starters.iter().position(|&p| p == id))
            .map_or(0, |index| (index + 1) % self.starters.len());
        let (before, after) = self.starters.split_at(next);
        after
            .iter()
            .chain(before)
            .copied()
            .find(|&id| available(id))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct LineupSlot {
    pub position: Position,
    pub player: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct BattingOrder(pub [LineupSlot; 9]);

impl Default for BattingOrder {
    fn default() -> Self {
        let [_, positions @ ..] = Position::ALL;
        Self(positions.map(|position| LineupSlot {
            position,
            player: None,
        }))
    }
}

impl BattingOrder {
    pub fn assign(
        &self,
        positions: &[Position],
        options: &mut [Vec<usize>],
        ids: &[i64],
    ) -> Vec<Option<usize>> {
        // Keep a choice when the rest of the defensive positions can still be filled.
        let mut result = coverage::assign(options, ids.len());
        for slot in &self.0 {
            let Some(index) = positions.iter().position(|&p| p == slot.position) else {
                continue;
            };
            let Some(player) = slot.player.and_then(|id| ids.iter().position(|&p| p == id)) else {
                continue;
            };
            if !options[index].contains(&player) {
                continue;
            }
            let automatic = std::mem::replace(&mut options[index], vec![player]);
            let assignment = coverage::assign(options, ids.len());
            if assignment.iter().all(Option::is_some) {
                result = assignment;
            } else {
                options[index] = automatic;
            }
        }
        result
    }
}

#[derive(Clone, Default)]
pub(crate) struct GamePlan {
    pub team: u16,
    pub rotation: Rotation,
    pub order: Option<BattingOrder>,
    pub pinch_hitters: Vec<i64>,
    pub last_primary: Option<i64>,
    pub last_starts: BTreeMap<i64, NaiveDate>,
}
