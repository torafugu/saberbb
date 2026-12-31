//! Game-day eligibility, including the starters. First-team registration is unchanged.
use super::*;
pub(crate) use crate::domain::shared::coverage::missing;
use crate::domain::shared::coverage::{self, Roles};
use crate::domain::shared::{pitcher_fatigue::PitcherFatigue, player::Player, team::Team};
use crate::domain::strategy::pitcher_evaluation::{PitcherAttributeRating, rotation_score};
use crate::domain::strategy::{
    manager_office::{BattingOrder, REST_DAYS},
    pitching_usage::{PitcherRole, Plan, RELIEF_FATIGUE_THRESHOLD},
};

pub(crate) const LIMIT: usize = 26;
const PITCHERS: usize = 10;

pub(crate) fn history(
    repo: &impl GameScheduleReader,
    game: &GameSchedule,
) -> Result<ReplayPregame> {
    let mut history = ReplayPregame {
        bullpen: crate::perf::measure("history.bullpen", || repo.bullpen_history(game))?,
        pitcher_roles: crate::perf::measure("history.pitcher_roles", || repo.pitcher_roles(game))?,
        pitcher_loads: crate::perf::measure("history.pitcher_loads", || repo.load_pitcher_workload(game))?,
        pitching_stats: crate::perf::measure("history.pitching_stats", || repo.load_pitcher_season_stats(game))?,
        position_fatigue: crate::perf::measure("history.position_fatigue", || repo.load_position_player_fatigue(game))?,
        batting_form: crate::perf::measure("history.batting_form", || repo.load_recent_batting_form(game))?,
        ..Default::default()
    };
    repo.load_manager_office(game, &mut history)?;
    Ok(history)
}

pub(crate) fn fatigue(p: &Player, history: &ReplayPregame) -> f64 {
    let id = &p.info.id;
    if let Some(pitcher) = &p.defense_skills.pitcher {
        history.pitcher_loads.get(id).copied().unwrap_or_default()
            / PitcherFatigue::reference_pitches(pitcher.stamina)
    } else {
        history
            .position_fatigue
            .get(id)
            .copied()
            .unwrap_or_default()
    }
}

pub(crate) fn plan(team: &Team, history: &ReplayPregame, speed: f64) -> Plan {
    let staff = PitchingStaff::new(
        team,
        &history.pitcher_loads,
        speed,
        PitcherAttributeWeights::default(),
        &history.pitching_stats,
    );
    let Some(office) = history
        .manager_office
        .as_ref()
        .filter(|plan| plan.team == team.id)
    else {
        return staff.plan(team, &history.pitcher_roles, &history.bullpen);
    };
    let mut roles = if office.rotation.complete() {
        team.players
            .iter()
            .filter(|p| p.can_play(Position::P))
            .map(|p| (p.info.id, office.rotation.role(p.info.id)))
            .collect()
    } else {
        let mut roles = history.pitcher_roles.clone();
        roles.extend(
            office
                .rotation
                .starters
                .iter()
                .copied()
                .map(|id| (id, PitcherRole::Starter)),
        );
        roles
    };
    let preferred = starter(team, history);
    if let Some(id) = preferred {
        roles.insert(id, PitcherRole::Starter);
    }
    let mut plan = staff.plan(team, &roles, &history.bullpen);
    plan.starter = preferred.or(plan.starter);
    plan
}

pub(super) fn starter(team: &Team, history: &ReplayPregame) -> Option<i64> {
    let office = history
        .manager_office
        .as_ref()
        .filter(|plan| plan.team == team.id)?;
    office
        .rotation
        .next(office.last_primary, office.spot_starts, |id| {
            office
                .last_starts
                .get(&id)
                .is_none_or(|&last| (history.bullpen.today - last).num_days() > REST_DAYS)
                && team.players.iter().any(|p| {
                    p.info.id == id
                        && p.can_play(Position::P)
                        && fatigue(p, history) < RELIEF_FATIGUE_THRESHOLD
                })
        })
}

pub(super) fn batting_order<'a>(team: &Team, history: &'a ReplayPregame) -> Option<&'a BattingOrder> {
    history.manager_office.as_ref().filter(|plan| plan.team == team.id)?.order.as_ref()
}

pub(super) fn pinch_hitters<'a>(team: &Team, history: &'a ReplayPregame) -> &'a [i64] {
    history.manager_office.as_ref().filter(|plan| plan.team == team.id)
        .map_or(&[], |plan| plan.pinch_hitters.as_slice())
}

#[cfg(test)]
pub(crate) fn automatic(team: &Team, history: &ReplayPregame, speed: f64) -> BTreeSet<i64> {
    select(team, history, speed, None)
}

pub(crate) fn select(
    team: &Team,
    history: &ReplayPregame,
    speed: f64,
    plan: Option<&Plan>,
) -> BTreeSet<i64> {
    if plan.is_none() && team.players.len() <= LIMIT {
        return team.players.iter().map(|p| p.info.id).collect();
    }
    let mut arms = Vec::new();
    let mut bats = Vec::new();
    let form = PositionPlayerPregame {
        opportunities: Some(&history.opportunities),
        fatigue: &history.position_fatigue,
        batting_form: Some(&history.batting_form),
    };
    let strategy = team
        .manager
        .as_ref()
        .map(|m| m.lineup_strategy)
        .unwrap_or_default();
    for p in &team.players {
        let pos = p.defense_skills.position;
        let id = p.info.id;
        if pos == Position::P {
            let ability = p
                .defense_skills
                .pitcher
                .as_ref()
                .and_then(|pitcher| PitcherAttributeRating::measure(pitcher, speed))
                .map_or(0., |r| PitcherAttributeWeights::default().score(r));
            arms.push((
                id,
                fatigue(p, history),
                rotation_score(ability, id, &history.pitching_stats),
            ));
        } else {
            bats.push((id, Roles::new(p), form.score(strategy, p, pos)));
        }
    }
    arms.sort_by(|a, b| {
        a.1.total_cmp(&b.1)
            .then(b.2.total_cmp(&a.2))
            .then(a.0.cmp(&b.0))
    });
    bats.sort_by(|a, b| b.2.total_cmp(&a.2).then(a.0.cmp(&b.0)));
    let mut ids = BTreeSet::new();
    // Cover the entire field with distinct players before filling spare slots.
    let roles: Vec<_> = bats.iter().map(|b| b.1).collect();
    let assigned = if let Some(order) = batting_order(team, history) {
        let ids: Vec<_> = bats.iter().map(|b| b.0).collect();
        let mut options = coverage::options(&roles);
        // Pitchers are selected separately for the bench.
        order.assign(&Position::ALL[1..], &mut options[1..], &ids)
    } else {
        coverage::cover(&roles)
    };
    for index in assigned.into_iter().flatten() {
        ids.insert(bats[index].0);
    }
    for b in bats.iter().filter(|b| b.1.allows(Position::C)).take(2) {
        ids.insert(b.0);
    }
    let arm_count = if let Some(plan) = plan {
        arms.retain(|a| {
            Some(a.0) == plan.starter
                || plan
                    .roles
                    .get(&a.0)
                    .is_some_and(|r| *r != PitcherRole::Starter)
        });
        // When more than eight relievers are available, keep specialists
        // unless resting them, then rank comparable arms by performance.
        arms.sort_by(|a, b| {
            let rank = |id, fatigue| {
                let u = &plan.usage[&id];
                let tier = plan.policy.params.tier(fatigue, u.streak, false, false);
                (
                    Some(id) != plan.starter,
                    tier >= plan.policy.params.rest_tier,
                    !matches!(u.role, PitcherRole::Setup | PitcherRole::Closer),
                    tier,
                )
            };
            rank(a.0, a.1)
                .cmp(&rank(b.0, b.1))
                .then(b.2.total_cmp(&a.2))
                .then(a.0.cmp(&b.0))
        });
        9
    } else {
        PITCHERS
    }
    .max(LIMIT.saturating_sub(bats.len()));
    if let Some(id) = starter(team, history)
        && let Some(index) = arms.iter().position(|a| a.0 == id)
    {
        arms[..=index].rotate_right(1);
    }
    ids.extend(arms.iter().take(arm_count).map(|a| a.0));
    for &id in pinch_hitters(team, history) {
        if ids.len() < LIMIT && bats.iter().any(|b| b.0 == id) {
            ids.insert(id);
        }
    }
    for (id, _, _) in bats {
        if ids.len() == LIMIT {
            break;
        }
        ids.insert(id);
    }
    ids
}

pub(super) fn apply(
    game: &mut GameSchedule,
    history: &ReplayPregame,
    control: Option<&dyn CountControl>,
    enabled: bool,
) -> Result<[Option<Plan>; 2]> {
    let mut plans = [None, None];
    for (team, slot) in [&mut game.away_team, &mut game.home_team]
        .into_iter()
        .zip(&mut plans)
    {
        *slot = enabled.then(|| plan(team, history, game.base_four_seam_speed));
        if let Some(ids) = control
            .filter(|c| c.team_id() == team.id)
            .and_then(|c| c.selected_players())
        {
            ensure!(ids.len() <= LIMIT, "Too many players selected");
            team.players.retain(|p| ids.contains(&p.info.id));
            ensure!(
                team.players.len() == ids.len(),
                "The selected roster changed. Reload the game."
            );
            ensure!(
                missing(team.players.iter().map(Roles::new)).is_empty(),
                "Incomplete starting lineup"
            );
        } else if enabled || team.players.len() > LIMIT {
            let ids = select(team, history, game.base_four_seam_speed, slot.as_ref());
            team.players.retain(|p| ids.contains(&p.info.id));
        }
    }
    Ok(plans)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{
        shared::stats::SeasonPitchingLine,
        test_support::{player, team},
    };

    fn roster() -> Team {
        let mut roster = team(1, "Home", 1);
        roster
            .players
            .extend((11..=23).map(|id| player(id, Position::P, None)));
        roster
            .players
            .extend((24..=31).map(|id| player(id, Position::LF, None)));
        roster
    }

    #[test]
    fn secondary_positions_cover_distinct_slots_in_the_bench_and_lineup() {
        use crate::domain::{
            random_provider::FixedRng, shared::player::FielderType, test_support::fielder_info,
        };
        let mut team = roster();
        team.players.retain(|p| p.info.id != 6);
        assert_eq!(
            missing(team.players.iter().map(Roles::new)),
            vec![Position::SS]
        );
        let mut field = fielder_info(FielderType::MiddleInfielder);
        field.throw_speed = 41.;
        team.players
            .last_mut()
            .unwrap()
            .defense_skills
            .middle_infielder = Some(field);
        let ids = automatic(&team, &ReplayPregame::default(), 40.833);
        assert!(ids.contains(&31));
        team.players.retain(|p| ids.contains(&p.info.id));
        assert!(missing(team.players.iter().map(Roles::new)).is_empty());
        let lineup = team.lineup(&mut FixedRng::new(0.)).unwrap();
        let ss = lineup
            .players
            .iter()
            .find(|p| p.fielding_position == Some(Position::SS))
            .unwrap();
        assert_eq!(ss.id, 31);
        assert_eq!(ss.fielder.unwrap().throw_speed, 41.);
        assert_eq!(
            lineup
                .players
                .iter()
                .map(|p| p.id)
                .collect::<std::collections::BTreeSet<_>>()
                .len(),
            10
        );
    }

    #[test]
    fn rested_pitchers_take_priority_even_with_a_worse_record() {
        let team = roster();
        let mut h = ReplayPregame::default();
        h.pitching_stats.season_total = SeasonPitchingLine {
            outs: 270,
            runs: 50,
        };
        h.pitching_stats
            .pitchers
            .insert(23, SeasonPitchingLine { outs: 180, runs: 0 });
        let a = automatic(&team, &h, 40.833);
        assert_eq!(a.len(), LIMIT);
        assert!(a.contains(&23));
        h.pitcher_loads.insert(23, 80.);
        let b = automatic(&team, &h, 40.833);
        assert!(!b.contains(&23));
        assert_eq!(b.len(), LIMIT);
        let positions = team
            .players
            .iter()
            .filter(|p| b.contains(&p.info.id))
            .map(|p| p.defense_skills.position);
        assert_eq!(
            positions.clone().filter(|p| *p == Position::P).count(),
            PITCHERS
        );
        assert!(
            missing(
                team.players
                    .iter()
                    .filter(|p| b.contains(&p.info.id))
                    .map(Roles::new)
            )
            .is_empty()
        );
    }

    #[test]
    fn call_up_wins_close_bench_and_lineup_decisions() {
        let mut team = roster();
        // The default starting nine have artificially high swing speeds.
        for p in &mut team.players {
            if let Some(batter) = &mut p.offense_skills.batter {
                batter.swing_speed = 32.0;
            }
        }
        let mut h = ReplayPregame::default();
        assert!(!automatic(&team, &h, 40.833).contains(&31));
        h.opportunities.insert(31);
        let ids = automatic(&team, &h, 40.833);
        assert!(ids.contains(&31));
        team.players.retain(|p| ids.contains(&p.info.id));
        let form = PositionPlayerPregame {
            opportunities: Some(&h.opportunities),
            fatigue: &h.position_fatigue,
            batting_form: Some(&h.batting_form),
        };
        let mut rng = crate::domain::random_provider::FixedRng::new(0.);
        let lineup = team.select_lineup(&mut rng, Some(1), Some(form), None).unwrap();
        assert!(lineup.players.iter().any(|p| p.id == 31));
    }

    #[test]
    fn fielders_combine_recent_results_ability_and_fatigue() {
        let mut team = roster();
        let mut h = ReplayPregame::default();
        assert!(!automatic(&team, &h, 40.833).contains(&31));
        h.batting_form.insert(31, 0.3);
        assert!(automatic(&team, &h, 40.833).contains(&31));
        h.position_fatigue.insert(31, 0.9);
        assert!(!automatic(&team, &h, 40.833).contains(&31));
        team.players
            .last_mut()
            .unwrap()
            .offense_skills
            .batter
            .as_mut()
            .unwrap()
            .swing_power = 2.;
        assert!(automatic(&team, &ReplayPregame::default(), 40.833).contains(&31));
    }

    #[test]
    fn spare_slots_and_required_positions() {
        let mut team = roster();
        team.players.retain(|p| p.info.id <= 10 || p.info.id >= 24);
        team.players
            .extend((32..=45).map(|id| player(id, Position::C, None)));
        let selected = automatic(&team, &ReplayPregame::default(), 40.833);
        assert_eq!(selected.len(), 26);
        assert!(selected.contains(&1));
        let check = |positions: Vec<Position>| {
            missing(
                positions
                    .into_iter()
                    .map(|pos| Roles::new(&player(1, pos, None))),
            )
        };
        let without = |pos| {
            Position::ALL
                .into_iter()
                .filter(|p| *p != pos)
                .collect::<Vec<_>>()
        };
        assert_eq!(check(without(Position::SS)), vec![Position::SS]);
        assert_eq!(check(without(Position::DH)), vec![Position::DH]);
        let mut roles = without(Position::DH);
        roles.push(Position::C);
        assert!(check(roles).is_empty());
    }

    #[test]
    fn office_pitching_roles_and_custom_fatigue_limit_are_used_in_games() {
        use crate::domain::strategy::{
            bullpen::Policy,
            manager_office::{GamePlan, OtherPitcher, Rotation},
        };
        use PitcherRole::*;
        let team = roster();
        let rotation = Rotation {
            starters: vec![1, 11, 12, 13, 14, 15],
            setups: vec![21, 22],
            closer: Some(23),
            others: vec![
                Some(OtherPitcher::from_role(19, LongMopUp)),
                Some(OtherPitcher::from_role(20, MopUp)),
            ],
        };
        let mut h = ReplayPregame {
            manager_office: Some(GamePlan {
                team: team.id,
                rotation,
                ..Default::default()
            }),
            ..Default::default()
        };
        h.pitcher_roles.insert(19, Closer);
        let mut staff = PitchingStaff::new(
            &team,
            &h.pitcher_loads,
            40.833,
            PitcherAttributeWeights::default(),
            &h.pitching_stats,
        );
        let default_plan = plan(&team, &h, 40.833);
        assert_eq!(default_plan.roles[&23], Closer);
        assert_eq!(default_plan.roles[&21], Setup);
        assert_eq!(default_plan.roles[&22], Setup);
        assert_eq!(default_plan.roles[&19], LongMopUp);
        assert_eq!(default_plan.roles[&20], MopUp);
        assert_eq!(default_plan.roles[&18], Middle);
        staff.configure(Some(default_plan), Some(1));
        let loads = BTreeMap::from([(1, 48.0)]);
        assert!(staff.reliever_for(1, &loads, 5, 0, false).is_none());

        let mut custom = Policy::Balanced.settings();
        custom.params.fatigue_limit = 0.30;
        h.bullpen.policies.insert(team.id, custom);
        staff.configure(Some(plan(&team, &h, 40.833)), Some(1));
        assert_eq!(
            staff
                .reliever_for(1, &loads, 5, 0, false)
                .map(|p| p.info.id),
            Some(19)
        );
        assert_eq!(
            staff
                .reliever_for(1, &loads, 5, -5, false)
                .map(|p| p.info.id),
            Some(19)
        );
    }

    #[test]
    fn a_rotation_gap_uses_a_ready_long_reliever_and_advances_the_turn() {
        use crate::domain::strategy::manager_office::{GamePlan, OtherPitcher, Rotation};
        use PitcherRole::*;
        let mut team = roster();
        let mut history = ReplayPregame {
            manager_office: Some(GamePlan {
                team: team.id,
                rotation: Rotation {
                    starters: vec![1, 11, 12, 13, 14, 15],
                    setups: vec![21, 22],
                    closer: Some(23),
                    others: vec![
                        Some(OtherPitcher::from_role(19, LongMopUp)),
                        Some(OtherPitcher::from_role(18, Long)),
                    ],
                },
                last_primary: Some(1),
                ..Default::default()
            }),
            ..Default::default()
        };
        history.bullpen.today = chrono::NaiveDate::from_ymd_opt(2026, 4, 5).unwrap();
        assert_eq!(starter(&team, &history), Some(11));
        // The injury filter removes the scheduled pitcher from the available roster.
        team.players.retain(|p| p.info.id != 11);
        let pitching = plan(&team, &history, 40.833);
        assert_eq!(pitching.starter, Some(19));
        assert!(select(&team, &history, 40.833, Some(&pitching)).contains(&19));
        history.pitcher_loads.insert(19, 140.0);
        assert_eq!(starter(&team, &history), Some(18));
        history
            .manager_office
            .as_mut()
            .unwrap()
            .last_starts
            .insert(18, history.bullpen.today);
        assert_eq!(starter(&team, &history), Some(12));
        history.manager_office.as_mut().unwrap().spot_starts = 1;
        history.pitcher_loads.clear();
        assert_eq!(starter(&team, &history), Some(12));
    }

    #[test]
    fn full_rotation_is_selected_before_dressing_the_bullpen() {
        use PitcherRole::*;
        let mut team = roster();
        let mut h = ReplayPregame::default();
        h.pitcher_roles
            .extend([(23, Starter), (22, Closer), (21, Setup), (20, MopUp)]);
        h.pitcher_loads.insert(1, 80.);
        let roles = plan(&team, &h, 40.833);
        assert_eq!(roles.roles.values().filter(|&&r| r == Starter).count(), 6);
        assert_eq!(roles.roles[&23], Starter);
        let selected = select(&team, &h, 40.833, Some(&roles));
        assert_eq!(selected.len(), 26);
        assert!(!selected.contains(&1));
        team.players.retain(|p| selected.contains(&p.info.id));
        let mut staff = PitchingStaff::new(
            &team,
            &h.pitcher_loads,
            40.833,
            PitcherAttributeWeights::default(),
            &h.pitching_stats,
        );
        let id = roles.starter.unwrap();
        assert_eq!(
            team.players
                .iter()
                .filter(|p| p.defense_skills.position == Position::P)
                .count(),
            9
        );
        staff.configure(Some(roles), None);
        assert_eq!(staff.starter(), Some(id));
        let arm = |load, inning, lead, opening| {
            staff
                .reliever_for(id, &BTreeMap::from([(id, load)]), inning, lead, opening)
                .map(|p| p.info.id)
        };
        assert_eq!(arm(40., 8, 1, true), Some(21));
        assert_eq!(arm(40., 9, 2, true), Some(22));
        assert_eq!(arm(40., 9, 2, false), None);
        assert_eq!(arm(150., 6, -4, false), Some(20));
        assert_eq!(arm(40., 9, 4, true), None);
        assert!(
            staff
                .reliever_for(id, &BTreeMap::from([(id, 40.), (22, 1.)]), 9, 1, true)
                .is_none()
        );
    }

    #[test]
    fn tired_closer_and_omitted_starters_are_not_forced_into_game() {
        let mut team = roster();
        let mut h = ReplayPregame::default();
        h.pitcher_roles.insert(22, PitcherRole::Closer);
        h.pitcher_loads.insert(22, 80.);
        let roles = plan(&team, &h, 40.833);
        team.players.retain(|p| matches!(p.info.id, 21 | 22));
        let mut staff = PitchingStaff::new(
            &team,
            &h.pitcher_loads,
            40.833,
            PitcherAttributeWeights::default(),
            &h.pitching_stats,
        );
        staff.configure(Some(roles), None);
        assert_eq!(staff.starter(), Some(21));
        assert!(
            staff
                .reliever_for(21, &BTreeMap::from([(21, 10.)]), 9, 1, true)
                .is_none()
        );
    }

    #[test]
    fn auto_roles_keep_weekly_incumbents_and_replace_vacancies() {
        use PitcherRole::*;
        let mut team = roster();
        let mut h = ReplayPregame::default();
        let monday = chrono::NaiveDate::from_ymd_opt(2026, 4, 6).unwrap();
        h.bullpen.today = monday.succ_opt().unwrap();
        h.bullpen.previous.insert(23, (monday, Starter));
        h.bullpen.previous.insert(22, (monday, Closer));
        let a = plan(&team, &h, 40.833);
        assert_eq!(a.roles[&23], Starter);
        assert_eq!(a.roles[&22], Closer);
        for (role, count) in [
            (Starter, 6),
            (Long, 1),
            (Middle, 3),
            (Setup, 2),
            (Closer, 1),
            (MopUp, 1),
        ] {
            assert_eq!(a.roles.values().filter(|&&r| r == role).count(), count);
        }
        team.players.retain(|p| p.info.id != 22);
        let b = plan(&team, &h, 40.833);
        assert!(b.roles.values().any(|&r| r == Closer));
        h.pitcher_roles.insert(23, Middle);
        assert_eq!(plan(&team, &h, 40.833).roles[&23], Middle);
    }
}
