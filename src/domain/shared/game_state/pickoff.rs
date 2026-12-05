use super::{BattingResult, GameError, GameState, Ruling, RunnerAdvanceResult, RunningEvent};
use crate::domain::resolver::fielding_resolver::PlayType;
use crate::domain::shared::{
    game_stats::PlayerGameFielding,
    player::{PitcherInfo, Position, RL},
    stadium::{Base, MOUND_DISTANCE},
};
use crate::domain::util::{PolarPosition, calculate_polar_distance, sigmoid};

impl GameState {
    pub(super) fn try_pickoff(
        &mut self,
        pitcher_id: i64,
        pitcher: &PitcherInfo,
    ) -> Result<bool, GameError> {
        let arm_speed = pitcher.fielder_info.throw_speed;
        if self.inning_state.pickoffs_since_pitch >= 2 || !arm_speed.is_finite() || arm_speed <= 0.0
        {
            return Ok(false);
        }
        let runners = &self.inning_state.runners;
        let candidate = [Base::First, Base::Second, Base::Third]
            .into_iter()
            .filter_map(|base| {
                let runner = runners.runner_on(base).ok()?;
                let lead = runners.lead_distance_against(runner, base, pitcher.throw_side);
                (lead > 0.0
                    && lead.is_finite()
                    && runner.skills.speed.is_finite()
                    && runner.skills.speed > 0.0)
                    .then_some((
                        base,
                        runner,
                        lead,
                        pickoff_probability(base, lead, pitcher.throw_side),
                    ))
            })
            .max_by(|a, b| a.3.total_cmp(&b.3));
        let Some((base, runner, lead, probability)) = candidate else {
            return Ok(false);
        };
        if self.rng.random() >= probability {
            return Ok(false);
        }
        let fielders = self.current_fielders();
        let base_position = base.polar_position();
        let Some(cover) = fielders
            .iter()
            .filter(|fielder| match base {
                Base::First => fielder.position == Position::FB,
                Base::Second => fielder.position.is_middle_infielder(),
                Base::Third => fielder.position == Position::TB,
                Base::Home => false,
            })
            .min_by(|a, b| {
                calculate_polar_distance(&a.polar_position, &base_position)
                    .total_cmp(&calculate_polar_distance(&b.polar_position, &base_position))
            })
        else {
            return Ok(false);
        };

        let lefty_move = if base == Base::First && pitcher.throw_side == RL::Left {
            0.12
        } else {
            0.0
        };
        let throw_distance =
            calculate_polar_distance(&PolarPosition::new(MOUND_DISTANCE, 0.0), &base_position);
        let defense_time = 0.67 - lefty_move + throw_distance / arm_speed;
        let runner_time = lead / runner.skills.speed
            + runner.skills.start_reaction.max(0.0)
            + 0.12
            + 0.24 * self.rng.random();
        let error_chance = 0.006 + 0.010 * (0.5 - pitcher.control).clamp(0.0, 0.5);
        let (event, ruling, runs_scored) = if self.rng.random() < error_chance {
            (
                RunningEvent::PickoffError,
                Ruling::Safe,
                self.inning_state.runners.advance_all_one_base(),
            )
        } else if defense_time < runner_time {
            self.inning_state.runners.remove_picked_off_runner(base);
            self.inning_state.add_out();
            (RunningEvent::Pickoff, Ruling::Out, 0)
        } else {
            self.inning_state.runners.note_safe_pickoff(base, runner);
            (RunningEvent::Pickoff, Ruling::Safe, 0)
        };
        self.game_result.add_player_running(
            self.count_seq,
            1,
            event,
            &RunnerAdvanceResult {
                defense_time,
                runner_time,
                time_difference: defense_time - runner_time,
                throw_target_base: base,
                target_runner: Some(runner),
                play_type: PlayType::Pickoff,
                ruling,
                batting_result: BattingResult::Take,
                runs_scored,
                unsaved_runners: self.inning_state.runners.current_runners(),
            },
        );
        self.game_result.player_fieldings.push(PlayerGameFielding {
            count_seq: self.count_seq,
            seq: 1,
            catch_diagnostics: None,
            catch_fielder_id: pitcher_id,
            catch_fielder_position: Position::P,
            cutoff_fielder_id: None,
            cutoff_fielder_position: None,
            final_fielder_id: Some(cover.id),
            final_fielder_position: Some(cover.position),
            time_to_field: 0.0,
            play_type: PlayType::Pickoff,
        });
        self.inning_state.pickoffs_since_pitch += 1;
        self.add_count(runs_scored);
        self.finish_plate_appearance_after_runner_out();
        Ok(true)
    }
}

fn pickoff_probability(base: Base, lead: f64, pitcher_hand: RL) -> f64 {
    let base_weight = match (base, pitcher_hand) {
        (Base::First, RL::Left) => 1.25,
        (Base::First, RL::Right) => 1.0,
        (Base::Second, _) => 0.65,
        (Base::Third, _) => 0.40,
        (Base::Home, _) => 0.0,
    };
    base_weight * (0.003 + 0.032 * sigmoid((lead - 4.3) / 0.42))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::random_provider::FixedRng;
    use crate::domain::test_support::{active_runner, game_state};

    #[test]
    fn longer_leads_draw_more_pickoff_throws() {
        for base in [Base::First, Base::Second, Base::Third] {
            assert!(
                pickoff_probability(base, 5.0, RL::Right)
                    > pickoff_probability(base, 3.0, RL::Right)
            );
        }
    }

    #[test]
    fn safe_return_shortens_the_lead_and_leaves_the_pitch_count_intact() {
        let mut game = game_state();
        game.advance_half_inning().unwrap();
        let active = game.current_pitcher().unwrap();
        let mut runner = active_runner(20);
        runner.skills.speed = 12.0;
        runner.skills.lead_distance = 5.2;
        game.inning_state.runners.runner_1st = Some(runner);
        game.inning_state.ball = 2;
        game.inning_state.strike = 1;
        game.rng = Box::new(FixedRng::new(0.01));

        for _ in 0..2 {
            assert!(game.try_pickoff(active.id, &active.pitcher).unwrap());
        }
        assert!(!game.try_pickoff(active.id, &active.pitcher).unwrap());
        assert_eq!(game.inning.counts.len(), 2);
        assert_eq!(game.inning.counts[1].ball, 2);
        assert_eq!(game.inning.counts[1].strike, 1);
        assert!(game.game_result.player_pitchings.is_empty());
        assert!(game.game_result.player_battings.is_empty());
        assert_eq!(game.game_result.player_runnings[1].ruling, Ruling::Safe);
        let runners = &mut game.inning_state.runners;
        for reduction in [0.75, 0.50, 0.25, 0.0] {
            assert!(
                (runners.lead_distance_at(runner, Base::First) - (5.2 - reduction)).abs() < 1e-12
            );
            assert_eq!(
                runners.lead_distance_at(active_runner(21), Base::First),
                4.0
            );
            runners.relax_pickoff_pressure();
        }
        assert_eq!(runners.runner_1st.unwrap().skills.lead_distance, 5.2);
    }

    #[test]
    fn a_third_out_on_a_pickoff_preserves_the_unfinished_batter() {
        let mut game = game_state();
        game.advance_half_inning().unwrap();
        let batter = game.active_batter_for_count().unwrap();
        let active = game.current_pitcher().unwrap();
        game.inning_state.out = 2;
        let mut runner = active_runner(21);
        runner.skills.lead_distance = 6.0;
        runner.skills.speed = 5.0;
        game.inning_state.runners.runner_1st = Some(runner);
        game.rng = Box::new(FixedRng::new(0.02));

        assert!(game.try_pickoff(active.id, &active.pitcher).unwrap());
        assert_eq!(game.inning.counts[0].out, 3);
        assert_eq!(game.game_result.player_runnings[0].ruling, Ruling::Out);
        assert!(game.inning_state.runners.runner_1st.is_none());
        assert!(game.inning_state.active_batter.is_none());
        game.advance_half_inning().unwrap();
        game.advance_half_inning().unwrap();
        assert_eq!(game.active_batter_for_count().unwrap().id, batter.id);
    }

    #[test]
    fn a_pickoff_overthrow_advances_existing_runners_without_advancing_the_batter() {
        let mut game = game_state();
        game.advance_half_inning().unwrap();
        let batter = game.active_batter_for_count().unwrap();
        game.prepare_plate_appearance(batter.runner());
        let active = game.current_pitcher().unwrap();
        game.inning_state.runners.runner_1st = Some(active_runner(20));
        game.inning_state.runners.runner_3rd = Some(active_runner(21));
        game.rng = Box::new(FixedRng::new(0.0));

        assert!(game.try_pickoff(active.id, &active.pitcher).unwrap());
        let play = &game.game_result.player_runnings[0];
        assert_eq!(play.event, RunningEvent::PickoffError);
        assert_eq!(play.runner_2nd_id, Some(20));
        assert_eq!(play.runs_scored, 1);
        assert_eq!(game.away_total_point, 1);
        assert_eq!(game.inning.counts[0].out, 0);
        assert_eq!(game.inning_state.active_batter.unwrap().id, batter.id);
    }
}
