//! The scheduled engine calls this boundary once, before each count, including pickoffs.
use crate::domain::shared::{game::GameSchedule, game_state::GameState};
use anyhow::Result;

pub(crate) trait CountControl {
    fn team_id(&self) -> u16;
    fn selected_players(&self) -> Option<&std::collections::BTreeSet<i64>> {
        None
    }
    /// Release this game to the scheduled engine once live lineup changes are settled.
    fn delegated(&self) -> bool {
        false
    }
    fn before_count(&mut self, state: &mut GameState, game: &GameSchedule) -> Result<()>;
}

#[cfg(feature = "gui")]
pub(crate) mod personnel {
    use super::*;
    use crate::domain::shared::{
        game::TB,
        player::{Player, PlayerInfo, Position},
        team::Team,
    };
    use crate::domain::strategy::manager_office::{BenchRole, BenchRoles};
    use anyhow::{Context, ensure};

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Role {
        Hitter,
        Runner(usize),
        Defense(Position),
    }

    #[derive(Clone)]
    pub struct OptionForSlot {
        pub role: Role,
        pub outgoing: PlayerInfo,
        pub incoming: PlayerInfo,
        pub position: Position,
        pub primary: Position,
        pub cover: Option<PlayerInfo>,
    }

    #[derive(Default)]
    pub struct Bench {
        // An out-of-position pinch player needs a fresh defender at the next change of sides.
        covers: Vec<(i64, i64, Position)>,
        priorities: BenchRoles,
    }

    fn player(team: &Team, id: i64) -> Result<&Player> {
        team.players
            .iter()
            .find(|p| p.info.id == id)
            .context("Unknown player")
    }

    impl Bench {
        pub fn new(priorities: BenchRoles) -> Self {
            Self {
                priorities,
                ..Self::default()
            }
        }

        pub fn has_pending_covers(&self) -> bool {
            !self.covers.is_empty()
        }

        pub fn prepare_defense(
            &mut self,
            state: &mut GameState,
            team: &Team,
            home: bool,
        ) -> Result<()> {
            if (state.inning_tb == TB::Top) == home {
                for (out, id, pos) in self.covers.drain(..) {
                    let defender = player(team, id)?;
                    state.resolve_pinch_role(home, out, defender, pos)?;
                }
            }
            Ok(())
        }

        pub fn choices(&self, state: &GameState, team: &Team, home: bool) -> Vec<OptionForSlot> {
            let lineup = if home {
                &state.home_lineup
            } else {
                &state.away_lineup
            };
            let defense = (state.inning_tb == TB::Top) == home;
            let inning = &state.inning_state;
            let batter = inning
                .active_batter
                .as_ref()
                .map(|b| b.id)
                .or_else(|| lineup.next_position_player().map(|p| p.id));
            let r = &inning.runners;
            let runners = [r.runner_1st, r.runner_2nd, r.runner_3rd];
            let entries = &state.game_result.player_entries;
            let unused: Vec<_> = team
                .players
                .iter()
                .filter(|p| {
                    !entries.iter().any(|e| e.player_id == p.info.id)
                        && !self.covers.iter().any(|&(_, id, _)| id == p.info.id)
                })
                .collect();
            let mut options = Vec::new();
            let opposing_hand = state.current_pitcher().ok().map(|p| p.pitcher.throw_side);
            for slot in &lineup.players {
                // Don't create zero-length appearances by replacing a just-entered player.
                if entries
                    .iter()
                    .any(|e| e.player_id == slot.id && e.start_count_seq == state.count_seq)
                {
                    continue;
                }
                let role = if defense {
                    let Some(pos) = slot.fielding_position else {
                        continue;
                    };
                    Role::Defense(pos)
                } else if Some(slot.id) == batter {
                    Role::Hitter
                } else if let Some(i) = runners
                    .iter()
                    .position(|r| r.is_some_and(|r| r.id == slot.id))
                {
                    Role::Runner(i)
                } else {
                    continue;
                };
                let Ok(out) = player(team, slot.id) else {
                    continue;
                };
                let reserved = self.covers.iter().find(|&&(id, _, _)| id == slot.id);
                let pos = reserved
                    .map(|c| c.2)
                    .or(slot.fielding_position)
                    .unwrap_or(Position::DH);
                let first_option = options.len();
                for p in &unused {
                    let cover = if p.can_play(pos) {
                        None
                    } else if !defense && p.can_play(Position::DH) {
                        let Some(cover) = reserved
                            .filter(|c| c.1 != slot.id)
                            .and_then(|c| player(team, c.1).ok())
                            .or_else(|| unused.iter().copied().find(|q| q.can_play(pos)))
                        else {
                            continue;
                        };
                        Some(cover.info.clone())
                    } else {
                        continue;
                    };
                    options.push(OptionForSlot {
                        role,
                        position: pos,
                        primary: p.defense_skills.position,
                        outgoing: out.info.clone(),
                        incoming: p.info.clone(),
                        cover,
                    });
                }
                options[first_option..].sort_by_key(|choice| {
                    let id = choice.incoming.id;
                    match role {
                        Role::Hitter => opposing_hand
                            .map_or(usize::MAX, |hand| self.priorities.hitter_priority(hand, id)),
                        Role::Runner(_) => self.priorities.priority(BenchRole::Runner, id),
                        Role::Defense(pos) => BenchRole::defender(pos)
                            .map_or(usize::MAX, |role| self.priorities.priority(role, id)),
                    }
                });
            }
            options
        }

        pub fn substitute(
            &mut self,
            state: &mut GameState,
            team: &Team,
            home: bool,
            out: i64,
            id: i64,
        ) -> Result<()> {
            let choice = self
                .choices(state, team, home)
                .into_iter()
                .find(|c| c.outgoing.id == out && c.incoming.id == id)
                .context("This substitution is no longer available")?;
            let replacement = player(team, id)?;
            if choice.role == Role::Defense(Position::P) {
                state.change_pitcher(replacement)?;
                return Ok(());
            }
            let role = match choice.role {
                Role::Runner(_) => Position::PR,
                Role::Hitter => Position::PH,
                Role::Defense(pos) => pos,
            };
            state.change_position_player(home, out, replacement, role)?;
            self.covers.retain(|c| c.0 != out);
            if !matches!(choice.role, Role::Defense(_)) {
                self.covers
                    .push((id, choice.cover.map_or(id, |p| p.id), choice.position));
            }
            let lineup = if home {
                &state.home_lineup
            } else {
                &state.away_lineup
            };
            let active = lineup
                .players
                .iter()
                .find(|p| p.id == id)
                .context("Missing new player")?;
            let inning = &mut state.inning_state;
            match choice.role {
                Role::Hitter if inning.active_batter.is_some() => {
                    inning.active_batter = active.active_batter();
                    inning.runners.batter_runner = Some(active.runner());
                    inning.previous_pitch_call = None;
                }
                Role::Runner(i) => {
                    let r = &mut inning.runners;
                    let bases = [&mut r.runner_1st, &mut r.runner_2nd, &mut r.runner_3rd];
                    ensure!(bases[i].is_some_and(|runner| runner.id == out));
                    *bases[i] = Some(active.runner());
                    r.pickoff_pressure[i] = None;
                }
                Role::Defense(Position::C) => inning.previous_pitch_call = None,
                _ => {}
            }
            Ok(())
        }
    }
}

#[cfg(all(test, feature = "gui"))]
mod tests {
    use super::personnel::{Bench, Role};
    use crate::domain::{
        shared::player::Position,
        strategy::manager_office::{BenchRole, BenchRoles},
        test_support::{game_schedule, game_state, player},
    };

    #[test]
    fn secondary_shortstop_stays_in_the_same_slot_after_pinch_hitting() -> anyhow::Result<()> {
        use crate::domain::{
            shared::player::{FielderType, RL},
            strategy::position_player_usage::PositionPlayers,
            test_support::fielder_info,
        };
        let mut s = game_state();
        s.advance_half_inning()?;
        s.count_seq = 2;
        let mut away = game_schedule().away_team;
        let mut hitter = player(31, Position::LF, None);
        hitter.defense_skills.middle_infielder = Some(fielder_info(FielderType::MiddleInfielder));
        hitter.offense_skills.batter.as_mut().unwrap().swing_power = 100.;
        away.players.push(hitter);
        let active = s.away_lineup.players.iter().find(|p| p.id == 6).unwrap();
        let order = active.batting_order.unwrap();
        let policy = PositionPlayers {
            team: &away,
            entering: &Default::default(),
            opportunities: None,
            pending: None,
            bench_roles: &Default::default(),
            policy: Default::default(),
        };
        let choice = policy.pinch_hit(&s.game_result, active, RL::Right).unwrap();
        assert_eq!((choice.hitter.info.id, choice.defender.info.id), (31, 31));
        let mut bench = Bench::default();
        s.away_lineup.current_index = usize::from(order - 1);
        bench.substitute(&mut s, &away, false, 6, 31)?;
        s.count_seq = 4;
        s.advance_half_inning()?;
        bench.prepare_defense(&mut s, &away, false)?;
        let entries: Vec<_> = s
            .game_result
            .player_entries
            .iter()
            .filter(|e| e.player_id == 31)
            .collect();
        assert_eq!(entries.len(), 2);
        assert_eq!(
            (entries[0].position, entries[0].end_count_seq),
            (Position::PH, Some(3))
        );
        assert_eq!(
            (entries[1].position, entries[1].start_count_seq),
            (Position::SS, 4)
        );
        assert!(entries.iter().all(|e| e.batting_order == order));
        assert_eq!(s.away_lineup.fielders().len(), 9);
        Ok(())
    }

    #[test]
    fn swaps_change_the_actual_batter_runner_pitcher_and_defense() -> anyhow::Result<()> {
        let mut s = game_state();
        s.advance_half_inning()?;
        let mut game = game_schedule();
        let mut roles = BenchRoles::default();
        roles.set(BenchRole::Runner, 0, Some(308));
        roles.set(BenchRole::Runner, 1, Some(307));
        let mut bench = Bench::new(roles);
        for (i, pos) in Position::ALL.into_iter().enumerate() {
            game.away_team
                .players
                .push(player(300 + i as i64, pos, None));
            game.home_team
                .players
                .push(player(400 + i as i64, pos, None));
        }
        let bat = s.current_batter()?;
        s.inning_state.active_batter = Some(bat.clone());
        s.inning_state.strike = 1;
        s.count_seq = 2;
        let runner = s.away_lineup.batters()[1].runner();
        s.inning_state.runners.runner_1st = Some(runner);
        let away = &game.away_team;
        let home = &game.home_team;
        let options = bench.choices(&s, away, false);
        assert!(options.iter().all(|c| !matches!(c.role, Role::Defense(_))));
        let runners: Vec<_> = options
            .iter()
            .filter(|c| c.role == Role::Runner(0))
            .map(|c| c.incoming.id)
            .take(2)
            .collect();
        assert_eq!(runners, [308, 307]);
        let hit = options
            .iter()
            .find(|c| c.role == Role::Hitter && c.cover.is_some() && c.incoming.id == 309)
            .unwrap();
        let cover = hit.cover.as_ref().unwrap().id;
        bench.substitute(&mut s, away, false, bat.id, hit.incoming.id)?;
        assert_eq!(s.inning_state.active_batter.as_ref().unwrap().id, 309);
        assert_eq!(s.inning_state.strike, 1);
        assert_eq!(
            s.game_result.player_entries.last().unwrap().position,
            Position::PH
        );
        let run = bench
            .choices(&s, away, false)
            .into_iter()
            .find(|c| c.role == Role::Runner(0) && c.cover.is_none())
            .unwrap();
        bench.substitute(&mut s, away, false, runner.id, run.incoming.id)?;
        assert_eq!(
            s.inning_state.runners.runner_1st.unwrap().id,
            run.incoming.id
        );
        assert_eq!(
            s.game_result.player_entries.last().unwrap().position,
            Position::PR
        );
        let starter = s.current_pitcher()?.id;
        let catcher = s.current_catcher()?.id;
        assert!(bench.substitute(&mut s, home, true, catcher, 400).is_err());
        bench.substitute(&mut s, home, true, starter, 400)?;
        bench.substitute(&mut s, home, true, catcher, 401)?;
        assert_eq!(s.current_pitcher()?.id, 400);
        assert_eq!(s.current_catcher()?.id, 401);
        s.count_seq += 1;
        assert!(bench.substitute(&mut s, home, true, 400, starter).is_err());
        s.advance_half_inning()?;
        bench.prepare_defense(&mut s, away, false)?;
        assert!(s.away_lineup.players.iter().any(|p| p.id == cover));
        assert_eq!(s.away_lineup.fielders().len(), 9);
        Ok(())
    }
}
