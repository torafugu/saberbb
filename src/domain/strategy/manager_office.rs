use super::pitching_usage::PitcherRole;
use super::position_player_usage::FielderPolicy;
use crate::domain::shared::{coverage, player::Position};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub(crate) const REST_DAYS: i64 = 4;
pub(crate) const ROTATION_SIZE: usize = 6;
pub(crate) const SETUP_SLOTS: usize = 2;
pub(crate) const PINCH_HITTERS: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct OtherPitcher {
    pub id: i64,
    #[serde(default)]
    pub long: bool,
    #[serde(default)]
    pub mop_up: bool,
}

impl OtherPitcher {
    pub fn from_role(id: i64, role: PitcherRole) -> Self {
        Self {
            id,
            long: matches!(role, PitcherRole::Long | PitcherRole::LongMopUp),
            mop_up: matches!(role, PitcherRole::MopUp | PitcherRole::LongMopUp),
        }
    }

    fn role(self) -> PitcherRole {
        match (self.long, self.mop_up) {
            (true, true) => PitcherRole::LongMopUp,
            (true, false) => PitcherRole::Long,
            (false, true) => PitcherRole::MopUp,
            (false, false) => PitcherRole::Middle,
        }
    }
}

fn read_others<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<Option<OtherPitcher>>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Saved {
        Slots(Vec<Option<OtherPitcher>>),
        Legacy(BTreeMap<String, PitcherRole>),
    }
    Ok(match Saved::deserialize(deserializer)? {
        Saved::Slots(slots) => slots,
        Saved::Legacy(roles) => {
            let mut pitchers = roles
                .into_iter()
                .map(|(key, role)| {
                    let id = key.parse().map_err(serde::de::Error::custom)?;
                    Ok(OtherPitcher::from_role(id, role))
                })
                .collect::<Result<Vec<_>, D::Error>>()?;
            pitchers.sort_by_key(|p| p.id);
            pitchers.into_iter().map(Some).collect()
        }
    })
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Rotation {
    pub starters: Vec<i64>,
    pub setups: Vec<i64>,
    pub closer: Option<i64>,
    #[serde(deserialize_with = "read_others")]
    pub others: Vec<Option<OtherPitcher>>,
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
            self.others
                .iter()
                .flatten()
                .find(|p| p.id == id)
                .map_or(PitcherRole::Middle, |p| p.role())
        }
    }

    pub fn next(
        &self,
        last_primary: Option<i64>,
        spot_starts: usize,
        available: impl Fn(i64) -> bool,
    ) -> Option<i64> {
        if self.starters.is_empty() {
            return None;
        }
        let next = last_primary
            .and_then(|id| self.starters.iter().position(|&p| p == id))
            .map_or(0, |index| index + 1);
        let next = (next + spot_starts) % self.starters.len();
        let (before, after) = self.starters.split_at(next);
        let mut turn = after.iter().chain(before).copied();
        turn.next()
            .filter(|&id| available(id))
            .or_else(|| {
                self.others
                    .iter()
                    .flatten()
                    .find(|p| p.long && available(p.id))
                    .map(|p| p.id)
            })
            .or_else(|| turn.find(|&id| available(id)))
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
    pub fielder_policy: Option<FielderPolicy>,
    pub last_primary: Option<i64>,
    pub spot_starts: usize,
    pub last_starts: BTreeMap<i64, NaiveDate>,
}
