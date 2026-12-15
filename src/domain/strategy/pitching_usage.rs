//! Select pitchers using pregame workload, in-game pitches and an ability evaluation.
use super::pitcher_evaluation::{PitcherAttributeRating, PitcherAttributeWeights, rotation_score};
use crate::domain::shared::{
    pitcher_fatigue::{PitchExecutionFatigue, PitcherFatigue},
    player::{Player, Position},
    stats::SeasonPitchingStats,
    team::Team,
};
use std::collections::BTreeMap;

pub(crate) const MAX_ROTATION_SIZE: usize = 5;
pub(crate) const RELIEF_FATIGUE_THRESHOLD: f64 = 1.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, strum_macros::AsRefStr, strum_macros::EnumString)]
pub enum PitcherRole {
    Starter,
    Middle,
    Setup,
    Closer,
    MopUp,
}

#[derive(Default)]
pub(crate) struct Plan {
    pub starter: Option<i64>,
    pub roles: BTreeMap<i64, PitcherRole>,
}

struct Candidate<'a> {
    player: &'a Player,
    fatigue: PitcherFatigue,
    ability_score: f64,
    rotation_score: f64,
}

impl Candidate<'_> {
    fn fatigue(&self, game_load: f64) -> f64 {
        (self.fatigue.entering_load + game_load) / self.fatigue.reference_pitches
    }
}

/// Roster and workload inputs for a single team's pitcher selection policy.
pub(crate) struct PitchingStaff<'a> {
    candidates: Vec<Candidate<'a>>,
    rotation_size: usize,
    plan: Option<Plan>,
}

impl<'a> PitchingStaff<'a> {
    pub(crate) fn new(
        team: &'a Team,
        loads: &BTreeMap<i64, f64>,
        base_four_seam_speed: f64,
        weights: PitcherAttributeWeights,
        season: &SeasonPitchingStats,
    ) -> Self {
        let starter_workload = PitcherFatigue::reference_pitches(0.0);
        let mut candidates: Vec<_> = team
            .players
            .iter()
            .filter(|player| player.defense_skills.position == Position::P)
            .filter_map(|player| {
                let pitcher = player.defense_skills.pitcher.as_ref()?;
                let rating = PitcherAttributeRating::measure(pitcher, base_four_seam_speed);
                let ability_score =
                    rating.map_or(f64::NEG_INFINITY, |rating| weights.score(rating));
                let reference_pitches = PitcherFatigue::reference_pitches(pitcher.stamina);
                // Preserve ability ordering above the opening workload target
                // and stamina ordering below it. Season results can cross it.
                let prior = if reference_pitches >= starter_workload {
                    0.5 + 0.5 * ability_score.max(0.0)
                } else {
                    0.5 * reference_pitches / starter_workload
                };
                Some(Candidate {
                    player,
                    ability_score,
                    rotation_score: rotation_score(prior, player.info.id, season),
                    fatigue: PitcherFatigue {
                        entering_load: loads.get(&player.info.id).copied().unwrap_or_default(),
                        reference_pitches,
                        pitches: 0,
                        pickoffs: 0,
                    },
                })
            })
            .collect();

        candidates.sort_by(|a, b| {
            b.rotation_score
                .total_cmp(&a.rotation_score)
                .then_with(|| {
                    b.fatigue
                        .reference_pitches
                        .total_cmp(&a.fatigue.reference_pitches)
                })
                .then_with(|| a.player.info.id.cmp(&b.player.info.id))
        });
        let rotation_size = candidates
            .len()
            .saturating_sub(1)
            .clamp(1, MAX_ROTATION_SIZE)
            .min(candidates.len());
        Self {
            candidates,
            rotation_size,
            plan: None,
        }
    }

    pub(crate) fn plan(&self, assigned: &BTreeMap<i64, PitcherRole>) -> Plan {
        use PitcherRole::*;
        let id = |c: &Candidate| c.player.info.id;
        let mut plan = Plan::default();
        for c in &self.candidates {
            if let Some(&role) = assigned.get(&id(c)) {
                plan.roles.insert(id(c), role);
            }
        }
        let target = self.candidates.len().saturating_sub(1).clamp(1, 6);
        let mut slots =
            target.saturating_sub(plan.roles.values().filter(|&&r| r == Starter).count());
        let mut bullpen = Vec::new();
        for c in &self.candidates {
            if plan.roles.contains_key(&id(c)) {
                continue;
            }
            if slots > 0 {
                plan.roles.insert(id(c), Starter);
                slots -= 1;
            } else {
                bullpen.push(c);
            }
        }
        bullpen.sort_by(|a, b| b.ability_score.total_cmp(&a.ability_score));
        for role in [Closer, Setup, MopUp] {
            if !plan.roles.values().any(|&r| r == role) && !bullpen.is_empty() {
                let index = if role == MopUp { bullpen.len() - 1 } else { 0 };
                plan.roles.insert(id(bullpen.remove(index)), role);
            }
        }
        for c in bullpen {
            plan.roles.insert(id(c), Middle);
        }
        plan.starter = self.choose(&plan);
        plan
    }

    // Manual selection can omit the planned starter or the entire rotation.
    fn choose(&self, plan: &Plan) -> Option<i64> {
        let arms = self.candidates.iter();
        Self::freshest(
            arms.clone()
                .filter(|c| plan.roles.get(&c.player.info.id) == Some(&PitcherRole::Starter)),
        )
        .or_else(|| Self::freshest(arms))
        .map(|c| c.player.info.id)
    }

    pub(crate) fn configure(&mut self, mut plan: Option<Plan>) {
        if let Some(p) = &mut plan {
            p.starter = self.choose(p);
        }
        self.plan = plan;
    }

    pub(crate) fn reliever_for(
        &self,
        active: i64,
        loads: &BTreeMap<i64, f64>,
        inning: u8,
        lead: i16,
        opening: bool,
    ) -> Option<&'a Player> {
        use PitcherRole::*;
        let Some(plan) = &self.plan else {
            return self.reliever(active, loads);
        };
        let current = self
            .candidates
            .iter()
            .find(|c| c.player.info.id == active)?;
        let spent = current.fatigue(*loads.get(&active)?) >= RELIEF_FATIGUE_THRESHOLD;
        let wanted = match (inning, lead) {
            (9.., 1..=3) => Closer,
            (7..=8, 0..=3) => Setup,
            (_, ..=-4) => MopUp,
            _ => Middle,
        };
        let role = |id| plan.roles.get(&id).copied().unwrap_or(Middle);
        if !spent
            && !(opening
                && inning >= 8
                && matches!(wanted, Setup | Closer)
                && role(active) != wanted)
        {
            return None;
        }
        self.candidates
            .iter()
            .filter(|c| {
                let id = c.player.info.id;
                id != active
                    && !loads.contains_key(&id)
                    && c.fatigue(0.) < RELIEF_FATIGUE_THRESHOLD
                    && (spent || (role(id) == wanted && c.fatigue(0.) < 0.5))
            })
            .min_by(|a, b| {
                let rank = |c: &Candidate| {
                    (
                        c.fatigue(0.) >= 0.5,
                        match role(c.player.info.id) {
                            r if r == wanted => 0,
                            Middle => 1,
                            Starter => 3,
                            _ => 2,
                        },
                    )
                };
                rank(a).cmp(&rank(b)).then_with(|| compare_fatigue(a, b))
            })
            .map(|c| c.player)
    }

    pub(crate) fn starter(&self) -> Option<i64> {
        if let Some(plan) = &self.plan {
            return plan.starter;
        }
        Self::freshest(self.candidates[..self.rotation_size].iter())
            .map(|candidate| candidate.player.info.id)
    }

    pub(crate) fn execution_fatigue(
        &self,
        pitcher_id: i64,
        game_load: f64,
    ) -> PitchExecutionFatigue {
        self.candidates
            .iter()
            .find(|candidate| candidate.player.info.id == pitcher_id)
            .map_or_else(PitchExecutionFatigue::default, |candidate| {
                PitchExecutionFatigue::from_load_ratio(candidate.fatigue(game_load))
            })
    }

    pub(crate) fn reliever(
        &self,
        active_id: i64,
        game_loads: &BTreeMap<i64, f64>,
    ) -> Option<&'a Player> {
        let load = *game_loads.get(&active_id)?;
        let active = self
            .candidates
            .iter()
            .find(|c| c.player.info.id == active_id)?;
        if active.fatigue(load) < RELIEF_FATIGUE_THRESHOLD {
            return None;
        }

        self.candidates[self.rotation_size..]
            .iter()
            .filter(|c| {
                !game_loads.contains_key(&c.player.info.id)
                    && c.fatigue(0.0) < RELIEF_FATIGUE_THRESHOLD
            })
            .min_by(|a, b| {
                b.ability_score
                    .total_cmp(&a.ability_score)
                    .then_with(|| compare_fatigue(a, b))
            })
            .map(|candidate| candidate.player)
    }

    fn freshest<'b>(
        candidates: impl Iterator<Item = &'b Candidate<'a>>,
    ) -> Option<&'b Candidate<'a>>
    where
        'a: 'b,
    {
        candidates.min_by(|a, b| compare_fatigue(a, b))
    }
}

fn compare_fatigue(a: &Candidate<'_>, b: &Candidate<'_>) -> std::cmp::Ordering {
    a.fatigue(0.0)
        .total_cmp(&b.fatigue(0.0))
        .then_with(|| a.player.info.id.cmp(&b.player.info.id))
}
