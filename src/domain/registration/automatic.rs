//! First-team decisions for one scheduled game. The caller commits the plan with the result.
use super::{LIMIT, Player, Position, QUOTAS, ability, group};
use crate::domain::{
    game_service::bench,
    shared::{
        coverage::{Roles, cover},
        injury::InjuryHistory,
        team::Team,
    },
    strategy::{
        pitcher_evaluation::rotation_score,
        pitching_usage::PitcherRole,
        position_player_usage::{self, ManagerLineupStrategy as Strategy},
    },
};
use crate::repositories::game_repository::ReplayPregame;
use chrono::NaiveDate;
use std::collections::{HashMap, HashSet};

/// Minimum evidence for a slump and calendar days between discretionary moves.
pub(crate) fn review_limits(strategy: Strategy) -> (u32, i64) {
    match strategy {
        Strategy::BattingFirst => (20, 7),
        Strategy::ConditionFirst => (24, 9),
        Strategy::Balanced => (30, 10),
        Strategy::DefenseFirst => (36, 12),
    }
}

#[derive(Default, Clone, Copy)]
pub(crate) struct Sample {
    pub pa: u32,
    pub games: u32,
    pub ab: u32,
    pub hits: u32,
    pub free: u32,
    pub sf: u32,
    pub bases: u32,
}

impl Sample {
    fn form(self) -> f64 {
        let obp = (f64::from(self.hits + self.free) + 0.320 * 30.)
            / (f64::from(self.ab + self.free + self.sf) + 30.);
        let slg = (f64::from(self.bases) + 0.380 * 30.) / (f64::from(self.ab) + 30.);
        (obp + slg - 0.700).clamp(-0.4, 0.4)
    }
}

#[derive(Default)]
pub struct Registration {
    pub(crate) title_decided: bool,
    pub(crate) team: u16,
    pub(crate) active: HashSet<i64>,
    pub(crate) locked: HashSet<i64>,
    pub(crate) recent: HashSet<i64>,
    pub(crate) resting: bool,
    pub(crate) sample: HashMap<i64, Sample>,
    pub(crate) promoted: HashMap<i64, (NaiveDate, Option<u32>)>,
    pub(crate) slump_days: HashMap<i64, i64>,
    pub(crate) windows: std::collections::BTreeMap<i64, super::farm::Window>,
    pub(crate) farm_lines: HashMap<i64, super::farm::Line>,
    pub(crate) recent_outings: HashMap<i64, Vec<PitcherRole>>,
    pub(crate) pitcher_reviews: Vec<serde_json::Value>,
    pub(crate) decisions: HashMap<i64, serde_json::Value>,
    pub(crate) moves: Vec<(i64, bool, &'static str)>,
}

#[derive(Clone)]
struct Candidate {
    baseline: f64,
    id: i64,
    roles: Roles,
    group: usize,
    unavailable: i64,
    fatigue: f64,
    score: f64,
    slump: bool,
    vulnerable: bool,
    breakout: bool,
}

impl Candidate {
    fn new(
        p: &Player,
        date: NaiveDate,
        injuries: &InjuryHistory,
        history: &ReplayPregame,
        strategy: Strategy,
        registration: &Registration,
    ) -> Self {
        let id = p.info.id;
        let unavailable = injuries
            .get(&id)
            .into_iter()
            .flat_map(|h| h.active.values())
            .map(|i| (i.playable_on() - date).num_days())
            .max()
            .unwrap_or(0)
            .max(0);
        let fatigue = bench::fatigue(p, history);
        let position = p.defense_skills.position;
        let rating = match strategy {
            Strategy::BattingFirst | Strategy::DefenseFirst if position != Position::P => {
                position_player_usage::score(p, position, strategy.defensive_weight(position), 0.0)
            }
            _ => ability(p),
        };
        let (score, slump, vulnerable) = if p.defense_skills.position == Position::P {
            let stats = &history.pitching_stats;
            let value = rotation_score(rating, id, stats);
            let required = registration.review_outs(id);
            let struggling = stats.pitchers.get(&id).is_some_and(|line| {
                line.outs >= required
                    && line.runs as f64 * 27. >= 6.5 * line.outs as f64
                    && value < rating - 0.05
            });
            let vulnerable = stats.pitchers.get(&id).is_some_and(|line| {
                line.outs >= required && line.runs as f64 * 27. >= 5.5 * line.outs as f64
            });
            (value, struggling, vulnerable)
        } else {
            let sample = registration.sample.get(&id).copied().unwrap_or_default();
            let recent = history.batting_form.get(&id).copied();
            // A defensive specialist gets more leeway during a batting slump.
            let (weight, threshold) = match strategy {
                Strategy::Balanced => (0.55, -0.16),
                Strategy::BattingFirst => (0.70, -0.13),
                Strategy::DefenseFirst => (0.40, -0.20),
                Strategy::ConditionFirst => (0.70, -0.14),
            };
            let form = if registration.active.contains(&id) {
                // Keep the current stint independent of pre-demotion plate appearances.
                let sustained = sample.form();
                if registration.recent.contains(&id) {
                    sustained
                } else {
                    0.7 * sustained + 0.3 * recent.unwrap_or(sustained)
                }
            } else if let Some(&days) = registration.slump_days.get(&id) {
                // Keep first-team history separate from the rolling farm estimate.
                sample.form().min(threshold) * (-days as f64 / 21.).exp2()
            } else {
                recent.unwrap_or_default()
            };
            let slump = registration.active.contains(&id)
                && sample.pa >= review_limits(strategy).0
                && form <= threshold;
            let vulnerable = sample.pa >= review_limits(strategy).0 && form <= threshold * 0.6;
            (rating + weight * form, slump, vulnerable)
        };
        let farm = registration
            .farm_lines
            .get(&id)
            .copied()
            .unwrap_or_default();
        let penalty = if strategy == Strategy::ConditionFirst {
            0.20
        } else {
            0.12
        } * fatigue;
        Self {
            id,
            breakout: farm.breakout(),
            vulnerable,
            roles: Roles::new(p),
            group: group(p.defense_skills.position),
            unavailable,
            fatigue,
            baseline: score - penalty,
            score: score + farm.adjustment() - penalty,
            slump,
        }
    }
}

fn filled(active: &[&Candidate], remove: Option<i64>, add: Option<&Candidate>) -> usize {
    let roles: Vec<_> = active
        .iter()
        .copied()
        .filter(|p| Some(p.id) != remove)
        .chain(add)
        .filter(|p| p.unavailable == 0)
        .map(|p| p.roles)
        .collect();
    cover(&roles).into_iter().flatten().count()
}

pub(crate) const ROLE_WINDOW: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
enum ReviewRole {
    Starter,
    Long,
    Relief,
    Unknown,
}

impl ReviewRole {
    // Newest appearance first. Pool short relief assignments before voting.
    fn recent(roles: &[PitcherRole]) -> Self {
        let bands: Vec<_> = roles
            .iter()
            .take(ROLE_WINDOW)
            .map(|r| match r {
                PitcherRole::Starter => Self::Starter,
                PitcherRole::Long | PitcherRole::LongMopUp => Self::Long,
                _ => Self::Relief,
            })
            .collect();
        bands
            .iter()
            .rev()
            .copied()
            .max_by_key(|r| bands.iter().filter(|b| *b == r).count())
            .unwrap_or(Self::Unknown)
    }

    fn outs(self) -> u32 {
        match self {
            Self::Starter | Self::Unknown => 54,
            Self::Long => 36,
            Self::Relief => 24,
        }
    }
}

impl Registration {
    fn review_role(&self, id: i64) -> ReviewRole {
        self.recent_outings
            .get(&id)
            .map_or(ReviewRole::Unknown, |roles| ReviewRole::recent(roles))
    }

    fn review_outs(&self, id: i64) -> u32 {
        self.review_role(id).outs()
    }

    // Use the same candidate filter for selection and the pregame audit.
    // The pool is already score-sorted, unlocked and medically available.
    fn replacement<'a>(
        &self,
        out: &Candidate,
        active: &[&Candidate],
        farm: &[&'a Candidate],
        strategy: Strategy,
        coverage: usize,
    ) -> Result<(&'a Candidate, &'static str), &'static str> {
        if out.unavailable != 0 {
            return Err("unavailable");
        }
        if self.recent.contains(&out.id) {
            return Err("recent_promotion");
        }
        let fatigue_limit = match (strategy, out.group) {
            (Strategy::ConditionFirst, 0) => 0.85,
            (Strategy::ConditionFirst, _) => 0.90,
            (_, 0) => 0.95,
            _ => 1.10,
        };
        let tired = out.fatigue >= fatigue_limit;
        if !tired && !out.slump && !out.vulnerable {
            return Err("not_at_risk");
        }
        let margin = if tired {
            0.0
        } else if out.slump {
            0.03
        } else {
            0.05
        };
        let mut stage = 0;
        for &p in farm.iter().filter(|p| p.group == out.group) {
            stage = stage.max(1);
            if !(p.fatigue < 0.35 && !p.slump) {
                continue;
            }
            stage = stage.max(2);
            if !(tired || out.slump || p.breakout) {
                continue;
            }
            stage = stage.max(3);
            if p.score >= out.score + margin {
                stage = 4;
                if filled(active, Some(out.id), Some(p)) == coverage {
                    return Ok((p, if tired { "fatigue" } else { "performance" }));
                }
            }
        }
        Err([
            "no_available_reserve",
            "reserve_fatigue_or_slump",
            "breakout_required",
            "insufficient_score_gap",
            "coverage_loss",
        ][stage])
    }

    /// Credit games with at least one PA, not roster days, pinch running or defense.
    pub(crate) fn opportunities(
        &self,
        team: &Team,
        injuries: &InjuryHistory,
        history: &ReplayPregame,
    ) -> Vec<i64> {
        team.players
            .iter()
            .filter_map(|p| {
                let id = p.info.id;
                let promoted_now = self.moves.iter().any(|&(pid, up, _)| pid == id && up);
                let waiting =
                    self.recent.contains(&id) && self.sample.get(&id).is_none_or(|s| s.games < 2);
                (self.active.contains(&id)
                    && (promoted_now || waiting)
                    && p.defense_skills.position != Position::P
                    && bench::fatigue(p, history) < 0.35
                    && injuries.get(&id).is_none_or(|h| h.active.is_empty()))
                .then_some(id)
            })
            .collect()
    }

    fn choose<'a>(
        &self,
        active: &[&'a Candidate],
        farm: &[&'a Candidate],
        strategy: Strategy,
    ) -> Option<(Option<&'a Candidate>, &'a Candidate, &'static str)> {
        let coverage = filled(active, None, None);
        let mut counts = [0; 4];
        for p in active {
            counts[p.group] += 1;
        }
        let mut swap = None;
        // Repair missing roles first, even if this means crossing primary groups.
        if coverage < Position::ALL.len() {
            for &new in farm {
                if filled(active, None, Some(new)) <= coverage {
                    continue;
                }
                if active.len() < LIMIT {
                    swap = Some((None, new, "coverage"));
                    break;
                }
                let out = active
                    .iter()
                    .rev()
                    .copied()
                    .filter(|p| self.active.contains(&p.id))
                    .filter(|p| filled(active, Some(p.id), Some(new)) > coverage)
                    .min_by_key(|p| {
                        (
                            p.unavailable == 0,
                            p.group != new.group,
                            counts[p.group] <= QUOTAS[p.group],
                        )
                    });
                if let Some(out) = out {
                    let reason = if out.unavailable > 0 {
                        "injury"
                    } else {
                        "coverage"
                    };
                    swap = Some((Some(out), new, reason));
                    break;
                }
            }
        }
        if swap.is_none() && active.len() < LIMIT {
            let new = farm
                .iter()
                .copied()
                .min_by_key(|p| counts[p.group] * 100 / QUOTAS[p.group])
                .unwrap();
            swap = Some((None, new, "vacancy"));
        }
        // Days until play is possible, independent of the ten-day registration lock.
        let absence_limit = if strategy == Strategy::ConditionFirst {
            5
        } else {
            7
        };
        if swap.is_none() {
            for &out in active
                .iter()
                .rev()
                .filter(|p| p.unavailable >= absence_limit && self.active.contains(&p.id))
            {
                if let Some(&new) = farm.iter().find(|p| p.group == out.group) {
                    swap = Some((Some(out), new, "injury"));
                    break;
                }
            }
        }
        // Respect the manager’s interval between elective swaps. Never trade an ordinary
        // starter's recovery day for a ten-day registration lock.
        if swap.is_none()
            && self.moves.is_empty()
            && !self.resting
            && coverage == Position::ALL.len()
        {
            for &out in active.iter().rev() {
                if let Ok((new, reason)) = self.replacement(out, active, farm, strategy, coverage) {
                    swap = Some((Some(out), new, reason));
                    break;
                }
            }
        }
        swap
    }

    pub(crate) fn review(
        &mut self,
        team: &Team,
        date: NaiveDate,
        injuries: &InjuryHistory,
        history: &ReplayPregame,
    ) {
        if self.active.len() == team.players.len() {
            return;
        }
        let strategy = team
            .manager
            .as_ref()
            .map(|m| m.lineup_strategy)
            .unwrap_or_default();
        let mut players: Vec<_> = team
            .players
            .iter()
            .filter(|p| !self.locked.contains(&p.info.id))
            .map(|p| Candidate::new(p, date, injuries, history, strategy, self))
            .collect();
        players.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.id.cmp(&b.id)));
        let (mut active, mut farm): (Vec<_>, Vec<_>) =
            players.iter().partition(|p| self.active.contains(&p.id));
        farm.retain(|p| p.unavailable == 0);
        // Evaluate each pitcher independently before the first swap. Even on
        // cooldown days this distinguishes an available replacement from a weak pool.
        let coverage = filled(&active, None, None);
        self.pitcher_reviews = Vec::new();
        for out in active.iter().filter(|p| p.group == 0) {
            let line = history
                .pitching_stats
                .pitchers
                .get(&out.id)
                .copied()
                .unwrap_or_default();
            let replacement = self.replacement(out, &active, &farm, strategy, coverage);
            let role = self.review_role(out.id);
            let gate = match replacement {
                Ok(_) => "qualified",
                Err("not_at_risk") if line.outs < role.outs() => match role {
                    ReviewRole::Relief => "under_8_ip",
                    ReviewRole::Long => "under_12_ip",
                    _ => "under_18_ip",
                },
                Err(reason) => reason,
            };
            let review = serde_json::json!({
                "review_role": role, "required_outs":role.outs(),
                "player_id":out.id, "season_outs":line.outs, "season_runs":line.runs,
                "slump":out.slump, "vulnerable":out.vulnerable,
                "gate":gate, "cooldown":self.resting, "coverage_short":coverage < Position::ALL.len(),
                "score":out.score,
                "replacement":replacement.ok().map(|(p,reason)|serde_json::json!({
                    "player_id":p.id, "score":p.score, "reason":reason
                }))
            });
            self.pitcher_reviews.push(review);
        }
        while !farm.is_empty() {
            let swap = self.choose(&active, &farm, strategy);
            let Some((out, new, reason)) = swap else {
                break;
            };
            // Hold prior moves and today's training fixed. Remove both farm
            // scoring and the breakout gate for this particular vacancy.
            let mut baseline: Vec<_> = farm
                .iter()
                .map(|p| Candidate {
                    score: p.baseline,
                    breakout: false,
                    ..(**p).clone()
                })
                .collect();
            baseline.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.id.cmp(&b.id)));
            let plain: Vec<_> = baseline.iter().collect();
            let alternative = self.choose(&active, &plain, strategy);
            let rank = |pool: &[&Candidate]| {
                pool.iter()
                    .filter(|p| p.group == new.group)
                    .position(|p| p.id == new.id)
                    .map(|i| i + 1)
            };
            let line = self.farm_lines.get(&new.id).copied().unwrap_or_default();
            self.decisions.insert(
                new.id,
                serde_json::json!({
                    "farm": line, "adjustment": line.adjustment(), "breakout": line.breakout(),
                    "score": new.score, "score_without_farm": new.baseline,
                    "group_rank": rank(&farm), "group_rank_without_farm":rank(&plain),
                    "group_size":farm.iter().filter(|p|p.group==new.group).count(),
                    "removed_id":out.map(|p|p.id),
                    "without_farm":alternative.map(|(old,p,why)|serde_json::json!({
                        "player_id":p.id,"removed_id":old.map(|x|x.id),"reason":why
                    }))
                }),
            );
            if let Some(out) = out {
                active.retain(|p| p.id != out.id);
                self.moves.push((out.id, false, reason));
            }
            active.push(new);
            farm.retain(|p| p.id != new.id);
            self.moves.push((new.id, true, reason));
        }
        self.active = active.iter().map(|p| p.id).collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{
        shared::{
            injury::{InjuryRegion, InjurySeverity, PlayerInjury},
            player::FielderType,
            stats::SeasonPitchingLine,
        },
        test_support::{fielder_info, player, team, test_date},
    };
    use chrono::Days;

    fn roster(extra: Position) -> (Team, Registration) {
        let mut team = team(1, "Test", 1);
        team.players
            .extend((11..=31).map(|id| player(id, Position::LF, None)));
        team.players.push(player(32, extra, None));
        (
            team,
            Registration {
                team: 1,
                active: (1..=31).collect(),
                ..Default::default()
            },
        )
    }

    #[test]
    fn require_evidence_then_prioritize_two_games_with_pa() {
        let (team, mut state) = roster(Position::LF);
        let mut h = ReplayPregame::default();
        let injuries = Default::default();
        state.sample.insert(
            11,
            Sample {
                pa: 29,
                ab: 29,
                ..Default::default()
            },
        );
        state.review(&team, test_date(), &injuries, &h);
        assert!(state.moves.is_empty());
        state.sample.insert(
            11,
            Sample {
                pa: 30,
                ab: 30,
                ..Default::default()
            },
        );
        state.review(&team, test_date(), &injuries, &h);
        assert!(state.moves.contains(&(11, false, "performance")));
        assert_eq!(state.opportunities(&team, &injuries, &h), [32]);
        state.moves.clear();
        state.recent.insert(32);
        state.sample.insert(
            32,
            Sample {
                games: 1,
                pa: 4,
                ..Default::default()
            },
        );
        assert_eq!(state.opportunities(&team, &injuries, &h), [32]);
        assert!(state.opportunities(&team, &injury(32, 5), &h).is_empty());
        h.position_fatigue.insert(32, 0.4);
        assert!(state.opportunities(&team, &injuries, &h).is_empty());
        h.position_fatigue.clear();
        state.sample.get_mut(&32).unwrap().games = 2;
        assert!(state.opportunities(&team, &injuries, &h).is_empty());
    }

    #[test]
    fn strong_farm_results_can_replace_a_below_average_regular_but_not_a_healthy_performer() {
        let (team, mut state) = roster(Position::LF);
        let history = ReplayPregame::default();
        let injuries = Default::default();
        let line = super::super::farm::Line {
            ab: 50,
            hits: 20,
            bases: 35,
            walks: 6,
            ..Default::default()
        };
        assert!(line.breakout());
        state.farm_lines.insert(32, line);
        state.review(&team, test_date(), &injuries, &history);
        assert!(state.moves.is_empty());

        state.sample.insert(
            11,
            Sample {
                pa: 30,
                ab: 30,
                hits: 7,
                bases: 7,
                ..Default::default()
            },
        );
        state.farm_lines.clear();
        state.review(&team, test_date(), &injuries, &history);
        assert!(state.moves.is_empty());
        state.farm_lines.insert(32, line);
        state.review(&team, test_date(), &injuries, &history);
        assert!(state.decisions[&32]["without_farm"].is_null());
        assert_eq!(state.decisions[&32]["farm"]["hits"], 20);
        assert_eq!(
            state.moves,
            [(11, false, "performance"), (32, true, "performance")]
        );
    }

    #[test]
    fn empty_recent_window_does_not_erase_a_slump() {
        let (team, mut state) = roster(Position::LF);
        let score = |s: &Registration| {
            Candidate::new(
                team.players.last().unwrap(),
                test_date(),
                &Default::default(),
                &ReplayPregame::default(),
                Strategy::Balanced,
                s,
            )
            .score
        };
        let neutral = score(&state);
        state.sample.insert(
            32,
            Sample {
                pa: 40,
                ab: 40,
                ..Default::default()
            },
        );
        state.slump_days.insert(32, 10);
        let early = score(&state);
        state.slump_days.insert(32, 31);
        let late = score(&state);
        assert!(early < late && late < neutral);
        assert!((neutral - late - (neutral - early) / 2.).abs() < 1e-9);
    }

    fn injury(id: i64, days: u64) -> InjuryHistory {
        let mut injuries = InjuryHistory::new();
        injuries.entry(id).or_default().record(
            PlayerInjury {
                player_id: id,
                region: InjuryRegion::Elbow,
                severity: InjurySeverity::Severe,
                injured_on: test_date(),
                eligible_on: test_date() + Days::new(days),
            },
            test_date(),
        );
        injuries
    }

    #[test]
    fn injury_requires_a_healthy_unlocked_reserve_and_respects_short_absences() {
        for days in [5, 7, 8, 30] {
            let (team, mut state) = roster(Position::CF);
            let injuries = injury(11, days);
            state.locked.insert(32);
            state.review(&team, test_date(), &injuries, &Default::default());
            assert!(state.moves.is_empty());
            state.locked.clear();
            state.review(&team, test_date(), &injuries, &Default::default());
            if days <= 7 {
                assert!(state.moves.is_empty());
            } else {
                assert_eq!(state.moves, [(11, false, "injury"), (32, true, "injury")]);
                assert_eq!(state.active.len(), LIMIT);
            }
        }
    }

    #[test]
    fn emergency_can_use_secondary_position_and_skip_an_injured_backup() {
        let (mut team, mut state) = roster(Position::SS);
        let mut extra = player(33, Position::LF, None);
        extra.defense_skills.middle_infielder = Some(fielder_info(FielderType::MiddleInfielder));
        team.players.push(extra);
        let mut injuries = injury(6, 4);
        injuries.extend(injury(32, 30));
        state.review(&team, test_date(), &injuries, &Default::default());
        assert_eq!(state.moves, [(6, false, "injury"), (33, true, "injury")]);
    }

    #[test]
    fn elective_moves_require_improvement_and_observe_rest_periods() {
        let (team, mut state) = roster(Position::RF);
        let mut history = ReplayPregame::default();
        history.batting_form.insert(11, -0.25);
        state.sample.insert(
            11,
            Sample {
                pa: 30,
                ab: 30,
                hits: 3,
                bases: 3,
                ..Default::default()
            },
        );
        state.resting = true;
        state.review(&team, test_date(), &Default::default(), &history);
        assert!(state.moves.is_empty());
        state.resting = false;
        state.recent.insert(11);
        state.review(&team, test_date(), &Default::default(), &history);
        assert!(state.moves.is_empty());
        state.recent.clear();
        state.review(&team, test_date(), &Default::default(), &history);
        assert_eq!(
            state.moves,
            [(11, false, "performance"), (32, true, "performance")]
        );
    }

    #[test]
    fn manager_preferences_change_optional_moves() {
        for (strategy, slump, tired) in [
            (Strategy::Balanced, false, false),
            (Strategy::BattingFirst, true, false),
            (Strategy::DefenseFirst, false, false),
            (Strategy::ConditionFirst, true, true),
        ] {
            let (mut injured_team, mut injured_state) = roster(Position::LF);
            for (form, fatigue, expected) in [
                (-0.15, 0.0, slump),
                (0.0, 0.95, tired),
                (-0.18, 0.0, strategy != Strategy::DefenseFirst),
            ] {
                let (mut team, mut state) = roster(Position::LF);
                team.manager = Some(crate::domain::shared::batting_personnel::Manager {
                    id: 1,
                    name: "Manager".into(),
                    lineup_strategy: strategy,
                    batting_policy: Default::default(),
                    steal_policy: Default::default(),
                    extra_base_policy: Default::default(),
                    hit_and_run_policy: Default::default(),
                    pitchout_policy: Default::default(),
                });
                injured_team.manager = team.manager.clone();
                let mut history = ReplayPregame::default();
                // Construct an OPS adjustment matching the recent form.
                let hits = ((form + 0.35) * 30_f64).round() as u32;
                state.sample.insert(
                    11,
                    Sample {
                        pa: 40,
                        ab: 30,
                        hits,
                        bases: hits,
                        ..Default::default()
                    },
                );
                history.batting_form.insert(11, form);
                history.position_fatigue.insert(11, fatigue);
                state.review(&team, test_date(), &Default::default(), &history);
                assert_eq!(
                    state.active.contains(&32),
                    expected,
                    "{strategy:?} {form} {fatigue}"
                );
            }
            // Six days to full recovery means five until playable for a severe injury.
            injured_state.review(
                &injured_team,
                test_date(),
                &injury(11, 6),
                &Default::default(),
            );
            assert_eq!(
                injured_state.active.contains(&32),
                strategy == Strategy::ConditionFirst
            );
        }
    }

    #[test]
    fn farm_pitching_breaks_a_tie_without_overriding_a_registration_lock() {
        for locked in [false, true] {
            let (mut team, mut state) = roster(Position::P);
            team.players.push(player(33, Position::P, None));
            let line = super::super::farm::Line {
                innings: 15,
                runs: 1,
                ..Default::default()
            };
            assert!(line.breakout());
            state.farm_lines.insert(33, line);
            if locked {
                state.locked.insert(33);
            }
            let mut history = ReplayPregame::default();
            history.pitcher_loads.insert(1, 110.);
            state.review(&team, test_date(), &Default::default(), &history);
            let audit = &state.decisions[&if locked { 32 } else { 33 }];
            assert_eq!(audit["without_farm"]["player_id"], 32);
            assert_eq!(audit["group_rank"], 1);
            assert_eq!(audit["group_rank_without_farm"], if locked { 1 } else { 2 });
            assert_eq!(
                state.moves,
                [
                    (1, false, "fatigue"),
                    (if locked { 32 } else { 33 }, true, "fatigue")
                ]
            );
        }
    }

    #[test]
    fn review_role_pools_short_relief_and_breaks_ties_by_recency() {
        use PitcherRole::*;
        assert_eq!(ReviewRole::recent(&[]).outs(), 54);
        assert_eq!(
            ReviewRole::recent(&[Starter, Middle, Setup, Closer, Starter]),
            ReviewRole::Relief
        );
        assert_eq!(
            ReviewRole::recent(&[Long, Starter, Starter, Long, MopUp, Starter]),
            ReviewRole::Long
        );
        assert_eq!(ReviewRole::recent(&[Starter, Middle]), ReviewRole::Starter);
    }

    #[test]
    fn performance_gate_uses_role_specific_outs_and_keeps_the_rest_of_the_rule() {
        use PitcherRole::*;
        for (role, required) in [
            (Starter, 54),
            (Long, 36),
            (Middle, 24),
            (Setup, 24),
            (Closer, 24),
            (MopUp, 24),
        ] {
            for outs in [required - 1, required] {
                let (team, mut state) = roster(Position::P);
                state.recent_outings.insert(1, vec![role]);
                let mut history = ReplayPregame::default();
                history
                    .pitching_stats
                    .pitchers
                    .insert(1, SeasonPitchingLine { outs, runs: 24 });
                state.review(&team, test_date(), &Default::default(), &history);
                let review = state
                    .pitcher_reviews
                    .iter()
                    .find(|r| r["player_id"] == 1)
                    .unwrap();
                assert_eq!(review["required_outs"], required);
                assert_eq!(review["vulnerable"], outs == required);
                assert_eq!(review["slump"], outs == required);
                assert_eq!(
                    !state.moves.is_empty(),
                    outs == required,
                    "{role:?} at {outs}"
                );
            }
        }
    }

    #[test]
    fn pitcher_review_separates_team_interval_from_reserve_eligibility() {
        let (team, mut state) = roster(Position::P);
        let mut history = ReplayPregame::default();
        history
            .pitching_stats
            .pitchers
            .insert(1, SeasonPitchingLine { outs: 54, runs: 24 });
        state.resting = true;
        for (locked, expected) in [(false, "qualified"), (true, "no_available_reserve")] {
            if locked {
                state.locked.insert(32);
            }
            state.review(&team, test_date(), &Default::default(), &history);
            assert!(state.moves.is_empty());
            let row = state
                .pitcher_reviews
                .iter()
                .find(|r| r["player_id"] == 1)
                .unwrap();
            assert_eq!(row["gate"], expected);
            assert_eq!(row["cooldown"], true);
        }
    }

    #[test]
    fn pitchers_need_excessive_load_or_a_large_enough_sample() {
        for reason in ["fatigue", "performance"] {
            let (team, mut state) = roster(Position::P);
            let mut history = ReplayPregame::default();
            history.pitcher_loads.insert(1, 55.);
            history
                .pitching_stats
                .pitchers
                .insert(1, SeasonPitchingLine { outs: 9, runs: 4 });
            state.review(&team, test_date(), &Default::default(), &history);
            assert!(state.moves.is_empty());
            assert_eq!(
                state
                    .pitcher_reviews
                    .iter()
                    .find(|r| r["player_id"] == 1)
                    .unwrap()["gate"],
                "under_18_ip"
            );
            if reason == "fatigue" {
                history.pitcher_loads.insert(1, 110.);
            } else {
                history
                    .pitching_stats
                    .pitchers
                    .insert(1, SeasonPitchingLine { outs: 60, runs: 23 });
            }
            state.review(&team, test_date(), &Default::default(), &history);
            assert_eq!(state.moves, [(1, false, reason), (32, true, reason)]);
            let audit = state
                .pitcher_reviews
                .iter()
                .find(|r| r["player_id"] == 1)
                .unwrap();
            assert_eq!(audit["replacement"]["player_id"], 32);
            assert_eq!(audit["replacement"]["reason"], reason);
        }
    }
}
