use super::{
    BattingResult, GameError, GameState, InningState, PlayerGameBattingMetrics, Ruling,
    RunnerAdvanceResult, RunningEvent,
};
use crate::domain::random_provider::RandomProvider;
use crate::domain::resolver::fielding_resolver::PlayType;
use crate::domain::resolver::running_resolver::RunnersOnBase;
use crate::domain::shared::{ball::BattedBall, player::PitcherInfo, stadium::Base};

const BASES: [Base; 3] = [Base::First, Base::Second, Base::Third];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Balk {
    NoStop,
    InterruptedDelivery,
}

pub(super) fn sample(
    pitcher: &PitcherInfo,
    runners: &RunnersOnBase,
    rng: &mut dyn RandomProvider,
) -> Option<Balk> {
    if runners.base_mask() == 0 {
        return None;
    }
    let [first, second, third] = BASES.map(|base| runners.has_runner_on(base));
    let steal_threat = (first && !second) || (second && !third);
    // Approximate the extra risk of rushing the set when a steal lane is open.
    let rushed_set = steal_threat && rng.random() < 0.35;
    let no_stop = if rushed_set { 0.00055 } else { 0.00018 };
    // A runner breaking during delivery is the opportunity for an interruption.
    let interrupted = if steal_threat { 0.04 * 0.003 } else { 0.0 };
    let risk = (-pitcher.set_position_stability.clamp(-2.0, 2.0)).exp2();
    let draw = rng.random();
    if draw < risk * no_stop {
        Some(Balk::NoStop)
    } else if draw < risk * (no_stop + interrupted) {
        Some(Balk::InterruptedDelivery)
    } else {
        None
    }
}

impl GameState {
    pub(super) fn record_balk(&mut self, pitcher_id: i64, batter_id: i64, reason: Balk) {
        let result = match reason {
            Balk::NoStop => BattingResult::BalkNoStop,
            Balk::InterruptedDelivery => BattingResult::BalkInterruptedDelivery,
        };
        let runs_scored = self.inning_state.runners.advance_all_one_base();
        self.game_result.add_player_running(
            self.count_seq,
            1,
            RunningEvent::Balk,
            &RunnerAdvanceResult {
                defense_time: 0.0,
                runner_time: 0.0,
                time_difference: 0.0,
                throw_target_base: Base::Home,
                target_runner: None,
                play_type: PlayType::Balk,
                ruling: Ruling::Safe,
                batting_result: result,
                runs_scored,
                unsaved_runners: self.inning_state.runners.current_runners(),
            },
        );
        self.game_result.add_player_batting(
            self.count_seq,
            pitcher_id,
            batter_id,
            PlayerGameBattingMetrics::default(),
            BattedBall::default(),
            None,
            result,
        );
        self.add_count(runs_scored);
    }

    pub(super) fn resolve_pending_balk(
        &mut self,
        pitcher_id: i64,
        batter_id: i64,
        play: impl FnOnce(&mut GameState) -> Result<(), GameError>,
    ) -> Result<(), GameError> {
        let before = self.inning_state.clone();
        let fielders_before = self.replay_fielders;
        let seq = self.count_seq;
        let count_len = self.inning.counts.len();
        let scores = (self.away_total_point, self.home_total_point);
        let batting_order = (self.away_lineup.current_index, self.home_lineup.current_index);
        let workloads = self.game_result.position_player_workloads.clone();

        let result = play(self);
        if result.is_ok() && self.accept_balk_pitch(&before, seq, batter_id) {
            return Ok(());
        }

        self.inning_state = before;
        self.replay_fielders = fielders_before;
        self.count_seq = seq;
        self.inning.counts.truncate(count_len);
        (self.away_total_point, self.home_total_point) = scores;
        (self.away_lineup.current_index, self.home_lineup.current_index) = batting_order;
        let game = &mut self.game_result;
        game.position_player_workloads = workloads;
        game.player_pitchings.retain(|row| row.count_seq < seq);
        game.player_battings.retain(|row| row.count_seq < seq);
        game.player_runnings.retain(|row| row.count_seq < seq);
        game.player_fieldings.retain(|row| row.count_seq < seq);
        game.player_fielding_candidates.retain(|row| row.count_seq < seq);
        game.player_contact_states.retain(|row| row.count_seq < seq);
        super::intent_aim_audit::discard_pitch(seq);
        super::swing_speed_audit::discard_pitch(seq);
        result?;
        self.record_balk(pitcher_id, batter_id, Balk::NoStop);
        Ok(())
    }

    fn accept_balk_pitch(&self, before: &InningState, seq: u16, batter_id: i64) -> bool {
        let Some(batting) = self.game_result.player_battings.last()
            .filter(|row| row.count_seq == seq)
        else {
            return false;
        };
        let after = self.inning_state.runners.current_runners();
        let destinations = BASES.map(|base| after.runner_id_on(base));
        let retired_at = |runner| {
            self.game_result.player_runnings.iter().rev()
                .take_while(|row| row.count_seq == seq)
                .find(|row| row.target_runner_id == Some(runner) && row.ruling == Ruling::Out)
                .map(|row| match row.throw_target_base {
                    Base::First => 0,
                    Base::Second => 1,
                    Base::Third => 2,
                    Base::Home => 3,
                })
        };
        let homer = batting.result == BattingResult::HomeRun;
        if !homer && !destinations.contains(&Some(batter_id))
            && !retired_at(batter_id).is_some_and(|base| base > 0)
        {
            return false;
        }

        let before = before.runners.current_runners();
        let mut scored = u8::from(homer);
        for (index, base) in BASES.into_iter().enumerate() {
            let Some(runner) = before.runner_id_on(base) else {
                continue;
            };
            if let Some(destination) = destinations.iter().position(|id| *id == Some(runner)) {
                if destination <= index {
                    return false;
                }
            } else if let Some(target) = retired_at(runner) {
                // An out trying for a farther base can stand after the runner has advanced one.
                if target <= index + 1 {
                    return false;
                }
            } else {
                scored += 1;
            }
        }
        self.inning.counts.last().is_some_and(|count| count.point >= scored)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{
        random_provider::FixedRng,
        resolver::{
            batting_resolver::{BattingFactor, SwingContactType},
            pitching_resolver::PitchDisplacement,
        },
        shared::{
            ball::{BallLocation, PitchedBall},
            player::PitchType,
        },
        strategy::{batting_strategy::BattedBallIntent, pitching_strategy::TargetZone},
        test_support::{active_runner, game_state, pitcher_info},
        util::Vector3D,
    };

    #[test]
    fn rolled_back_balk_removes_only_its_swing_replays() {
        use super::super::{with_bat_control_audit, with_swing_speed_audit};

        let mut game = game_state();
        game.advance_half_inning().unwrap();
        let active = game.active_batter_for_count().unwrap();
        game.prepare_plate_appearance(active.runner());
        game.inning_state.runners.runner_1st = Some(active_runner(9001));
        let batter_id = active.id;
        let pitcher_id = game.current_pitcher().unwrap().id;
        let location = BallLocation { x: 0.0, y: 0.0 };
        let pitch = PitchedBall {
            pitch_type: PitchType::FourSeamFastball,
            speed: 40.0,
            spin_rate: 2400.0,
            spin_angle: 0.0,
            spin_efficiency: 1.0,
            release_point: Vector3D {
                x: 0.0,
                y: 16.0,
                z: 1.8,
            },
            flight_time: 0.4,
            aim_zone: TargetZone::Center,
            aim_location: location,
            actual_location: location,
        };
        let displacement = PitchDisplacement {
            horizontal_offset_m: 10.0,
            ..Default::default()
        };
        let factor = BattingFactor {
            distance_from_zone_edge: 0.0,
            zone_similarity: 1.0,
            pitch_similarity: 1.0,
            zone_aptitude: 1.0,
            total_modifier: 1.0,
        };
        let miss = |game: &mut GameState| -> Result<(), GameError> {
            let (contact, _) = game.evaluate_swing_contact(
                &active.batter,
                (&pitch, &pitch),
                (&displacement, &[]),
                &factor,
                BattedBallIntent::LineDrive,
            )?;
            assert_eq!(
                contact.adjusted_contact_type,
                SwingContactType::SwungAndMiss
            );
            game.resolve_swing_miss(pitcher_id, batter_id, &contact);
            Ok(())
        };
        let start = game.count_seq;
        let (((), speed_swings), control_swings) = with_bat_control_audit(&[0.0, -1.0], || {
            with_swing_speed_audit(batter_id, &[], || {
                miss(&mut game).unwrap();
                game.resolve_pending_balk(pitcher_id, batter_id, miss)
                    .unwrap();
                miss(&mut game).unwrap();
            })
        });
        let expected = [start, start + 2];
        assert_eq!(
            game.game_result.player_battings[1].result,
            BattingResult::BalkNoStop
        );
        assert_eq!(
            control_swings
                .iter()
                .map(|swing| swing.count_seq)
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(
            speed_swings.iter().map(|(seq, _)| *seq).collect::<Vec<_>>(),
            expected
        );
    }

    #[test]
    fn balk_risk_uses_occupied_bases_stability_and_a_steal_lane() {
        let mut pitcher = pitcher_info();
        let mut runners = RunnersOnBase::default();
        let check = |pitcher: &PitcherInfo, runners: &RunnersOnBase, draw: f64| {
            sample(pitcher, runners, &mut FixedRng::new(draw))
        };

        let result = check(&pitcher, &runners, 0.0);
        assert_eq!(result, None);

        runners.runner_1st = Some(active_runner(11));
        let result = check(&pitcher, &runners, 0.0005);
        assert_eq!(result, Some(Balk::NoStop));
        let result = check(&pitcher, &runners, 0.0006);
        assert_eq!(result, Some(Balk::InterruptedDelivery));

        pitcher.set_position_stability = 2.0;
        let result = check(&pitcher, &runners, 0.0005);
        assert_eq!(result, None);

        pitcher.set_position_stability = 0.0;
        runners.runner_2nd = Some(active_runner(12));
        runners.runner_3rd = Some(active_runner(13));
        let result = check(&pitcher, &runners, 0.0006);
        assert_eq!(result, None);
    }

    #[test]
    fn interrupted_delivery_keeps_the_batter_and_advances_every_runner() {
        let mut game = game_state();
        game.advance_half_inning().unwrap();
        game.rng = Box::new(FixedRng::new(0.0006));
        game.inning_state.ball = 2;
        game.inning_state.strike = 1;
        game.inning_state.runners.runner_1st = Some(active_runner(11));
        game.inning_state.runners.runner_3rd = Some(active_runner(13));

        game.process_count().unwrap();

        assert_eq!(game.game_result.player_battings[0].result, BattingResult::BalkInterruptedDelivery);
        assert!(game.game_result.player_pitchings.is_empty());
        let count = &game.inning.counts[0];
        assert_eq!((count.ball, count.strike, count.out, count.point), (2, 1, 0, 1));
        assert!(game.inning_state.active_batter.is_some());
        assert_eq!(game.away_lineup.current_index, 1);
        let running = &game.game_result.player_runnings[0];
        assert_eq!(running.event, RunningEvent::Balk);
        assert_eq!([running.runner_1st_id, running.runner_2nd_id, running.runner_3rd_id], [None, Some(11), None]);
    }

    #[test]
    fn ball_four_overrides_no_stop_only_if_every_runner_advances() {
        for bases_loaded in [false, true] {
            let mut game = game_state();
            game.advance_half_inning().unwrap();
            game.inning_state.ball = 3;
            game.prepare_plate_appearance(active_runner(99));
            game.inning_state.runners.runner_3rd = Some(active_runner(13));
            if bases_loaded {
                game.inning_state.runners.runner_1st = Some(active_runner(11));
                game.inning_state.runners.runner_2nd = Some(active_runner(12));
            }
            game.resolve_pending_balk(101, 99, |game| {
                game.game_result.add_player_batting(
                    game.count_seq,
                    101,
                    99,
                    PlayerGameBattingMetrics::default(),
                    BattedBall::default(),
                    None,
                    BattingResult::Walk,
                );
                let runs = game.resolve_walk();
                game.add_count(runs);
                Ok(())
            }).unwrap();
            let point = &game.inning.counts[0];
            assert_eq!(game.inning.counts.len(), 1);
            assert_eq!(point.point, 1);
            assert_eq!(game.away_total_point, 1);
            assert_eq!(point.ball, if bases_loaded { 0 } else { 3 });
            assert_eq!(
                game.game_result.player_battings[0].result,
                if bases_loaded { BattingResult::Walk } else { BattingResult::BalkNoStop },
            );
            assert_eq!(game.game_result.player_battings.len(), 1);
            assert_eq!(
                game.inning_state.runners.current_runners().runner_id_on(Base::First),
                bases_loaded.then_some(99),
            );
        }
    }

    #[test]
    fn a_runner_retired_after_the_awarded_base_can_leave_the_play_in_force() {
        for (target, accepted) in [(Base::Second, false), (Base::Third, true)] {
            let mut game = game_state();
            game.advance_half_inning().unwrap();
            let runner = active_runner(11);
            game.inning_state.runners.runner_1st = Some(runner);
            game.resolve_pending_balk(101, 99, |game| {
                game.inning_state.runners.runner_1st = Some(active_runner(99));
                game.inning_state.add_out();
                game.game_result.add_player_batting(
                    game.count_seq,
                    101,
                    99,
                    PlayerGameBattingMetrics::default(),
                    BattedBall::default(),
                    None,
                    BattingResult::Single,
                );
                game.game_result.add_player_running(
                    game.count_seq,
                    1,
                    RunningEvent::GrounderPlay,
                    &RunnerAdvanceResult {
                        defense_time: 5.0,
                        runner_time: 5.1,
                        time_difference: -0.1,
                        throw_target_base: target,
                        target_runner: Some(runner),
                        play_type: PlayType::TouchPlay,
                        ruling: Ruling::Out,
                        batting_result: BattingResult::Single,
                        runs_scored: 0,
                        unsaved_runners: game.inning_state.runners.current_runners(),
                    },
                );
                game.add_count(0);
                Ok(())
            }).unwrap();
            assert_eq!(game.inning.counts[0].out, u8::from(accepted));
            assert_eq!(game.game_result.player_battings[0].result.is_balk(), !accepted);
            assert_eq!(game.game_result.player_runnings.len(), 1);
        }
    }
}
