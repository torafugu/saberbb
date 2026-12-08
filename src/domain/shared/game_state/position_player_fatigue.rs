use super::{ActiveBatter, BatterInfo, CatcherInfo, FielderInfo, GameState, RunningSkills};
use crate::domain::strategy::position_player_usage::position_player_fatigue;
use std::cell::RefCell;
use std::collections::BTreeMap;

/// Bounded execution penalty on the same fatigue scale as lineup management.
#[derive(Clone, Copy, Default)]
pub(super) struct ExecutionFatigue(f64);

impl ExecutionFatigue {
    // Ignore light workloads and reach the maximum penalty at 1.20 total fatigue.
    fn from_workload(total: f64) -> Self {
        Self((total - 0.20).clamp(0.0, 1.0))
    }

    fn apply_batting(self, batter: &mut BatterInfo) {
        if self.0 > 0.0 {
            batter.swing_speed *= 1.0 - 0.03 * self.0;
            batter.swing_timing = Some(batter.swing_timing() - 0.20 * self.0);
            batter.bat_control -= 0.20 * self.0;
        }
    }

    fn apply_running(self, runner: &mut RunningSkills, base: RunningSkills) {
        runner.speed = base.speed * (1.0 - 0.04 * self.0);
        runner.start_reaction = base.start_reaction + 0.05 * self.0;
    }

    pub(super) fn apply_fielding(self, fielder: &mut FielderInfo) {
        if self.0 > 0.0 {
            fielder.running_speed *= 1.0 - 0.04 * self.0;
            fielder.reaction += 0.06 * self.0;
            fielder.throw_speed *= 1.0 - 0.03 * self.0;
            fielder.prep_time += 0.05 * self.0;
            fielder.catching -= 0.20 * self.0;
        }
    }

    pub(super) fn apply_catching(self, catcher: &mut CatcherInfo) {
        if self.0 > 0.0 {
            self.apply_fielding(&mut catcher.fielder_info);
            catcher.pitch_blocking -= 0.10 * self.0;
        }
    }
}

pub struct PositionFatiguePitch {
    pub count_seq: u16,
    pub batter_id: i64,
    pub fatigue: f64,
    pub effective_swing_speed_ms: f64,
}

struct FatigueAudit {
    entering: BTreeMap<i64, f64>,
    pitches: Vec<PositionFatiguePitch>,
}

thread_local! {
    static AUDIT: RefCell<Option<FatigueAudit>> = const { RefCell::new(None) };
}

/// Trace selected batters' workload before each pitch, including when penalties are off.
pub fn with_position_fatigue_audit<T>(
    batter_ids: [i64; 2],
    entering: &BTreeMap<i64, f64>,
    run: impl FnOnce() -> T,
) -> (T, Vec<PositionFatiguePitch>) {
    struct Restore(Option<FatigueAudit>);
    impl Drop for Restore {
        fn drop(&mut self) {
            AUDIT.replace(self.0.take());
        }
    }
    let entering = batter_ids
        .into_iter()
        .map(|id| (id, entering.get(&id).copied().unwrap_or_default()))
        .collect();
    let _restore = Restore(AUDIT.replace(Some(FatigueAudit {
        entering,
        pitches: Vec::new(),
    })));
    let result = run();
    let pitches = AUDIT.take().expect("fatigue audit is active").pitches;
    (result, pitches)
}

impl GameState {
    pub(super) fn record_position_fatigue_pitch(&self, batter_id: i64, swing_speed_ms: f64) {
        AUDIT.with_borrow_mut(|slot| {
            if let Some(audit) = slot
                && audit.entering.contains_key(&batter_id)
            {
                audit.pitches.push(PositionFatiguePitch {
                    count_seq: self.count_seq,
                    batter_id,
                    fatigue: position_player_fatigue(&audit.entering, &self.game_result, batter_id),
                    effective_swing_speed_ms: swing_speed_ms,
                });
            }
        });
    }

    pub(crate) fn enable_position_player_execution_fatigue(
        &mut self,
        entering: &BTreeMap<i64, f64>,
    ) {
        self.entering_position_fatigue = Some(entering.clone());
    }

    pub(super) fn position_player_fatigue(&self, id: i64) -> ExecutionFatigue {
        self.entering_position_fatigue
            .as_ref()
            .map_or_else(ExecutionFatigue::default, |entering| {
                ExecutionFatigue::from_workload(position_player_fatigue(
                    entering,
                    &self.game_result,
                    id,
                ))
            })
    }

    pub(super) fn apply_batter_fatigue(&self, batter: &mut ActiveBatter) {
        let fatigue = self.position_player_fatigue(batter.id);
        fatigue.apply_batting(&mut batter.batter);
        let base = batter.runner;
        fatigue.apply_running(&mut batter.runner, base);
    }

    pub(super) fn update_baserunner_fatigue(&mut self) {
        let Some(entering) = &self.entering_position_fatigue else {
            return;
        };
        let lineup = if self.is_top() {
            &self.away_lineup
        } else {
            &self.home_lineup
        };
        let runners = &mut self.inning_state.runners;
        for runner in [
            &mut runners.runner_1st,
            &mut runners.runner_2nd,
            &mut runners.runner_3rd,
        ]
        .into_iter()
        .flatten()
        {
            // Preserve the live lead and always derive speed and reaction from the lineup.
            if let Some(player) = lineup.players.iter().find(|player| player.id == runner.id) {
                let total = position_player_fatigue(entering, &self.game_result, runner.id);
                ExecutionFatigue::from_workload(total)
                    .apply_running(&mut runner.skills, player.runner);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::shared::player::Position;
    use crate::domain::test_support::game_state;

    #[test]
    fn batting_and_running_use_current_load_without_compounding() {
        let mut game = game_state();
        game.advance_half_inning().unwrap();
        let base = game.active_batter_for_count().unwrap();
        game.enable_position_player_execution_fatigue(&BTreeMap::from([(base.id, 0.15)]));

        let mut rested = base.clone();
        game.apply_batter_fatigue(&mut rested);
        assert_eq!(rested.batter.swing_speed, base.batter.swing_speed);
        assert_eq!(rested.batter.swing_timing, base.batter.swing_timing);
        assert_eq!(rested.runner, base.runner);

        game.game_result
            .position_player_workloads
            .entry(base.id)
            .or_default()
            .batting = 0.20;
        let mut tired = game.active_batter_for_count().unwrap();
        game.apply_batter_fatigue(&mut tired);
        assert!(tired.batter.swing_speed < base.batter.swing_speed);
        assert!(tired.batter.swing_timing() < base.batter.swing_timing());
        assert!(tired.batter.bat_control < base.batter.bat_control);
        assert!(tired.runner.speed < base.runner.speed);
        assert!(tired.runner.start_reaction > base.runner.start_reaction);

        let mut runner = tired.runner();
        runner.skills.lead_distance += 0.5;
        game.inning_state.runners.runner_1st = Some(runner);
        game.update_baserunner_fatigue();
        game.update_baserunner_fatigue();
        assert_eq!(game.inning_state.runners.runner_1st, Some(runner));

        game.game_result
            .position_player_workloads
            .get_mut(&base.id)
            .unwrap()
            .running = 0.40;
        game.update_baserunner_fatigue();
        let more_tired = game.inning_state.runners.runner_1st.unwrap();
        assert!(more_tired.skills.speed < runner.skills.speed);
        assert_eq!(more_tired.skills.lead_distance, runner.skills.lead_distance);
        assert_eq!(
            game.active_batter_for_count().unwrap().batter.swing_speed,
            base.batter.swing_speed
        );
    }

    #[test]
    fn fielding_and_catching_use_capped_fatigue_and_fresh_replacements() {
        use crate::domain::test_support::player;

        let mut game = game_state();
        game.advance_half_inning().unwrap();
        let base = game.current_fielders();
        let catcher = game.current_catcher().unwrap();
        let pitcher = game.current_pitcher().unwrap();
        game.enable_position_player_execution_fatigue(&BTreeMap::from([
            (catcher.id, 5.0),
            (pitcher.id, 5.0),
        ]));

        game.game_result
            .position_player_workloads
            .entry(
                base.iter()
                    .find(|fielder| fielder.position == Position::SS)
                    .unwrap()
                    .id,
            )
            .or_default()
            .fielding = 0.5;
        let replay = game.swing_replay_state(Box::new(
            crate::domain::random_provider::RealRng::from_seed(1),
        ));
        assert_eq!(replay.current_fielders(), game.current_fielders());
        game.game_result.position_player_workloads.clear();

        let active = game.current_catcher().unwrap();
        assert_eq!(
            active.catcher.pitch_blocking,
            catcher.catcher.pitch_blocking - 0.10
        );
        assert_eq!(
            active.catcher.fielder_info.throw_speed,
            catcher.catcher.fielder_info.throw_speed * 0.97
        );
        assert_eq!(
            active.catcher.fielder_info.reaction,
            catcher.catcher.fielder_info.reaction + 0.06
        );
        for (original, adjusted) in base.iter().zip(game.current_fielders()) {
            if original.id == catcher.id {
                assert_eq!(adjusted.info, active.catcher.fielder_info);
            } else {
                assert_eq!(*original, adjusted);
            }
        }

        let replacement = player(999, Position::C, None);
        game.change_position_player(true, catcher.id, &replacement, Position::C)
            .unwrap();
        let fresh = game.current_catcher().unwrap();
        assert_eq!(fresh.id, replacement.info.id);
        assert_eq!(fresh.catcher.fielder_info, replacement.fielder().unwrap());
        assert_eq!(
            fresh.catcher.pitch_blocking,
            replacement.catcher().unwrap().pitch_blocking
        );
    }
}
