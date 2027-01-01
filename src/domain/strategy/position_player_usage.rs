use super::manager_office::{BenchRole, BenchRoles};
use crate::domain::shared::{
    game::GameResult,
    game_state::ActivePlayer,
    player::{Player, PlayerInfo, Position, RL},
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
        self.settings().lineup.defensive_weight(position)
    }

    pub(crate) fn settings(self) -> FielderPolicy {
        let (corner_defense, middle_defense, catcher_defense) = match self {
            Self::BattingFirst => (0.15, 0.25, 0.40),
            Self::DefenseFirst => (0.45, 0.55, 0.70),
            Self::Balanced | Self::ConditionFirst => (0.30, 0.40, 0.55),
        };
        let (fatigue_scale, form_weight) = if self == Self::ConditionFirst {
            (1.6, 0.25)
        } else {
            (1.0, 0.05)
        };
        FielderPolicy {
            preset: self,
            lineup: LineupParams {
                corner_defense,
                middle_defense,
                catcher_defense,
                fatigue_scale,
                form_weight,
                call_up_bonus: 0.08,
            },
            defense: DefenseParams {
                first_inning: DEFENSIVE_CHANGE_FIRST_INNING,
                min_fatigue: DEFENSIVE_CHANGE_MIN_FATIGUE,
                min_fatigue_drop: DEFENSIVE_CHANGE_MIN_FATIGUE_DROP,
                min_gain: DEFENSIVE_CHANGE_MIN_GAIN,
                replacement_max_fatigue: REPLACEMENT_MAX_FATIGUE,
            },
            pinch_hit: PinchHitParams {
                first_inning: PINCH_HIT_FIRST_INNING,
                max_margin: PINCH_HIT_MAX_RUN_DIFFERENCE,
                max_fatigue: PINCH_HIT_MAX_FATIGUE,
                min_gain: PINCH_HIT_MIN_GAIN,
                fatigue_penalty: 0.12,
                call_up_bonus: 0.06,
                development_margin: 5,
                development_age: 25,
                development_max_fatigue: 0.35,
                development_limit: 2,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct FielderPolicy {
    pub preset: ManagerLineupStrategy,
    pub lineup: LineupParams,
    pub defense: DefenseParams,
    pub pinch_hit: PinchHitParams,
}

impl Default for FielderPolicy {
    fn default() -> Self {
        ManagerLineupStrategy::default().settings()
    }
}

impl FielderPolicy {
    pub(crate) fn for_team(team: &Team, saved: Option<Self>) -> Self {
        saved.unwrap_or_else(|| {
            team.manager
                .as_ref()
                .map(|manager| manager.lineup_strategy)
                .unwrap_or_default()
                .settings()
        })
    }

    pub(crate) fn valid(self) -> bool {
        let Self {
            lineup,
            defense,
            pinch_hit,
            ..
        } = self;
        [
            lineup.corner_defense,
            lineup.middle_defense,
            lineup.catcher_defense,
        ]
        .into_iter()
        .all(|weight| (0.0..=1.0).contains(&weight))
            && [
                lineup.fatigue_scale,
                lineup.form_weight,
                lineup.call_up_bonus,
                defense.min_fatigue,
                defense.min_fatigue_drop,
                defense.min_gain,
                defense.replacement_max_fatigue,
                pinch_hit.max_fatigue,
                pinch_hit.min_gain,
                pinch_hit.fatigue_penalty,
                pinch_hit.call_up_bonus,
                pinch_hit.development_max_fatigue,
            ]
            .into_iter()
            .all(|value| value.is_finite() && value >= 0.0)
            && defense.first_inning > 0
            && pinch_hit.first_inning > 0
            && pinch_hit.development_margin > pinch_hit.max_margin
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct LineupParams {
    pub corner_defense: f64,
    pub middle_defense: f64,
    pub catcher_defense: f64,
    pub fatigue_scale: f64,
    pub form_weight: f64,
    pub call_up_bonus: f64,
}

impl LineupParams {
    fn defensive_weight(self, position: Position) -> f64 {
        match position {
            Position::FB | Position::TB | Position::LF | Position::RF => self.corner_defense,
            Position::C => self.catcher_defense,
            Position::DH => 0.0,
            _ => self.middle_defense,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct DefenseParams {
    pub first_inning: u8,
    pub min_fatigue: f64,
    pub min_fatigue_drop: f64,
    pub min_gain: f64,
    pub replacement_max_fatigue: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct PinchHitParams {
    pub first_inning: u8,
    pub max_margin: u8,
    pub max_fatigue: f64,
    pub min_gain: f64,
    pub fatigue_penalty: f64,
    pub call_up_bonus: f64,
    pub development_margin: u8,
    pub development_age: u8,
    pub development_max_fatigue: f64,
    pub development_limit: u8,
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
    pub opportunities: Option<&'a std::collections::BTreeSet<i64>>,
    pub batting_form: Option<&'a BTreeMap<i64, f64>>,
}

impl PositionPlayerPregame<'_> {
    pub(crate) fn score(self, params: LineupParams, player: &Player, position: Position) -> f64 {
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
        let catcher_scale = if position == Position::C {
            CATCHER_LINEUP_FATIGUE_SCALE.get()
        } else {
            1.0
        };
        score(
            player,
            position,
            params.defensive_weight(position),
            fatigue * params.fatigue_scale * catcher_scale,
        ) + params.form_weight * form
            + if self
                .opportunities
                .is_some_and(|ids| ids.contains(&player.info.id))
            {
                params.call_up_bonus
            } else {
                0.0
            }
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

/// Acute fatigue and a slower-moving workload that influences recovery.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PositionPlayerRecovery {
    acute: f64,
    long_term_workload: f64,
}

impl PositionPlayerRecovery {
    pub(crate) fn recover(&mut self, days: i64, date: chrono::NaiveDate, player: &PlayerInfo) {
        let days = days as f64;
        let age = f64::from(player.age_on(date).unwrap_or(25));
        let age_effect = (age.clamp(18.0, 45.0) - 25.0) * 0.005;
        let base_effect = (1.0 - player.base_recovery) * 0.15;
        let workload_effect = (self.long_term_workload * 0.004).min(0.10);
        let retention =
            (POSITION_PLAYER_DAILY_FATIGUE_RETENTION + age_effect + base_effect + workload_effect)
                .clamp(0.30, 0.70);
        self.acute *= retention.powf(days);
        self.long_term_workload *= 0.5_f64.powf(days / 28.0);
    }

    pub(crate) fn add_workload(&mut self, work: PositionPlayerWorkload) {
        self.acute += work.total();
        self.long_term_workload += work.total();
    }

    pub(crate) fn fatigue(&self) -> f64 {
        self.acute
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
pub(crate) fn replacement_score(player: &Player, position: Position, fatigue: f64) -> f64 {
    let defensive_weight = if position == Position::C { 0.55 } else { 0.40 };
    score(player, position, defensive_weight, fatigue)
}

pub(crate) fn score(
    player: &Player,
    position: Position,
    defensive_weight: f64,
    fatigue: f64,
) -> f64 {
    let bat = batting_score(player);
    if position == Position::DH {
        return bat - 0.25 * fatigue;
    }
    let Ok(field) = player.fielder_at(position) else {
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
    pub opportunities: Option<&'a std::collections::BTreeSet<i64>>,
    pub bench_roles: &'a BenchRoles,
    pub policy: FielderPolicy,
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

    fn replacement_candidates<'g>(
        &'g self,
        game: &'g GameResult,
        position: Position,
        exclude: i64,
    ) -> impl Iterator<Item = &'a Player> + 'g {
        self.bench(game)
            .filter(move |p| p.info.id != exclude && p.can_play(position))
            .filter(move |p| {
                self.fatigue(p.info.id, game) < self.policy.defense.replacement_max_fatigue
            })
    }

    fn best_replacement(
        &self,
        game: &GameResult,
        position: Position,
        exclude: i64,
    ) -> Option<&'a Player> {
        self.replacement_candidates(game, position, exclude)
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
        let params = self.policy.defense;
        lineup
            .players
            .iter()
            .filter_map(|active| {
                let position = active.fielding_position?;
                let fatigue = self.fatigue(active.id, game);
                if position == Position::P || fatigue < params.min_fatigue {
                    return None;
                }
                let outgoing = self.team.players.iter().find(|p| p.info.id == active.id)?;
                let qualifies = |replacement: &'a Player| {
                    let incoming_fatigue = self.fatigue(replacement.info.id, game);
                    let gain = replacement_score(replacement, position, incoming_fatigue)
                        - replacement_score(outgoing, position, fatigue);
                    (incoming_fatigue + params.min_fatigue_drop < fatigue && gain > params.min_gain)
                        .then_some((active.id, replacement, position, gain))
                };
                let preferred = BenchRole::defender(position).and_then(|role| {
                    self.bench_roles
                        .slots(role)
                        .iter()
                        .flatten()
                        .find_map(|&id| {
                            self.replacement_candidates(game, position, active.id)
                                .find(|p| p.info.id == id)
                                .and_then(qualifies)
                        })
                });
                preferred.or_else(|| {
                    self.best_replacement(game, position, active.id)
                        .and_then(qualifies)
                })
            })
            .max_by(|a, b| a.3.total_cmp(&b.3))
            .map(|(id, replacement, position, _)| (id, replacement, position))
    }

    // A direct defensive replacement keeps the rest of the bench available.
    pub fn development_hit(
        &self,
        game: &GameResult,
        active: &ActivePlayer,
        pitcher: RL,
    ) -> Option<PinchHit<'a>> {
        let params = self.policy.pinch_hit;
        let max_age = u32::from(params.development_age);
        let pos = active.fielding_position.unwrap_or(Position::DH);
        let outgoing = self.team.players.iter().find(|p| p.info.id == active.id)?;
        if pos == Position::P || outgoing.info.age_on(game.actual_date)? <= max_age {
            return None;
        }
        // Keep late bench cover if the game becomes close again.
        if game
            .player_entries
            .iter()
            .filter(|e| {
                e.position == Position::PH
                    && self.team.players.iter().any(|p| p.info.id == e.player_id)
            })
            .count()
            >= usize::from(params.development_limit)
        {
            return None;
        }
        let hitter = self
            .bench(game)
            .filter(|p| {
                p.info
                    .age_on(game.actual_date)
                    .is_some_and(|a| a <= max_age)
                    && (pos == Position::DH || p.can_play(pos))
                    && self.fatigue(p.info.id, game) < params.development_max_fatigue
            })
            .max_by(|a, b| {
                self.bench_roles
                    .hitter_priority(pitcher, b.info.id)
                    .cmp(&self.bench_roles.hitter_priority(pitcher, a.info.id))
                    .then_with(|| batting_score(a).total_cmp(&batting_score(b)))
            })?;
        Some(PinchHit {
            hitter,
            defender: hitter,
            position: pos,
        })
    }

    pub fn pinch_hit(
        &self,
        game: &GameResult,
        active: &ActivePlayer,
        pitcher: RL,
    ) -> Option<PinchHit<'a>> {
        let params = self.policy.pinch_hit;
        let outgoing = self.team.players.iter().find(|p| p.info.id == active.id)?;
        let position = active.fielding_position.unwrap_or(Position::DH);
        let score =
            |p: &Player| batting_score(p) - params.fatigue_penalty * self.fatigue(p.info.id, game);
        // Only boost incoming candidates, keeping defensive cover and the normal game situation.
        let rank = |p: &Player| {
            score(p)
                + if self
                    .opportunities
                    .is_some_and(|ids| ids.contains(&p.info.id))
                {
                    params.call_up_bonus
                } else {
                    0.0
                }
        };
        let hitter = self
            .bench(game)
            .filter(|p| self.fatigue(p.info.id, game) < params.max_fatigue)
            .filter(|p| rank(p) > score(outgoing) + params.min_gain)
            .filter_map(|hitter| {
                let defender = if hitter.can_play(position) {
                    hitter
                } else {
                    self.best_replacement(game, position, hitter.info.id)?
                };
                Some(PinchHit {
                    hitter,
                    defender,
                    position,
                })
            })
            .max_by(|a, b| {
                self.bench_roles
                    .hitter_priority(pitcher, b.hitter.info.id)
                    .cmp(&self.bench_roles.hitter_priority(pitcher, a.hitter.info.id))
                    .then_with(|| rank(a.hitter).total_cmp(&rank(b.hitter)))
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
    fn call_up_can_pinch_hit_in_a_close_decision_with_catching_cover() {
        use crate::domain::{
            random_provider::FixedRng,
            test_support::{team, test_date},
        };
        let mut club = team(1, "Home", 1);
        club.players[1] = player(2, Position::C, None);
        let lineup = club.lineup(&mut FixedRng::new(0.)).unwrap();
        let game = GameResult::new(1, test_date(), &lineup.players, &[]);
        let catcher = lineup.players.iter().find(|p| p.id == 2).unwrap();
        club.players.push(player(11, Position::C, None));
        club.players.push(player(12, Position::C, None));
        club.players.last_mut().unwrap().info.batting_side = RL::Left;
        let mut roles = BenchRoles::default();
        roles.set(BenchRole::RightHitter, 0, Some(11));
        roles.set(BenchRole::LeftHitter, 0, Some(12));
        let mut policy = PositionPlayers {
            bench_roles: &BenchRoles::default(),
            policy: FielderPolicy::default(),
            team: &club,
            entering: &BTreeMap::new(),
            opportunities: None,
            pending: None,
        };
        assert!(policy.pinch_hit(&game, catcher, RL::Right).is_none());
        let promoted = std::collections::BTreeSet::from([11, 12]);
        policy.opportunities = Some(&promoted);
        let change = policy.pinch_hit(&game, catcher, RL::Right).unwrap();
        assert_eq!((change.hitter.info.id, change.defender.info.id), (11, 11));
        policy.bench_roles = &roles;
        for (pitcher, preferred) in [(RL::Right, 12), (RL::Left, 11)] {
            let change = policy.pinch_hit(&game, catcher, pitcher).unwrap();
            assert_eq!(
                (change.hitter.info.id, change.defender.info.id),
                (preferred, preferred)
            );
        }
    }

    #[test]
    fn development_hitter_requires_youth_and_cover() {
        use crate::domain::{
            random_provider::FixedRng,
            shared::player_bio::PlayerBio,
            test_support::{team, test_date},
        };
        let mut club = team(1, "Home", 1);
        club.players[1] = player(2, Position::C, None);
        let date = test_date();
        let mut rng = FixedRng::new(0.);
        club.players[1].info.bio = Some(PlayerBio::generate(34, date, &mut rng));
        let lineup = club.lineup(&mut rng).unwrap();
        let game = GameResult::new(1, date, &lineup.players, &[]);
        let catcher = lineup.players.iter().find(|p| p.id == 2).unwrap();
        for (id, pos, age) in [
            (11, Position::CF, 21),
            (12, Position::C, 29),
            (13, Position::C, 22),
        ] {
            let mut p = player(id, pos, None);
            p.info.bio = Some(PlayerBio::generate(age, date, &mut rng));
            club.players.push(p);
        }
        let policy = PositionPlayers {
            bench_roles: &BenchRoles::default(),
            policy: FielderPolicy::default(),
            team: &club,
            entering: &BTreeMap::new(),
            opportunities: None,
            pending: None,
        };
        assert_eq!(
            policy
                .development_hit(&game, catcher, RL::Right)
                .unwrap()
                .hitter
                .info
                .id,
            13
        );
    }

    #[test]
    fn defensive_substitution_prefers_an_available_nominated_catcher() {
        use crate::domain::{
            random_provider::FixedRng,
            test_support::{team, test_date},
        };
        let mut club = team(1, "Home", 1);
        let lineup = club.lineup(&mut FixedRng::new(0.)).unwrap();
        let catcher = lineup.catcher().unwrap().id;
        let game = GameResult::new(1, test_date(), &lineup.players, &[]);
        club.players
            .extend([player(11, Position::C, None), player(12, Position::C, None)]);
        let mut roles = BenchRoles::default();
        roles.set(BenchRole::Catcher, 0, Some(12));
        for (fatigue, expected) in [(0., 12), (0.9, 11)] {
            let entering = BTreeMap::from([(catcher, 0.9), (12, fatigue)]);
            let policy = PositionPlayers {
                bench_roles: &roles,
                policy: FielderPolicy::default(),
                team: &club,
                entering: &entering,
                opportunities: None,
                pending: None,
            };
            let (out, incoming, position) = policy.defensive_change(&game, &lineup).unwrap();
            assert_eq!(
                (out, incoming.info.id, position),
                (catcher, expected, Position::C)
            );
        }
    }

    #[test]
    fn age_base_recovery_and_prior_workload_change_acute_recovery() {
        let mut info = player(7, Position::C, None).info;
        let date = chrono::Local::now().date_naive();
        let recovered = |info: &PlayerInfo, previous_workload: f64| {
            let mut recovery = PositionPlayerRecovery {
                acute: 1.0,
                long_term_workload: previous_workload,
            };
            recovery.recover(1, date, info);
            recovery.fatigue()
        };
        info.bio = PlayerInfo::new_unsaved(String::new(), String::new(), 25, 0).bio;
        assert_eq!(recovered(&info, 0.0), 0.45);
        info.bio = PlayerInfo::new_unsaved(String::new(), String::new(), 20, 0).bio;
        let younger = recovered(&info, 0.0);
        info.bio = PlayerInfo::new_unsaved(String::new(), String::new(), 40, 0).bio;
        let older = recovered(&info, 0.0);
        assert!(younger < older);
        assert!(recovered(&info, 8.0) > older);
        info.base_recovery = 1.10;
        assert!(recovered(&info, 0.0) < older);
        let mut loaded = PositionPlayerRecovery {
            acute: 1.0,
            long_term_workload: 8.0,
        };
        loaded.recover(0, date, &info);
        assert_eq!(loaded.fatigue(), 1.0);
        loaded.recover(28, date, &info);
        assert_eq!(loaded.long_term_workload, 4.0);
    }

    #[test]
    fn catcher_lineup_trial_only_scales_catchers_pregame_fatigue_deduction() {
        let catcher = player(7, Position::C, None);
        let history = PositionPlayerPregame {
            opportunities: None,
            fatigue: &BTreeMap::from([(7, 0.50)]),
            batting_form: None,
        };
        for strategy in ManagerLineupStrategy::ALL {
            let params = strategy.settings().lineup;
            let baseline = history.score(params, &catcher, Position::C);
            let dh = history.score(params, &catcher, Position::DH);
            let replacement = replacement_score(&catcher, Position::C, 0.50);
            let rested = PositionPlayerPregame {
                opportunities: None,
                fatigue: &BTreeMap::new(),
                batting_form: None,
            }
            .score(params, &catcher, Position::C);
            for scale in [0.50, 0.25] {
                with_catcher_lineup_fatigue_scale(scale, || {
                    let adjusted = history.score(params, &catcher, Position::C);
                    assert!((rested - adjusted - scale * (rested - baseline)).abs() < 1e-12);
                    assert_eq!(history.score(params, &catcher, Position::DH), dh);
                    assert_eq!(replacement_score(&catcher, Position::C, 0.50), replacement);
                });
                assert_eq!(history.score(params, &catcher, Position::C), baseline);
            }
        }
    }
}
