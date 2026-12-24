//! Postgame injury events, recovery in calendar days, and pregame availability.
use super::{
    game::GameResult,
    player::{Player, Position},
    team::Team,
};
use crate::domain::random_provider::RandomProvider;
use chrono::{Days, NaiveDate};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use strum_macros::{AsRefStr, EnumString};

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, AsRefStr, EnumString,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum InjuryRegion {
    Shoulder,
    Elbow,
    WristHand,
    Back,
    Knee,
    Hamstring,
    AnkleFoot,
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, AsRefStr, EnumString,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum InjurySeverity {
    Mild,
    Moderate,
    Severe,
    LongTerm,
    CareerEnding,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayerInjury {
    pub player_id: i64,
    pub region: InjuryRegion,
    pub severity: InjurySeverity,
    pub injured_on: NaiveDate,
    /// First fully recovered date. Career-ending injuries use NEVER for SQLite ordering.
    pub eligible_on: NaiveDate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InjuryAvailability {
    Unavailable,
    PlayingWithInjury,
    Recovered,
}

#[derive(Clone, Default)]
pub struct PlayerInjuryHistory {
    pub(crate) active: BTreeMap<InjuryRegion, PlayerInjury>,
    prior: BTreeMap<InjuryRegion, f64>,
    pub(crate) workload: InjuryWorkload,
}

#[derive(Clone, Default)]
pub(crate) struct InjuryWorkload {
    pub pitching: f64,
    pub fielding: f64,
    pub running: f64,
    pub batting: f64,
}

pub type InjuryHistory = BTreeMap<i64, PlayerInjuryHistory>;

impl PlayerInjuryHistory {
    pub(crate) fn record(&mut self, injury: PlayerInjury, date: NaiveDate) {
        let days = (date - injury.injured_on).num_days().max(0) as f64;
        let weight = match injury.severity {
            InjurySeverity::Mild => 0.45,
            InjurySeverity::Moderate => 0.75,
            InjurySeverity::Severe | InjurySeverity::LongTerm | InjurySeverity::CareerEnding => 1.0,
        };
        *self.prior.entry(injury.region).or_default() += weight * 0.5_f64.powf(days / 365.0);
        if injury.is_active_on(date) {
            self.active.insert(injury.region, injury);
        } else {
            self.active.remove(&injury.region);
        }
    }

    fn allows_play(&self, date: NaiveDate) -> bool {
        self.active
            .values()
            .all(|injury| injury.availability(date) != InjuryAvailability::Unavailable)
    }

    fn risk_multiplier(&self, region: InjuryRegion) -> f64 {
        let work = &self.workload;
        let load = match region {
            InjuryRegion::Shoulder | InjuryRegion::Elbow => work.pitching + 0.4 * work.fielding,
            InjuryRegion::WristHand => 0.5 * work.fielding + work.batting,
            InjuryRegion::Back => 0.5 * (work.pitching + work.fielding) + work.batting,
            InjuryRegion::Knee => work.fielding + work.running,
            InjuryRegion::Hamstring | InjuryRegion::AnkleFoot => {
                0.5 * work.fielding + 2.0 * work.running
            }
        };
        let history = self.prior.get(&region).copied().unwrap_or(0.0);
        1.0 + (0.35 * history).min(0.90) + (load / 180.0).min(0.35)
    }
}

impl PlayerInjury {
    pub(crate) const NEVER: NaiveDate = NaiveDate::from_ymd_opt(9999, 12, 31).unwrap();

    pub(crate) fn strict_absence(&self) -> bool {
        matches!(
            self.severity,
            InjurySeverity::LongTerm | InjurySeverity::CareerEnding
        )
    }

    pub fn recovery_progress(&self, date: NaiveDate) -> f64 {
        if self.severity == InjurySeverity::CareerEnding {
            return 0.0;
        }
        let elapsed = (date - self.injured_on).num_days() as f64;
        let duration = (self.eligible_on - self.injured_on).num_days().max(1) as f64;
        (elapsed / duration).clamp(0.0, 1.0)
    }

    /// First date that permits ordinary lineup consideration during recovery.
    pub fn playable_on(&self) -> NaiveDate {
        let days = (self.eligible_on - self.injured_on).num_days().max(0) as u64;
        let wait = match self.severity {
            InjurySeverity::Mild => 0,
            InjurySeverity::Moderate => days.div_ceil(2),
            InjurySeverity::Severe => (4 * days).div_ceil(5),
            InjurySeverity::LongTerm | InjurySeverity::CareerEnding => return self.eligible_on,
        };
        self.injured_on
            .checked_add_days(Days::new(wait))
            .unwrap_or(self.eligible_on)
    }

    pub fn availability(&self, date: NaiveDate) -> InjuryAvailability {
        if !self.is_active_on(date) {
            InjuryAvailability::Recovered
        } else if date >= self.playable_on() {
            InjuryAvailability::PlayingWithInjury
        } else {
            InjuryAvailability::Unavailable
        }
    }

    pub(crate) fn is_active_on(&self, date: NaiveDate) -> bool {
        self.injured_on <= date && date < self.eligible_on
    }
}

/// Keep a playable roster when the game has no farm-system call-ups or forfeits.
pub(crate) fn apply_availability(team: &mut Team, injuries: &InjuryHistory, date: NaiveDate) {
    if injuries.is_empty() {
        return;
    }
    // Emergency coverage must never recall a retired or long-term unavailable player.
    team.players.retain(|p| {
        !injuries.get(&p.info.id).is_some_and(|h| {
            h.active
                .values()
                .any(|i| i.strict_absence() && i.is_active_on(date))
        })
    });
    let mut keep = BTreeSet::new();
    let available = |p: &Player| {
        injuries
            .get(&p.info.id)
            .is_none_or(|history| history.allows_play(date))
    };
    let emergency_order = |p: &&Player| {
        (
            injuries[&p.info.id]
                .active
                .values()
                .map(PlayerInjury::playable_on)
                .max(),
            p.info.id,
        )
    };
    use super::coverage::{Roles, cover};
    // Only retain emergency players who increase the number of fillable slots.
    let mut roles: Vec<_> = team
        .players
        .iter()
        .filter(|p| available(p))
        .map(Roles::new)
        .collect();
    let mut filled = cover(&roles).iter().flatten().count();
    if filled < Position::ALL.len() {
        let mut extras: Vec<_> = team.players.iter().filter(|p| !available(p)).collect();
        extras.sort_by_key(emergency_order);
        for player in extras {
            roles.push(Roles::new(player));
            let count = cover(&roles).iter().flatten().count();
            if count > filled {
                keep.insert(player.info.id);
                filled = count;
                if filled == Position::ALL.len() {
                    break;
                }
            } else {
                roles.pop();
            }
        }
    }
    team.players
        .retain(|p| available(p) || keep.contains(&p.info.id));
    for player in &mut team.players {
        if let Some(history) = injuries.get(&player.info.id) {
            for injury in history
                .active
                .values()
                .filter(|injury| injury.is_active_on(date))
            {
                apply_injury_penalty(player, injury, date);
            }
        }
    }
}

fn apply_injury_penalty(player: &mut Player, injury: &PlayerInjury, date: NaiveDate) {
    let severity = match injury.severity {
        InjurySeverity::Mild => 0.04,
        InjurySeverity::Moderate => 0.08,
        InjurySeverity::Severe => 0.14,
        InjurySeverity::LongTerm | InjurySeverity::CareerEnding => return,
    };
    let penalty = severity * (1.0 - injury.recovery_progress(date));
    let (arm, mobility) = match injury.region {
        InjuryRegion::Shoulder | InjuryRegion::Elbow | InjuryRegion::WristHand => (penalty, 0.0),
        InjuryRegion::Back => (penalty, penalty),
        InjuryRegion::Knee | InjuryRegion::Hamstring | InjuryRegion::AnkleFoot => {
            (0.5 * penalty, penalty)
        }
    };
    if let Some(batter) = &mut player.offense_skills.batter {
        batter.swing_speed *= 1.0 - arm;
        batter.bat_control -= 3.0 * arm;
    }
    player.offense_skills.running.speed *= 1.0 - mobility;
    let defense = &mut player.defense_skills;
    let fielding = |info: &mut super::player::FielderInfo| {
        info.throw_speed *= 1.0 - arm;
        info.running_speed *= 1.0 - mobility;
    };
    if let Some(pitcher) = &mut defense.pitcher {
        pitcher.control -= 3.0 * penalty;
        for pitch in &mut pitcher.pitch_skills {
            pitch.velocity *= 1.0 - arm;
        }
        fielding(&mut pitcher.fielder_info);
    }
    if let Some(catcher) = &mut defense.catcher {
        fielding(&mut catcher.fielder_info);
    }
    for fielder in [
        &mut defense.corner_infielder,
        &mut defense.middle_infielder,
        &mut defense.outfielder,
    ]
    .into_iter()
    .flatten()
    {
        fielding(fielder);
    }
}

pub(crate) fn sample_game_injuries(
    result: &GameResult,
    teams: [&Team; 2],
    history: &InjuryHistory,
    pitcher_loads: &BTreeMap<i64, f64>,
    fielder_loads: &BTreeMap<i64, f64>,
    rng: &mut dyn RandomProvider,
) -> Vec<PlayerInjury> {
    let mut pitches: BTreeMap<i64, u32> = BTreeMap::new();
    for pitch in &result.player_pitchings {
        *pitches.entry(pitch.pitcher_id).or_default() += 1;
    }
    let catchers: BTreeSet<_> = result
        .player_entries
        .iter()
        .filter(|entry| entry.position == Position::C)
        .map(|entry| entry.player_id)
        .collect();
    let mut injuries = Vec::new();
    let mut players: Vec<_> = teams.into_iter().flat_map(|team| &team.players).collect();
    players.sort_unstable_by_key(|player| player.info.id);
    for player in players {
        let id = player.info.id;
        let (base_risk, regions) = if let Some(pitcher) = &player.defense_skills.pitcher {
            let usage = result.bullpen.get(&id);
            let pitches = pitches.get(&id).copied().unwrap_or_default()
                + usage.map_or(0, |u| u32::from(u.warmup));
            if pitches == 0 {
                continue;
            }
            let load = pitcher_loads.get(&id).copied().unwrap_or_default();
            let risk = pitcher_injury_risk(pitcher, pitches, load)
                * usage.map_or(1., |u| u.risk_multiplier());
            (risk, PITCHER_REGIONS)
        } else {
            let Some(work) = result.position_player_workloads.get(&id) else {
                continue;
            };
            let work = work.total();
            if work <= 0.0 {
                continue;
            }
            let entering = fielder_loads.get(&id).copied().unwrap_or_default();
            let fatigue = (entering + work).clamp(0.0, 2.0);
            let risk = (0.0004 + 0.003 * work) * (1.0 + 0.35 * fatigue);
            (
                risk,
                if catchers.contains(&id) {
                    CATCHER_REGIONS
                } else {
                    FIELDER_REGIONS
                },
            )
        };
        let history = history.get(&id);
        let candidates = regional_risks(base_risk, regions, history);
        let total = candidates.iter().map(|(_, risk)| risk).sum::<f64>();
        if rng.random_bool(total.clamp(0.0, 0.04)) {
            let mut roll = rng.random() * total;
            let region = candidates
                .iter()
                .find_map(|&(region, risk)| {
                    roll -= risk;
                    (roll < 0.0).then_some(region)
                })
                .unwrap_or(candidates[candidates.len() - 1].0);
            let mut injury = sample_injury(player, result.actual_date, region, rng);
            if let Some(previous) = history.and_then(|history| history.active.get(&region)) {
                injury.severity = injury.severity.max(previous.severity);
                injury.eligible_on = injury.eligible_on.max(previous.eligible_on);
            }
            injuries.push(injury);
        }
    }
    injuries
}

fn pitcher_injury_risk(
    pitcher: &super::player::PitcherInfo,
    pitches: u32,
    entering_load: f64,
) -> f64 {
    let proneness = pitcher.injury_proneness.clamp(-2.0, 2.0);
    let reference = super::pitcher_fatigue::PitcherFatigue::reference_pitches(pitcher.stamina);
    let fatigue = ((entering_load + f64::from(pitches)) / reference).clamp(0.0, 2.5);
    (0.0006 + 0.000030 * f64::from(pitches)) * (0.35 * proneness).exp() * (1.0 + 0.35 * fatigue)
}

const PITCHER_REGIONS: &[(InjuryRegion, f64)] = &[
    (InjuryRegion::Shoulder, 0.40),
    (InjuryRegion::Elbow, 0.75),
    (InjuryRegion::Back, 0.90),
    (InjuryRegion::Hamstring, 1.0),
];
const CATCHER_REGIONS: &[(InjuryRegion, f64)] = &[
    (InjuryRegion::Knee, 0.35),
    (InjuryRegion::WristHand, 0.65),
    (InjuryRegion::Back, 0.85),
    (InjuryRegion::AnkleFoot, 1.0),
];
const FIELDER_REGIONS: &[(InjuryRegion, f64)] = &[
    (InjuryRegion::Hamstring, 0.35),
    (InjuryRegion::AnkleFoot, 0.55),
    (InjuryRegion::Knee, 0.70),
    (InjuryRegion::WristHand, 0.85),
    (InjuryRegion::Shoulder, 0.95),
    (InjuryRegion::Back, 1.0),
];

fn regional_risks(
    base_risk: f64,
    regions: &[(InjuryRegion, f64)],
    history: Option<&PlayerInjuryHistory>,
) -> Vec<(InjuryRegion, f64)> {
    let mut previous = 0.0;
    regions
        .iter()
        .map(|&(region, cumulative)| {
            let chance = cumulative - previous;
            previous = cumulative;
            (
                region,
                base_risk * chance * history.map_or(1.0, |history| history.risk_multiplier(region)),
            )
        })
        .collect()
}

fn sample_injury(
    player: &Player,
    date: NaiveDate,
    region: InjuryRegion,
    rng: &mut dyn RandomProvider,
) -> PlayerInjury {
    let (severity, days) = match rng.random() {
        roll if roll < 0.72 => (InjurySeverity::Mild, rng.gen_range(3, 7)),
        roll if roll < 0.95 => (InjurySeverity::Moderate, rng.gen_range(8, 24)),
        // Keep the severe tail at 5%, with 0.2% of all injuries ending a career.
        roll if roll < 0.99 => (InjurySeverity::Severe, rng.gen_range(25, 65)),
        roll if roll < 0.998 => (InjurySeverity::LongTerm, rng.gen_range(210, 365)),
        _ => (InjurySeverity::CareerEnding, 0),
    };
    let age = player.info.age_on(date).unwrap_or(25);
    let age_factor = 1.0 + (f64::from(age).clamp(18.0, 45.0) - 25.0) * 0.01;
    let days = (days as f64 * age_factor / player.info.base_recovery.clamp(0.5, 1.5))
        .round()
        .max(2.0) as u64;
    PlayerInjury {
        player_id: player.info.id,
        region,
        severity,
        injured_on: date,
        eligible_on: match severity {
            InjurySeverity::CareerEnding => PlayerInjury::NEVER,
            InjurySeverity::LongTerm => date + Days::new(days.clamp(210, 365)),
            _ => date
                .checked_add_days(Days::new(days))
                .unwrap_or(NaiveDate::MAX),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::random_provider::FixedRng;
    use crate::domain::strategy::position_player_usage::PositionPlayerWorkload;
    use crate::domain::test_support::{player, team};

    #[test]
    fn serious_outcomes_do_not_allow_emergency_returns() {
        let date = NaiveDate::from_ymd_opt(2026, 4, 1).unwrap();
        for (roll, severity) in [
            (0.95, InjurySeverity::Severe),
            (0.99, InjurySeverity::LongTerm),
            (0.9979, InjurySeverity::LongTerm),
            (0.998, InjurySeverity::CareerEnding),
        ] {
            let mut club = team(1, "A", 1);
            let injury = sample_injury(
                &club.players[0],
                date,
                InjuryRegion::Elbow,
                &mut FixedRng::new(roll),
            );
            assert_eq!(injury.severity, severity);
            if severity == InjurySeverity::Severe {
                continue;
            }
            let id = injury.player_id;
            if severity == InjurySeverity::LongTerm {
                assert!((210..=365).contains(&(injury.playable_on() - date).num_days()));
                assert_eq!(
                    injury.availability(injury.eligible_on),
                    InjuryAvailability::Recovered
                );
            } else {
                assert_eq!(injury.playable_on(), PlayerInjury::NEVER);
            }
            let mut history = InjuryHistory::new();
            history.entry(id).or_default().record(injury, date);
            apply_availability(&mut club, &history, date + Days::new(200));
            assert!(!club.players.iter().any(|p| p.info.id == id));
        }
    }

    #[test]
    fn pitcher_injury_proneness_and_workload_increase_risk() {
        let mut pitcher = player(1, Position::P, None).pitcher().unwrap();
        pitcher.injury_proneness = 0.0;
        let rested = pitcher_injury_risk(&pitcher, 75, 0.0);
        assert!(pitcher_injury_risk(&pitcher, 100, 0.0) > rested);
        assert!(pitcher_injury_risk(&pitcher, 75, 50.0) > rested);
        pitcher.injury_proneness = 1.0;
        assert!(pitcher_injury_risk(&pitcher, 75, 0.0) > rested);
    }

    #[test]
    fn injury_availability_excludes_a_player_when_there_is_cover() {
        let date = NaiveDate::from_ymd_opt(2026, 5, 1).unwrap();
        let injury = PlayerInjury {
            player_id: 2,
            region: InjuryRegion::Knee,
            severity: InjurySeverity::Moderate,
            injured_on: date,
            eligible_on: date + Days::new(8),
        };
        let mut bare = team(1, "Home", 1);
        let mut covered = bare.clone();
        covered.players.push(player(20, Position::C, None));
        let mut history = PlayerInjuryHistory::default();
        history.record(injury.clone(), date);
        let injured = InjuryHistory::from([(injury.player_id, history)]);
        let halfway = date + Days::new(4);
        assert_eq!(injury.recovery_progress(halfway), 0.5);
        assert!(!injury.is_active_on(injury.eligible_on));

        let mut early = covered.clone();
        apply_availability(&mut early, &injured, date + Days::new(3));
        assert!(!early.players.iter().any(|p| p.info.id == 2));
        let speed = bare.players[1].runner().speed;
        apply_availability(&mut covered, &injured, halfway);
        assert!(
            covered
                .players
                .iter()
                .find(|p| p.info.id == 2)
                .unwrap()
                .runner()
                .speed
                < speed
        );
        apply_availability(&mut bare, &injured, halfway);
        let emergency = bare.players.iter().find(|p| p.info.id == 2).unwrap();
        assert!(emergency.runner().speed < speed);
    }

    #[test]
    fn mild_injuries_remain_playable_and_severe_injuries_can_overlap() {
        let date = NaiveDate::from_ymd_opt(2026, 5, 1).unwrap();
        let mut team = team(1, "Home", 1);
        team.players.push(player(20, Position::C, None));
        let mild = PlayerInjury {
            player_id: 2,
            region: InjuryRegion::Shoulder,
            severity: InjurySeverity::Mild,
            injured_on: date,
            eligible_on: date + Days::new(20),
        };
        let severe = PlayerInjury {
            region: InjuryRegion::Knee,
            severity: InjurySeverity::Severe,
            ..mild.clone()
        };
        let mut history = InjuryHistory::new();
        history.entry(2).or_default().record(mild, date);
        let mut mild_only = team.clone();
        apply_availability(&mut mild_only, &history, date + Days::new(1));
        assert!(
            mild_only.players[1].batter().unwrap().swing_speed
                < team.players[1].batter().unwrap().swing_speed
        );

        history.entry(2).or_default().record(severe, date);
        let mut early = team.clone();
        apply_availability(&mut early, &history, date + Days::new(15));
        assert!(!early.players.iter().any(|p| p.info.id == 2));
        let mut recovered_enough = team.clone();
        apply_availability(&mut recovered_enough, &history, date + Days::new(16));
        let returning = recovered_enough
            .players
            .iter()
            .find(|p| p.info.id == 2)
            .unwrap();
        assert!(returning.runner().speed < team.players[1].runner().speed);
        assert!(
            returning.batter().unwrap().swing_speed < team.players[1].batter().unwrap().swing_speed
        );

        let mut recovered = team.clone();
        apply_availability(&mut recovered, &history, date + Days::new(20));
        assert_eq!(
            recovered.players[1].runner().speed,
            team.players[1].runner().speed
        );
    }

    #[test]
    fn recovered_injuries_raise_risk_at_the_same_region_and_prior_workload_adds_risk() {
        let date = NaiveDate::from_ymd_opt(2026, 5, 1).unwrap();
        let mut history = PlayerInjuryHistory::default();
        history.record(
            PlayerInjury {
                player_id: 1,
                region: InjuryRegion::Elbow,
                severity: InjurySeverity::Severe,
                injured_on: date - Days::new(40),
                eligible_on: date - Days::new(1),
            },
            date,
        );
        assert!(history.active.is_empty());
        let baseline = regional_risks(0.01, PITCHER_REGIONS, None);
        let history_only = regional_risks(0.01, PITCHER_REGIONS, Some(&history));
        assert_eq!(baseline[0], history_only[0]);
        assert!(history_only[1].1 > baseline[1].1);
        history.workload.pitching = 50.0;
        let workload_and_history = regional_risks(0.01, PITCHER_REGIONS, Some(&history));
        assert!(workload_and_history[0].1 > history_only[0].1);
        assert_eq!(workload_and_history[3], history_only[3]);
    }

    #[test]
    fn postgame_events_use_the_players_recovery_rating() {
        let date = NaiveDate::from_ymd_opt(2026, 5, 1).unwrap();
        let mut away = team(1, "Away", 1);
        let home = team(2, "Home", 21);
        let mut game = GameResult::new(1, date, &[], &[]);
        game.position_player_workloads.insert(
            2,
            PositionPlayerWorkload {
                fielding: 0.4,
                ..Default::default()
            },
        );
        let draw = |away: &Team| {
            sample_game_injuries(
                &game,
                [away, &home],
                &InjuryHistory::new(),
                &BTreeMap::new(),
                &BTreeMap::new(),
                &mut FixedRng::new(0.0),
            )
        };
        let first = draw(&away);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].player_id, 2);
        assert_eq!(first[0].severity, InjurySeverity::Mild);
        away.players[1].info.base_recovery = 0.5;
        assert!(draw(&away)[0].eligible_on > first[0].eligible_on);
    }
}
