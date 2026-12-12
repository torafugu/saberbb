use super::*;
use crate::domain::resolver::batting_resolver::{SwingContactType, calculate_trajectory};

impl GameState {
    pub(super) fn resolve_bunt(
        &mut self,
        pitcher_id: i64,
        batter_id: i64,
        batter: &BatterInfo,
        pitch: &PitchedBall,
    ) -> Result<(), GameError> {
        let control = sigmoid(batter.bat_control);
        let roll = self.rng.random();
        let miss = 0.14 - 0.10 * control;
        if roll < miss {
            let metrics = PlayerGameBattingMetrics {
                original_contact_type: SwingContactType::SwungAndMiss,
                adjusted_contact_type: SwingContactType::SwungAndMiss,
                ..Default::default()
            };
            self.game_result.add_player_batting(
                self.count_seq,
                pitcher_id,
                batter_id,
                metrics,
                BattedBall::default(),
                None,
                BattingResult::StrikeSwung,
            );
            self.add_strike();
            self.add_count(0);
            return Ok(());
        }

        // Deadening the pitch sends a slow roller towards either baseline.
        let side = if self.rng.random() < 0.5 { -1.0 } else { 1.0 };
        let angle = if roll < miss + 0.28 - 0.16 * control {
            side * (52.0 + 22.0 * self.rng.random())
        } else {
            side * (12.0 + 29.0 * self.rng.random())
        };
        let speed = pitch.speed * (0.21 + 0.15 * self.rng.random());
        let ball = calculate_trajectory(speed, -12.0, angle, 0.0, 0.0, &self.stadium)?;
        let metrics = PlayerGameBattingMetrics {
            original_contact_type: SwingContactType::WeakContact,
            adjusted_contact_type: SwingContactType::WeakContact,
            final_hla_deg: angle,
            ..Default::default()
        };
        if matches!(ball.outbound_result, OutboundResult::Foul) {
            self.resolve_foul(pitcher_id, batter_id, metrics, &ball);
            return Ok(());
        }

        let before = self.inning_state.runners.current_runners();
        let outs = self.inning_state.out;
        self.resolve_ball_fielded(pitcher_id, batter_id, batter.batting_side, metrics, ball)?;
        let after = self.inning_state.runners.current_runners();
        let advanced = [(Base::First, Base::Second), (Base::Second, Base::Third)]
            .into_iter()
            .any(|(from, to)| {
                before
                    .runner_id_on(from)
                    .is_some_and(|id| after.runner_id_on(to) == Some(id))
            });
        if advanced
            && self.inning_state.out == outs + 1
            && let Some(play) = self.game_result.player_battings.last_mut()
            && play.result == BattingResult::Out
            && ![Base::First, Base::Second, Base::Third]
                .into_iter()
                .any(|base| after.runner_id_on(base) == Some(batter_id))
        {
            play.result = BattingResult::SacrificeBunt;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bunt_gradient_and_eligibility() {
        use ExtraBaseTendency::*;
        for bases in 0..8 {
            for outs in 0..=2 {
                for strikes in 0..=2 {
                    let probability =
                        |policy: ExtraBaseTendency| policy.bunt_probability(bases, outs, strikes);
                    if !(1..=3).contains(&bases) || outs == 2 || strikes == 2 {
                        assert!(
                            ExtraBaseTendency::ALL
                                .into_iter()
                                .all(|p| probability(p) == 0.0)
                        );
                    } else {
                        assert!(probability(Conservative) > probability(Balanced));
                        assert!(probability(Balanced) > probability(Aggressive));
                        assert!(probability(Aggressive) <= 0.0051);
                        for policy in ExtraBaseTendency::ALL {
                            assert!(
                                probability(policy)
                                    > policy.bunt_probability(bases, outs + 1, strikes)
                            );
                            assert!(
                                probability(policy)
                                    > policy.bunt_probability(bases, outs, strikes + 1)
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn live_bunts_advance_runners_and_record_a_single_out() {
        use crate::domain::random_provider::RealRng;
        use crate::domain::shared::batting_personnel::Manager;
        use crate::domain::test_support::{active_runner, game_state};

        let mut sacrifices = 0;
        for seed in 1..=300 {
            let mut game = game_state();
            game.advance_half_inning().unwrap();
            game.away_manager = Some(Manager {
                id: 1,
                name: "Manager".into(),
                batting_policy: Default::default(),
                lineup_strategy: Default::default(),
                steal_policy: Default::default(),
                extra_base_policy: ExtraBaseTendency::Conservative,
                hit_and_run_policy: Default::default(),
                pitchout_policy: PitchoutPolicy::Off,
            });
            game.rng = Box::new(RealRng::from_seed(seed));
            let active = game.active_batter_for_count().unwrap();
            game.prepare_plate_appearance(active.runner());
            game.inning_state.runners.runner_1st = Some(active_runner(999));
            let mut pitcher = game.current_pitcher().unwrap();
            // Live pitch creation expects multipliers, while the fixture stores raw speeds.
            for skill in &mut pitcher.pitcher.pitch_skills {
                skill.velocity = 1.0;
                skill.spin_rate = 1.0;
            }
            game.deliver_pitch(pitcher.id, &pitcher.pitcher, active, Default::default())
                .unwrap();
            if game.game_result.player_battings.last().unwrap().result
                == BattingResult::SacrificeBunt
            {
                sacrifices += 1;
                assert_eq!(game.inning_state.out, 1);
                assert_eq!(game.inning_state.runners.runner_2nd.unwrap().id, 999);
                assert!(game.inning_state.runners.runner_1st.is_none());
                assert!(game.inning_state.active_batter.is_none());
                assert!(!game.inning.counts.last().unwrap().hit_and_run);
            }
        }
        assert!(sacrifices > 0);
    }
}
