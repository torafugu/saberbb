use super::{RunnerAdvanceResult, RunnersOnBase, RunnersUnsaved, judge};
use crate::domain::resolver::fielding_resolver::{DefensePlayResult, PlayType};
use crate::domain::shared::game::BattingResult;
use crate::domain::shared::game_state::{ActiveRunner, GameError, Ruling};
use crate::domain::shared::player::RL;
use crate::domain::shared::stadium::Base;
use crate::domain::strategy::baserunning_strategy::ExtraBaseTendency;

pub(in crate::domain::resolver) const DESTINATIONS: [Base; 4] =
    [Base::First, Base::Second, Base::Third, Base::Home];

#[derive(Clone, Copy)]
struct Advance {
    runner: ActiveRunner,
    destination: usize,
    arrival: f64,
    moving: bool,
    forced: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct OutfieldRunningPlan {
    advances: [Option<Advance>; 4],
    outs_before: u8,
}

impl OutfieldRunningPlan {
    pub(in crate::domain::resolver) fn new(
        runners: &RunnersOnBase,
        batting_side: RL,
        outs_before: u8,
        policy: ExtraBaseTendency,
        batter_clock: f64,
        defense_clocks: [f64; 4],
    ) -> Result<Self, GameError> {
        let batter = runners.batter_runner.ok_or(GameError::BatterRunner)?;
        let mut advances = [None; 4];
        let mut batter_base = 0;
        let mut batter_arrival = runners.batter_runner_time_to(Base::First, true, batting_side)?;
        // Retain the existing batter-runner decision for hit value.
        for index in (1..=2).rev() {
            let arrival = runners.batter_runner_time_to(DESTINATIONS[index], true, batting_side)?;
            let attempt = if index == 1 {
                crate::domain::resolver::second_decision::take_second(batter_clock, arrival)
            } else {
                arrival < batter_clock
            };
            if attempt {
                batter_base = index;
                batter_arrival = arrival;
                break;
            }
        }
        advances[0] = Some(Advance {
            runner: batter,
            destination: batter_base,
            arrival: batter_arrival,
            moving: true,
            forced: batter_base == 0,
        });

        let existing = [runners.runner_1st, runners.runner_2nd, runners.runner_3rd];
        let mut minimum = [0; 3];
        let mut next_open = batter_base + 1;
        for (start, runner) in existing.iter().enumerate() {
            if runner.is_some() {
                minimum[start] = next_open.max(start).min(3);
                next_open = minimum[start] + 1;
            }
        }
        let mut open_ahead = 3;
        let mut last_home_arrival: f64 = 0.0;
        for (start, runner) in existing.into_iter().enumerate().rev() {
            let Some(runner) = runner else { continue };
            let mut destination = minimum[start];
            let margin = policy.required_margin(runner.skills.extra_base_tendency);
            let max_destination = (start + batter_base + 2).min(open_ahead);
            for candidate in (destination + 1..=max_destination).rev() {
                let arrival =
                    runners.total_runner_time(DESTINATIONS[start], DESTINATIONS[candidate])?;
                if defense_clocks[candidate] - arrival >= margin {
                    destination = candidate;
                    break;
                }
            }
            let moving = destination > start;
            let mut arrival = if moving {
                runners.total_runner_time(DESTINATIONS[start], DESTINATIONS[destination])?
            } else {
                0.0
            };
            if destination == 3 {
                arrival = arrival.max(last_home_arrival + 0.05);
                last_home_arrival = arrival;
            }
            advances[start + 1] = Some(Advance {
                runner,
                destination,
                arrival,
                moving,
                forced: destination == start + 1 && existing[..start].iter().all(Option::is_some),
            });
            open_ahead = if destination == 3 {
                3
            } else {
                destination.saturating_sub(1)
            };
        }
        Ok(Self {
            advances,
            outs_before,
        })
    }

    /// Keep every lead runner's committed path, including home arrival on a time play.
    /// With empty bases the initial resolver does not build a multi-runner plan.
    pub(crate) fn continue_to_third(
        existing: Option<Self>,
        batter: ActiveRunner,
        arrival: f64,
        outs_before: u8,
    ) -> Self {
        let mut plan = existing.unwrap_or(Self { advances: [None; 4], outs_before });
        plan.advances[0] = Some(Advance {
            runner: batter,
            destination: 2,
            arrival,
            moving: true,
            forced: false,
        });
        plan
    }

    fn target(&self, base: Base) -> Option<Advance> {
        self.advances
            .iter()
            .flatten()
            .copied()
            .find(|advance| advance.moving && DESTINATIONS[advance.destination] == base)
    }

    pub(in crate::domain::resolver) fn contested_base(
        &self,
        defense_clocks: [f64; 4],
    ) -> Option<Base> {
        // Prefer a reachable out. Runners with a clear lead can be conceded.
        self.advances
            .iter()
            .rev()
            .flatten()
            .filter(|advance| advance.moving && advance.destination != 0)
            .map(|advance| {
                (
                    DESTINATIONS[advance.destination],
                    defense_clocks[advance.destination] - advance.arrival,
                )
            })
            .filter(|(_, margin)| *margin <= 0.75)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(base, _)| base)
    }

    pub(in crate::domain::resolver) fn play_type(&self, base: Base) -> PlayType {
        if self.target(base).is_some_and(|advance| advance.forced) {
            PlayType::ForcePlay
        } else {
            PlayType::TouchPlay
        }
    }

    pub(crate) fn resolve(self, defense: &DefensePlayResult) -> RunnerAdvanceResult {
        let target = self.target(defense.throw_target_base);
        let (ruling, time_difference) = target
            .map_or((Ruling::Safe, defense.defense_time), |advance| {
                judge(defense.defense_time, advance.arrival)
            });
        let batter = self.advances[0].expect("outfield plan includes the batter");
        let third_out = self.outs_before == 2 && ruling == Ruling::Out;
        let mut runs_scored = 0;
        let mut unsaved_runners = RunnersUnsaved::default();
        for advance in self.advances.into_iter().flatten() {
            if ruling == Ruling::Out
                && target.is_some_and(|target| target.runner.id == advance.runner.id)
            {
                continue;
            }
            if advance.destination == 3 {
                if !third_out
                    || (defense.play_type != PlayType::ForcePlay
                        && advance.arrival < defense.defense_time)
                {
                    runs_scored += 1;
                }
            } else {
                unsaved_runners.put(DESTINATIONS[advance.destination], advance.runner);
            }
        }
        let batter_out = ruling == Ruling::Out
            && target.is_some_and(|target| target.runner.id == batter.runner.id);
        let batting_result = match batter.destination as i8 + 1 - i8::from(batter_out) {
            3 => BattingResult::Triple,
            2 => BattingResult::Double,
            1 => BattingResult::Single,
            _ => BattingResult::Out,
        };
        RunnerAdvanceResult {
            defense_time: defense.defense_time,
            runner_time: target.map_or(0.0, |advance| advance.arrival),
            time_difference,
            throw_target_base: defense.throw_target_base,
            target_runner: target.map(|advance| advance.runner),
            play_type: defense.play_type,
            ruling,
            batting_result,
            runs_scored,
            unsaved_runners,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::shared::player::Position;
    use crate::domain::test_support::active_runner;

    fn throw_to(base: Base, defense_time: f64, play_type: PlayType) -> DefensePlayResult {
        DefensePlayResult {
            time_to_field: 3.0,
            throw_target_base: base,
            play_type,
            final_fielder_id: 1,
            final_fielder_position: Position::TB,
            cutoff_fielder_id: None,
            cutoff_fielder_position: None,
            defense_time,
        }
    }

    #[test]
    fn forecast_changes_the_attempt_but_not_the_tag_clock() {
        use crate::domain::resolver::second_decision::{for_count, with_trial};
        let empty = RunnersOnBase {
            batter_runner: Some(active_runner(1)),
            ..Default::default()
        };
        let occupied = RunnersOnBase {
            runner_3rd: Some(active_runner(2)),
            ..empty.clone()
        };
        let arrival = empty
            .batter_runner_time_to(Base::Second, true, RL::Right)
            .unwrap();
        let resolve = |time| {
            let throw = throw_to(Base::Second, time, PlayType::TouchPlay);
            let plan = OutfieldRunningPlan::new(
                &occupied,
                RL::Right,
                0,
                ExtraBaseTendency::Balanced,
                time,
                [time; 4],
            )
            .unwrap();
            [
                empty.after_outfield_hit(&throw, RL::Right).unwrap(),
                plan.resolve(&throw),
            ]
        };
        with_trial(7, 0.2, 0., || {
            for result in resolve(arrival + 0.1) {
                assert_eq!(result.batting_result, BattingResult::Single);
                assert!(result.unsaved_runners.runner_1st.is_some());
            }
        });
        with_trial(7, 0.2, 0.30, || {
            let time = arrival - 0.05;
            for count in 1..=100 {
                let _pitch = for_count(count, ExtraBaseTendency::Balanced, ExtraBaseTendency::Balanced);
                let results = resolve(time);
                if results[0].ruling == Ruling::Out {
                    for result in results {
                        assert_eq!(result.ruling, Ruling::Out);
                        assert_eq!(result.batting_result, BattingResult::Single);
                        assert_eq!(result.runner_time, arrival);
                        assert_eq!(result.defense_time, time);
                        assert!(result.unsaved_runners.runner_2nd.is_none());
                    }
                    return;
                }
            }
            panic!("expected an optimistic forecast");
        });
    }

    #[test]
    fn extra_attempt_preserves_a_lead_run_only_before_the_third_out() {
        let batter = active_runner(1);
        let runners = RunnersOnBase {
            batter_runner: Some(batter),
            runner_3rd: Some(active_runner(2)),
            ..Default::default()
        };
        let initial = OutfieldRunningPlan::new(
            &runners, RL::Right, 2, ExtraBaseTendency::Balanced, 9.0, [9.0; 4],
        ).unwrap();
        let home = initial.target(Base::Home).unwrap().arrival;
        let committed = OutfieldRunningPlan::continue_to_third(Some(initial), batter, 11.0, 2);
        for (time, runs) in [(home - 0.1, 0), (home + 0.1, 1)] {
            let result = committed.resolve(&throw_to(Base::Third, time, PlayType::TouchPlay));
            assert_eq!(result.ruling, Ruling::Out);
            assert_eq!(result.batting_result, BattingResult::Double);
            assert_eq!(result.runs_scored, runs);
        }
    }

    #[test]
    fn first_to_third_uses_both_tendencies_and_preserves_the_tag_clock() {
        use ExtraBaseTendency::*;
        let mut runners = RunnersOnBase {
            batter_runner: Some(active_runner(1)),
            runner_1st: Some(active_runner(2)),
            ..Default::default()
        };
        let arrival = runners.total_runner_time(Base::First, Base::Third).unwrap();
        let throw = throw_to(Base::Third, arrival - 0.10, PlayType::TouchPlay);
        for (manager, player, goes) in [
            (Balanced, Balanced, false),
            (Aggressive, Balanced, true),
            (Balanced, Aggressive, true),
            (Conservative, Aggressive, false),
        ] {
            runners
                .runner_1st
                .as_mut()
                .unwrap()
                .skills
                .extra_base_tendency = player;
            let clocks = [0.0, 20.0, throw.defense_time, 0.0];
            let plan =
                OutfieldRunningPlan::new(&runners, RL::Right, 0, manager, 3.0, clocks).unwrap();
            let result = plan.resolve(&throw);
            assert_eq!(result.batting_result, BattingResult::Single);
            assert_eq!(result.ruling, if goes { Ruling::Out } else { Ruling::Safe });
            assert_eq!(
                result.unsaved_runners.runner_id_on(Base::Second),
                (!goes).then_some(2)
            );
            if goes {
                assert_eq!(result.runner_time, arrival);
                let mut delayed_throw = throw.clone();
                delayed_throw.defense_time += 0.30;
                let safe = plan.resolve(&delayed_throw);
                assert_eq!(safe.ruling, Ruling::Safe);
                assert_eq!(safe.unsaved_runners.runner_id_on(Base::Third), Some(2));
            }
        }
    }

    #[test]
    fn second_to_home_opens_third_and_a_third_out_counts_only_earlier_runs() {
        let runners = RunnersOnBase {
            batter_runner: Some(active_runner(1)),
            runner_1st: Some(active_runner(2)),
            runner_2nd: Some(active_runner(3)),
            runner_3rd: Some(active_runner(4)),
            ..Default::default()
        };
        let arrival = runners.total_runner_time(Base::Second, Base::Home).unwrap();
        let mut clocks = [0.0, 6.0, 20.0, arrival - 0.10];
        let defense = throw_to(Base::Home, clocks[3], PlayType::TouchPlay);
        let aggressive = OutfieldRunningPlan::new(
            &runners,
            RL::Right,
            2,
            ExtraBaseTendency::Aggressive,
            3.0,
            clocks,
        )
        .unwrap();
        let result = aggressive.resolve(&defense);
        assert_eq!(result.runs_scored, 1);
        assert_eq!(result.ruling, Ruling::Out);
        assert_eq!(result.target_runner.map(|runner| runner.id), Some(3));
        assert_eq!(result.unsaved_runners.runner_id_on(Base::Third), Some(2));

        let conservative = OutfieldRunningPlan::new(
            &runners,
            RL::Right,
            2,
            ExtraBaseTendency::Conservative,
            3.0,
            clocks,
        )
        .unwrap();
        let result = conservative.resolve(&defense);
        assert_eq!(result.runs_scored, 1);
        assert_eq!(result.unsaved_runners.runner_id_on(Base::Third), Some(3));
        assert_eq!(result.unsaved_runners.runner_id_on(Base::Second), Some(2));

        clocks[3] = 0.0;
        let force = OutfieldRunningPlan::new(
            &runners,
            RL::Right,
            2,
            ExtraBaseTendency::Conservative,
            3.0,
            clocks,
        )
        .unwrap();
        let play_type = force.play_type(Base::Home);
        assert_eq!(play_type, PlayType::ForcePlay);
        let result = force.resolve(&throw_to(Base::Home, clocks[3], play_type));
        assert_eq!(result.ruling, Ruling::Out);
        assert_eq!(result.runs_scored, 0);
    }
}
