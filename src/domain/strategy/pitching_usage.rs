//! Select pitchers using pregame workload, in-game pitches and an ability evaluation.
use super::bullpen::{History, Settings, Usage};
use super::pitcher_evaluation::{PitcherAttributeRating, PitcherAttributeWeights, rotation_score};
use crate::domain::shared::{
    pitcher_fatigue::{PitchExecutionFatigue, PitcherFatigue},
    player::{Player, Position},
    stats::SeasonPitchingStats,
    team::Team,
};
use chrono::Datelike;
use std::collections::BTreeMap;

pub(crate) const MAX_ROTATION_SIZE: usize = 5;
pub(crate) const RELIEF_FATIGUE_THRESHOLD: f64 = 1.0;

#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    strum_macros::AsRefStr,
    strum_macros::EnumString,
    serde::Serialize,
    serde::Deserialize,
)]
pub enum PitcherRole {
    Starter,
    Middle,
    Long,
    Setup,
    Closer,
    MopUp,
    LongMopUp,
}

impl PitcherRole {
    fn covers(self, role: Self) -> bool {
        self == role || (self == Self::LongMopUp && matches!(role, Self::Long | Self::MopUp))
    }
}

#[derive(Default)]
pub(crate) struct Plan {
    today: chrono::NaiveDate,
    development: bool,
    pub starter: Option<i64>,
    pub roles: BTreeMap<i64, PitcherRole>,
    pub usage: BTreeMap<i64, Usage>,
    pub policy: Settings,
    manual: std::collections::BTreeSet<i64>,
}

struct Candidate<'a> {
    player: &'a Player,
    fatigue: PitcherFatigue,
    ability_score: f64,
    rotation_score: f64,
    relief_score: f64,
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
    preferred_starter: Option<i64>,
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
                    relief_score: rotation_score(ability_score, player.info.id, season),
                    rotation_score: rotation_score(prior, player.info.id, season),
                    fatigue: PitcherFatigue {
                        entering_load: loads.get(&player.info.id).copied().unwrap_or_default(),
                        reference_pitches,
                        pitches: 0,
                        warmup: 0,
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
            preferred_starter: None,
        }
    }

    #[cfg(feature = "gui")]
    pub(crate) fn ranked_starters(&self) -> impl Iterator<Item = i64> + '_ {
        self.candidates.iter().map(|candidate| candidate.player.info.id)
    }

    pub(crate) fn plan(
        &self,
        team: &Team,
        assigned: &BTreeMap<i64, PitcherRole>,
        history: &History,
    ) -> Plan {
        use PitcherRole::*;
        let manager = team.manager.as_ref().map_or(0, |m| m.id);
        let policy = history.policies.get(&team.id).copied().unwrap_or_default();
        let mut plan = Plan {
            today: history.today,
            development: history.development_teams.contains(&team.id),
            policy,
            ..Default::default()
        };
        let mut pool = Vec::new();
        for c in &self.candidates {
            let id = c.player.info.id;
            if let Some(&role) = assigned.get(&id) {
                plan.roles.insert(id, role);
                plan.manual.insert(id);
            } else {
                pool.push(c);
            }
        }
        let target = self.candidates.len().saturating_sub(1).clamp(1, 6);
        // Preserve incumbents during a calendar week. Re-evaluate on the first
        // game of the following week with a smaller continuity bonus.
        for (role, count) in [
            (Starter, target),
            (Closer, 1),
            (Setup, 2),
            (Long, 1),
            (MopUp, 1),
        ] {
            let slots =
                count.saturating_sub(plan.roles.values().filter(|&&r| r.covers(role)).count());
            let score = |c: &&Candidate| {
                let base = match role {
                    Starter => c.rotation_score,
                    Long => c.fatigue.reference_pitches / 140.,
                    MopUp => -c.relief_score,
                    _ => c.relief_score,
                };
                let bonus = match history.previous.get(&c.player.info.id) {
                    Some((date, old))
                        if old.covers(role) && date.iso_week() == history.today.iso_week() =>
                    {
                        10.
                    }
                    Some((_, old)) if old.covers(role) => 0.10,
                    _ => 0.,
                };
                let audition = plan.development
                    && role == Starter
                    && c.player.info.age_on(history.today).is_some_and(|a| a <= 25);
                base + bonus + if audition { 0.15 } else { 0. }
            };
            pool.sort_by(|a, b| score(b).total_cmp(&score(a)));
            for c in pool.drain(..slots.min(pool.len())) {
                plan.roles.insert(c.player.info.id, role);
            }
        }
        for c in pool {
            plan.roles.insert(c.player.info.id, Middle);
        }
        for c in &self.candidates {
            let id = c.player.info.id;
            plan.usage.insert(
                id,
                Usage {
                    team: team.id,
                    manager,
                    role: plan.roles[&id],
                    streak: history.streak.get(&id).copied().unwrap_or(0),
                    reference: c.fatigue.reference_pitches,
                    entering: c.fatigue.entering_load,
                    warmup: 0,
                },
            );
        }
        plan.starter = self.choose(&plan);
        plan
    }

    pub(crate) fn usage(&self) -> impl Iterator<Item = (i64, Usage)> + '_ {
        self.plan
            .iter()
            .flat_map(|p| p.usage.iter().map(|(&id, u)| (id, u.clone())))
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

    pub(crate) fn configure(&mut self, mut plan: Option<Plan>, starter: Option<i64>) {
        if let Some(p) = &mut plan {
            p.starter = starter.or_else(|| self.choose(p));
            if let Some(id) = starter {
                p.roles.insert(id, PitcherRole::Starter);
                if let Some(usage) = p.usage.get_mut(&id) {
                    usage.role = PitcherRole::Starter;
                }
            }
        }
        self.preferred_starter = starter;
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
        let load = *loads.get(&active)?;
        let starting = Some(active) == plan.starter;
        let role = |id| plan.roles.get(&id).copied().unwrap_or(Middle);
        let settings = &plan.policy.params;
        let close = settings.close(inning, lead);
        let specialist_lead = settings.specialist_lead[0]..=settings.specialist_lead[1];
        let wanted = if inning >= settings.closer_inning
            && (specialist_lead.contains(&lead) || (lead == 0 && settings.closer_when_tied))
        {
            Closer
        } else if inning >= settings.setup_inning
            && ((lead == -1 && settings.setup_when_one_behind)
                || lead == 0
                || (inning < settings.closer_inning && specialist_lead.contains(&lead)))
        {
            Setup
        } else if lead < 0 && lead.unsigned_abs() >= settings.mop_up_deficit {
            MopUp
        } else if inning <= settings.long_through_inning {
            Long
        } else {
            Middle
        };
        let limit = if close {
            settings.close_fatigue_limit
        } else {
            settings.fatigue_limit
        };
        let fatigue = current.fatigue(load + if starting { 0. } else { 10. });
        let long = matches!(role(active), Long | MopUp | LongMopUp);
        let spent = fatigue >= limit
            || (!starting
                && load
                    >= if long {
                        settings.long_relief_pitches
                    } else {
                        settings.short_relief_pitches
                    });
        let handoff = opening
            && if starting {
                (settings.hook_in_close_game && close)
                    || (inning >= settings.starter_late_inning
                        && lead.unsigned_abs() <= settings.starter_late_margin)
                    || (inning >= settings.starter_close_inning
                        && close
                        && load >= settings.starter_close_pitches)
                    || (inning >= settings.starter_bulk_inning
                        && load >= settings.starter_bulk_pitches)
            } else {
                !long || close || load >= settings.long_handoff_pitches
            };
        if !spent && !handoff {
            return None;
        }
        let rank = |c: &Candidate| {
            let id = c.player.info.id;
            let tier = settings.tier(
                c.fatigue(0.),
                plan.usage[&id].streak,
                close,
                inning >= settings.close_inning
                    && (settings.streak_min_lead..=settings.streak_max_lead).contains(&lead),
            );
            let fit = match role(id) {
                r if r.covers(wanted) => 0,
                Middle => 1,
                Setup if close => 1,
                Long | LongMopUp => 2,
                Starter => 5,
                Closer if !close => 4,
                _ => 3,
            };
            let fit = if inning >= settings.development_inning
                && (lead.unsigned_abs() >= settings.development_margin
                    || (plan.development && !close))
                && tier <= settings.development_tier
                && matches!(role(id), Middle | Long | MopUp | LongMopUp)
                && c.player
                    .info
                    .age_on(plan.today)
                    .is_some_and(|a| a <= u32::from(settings.development_age))
            {
                -1
            } else {
                fit
            };
            // A light workload is a small deduction, not an automatic veto.
            (
                tier >= settings.emergency_tier,
                tier >= settings.rest_tier,
                fit,
                -c.relief_score + settings.tier_penalties[tier as usize],
            )
        };
        self.candidates
            .iter()
            .filter(|c| {
                let id = c.player.info.id;
                if id == active
                    || loads.contains_key(&id)
                    || c.fatigue(0.) >= settings.candidate_limit
                {
                    return false;
                }
                let (emergency, rest, fit, _) = rank(c);
                if emergency {
                    return fatigue >= settings.emergency_limit;
                }
                if rest && !spent {
                    return false;
                }
                if starting && !spent && !matches!(wanted, Middle | Long | MopUp) {
                    return fit == 0;
                }
                if !spent && fit >= 4 {
                    return false;
                }
                true
            })
            .min_by(|a, b| {
                rank(a)
                    .partial_cmp(&rank(b))
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| {
                        plan.manual
                            .contains(&b.player.info.id)
                            .cmp(&plan.manual.contains(&a.player.info.id))
                    })
                    .then_with(|| a.player.info.id.cmp(&b.player.info.id))
            })
            .map(|c| c.player)
    }

    pub(crate) fn starter(&self) -> Option<i64> {
        if self.preferred_starter.is_some() {
            return self.preferred_starter;
        }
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
