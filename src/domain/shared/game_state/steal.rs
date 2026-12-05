use super::{BattingResult, GameError, GameState, MAX_OUT, Ruling, TB};
use crate::domain::resolver::fielding_resolver::{
    evaluate_base_stealing, steal_pitch_arrival_time,
};
use crate::domain::shared::{ball::PitchedBall, player::PitcherInfo, stadium::Base};
use crate::domain::strategy::baserunning_strategy::StealAttempt;
use crate::domain::strategy::pitching_strategy::pitchout::pitchout_prep_time;

impl GameState {
    pub(super) fn resolve_steal(
        &mut self,
        pitch_seq: u16,
        attempt: StealAttempt,
        pitcher: &PitcherInfo,
        pitch: &PitchedBall,
    ) -> Result<(), GameError> {
        let live_pitch = self
            .game_result
            .player_battings
            .last()
            .is_some_and(|batting| {
                batting.count_seq == pitch_seq
                    && matches!(
                        batting.result,
                        BattingResult::Take | BattingResult::StrikeSwung | BattingResult::Strikeout
                    )
            });
        if !live_pitch || self.inning_state.out >= MAX_OUT {
            return Ok(());
        }

        let mut catcher = self.current_catcher()?;
        catcher.catcher.fielder_info.prep_time =
            pitchout_prep_time(pitch, catcher.catcher.fielder_info.prep_time);
        let defense = evaluate_base_stealing(
            attempt.defended_base,
            pitcher,
            &catcher.catcher,
            pitch.flight_time,
            self.rng.as_mut(),
        );
        let runners = &mut self.inning_state.runners;
        let mut results = Vec::with_capacity(2);
        for (target, offset) in attempt
            .kind
            .targets()
            .into_iter()
            .zip(attempt.jump_offsets_seconds)
        {
            let Some(target) = target else { continue };
            // The third-base runner reads the catcher's transfer before breaking.
            let delay = if target == Base::Home {
                steal_pitch_arrival_time(pitcher, pitch.flight_time)
            } else {
                0.0
            };
            let tag_time = (target == defense.throw_target_base).then_some(defense.defense_time);
            results.push(runners.steal_result(
                target,
                tag_time,
                offset + delay,
                pitcher.throw_side,
            )?);
        }
        // The tag is a time play. Crossing home only counts before the third
        // out. At equal times resolve the out first.
        results.sort_by(|a, b| {
            a.completed_at()
                .total_cmp(&b.completed_at())
                .then_with(|| (b.ruling == Ruling::Out).cmp(&(a.ruling == Ruling::Out)))
        });

        let mut completed = 0;
        let mut runs = 0;
        for result in &results {
            completed += 1;
            if result.ruling == Ruling::Out {
                self.inning_state.add_out();
                if self.inning_state.out == MAX_OUT {
                    break;
                }
            } else if result.runs_scored() > 0 {
                runs += result.runs_scored();
                let score = match self.inning_tb {
                    TB::Top => &mut self.away_total_point,
                    TB::Bottom => &mut self.home_total_point,
                };
                *score += 1;
                if self.is_walk_off_condition() {
                    break;
                }
            }
        }
        let results = &results[..completed];
        self.inning_state.runners.apply_steal_results(results);
        let final_bases = self.inning_state.runners.current_runners();

        if self.track_position_player_workload {
            let work = &mut self.game_result.position_player_workloads;
            work.entry(catcher.id).or_default().fielding += 0.018;
            for runner in results.iter().filter_map(|result| result.target_runner) {
                work.entry(runner.id).or_default().running += 0.018;
            }
        }
        for result in results {
            self.game_result
                .add_player_running_from_stolen_base(pitch_seq, final_bases, result);
        }
        if results.iter().any(|result| result.ruling == Ruling::Out) {
            let fielders = self.current_fielders();
            let cover = |position| fielders.iter().find(|fielder| fielder.position == position);
            if let Some(fielder) = cover(defense.final_fielder_position) {
                self.game_result.add_player_fielding_from_caught_stealing(
                    pitch_seq,
                    catcher.id,
                    fielder,
                    defense.cutoff_fielder_position.and_then(cover),
                );
            }
        }
        if let Some(count) = self
            .inning
            .counts
            .last_mut()
            .filter(|count| count.seq == pitch_seq)
        {
            count.out = self.inning_state.out;
            count.point += runs;
        }
        if self.inning_state.out == MAX_OUT
            && let Some(batter) = self.inning_state.active_batter.as_ref()
        {
            let lineup = if self.inning_tb == TB::Top {
                &mut self.away_lineup
            } else {
                &mut self.home_lineup
            };
            lineup.current_index = usize::from(batter.index.saturating_sub(1));
            self.finish_plate_appearance();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::resolver::pitching_resolver::create_pitch;
    use crate::domain::shared::{
        ball::BallLocation,
        player::{Position, RL},
    };
    use crate::domain::strategy::baserunning_strategy::StealKind;
    use crate::domain::test_support::{active_runner, game_state};

    fn resolve(
        kind: StealKind,
        target: Base,
        runners: [Option<f64>; 3],
        outs: u8,
        offsets: [f64; 2],
        walk_off: bool,
    ) -> GameState {
        let mut game = game_state();
        game.advance_half_inning().unwrap();
        if walk_off {
            game.advance_half_inning().unwrap();
            game.inning_seq = 9;
        }
        let batter = game.active_batter_for_count().unwrap();
        game.prepare_plate_appearance(batter.runner());
        game.inning_state.out = outs;
        let [first, second, third] = std::array::from_fn(|index| {
            runners[index].map(|speed| {
                let mut runner = active_runner(1001 + index as i64);
                runner.skills.speed = speed;
                runner
            })
        });
        game.inning_state.runners.runner_1st = first;
        game.inning_state.runners.runner_2nd = second;
        game.inning_state.runners.runner_3rd = third;
        let pitcher = game.current_pitcher().unwrap().pitcher;
        let catcher = game.current_catcher().unwrap().catcher;
        let mut pitch = create_pitch(game.rng.as_mut(), &pitcher, None, 40.833).unwrap();
        pitch.actual_location = BallLocation { x: 0.0, y: 1.2 };
        let seq = game.count_seq;
        game.resolve_take(101, batter.id, &pitch, RL::Right, &catcher);
        game.resolve_steal(
            seq,
            StealAttempt {
                kind,
                defended_base: target,
                jump_offsets_seconds: offsets,
            },
            &pitcher,
            &pitch,
        )
        .unwrap();
        game
    }

    #[test]
    fn an_accurate_pitchout_can_turn_a_close_steal_into_an_out() {
        use crate::domain::resolver::fielding_resolver::steal_defense_time;
        use crate::domain::strategy::pitching_strategy::TargetZone;

        for (zone, ruling) in [
            (TargetZone::HighOutside, Ruling::Safe),
            (TargetZone::PitchoutRight, Ruling::Out),
        ] {
            let mut game = game_state();
            game.advance_half_inning().unwrap();
            let batter = game.active_batter_for_count().unwrap();
            game.prepare_plate_appearance(batter.runner());
            game.inning_state.runners.runner_1st = Some(active_runner(1001));
            let pitcher = game.current_pitcher().unwrap().pitcher;
            let catcher = game.current_catcher().unwrap().catcher;
            let mut pitch = create_pitch(game.rng.as_mut(), &pitcher, None, 40.833).unwrap();
            pitch.flight_time = 0.4;
            pitch.aim_zone = zone;
            pitch.aim_location = BallLocation { x: 1.57, y: 0.35 };
            pitch.actual_location = pitch.aim_location;
            let defense_time =
                steal_defense_time(Base::Second, &pitcher, &catcher, pitch.flight_time);
            let runner_time = game
                .inning_state
                .runners
                .steal_base_runner_time_against(Base::First, Base::Second, pitcher.throw_side)
                .unwrap();
            let seq = game.count_seq;
            game.resolve_take(101, batter.id, &pitch, RL::Right, &catcher);
            game.resolve_steal(
                seq,
                StealAttempt {
                    kind: StealKind::Second,
                    defended_base: Base::Second,
                    jump_offsets_seconds: [defense_time - runner_time - 0.075, 0.0],
                },
                &pitcher,
                &pitch,
            )
            .unwrap();

            assert_eq!(game.inning.counts[0].ball, 1);
            assert_eq!(game.game_result.player_runnings[0].ruling, ruling);
        }
    }

    #[test]
    fn solo_third_can_be_stolen_and_a_tag_credits_the_third_baseman() {
        for (speed, safe) in [(11.0, true), (5.0, false)] {
            let game = resolve(
                StealKind::Third,
                Base::Third,
                [None, Some(speed), None],
                0,
                [0.0; 2],
                false,
            );
            let plays = &game.game_result.player_runnings;
            assert_eq!(plays.len(), 1);
            assert_eq!(plays[0].throw_target_base, Base::Third);
            assert_eq!(plays[0].ruling == Ruling::Safe, safe);
            assert_eq!(plays[0].runner_3rd_id, safe.then_some(1002));
            if !safe {
                assert_eq!(
                    game.game_result.player_fieldings[0].final_fielder_position,
                    Some(Position::TB)
                );
            }
        }
    }

    #[test]
    fn first_and_second_double_steal_keeps_two_records_and_the_correct_bases() {
        for (lead_speed, lead_safe) in [(11.0, true), (5.0, false)] {
            let game = resolve(
                StealKind::SecondAndThird,
                Base::Third,
                [Some(11.0), Some(lead_speed), None],
                0,
                [0.0; 2],
                false,
            );
            let plays = &game.game_result.player_runnings;
            assert_eq!(plays.len(), 2);
            assert_eq!(plays[0].count_seq, plays[1].count_seq);
            assert_eq!((plays[0].seq, plays[1].seq), (1, 2));
            assert_eq!(game.inning.counts.len(), 1);
            assert_eq!(game.inning.counts[0].out, u8::from(!lead_safe));
            let second = plays
                .iter()
                .find(|p| p.throw_target_base == Base::Second)
                .unwrap();
            assert_eq!(second.ruling, Ruling::Safe);
            assert_eq!(second.runner_2nd_id, Some(1001));
            assert_eq!(second.runner_3rd_id, lead_safe.then_some(1002));
        }
    }

    #[test]
    fn first_and_third_double_steal_can_score_or_be_retired_at_home_on_a_relay() {
        for (speed, safe) in [(15.0, true), (5.0, false)] {
            let game = resolve(
                StealKind::SecondAndHome,
                Base::Home,
                [Some(10.0), None, Some(speed)],
                0,
                [0.0; 2],
                false,
            );
            assert_eq!(game.away_total_point, u8::from(safe));
            assert_eq!(game.inning.counts[0].point, u8::from(safe));
            let plays = &game.game_result.player_runnings;
            let home = plays
                .iter()
                .find(|p| p.throw_target_base == Base::Home)
                .unwrap();
            assert_eq!(home.runs_scored, u8::from(safe));
            assert_eq!(home.target_runner_id, Some(1003));
            assert_eq!(home.runner_3rd_id, None);
            assert_eq!(home.runner_2nd_id, Some(1001));
            if !safe {
                let fielding = &game.game_result.player_fieldings[0];
                assert_eq!(fielding.final_fielder_position, Some(Position::C));
                assert!(matches!(
                    fielding.cutoff_fielder_position,
                    Some(Position::SB | Position::SS)
                ));
            }
        }
    }

    #[test]
    fn a_run_on_the_double_steal_must_cross_before_the_third_out() {
        for (offset, scored) in [(-1.0, true), (1.0, false)] {
            let game = resolve(
                StealKind::SecondAndHome,
                Base::Second,
                [Some(5.0), None, Some(15.0)],
                2,
                [offset, 0.0],
                false,
            );
            assert_eq!(game.inning.counts[0].out, 3);
            assert_eq!(game.inning.counts[0].point, u8::from(scored));
            assert_eq!(game.away_total_point, u8::from(scored));
            assert_eq!(
                game.game_result.player_runnings.len(),
                1 + usize::from(scored)
            );
            assert_eq!(
                game.game_result.player_runnings.last().unwrap().ruling,
                Ruling::Out
            );
            assert!(game.inning_state.active_batter.is_none());
        }
    }

    #[test]
    fn winning_run_ends_the_play_before_a_later_tag() {
        let game = resolve(
            StealKind::SecondAndHome,
            Base::Second,
            [Some(5.0), None, Some(15.0)],
            2,
            [-1.0, 0.0],
            true,
        );
        assert_eq!(game.home_total_point, 1);
        assert_eq!(game.inning.counts[0].point, 1);
        assert_eq!(game.inning.counts[0].out, 2);
        assert_eq!(game.game_result.player_runnings.len(), 1);
        assert!(game.game_result.player_fieldings.is_empty());
    }
}
