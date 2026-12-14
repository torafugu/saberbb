pub(super) mod outfield;
pub(crate) use outfield::OutfieldRunningPlan;

use super::fielding_config::TOUCH_PENALTY_TIME;
use super::fielding_resolver::{
    DefensePlayResult, DoublePlayDefensePlayResult, PlayType, StealDefensePlayResult,
};
use crate::domain::shared::game::{BASE_DISTANCE, BattingResult};
use crate::domain::shared::game_state::{ActiveRunner, GameError, Ruling};
use crate::domain::shared::player::RL;
use crate::domain::shared::stadium::Base;
use crate::domain::util::{FIRST, SECOND, THIRD};
use crate::t;
use serde::{Deserialize, Serialize};
use strum_macros::{AsRefStr, EnumString};
use tracing::info;

/// Whether a loose pitch can add advancement beyond the ordinary pitch result.
pub(crate) fn loose_pitch_advances_runner([first, second, third]: [bool; 3], ball_four: bool) -> bool {
    if ball_four {
        (second && !first) || (third && !(first && second))
    } else {
        first || second || third
    }
}

pub const ACCELERATION_LAG_TO_FIRST_BASE: f64 = 0.5;
pub const ACCELERATION_LAG_AFTER_FIRST_BASE: f64 = 0.2;
pub const ACCELERATION_LAG_FROM_FIRST_TO_SECOND_BASE: f64 = 0.7;
pub const ACCELERATION_LAG_FROM_FIRST_TO_THIRD_BASE: f64 = 0.9;

// Middle infielders usually start farther from the bag than the first baseman.
const SECOND_BASE_LEAD_BONUS_M: f64 = 0.5;

// A left-handed pitcher faces the runner on first from the set position.
const LEFT_HANDED_PITCHER_LEAD_REDUCTION_M: f64 = 0.5;

#[derive(Debug, Copy, Clone, PartialEq, Eq, Deserialize, Serialize, EnumString, AsRefStr)]
pub enum RunningEvent {
    Balk,
    Pickoff,
    PickoffError,
    TagUp,
    Retouch,
    BaseSteal,
    DoublePlay,
    GrounderPlay,
}
impl RunningEvent {
    pub fn is_pickoff(self) -> bool {
        matches!(self, Self::Pickoff | Self::PickoffError)
    }
}

impl std::fmt::Display for RunningEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            RunningEvent::Balk => write!(f, "{}", t!("balk")),
            RunningEvent::Pickoff => write!(f, "{}", t!("pickoff")),
            RunningEvent::PickoffError => write!(f, "{}", t!("pickoff_error")),
            RunningEvent::TagUp => write!(f, "{}", t!("tag_up")),
            RunningEvent::Retouch => write!(f, "{}", t!("retouch")),
            RunningEvent::BaseSteal => write!(f, "{}", t!("base_steal")),
            RunningEvent::DoublePlay => write!(f, "{}", t!("double_play")),
            RunningEvent::GrounderPlay => write!(f, "{}", t!("grounder_play")),
        }
    }
}

#[derive(Clone, Debug)]
pub struct StealRunnerAdvanceResult {
    pub defense_time: f64,
    pub runner_time: f64,
    pub time_difference: f64,
    pub throw_target_base: Base,
    pub target_runner: Option<ActiveRunner>,
    pub ruling: Ruling,
}

impl StealRunnerAdvanceResult {
    pub(crate) fn completed_at(&self) -> f64 {
        match self.ruling {
            Ruling::Safe => self.runner_time,
            Ruling::Out => self.defense_time,
        }
    }

    pub(crate) fn runs_scored(&self) -> u8 {
        u8::from(self.ruling == Ruling::Safe && self.throw_target_base == Base::Home)
    }
}

#[derive(Clone, Debug)]
pub struct DoublePlayRunnerAdvanceResult {
    /// Elapsed time from contact through the second play at the base.
    pub defense_time: f64,
    pub runner_time: f64,
    pub time_difference: f64,
    pub throw_target_base: Base,
    pub target_runner: Option<ActiveRunner>,
    pub play_type: PlayType,
    pub ruling: Ruling,
    pub batting_result: BattingResult,
    pub runs_scored: u8,
    pub unsaved_runners: RunnersUnsaved,
}

#[derive(Clone, Copy, Debug)]
pub struct RunnerAdvanceResult {
    pub defense_time: f64,
    pub runner_time: f64,
    pub time_difference: f64,
    pub throw_target_base: Base,
    pub target_runner: Option<ActiveRunner>,
    pub play_type: PlayType,
    pub ruling: Ruling,
    pub batting_result: BattingResult,
    pub runs_scored: u8,
    pub unsaved_runners: RunnersUnsaved,
}

// TODO: runner_1st, runner_2nd, and runner_3rd should be used by running strategy.
#[derive(Clone, Debug)]
pub struct RunningPlan {
    pub batter_runner: Base,
    pub runner_1st: Base,
    pub runner_2nd: Base,
    pub runner_3rd: Base,
}
impl RunningPlan {
    fn set(defence_time: f64, batter_to_second_time: f64, batter_to_third_time: f64) -> Self {
        let (batter_runner, runner_1st, runner_2nd) = if defence_time > batter_to_third_time {
            // Triple
            (Base::Third, Base::Home, Base::Home)
        } else if super::second_decision::take_second(defence_time, batter_to_second_time) {
            // Double
            (Base::Second, Base::Home, Base::Home)
        } else {
            // Single
            (Base::First, Base::Second, Base::Home)
        };

        Self {
            batter_runner: batter_runner,
            runner_1st: runner_1st,
            runner_2nd: runner_2nd,
            runner_3rd: Base::Home,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct RunnersUnsaved {
    pub runner_1st: Option<ActiveRunner>,
    pub runner_2nd: Option<ActiveRunner>,
    pub runner_3rd: Option<ActiveRunner>,
}
impl RunnersUnsaved {
    fn put(&mut self, base: Base, runner: ActiveRunner) {
        match base {
            Base::First => self.runner_1st = Some(runner),
            Base::Second => self.runner_2nd = Some(runner),
            Base::Third => self.runner_3rd = Some(runner),
            _ => {}
        };
    }

    fn put_if_some(&mut self, base: Base, runner: Option<ActiveRunner>) {
        if runner.is_some() {
            match base {
                Base::First => self.runner_1st = runner,
                Base::Second => self.runner_2nd = runner,
                Base::Third => self.runner_3rd = runner,
                _ => {}
            }
        };
    }

    fn score_if_some(runner: Option<ActiveRunner>) -> u8 {
        if runner.is_some() { 1 } else { 0 }
    }

    pub fn runner_id_on(&self, base: Base) -> Option<i64> {
        match base {
            Base::First => {
                if let Some(runner) = self.runner_1st {
                    Some(runner.id)
                } else {
                    return None;
                }
            }
            Base::Second => {
                if let Some(runner) = self.runner_2nd {
                    Some(runner.id)
                } else {
                    return None;
                }
            }
            Base::Third => {
                if let Some(runner) = self.runner_3rd {
                    Some(runner.id)
                } else {
                    return None;
                }
            }
            _ => None,
        }
    }
}

fn advance_count(from: Base, to: Base) -> Result<u8, GameError> {
    let count = match (from, to) {
        (Base::Home, Base::First) => 1,
        (Base::Home, Base::Second) => 2,
        (Base::Home, Base::Third) => 3,
        // CONSTRAINT: inside-the-park homerun is not supported
        // (Base::Home, Base::Home) => 4,
        (Base::First, Base::Second) => 1,
        (Base::First, Base::Third) => 2,
        (Base::First, Base::Home) => 3,
        (Base::Second, Base::Third) => 1,
        (Base::Second, Base::Home) => 2,
        (Base::Third, Base::Home) => 1,
        _ => {
            return Err(GameError::UnsupportedPath);
        }
    };
    Ok(count)
}

fn judge(defense_time: f64, runner_time: f64) -> (Ruling, f64) {
    let diff = defense_time - runner_time;
    let ruling = if diff >= 0.0 {
        Ruling::Safe
    } else {
        Ruling::Out
    };
    (ruling, diff)
}

struct HitAttemptResult {
    from_base: Option<Base>,
    target_runner: Option<ActiveRunner>,
    runner_time: f64,
    time_difference: f64,
    ruling: Ruling,
    batting_result: BattingResult,
}

#[derive(Clone, Copy, Debug)]
pub struct PickoffPressure {
    runner_id: i64,
    pitches_left: u8,
}

#[derive(Clone, Debug, Default)]
pub struct RunnersOnBase {
    pub batter_runner: Option<ActiveRunner>,
    pub runner_1st: Option<ActiveRunner>,
    pub runner_2nd: Option<ActiveRunner>,
    pub runner_3rd: Option<ActiveRunner>,
    pub pickoff_pressure: [Option<PickoffPressure>; 3],
    /// Seconds gained before contact by the original runner on first.
    pub hit_and_run_head_start: f64,
}
impl RunnersOnBase {
    pub fn base_mask(&self) -> u8 {
        // Bitmask representing runner state on bases (takes values 0–7)
        // Example: runners on first and third = 1 + 4 = 5 (101)
        (self.runner_1st.is_some() as u8)
            | ((self.runner_2nd.is_some() as u8) << 1)
            | ((self.runner_3rd.is_some() as u8) << 2)
    }

    pub fn bases_after_walk(&self) -> (u8, u8) {
        let before = self.base_mask();
        let on_first = before & FIRST != 0;
        let on_second = before & SECOND != 0;
        let on_third = before & THIRD != 0;

        let after = FIRST // The batter reaches first base.
        | (u8::from(on_first || on_second) << 1)
        | (u8::from(on_third || (on_first && on_second)) << 2);

        let runs_scored = u8::from(on_first && on_second && on_third);
        (after, runs_scored)
    }

    fn empty(&mut self) {
        self.batter_runner = None;
        self.runner_1st = None;
        self.runner_2nd = None;
        self.runner_3rd = None;
    }

    pub fn has_runner_on(&self, base: Base) -> bool {
        match base {
            Base::First => self.runner_1st.is_some(),
            Base::Second => self.runner_2nd.is_some(),
            Base::Third => self.runner_3rd.is_some(),
            Base::Home => false,
        }
    }

    pub fn is_loaded(&self) -> bool {
        self.runner_1st.is_some() && self.runner_2nd.is_some() && self.runner_3rd.is_some()
    }

    pub fn has_first_and_second(&self) -> bool {
        self.runner_1st.is_some() && self.runner_2nd.is_some()
    }

    pub fn has_second_and_third(&self) -> bool {
        self.runner_2nd.is_some() && self.runner_3rd.is_some()
    }

    pub fn has_first_and_third(&self) -> bool {
        self.runner_1st.is_some() && self.runner_3rd.is_some()
    }

    pub fn current_runners(&self) -> RunnersUnsaved {
        RunnersUnsaved {
            runner_1st: self.runner_1st,
            runner_2nd: self.runner_2nd,
            runner_3rd: self.runner_3rd,
        }
    }

    pub(crate) fn runner_on(&self, base: Base) -> Result<ActiveRunner, GameError> {
        match base {
            Base::Home => {
                if let Some(runner) = self.batter_runner {
                    Ok(runner)
                } else {
                    return Err(GameError::BatterRunner);
                }
            }
            Base::First => {
                if let Some(runner) = self.runner_1st {
                    Ok(runner)
                } else {
                    return Err(GameError::Runner1st);
                }
            }
            Base::Second => {
                if let Some(runner) = self.runner_2nd {
                    Ok(runner)
                } else {
                    return Err(GameError::Runner2nd);
                }
            }
            Base::Third => {
                if let Some(runner) = self.runner_3rd {
                    Ok(runner)
                } else {
                    return Err(GameError::Runner3rd);
                }
            }
        }
    }

    /// Shared live timing model, also used by read-only BIP diagnostics.
    pub fn batter_runner_time_to(
        &self,
        to_base: Base,
        with_lag: bool,
        batting_side: RL,
    ) -> Result<f64, GameError> {
        let batter_runner = self.runner_on(Base::Home)?;
        let base_count = advance_count(Base::Home, to_base)?;

        let right_batter_penalty_distance = if batting_side == RL::Right { 2.0 } else { 0.0 };

        let lag = if with_lag {
            ACCELERATION_LAG_TO_FIRST_BASE
                + ACCELERATION_LAG_AFTER_FIRST_BASE * (base_count - 1) as f64
        } else {
            0.0
        };

        let batter_runner_time = ((BASE_DISTANCE * base_count as f64)
            + right_batter_penalty_distance)
            / batter_runner.skills.speed
            + lag;

        Ok(batter_runner_time)
    }

    fn pressure_slot(base: Base) -> Option<usize> {
        match base {
            Base::First => Some(0),
            Base::Second => Some(1),
            Base::Third => Some(2),
            Base::Home => None,
        }
    }

    pub(crate) fn lead_distance_at(&self, runner: ActiveRunner, base: Base) -> f64 {
        let lead = runner.skills.lead_distance
            + if base == Base::Second { SECOND_BASE_LEAD_BONUS_M } else { 0.0 };
        let pressure = Self::pressure_slot(base)
            .and_then(|slot| self.pickoff_pressure[slot])
            .filter(|pressure| pressure.runner_id == runner.id);
        pressure.map_or(lead, |pressure| (lead - 0.25 * f64::from(pressure.pitches_left)).max(0.0))
    }

    pub(crate) fn lead_distance_against(
        &self,
        runner: ActiveRunner,
        base: Base,
        pitcher_hand: RL,
    ) -> f64 {
        let lead = self.lead_distance_at(runner, base);
        if base == Base::First && pitcher_hand == RL::Left && lead > 0.0 {
            (lead - LEFT_HANDED_PITCHER_LEAD_REDUCTION_M).max(0.0)
        } else {
            lead
        }
    }

    pub(crate) fn note_safe_pickoff(&mut self, base: Base, runner: ActiveRunner) {
        if let Some(slot) = Self::pressure_slot(base) {
            self.pickoff_pressure[slot] = Some(PickoffPressure { runner_id: runner.id, pitches_left: 3 });
        }
    }

    pub(crate) fn remove_picked_off_runner(&mut self, base: Base) {
        let runner = match base {
            Base::First => &mut self.runner_1st,
            Base::Second => &mut self.runner_2nd,
            Base::Third => &mut self.runner_3rd,
            Base::Home => return,
        };
        *runner = None;
    }

    pub(crate) fn relax_pickoff_pressure(&mut self) {
        for pressure in &mut self.pickoff_pressure {
            *pressure = pressure.and_then(|mut state| {
                state.pitches_left = state.pitches_left.saturating_sub(1);
                (state.pitches_left > 0).then_some(state)
            });
        }
    }

    fn runner_advance_time(runner: ActiveRunner, base_count: u8, lead_distance: f64) -> f64 {
        let base_count = f64::from(base_count);
        let distance = BASE_DISTANCE * base_count - lead_distance;
        distance / runner.skills.speed + ACCELERATION_LAG_AFTER_FIRST_BASE * base_count
    }

    pub fn steal_base_runner_time(&self, from_base: Base, to_base: Base) -> Result<f64, GameError> {
        self.steal_base_runner_time_against(from_base, to_base, RL::Right)
    }

    pub(crate) fn steal_base_runner_time_against(
        &self,
        from_base: Base,
        to_base: Base,
        pitcher_hand: RL,
    ) -> Result<f64, GameError> {
        let runner = self.runner_on(from_base)?;
        let ordinary = self.total_runner_time(from_base, to_base)? + runner.skills.start_reaction;
        if from_base == Base::First && to_base == Base::Second && pitcher_hand == RL::Left {
            let lead = self.lead_distance_at(runner, from_base);
            let reduced_lead = self.lead_distance_against(runner, from_base, pitcher_hand);
            if reduced_lead < lead {
                return Ok(ordinary + (lead - reduced_lead) / runner.skills.speed);
            }
        }
        Ok(ordinary)
    }

    pub fn total_runner_time(&self, from_base: Base, to_base: Base) -> Result<f64, GameError> {
        if from_base == to_base {
            return Err(GameError::SameTargetBase);
        }

        if from_base == Base::Home {
            return Err(GameError::BatterRunnerTargetBase);
        }

        let runner = self.runner_on(from_base)?;
        let base_count = advance_count(from_base, to_base)?;

        let lead = self.lead_distance_at(runner, from_base);
        let head_start = if from_base == Base::First {
            self.hit_and_run_head_start
        } else {
            0.0
        };
        Ok(Self::runner_advance_time(runner, base_count, lead) - head_start)
    }

    pub fn after_wild_pitch(&mut self, walk: bool) -> u8 {
        let runs_scored = RunnersUnsaved::score_if_some(self.runner_3rd);

        self.runner_3rd = self.runner_2nd;
        self.runner_2nd = self.runner_1st;
        self.runner_1st = if walk { self.batter_runner } else { None };

        if walk {
            self.batter_runner = None;
        }

        runs_scored
    }

    pub(crate) fn advance_all_one_base(&mut self) -> u8 {
        let runs = u8::from(self.runner_3rd.is_some());
        self.runner_3rd = self.runner_2nd.take();
        self.runner_2nd = self.runner_1st.take();
        runs
    }

    pub fn after_walk(&mut self) -> u8 {
        let runs_scored = if self.is_loaded() { 1 } else { 0 };

        if self.runner_1st.is_some() {
            if self.runner_2nd.is_some() {
                self.runner_3rd = self.runner_2nd;
            }
            self.runner_2nd = self.runner_1st;
        }
        self.runner_1st = self.batter_runner;
        self.batter_runner = None;

        runs_scored
    }

    pub fn after_homerun(&mut self) -> u8 {
        let mut runs_scored: u8 = 1;
        runs_scored += RunnersUnsaved::score_if_some(self.runner_1st);
        runs_scored += RunnersUnsaved::score_if_some(self.runner_2nd);
        runs_scored += RunnersUnsaved::score_if_some(self.runner_3rd);
        self.empty(); // commit_unsaved_runners is not needed

        runs_scored
    }

    pub fn after_ground_rule_double(&mut self) -> u8 {
        let runs_scored = RunnersUnsaved::score_if_some(self.runner_3rd)
            + RunnersUnsaved::score_if_some(self.runner_2nd);

        self.runner_3rd = self.runner_1st;
        self.runner_2nd = self.batter_runner;
        self.runner_1st = None;
        self.batter_runner = None;

        runs_scored
    }

    pub fn commit_unsaved_runners(&mut self, unsaved_runners: RunnersUnsaved) {
        self.runner_1st = unsaved_runners.runner_1st;
        self.runner_2nd = unsaved_runners.runner_2nd;
        self.runner_3rd = unsaved_runners.runner_3rd;
    }

    /// A runner can take one additional base on a loose ball if they reach it
    /// before the defense completes its recovery and the base is vacant.
    pub(crate) fn advance_on_loose_throw(
        &self,
        runners: &mut RunnersUnsaved,
        ordinary: RunnersUnsaved,
        recovery_time: f64,
        start_time: f64,
        batting_side: RL,
    ) -> Result<u8, GameError> {
        let mut runs = 0;
        let before = [
            self.batter_runner,
            self.runner_1st,
            self.runner_2nd,
            self.runner_3rd,
        ];
        let bases = [Base::First, Base::Second, Base::Third, Base::Home];
        for index in (0..3).rev() {
            let current = match index {
                0 => &mut runners.runner_1st,
                1 => &mut runners.runner_2nd,
                _ => &mut runners.runner_3rd,
            };
            let Some(runner) = *current else { continue };
            // The ordinary running resolver already gave this runner an extra base.
            if bases[..index]
                .iter()
                .any(|base| ordinary.runner_id_on(*base) == Some(runner.id))
            {
                continue;
            }
            let next = bases[index + 1];
            let Some(start) = before
                .iter()
                .position(|entry| entry.is_some_and(|entry| entry.id == runner.id))
            else {
                continue;
            };
            let arrival = if start == 0 {
                if next == Base::Home {
                    continue; // The running model excludes inside-the-park home runs.
                }
                self.batter_runner_time_to(next, true, batting_side)?
            } else {
                self.total_runner_time(bases[start - 1], next)?
            };
            if start_time + arrival > recovery_time || runners.runner_id_on(next).is_some() {
                continue;
            }
            match index {
                0 => runners.runner_1st = None,
                1 => runners.runner_2nd = None,
                _ => runners.runner_3rd = None,
            }
            if next == Base::Home {
                runs += 1;
            } else {
                runners.put(next, runner);
            }
        }
        Ok(runs)
    }

    pub fn after_infield_grounder(
        &self,
        defense_play_result: &DefensePlayResult,
        batting_side: RL,
    ) -> Result<RunnerAdvanceResult, GameError> {
        let mut target_runner = None;
        let runner_time;
        let time_difference;
        let mut unsaved_runners = RunnersUnsaved::default();
        let ruling;
        let mut batting_result = BattingResult::Out;
        let mut runs_scored: u8 = 0;

        match defense_play_result.throw_target_base {
            Base::Home => {
                unsaved_runners.put_if_some(Base::First, self.batter_runner);
                unsaved_runners.put_if_some(Base::Second, self.runner_1st);
                unsaved_runners.put_if_some(Base::Third, self.runner_2nd);

                if self.runner_3rd.is_some() {
                    target_runner = self.runner_3rd;
                    runner_time = self.total_runner_time(Base::Third, Base::Home)?;
                    (ruling, time_difference) =
                        judge(defense_play_result.defense_time, runner_time);

                    if ruling == Ruling::Safe {
                        runs_scored += 1;
                        batting_result = BattingResult::FieldersChoice;
                    };
                } else {
                    (runner_time, time_difference, ruling) = (0.0, 0.0, Ruling::Safe);
                }
            }
            Base::Third => {
                unsaved_runners.put_if_some(Base::First, self.batter_runner);
                unsaved_runners.put_if_some(Base::Second, self.runner_1st);

                if self.runner_2nd.is_some() {
                    target_runner = self.runner_2nd;
                    runner_time = self.total_runner_time(Base::Second, Base::Third)?;
                    (ruling, time_difference) =
                        judge(defense_play_result.defense_time, runner_time);

                    if ruling == Ruling::Safe {
                        unsaved_runners.put_if_some(Base::Third, self.runner_2nd);
                        batting_result = BattingResult::FieldersChoice;
                    };
                } else {
                    (runner_time, time_difference, ruling) = (0.0, 0.0, Ruling::Safe);
                }

                runs_scored += RunnersUnsaved::score_if_some(self.runner_3rd);
            }
            Base::Second => {
                unsaved_runners.put_if_some(Base::First, self.batter_runner);

                if self.runner_1st.is_some() {
                    target_runner = self.runner_1st;
                    runner_time = self.total_runner_time(Base::First, Base::Second)?;
                    (ruling, time_difference) =
                        judge(defense_play_result.defense_time, runner_time);

                    if ruling == Ruling::Safe {
                        unsaved_runners.runner_2nd = self.runner_1st;
                        batting_result = BattingResult::FieldersChoice;
                    };
                } else {
                    (runner_time, time_difference, ruling) = (0.0, 0.0, Ruling::Safe);
                }

                unsaved_runners.put_if_some(Base::Third, self.runner_2nd);
                runs_scored += RunnersUnsaved::score_if_some(self.runner_3rd);
            }
            Base::First => {
                target_runner = self.batter_runner;
                runner_time = self.batter_runner_time_to(Base::First, true, batting_side)?;
                (ruling, time_difference) = judge(defense_play_result.defense_time, runner_time);

                if ruling == Ruling::Safe {
                    unsaved_runners.runner_1st = self.batter_runner;
                    batting_result = BattingResult::Single;
                };

                unsaved_runners.put_if_some(Base::Second, self.runner_1st);
                unsaved_runners.put_if_some(Base::Third, self.runner_2nd);
                runs_scored += RunnersUnsaved::score_if_some(self.runner_3rd);
            }
        }

        let runner_advance_result = RunnerAdvanceResult {
            defense_time: defense_play_result.defense_time,
            runner_time: runner_time,
            time_difference: time_difference,
            throw_target_base: defense_play_result.throw_target_base,
            target_runner: target_runner,
            play_type: defense_play_result.play_type,
            ruling: ruling,
            batting_result: batting_result,
            runs_scored: runs_scored,
            unsaved_runners: unsaved_runners,
        };
        Ok(runner_advance_result)
    }

    fn resolve_triple_attempt(
        &self,
        throw_target_base: Base,
        defense_time: f64,
        batting_side: RL,
    ) -> Result<HitAttemptResult, GameError> {
        info!("resolve_triple_attempt");

        let (from_base, target_runner, runner_time) = match throw_target_base {
            Base::Home => {
                if self.has_runner_on(Base::First) {
                    (
                        Some(Base::First),
                        self.runner_1st,
                        self.total_runner_time(Base::First, Base::Home)?,
                    )
                } else {
                    (None, None, 0.0)
                }
            }
            Base::Third => (
                Some(Base::Home),
                self.batter_runner,
                self.batter_runner_time_to(Base::Third, true, batting_side)?,
            ),
            _ => (None, None, 0.0),
        };

        let (ruling, time_difference) = judge(defense_time, runner_time);
        let batting_result = if ruling == Ruling::Out {
            if throw_target_base == Base::Third {
                BattingResult::Double
            } else {
                BattingResult::Triple
            }
        } else {
            BattingResult::Triple
        };

        Ok(HitAttemptResult {
            from_base: from_base,
            target_runner: target_runner,
            runner_time: runner_time,
            time_difference: time_difference,
            ruling: ruling,
            batting_result: batting_result,
        })
    }

    fn resolve_double_attempt(
        &self,
        throw_target_base: Base,
        defense_time: f64,
        batting_side: RL,
    ) -> Result<HitAttemptResult, GameError> {
        info!("resolve_double_attempt");

        let mut from_base = None;
        let mut target_runner = None;
        let mut runner_time = 0.0;
        let mut time_difference = 0.0;
        let mut ruling = Ruling::Safe;

        if throw_target_base == Base::Home {
            if self.has_runner_on(Base::Second) {
                target_runner = self.runner_2nd;
                runner_time = self.total_runner_time(Base::Second, Base::Home)?;
                (ruling, time_difference) = judge(defense_time, runner_time);
                if ruling == Ruling::Out {
                    from_base = Some(Base::Second);
                }
            }

            if self.has_runner_on(Base::First) {
                if ruling == Ruling::Safe {
                    target_runner = self.runner_1st;
                    runner_time = self.total_runner_time(Base::First, Base::Home)?;
                    (ruling, time_difference) = judge(defense_time, runner_time);
                    if ruling == Ruling::Out {
                        from_base = Some(Base::First);
                    }
                }
            }

            return Ok(HitAttemptResult {
                from_base: from_base,
                target_runner: target_runner,
                runner_time: runner_time,
                time_difference: time_difference,
                ruling: ruling,
                batting_result: BattingResult::Double,
            });
        }

        (from_base, target_runner, runner_time) = match throw_target_base {
            Base::Third => (
                Some(Base::First),
                self.runner_1st,
                self.total_runner_time(Base::First, Base::Third)?,
            ),
            Base::Second => (
                Some(Base::Home),
                self.batter_runner,
                self.batter_runner_time_to(Base::Second, true, batting_side)?,
            ),
            _ => (None, None, 0.0),
        };

        let (ruling, time_difference) = judge(defense_time, runner_time);

        if ruling == Ruling::Safe {
            from_base = None;
        };

        let batting_result = if from_base == Some(Base::Home) {
            BattingResult::Single
        } else {
            BattingResult::Double
        };

        Ok(HitAttemptResult {
            from_base: from_base,
            target_runner: target_runner,
            runner_time: runner_time,
            time_difference: time_difference,
            ruling: ruling,
            batting_result: batting_result,
        })
    }

    fn resolve_single_attempt(
        &self,
        throw_target_base: Base,
        defense_time: f64,
        batting_side: RL,
    ) -> Result<HitAttemptResult, GameError> {
        info!("resolve_single_attempt");

        let (mut from_base, target_runner, runner_time) = match throw_target_base {
            Base::Home => {
                if self.has_runner_on(Base::Third) {
                    (
                        Some(Base::Third),
                        self.runner_3rd,
                        self.total_runner_time(Base::Third, Base::Home)?,
                    )
                } else {
                    (None, None, 0.0)
                }
            }
            Base::Third => {
                if self.has_runner_on(Base::Second) {
                    (
                        Some(Base::Second),
                        self.runner_2nd,
                        self.total_runner_time(Base::Second, Base::Third)?,
                    )
                } else {
                    (None, None, 0.0)
                }
            }
            Base::Second => {
                if self.has_runner_on(Base::First) {
                    (
                        Some(Base::First),
                        self.runner_1st,
                        self.total_runner_time(Base::First, Base::Second)?,
                    )
                } else {
                    (None, None, 0.0)
                }
            }
            Base::First => (
                Some(Base::Home),
                self.batter_runner,
                self.batter_runner_time_to(Base::First, true, batting_side)?,
            ),
        };

        let (ruling, time_difference) = judge(defense_time, runner_time);

        if ruling == Ruling::Safe {
            from_base = None;
        };

        let batting_result = if from_base == Some(Base::Home) {
            BattingResult::Out
        } else {
            BattingResult::Single
        };

        Ok(HitAttemptResult {
            from_base: from_base,
            target_runner: target_runner,
            runner_time: runner_time,
            time_difference: time_difference,
            ruling: ruling,
            batting_result: batting_result,
        })
    }

    fn score_for_existing_runners(
        &self,
        batter_target_base: Base,
        from_base: Option<Base>,
        ruling: Ruling,
    ) -> Result<u8, GameError> {
        let mut runs_scored: u8 = 0;

        match batter_target_base {
            Base::Third => {
                runs_scored += RunnersUnsaved::score_if_some(self.runner_3rd);
                runs_scored += RunnersUnsaved::score_if_some(self.runner_2nd);
                runs_scored += if ruling == Ruling::Safe {
                    RunnersUnsaved::score_if_some(self.runner_1st)
                } else {
                    0
                };
            }
            Base::Second => {
                runs_scored += RunnersUnsaved::score_if_some(self.runner_3rd);
                runs_scored += if ruling == Ruling::Safe {
                    RunnersUnsaved::score_if_some(self.runner_2nd)
                        + RunnersUnsaved::score_if_some(self.runner_1st)
                } else if from_base == Some(Base::First) {
                    RunnersUnsaved::score_if_some(self.runner_2nd)
                } else {
                    0
                };
            }
            Base::First => {
                runs_scored += if ruling == Ruling::Out && from_base == Some(Base::Third) {
                    0
                } else {
                    RunnersUnsaved::score_if_some(self.runner_3rd)
                };
            }
            _ => {
                // CONSTRAINT: inside-the-park homerun is not supported.
                return Err(GameError::BatterRunnerTargetBase);
            }
        };

        Ok(runs_scored)
    }

    fn build_runner_advance_result(
        &self,
        batter_target_base: Base,
        from_base: Option<Base>,
        ruling: Ruling,
    ) -> Result<RunnersUnsaved, GameError> {
        let mut unsaved_runners = RunnersUnsaved::default();

        match batter_target_base {
            Base::Third => {
                if ruling == Ruling::Safe {
                    unsaved_runners.put_if_some(Base::Third, self.batter_runner);
                };
            }
            Base::Second => {
                if ruling == Ruling::Safe {
                    unsaved_runners.put_if_some(Base::Second, self.batter_runner);
                // In case threw to home base and second runner was touched out.
                } else if from_base == Some(Base::Second) {
                    unsaved_runners.put_if_some(Base::Second, self.batter_runner);
                    // 3rd runner went home and 1st runner stopped at 3rd base.
                    unsaved_runners.put_if_some(Base::Third, self.runner_1st);
                }
                // 3rd, 2nd and 1st runners went home in case threw to second base.
            }
            Base::First => {
                // CONSTRAINT: 3rd runner go home whatever the result is.

                // In case threw to second base and first runner was touched out.
                if !(ruling == Ruling::Out && from_base == Some(Base::First)) {
                    unsaved_runners.put_if_some(Base::Second, self.runner_1st);
                };

                // In case threw to third base and second runner was touched out.
                if !(ruling == Ruling::Out && from_base == Some(Base::Second)) {
                    unsaved_runners.put_if_some(Base::Third, self.runner_2nd);
                };

                if !(ruling == Ruling::Out && from_base == Some(Base::Home)) {
                    unsaved_runners.put_if_some(Base::First, self.batter_runner);
                };
            }
            _ => {
                // CONSTRAINT: inside-the-park homerun is not supported.
                return Err(GameError::BatterRunnerTargetBase);
            }
        };

        Ok(unsaved_runners)
    }

    pub fn after_outfield_hit(
        &self,
        defense_play_result: &DefensePlayResult,
        batting_side: RL,
    ) -> Result<RunnerAdvanceResult, GameError> {
        self.after_outfield_hit_with_plan_time(
            defense_play_result,
            batting_side,
            defense_play_result.defense_time,
        )
    }

    pub(crate) fn after_outfield_hit_with_plan_time(
        &self,
        defense_play_result: &DefensePlayResult,
        batting_side: RL,
        running_plan_time: f64,
    ) -> Result<RunnerAdvanceResult, GameError> {
        // A touch retry happens after the runners have committed to their paths.
        let batter_to_second_time = self.batter_runner_time_to(Base::Second, true, batting_side)?;
        let batter_to_third_time = self.batter_runner_time_to(Base::Third, true, batting_side)?;

        let running_plan = RunningPlan::set(
            running_plan_time,
            batter_to_second_time,
            batter_to_third_time,
        );

        // let (from_base, target_runner, runner_time, time_difference, ruling, batting_result) =
        let hit_attempt_result = match running_plan.batter_runner {
            Base::Third => self.resolve_triple_attempt(
                defense_play_result.throw_target_base,
                defense_play_result.defense_time,
                batting_side,
            )?,
            Base::Second => self.resolve_double_attempt(
                defense_play_result.throw_target_base,
                defense_play_result.defense_time,
                batting_side,
            )?,
            // throw_target_base is always second base
            // CONSTRAINT: Right Goundout case is not supported.
            Base::First => self.resolve_single_attempt(
                defense_play_result.throw_target_base,
                defense_play_result.defense_time,
                batting_side,
            )?,
            // CONSTRAINT: inside-the-park homerun is not supported.
            _ => {
                return Err(GameError::BatterRunnerTargetBase);
            }
        };

        let runs_scored = self.score_for_existing_runners(
            running_plan.batter_runner,
            hit_attempt_result.from_base,
            hit_attempt_result.ruling,
        )?;
        let unsaved_runners = self.build_runner_advance_result(
            running_plan.batter_runner,
            hit_attempt_result.from_base,
            hit_attempt_result.ruling,
        )?;

        let runner_advance_result = RunnerAdvanceResult {
            defense_time: defense_play_result.defense_time,
            runner_time: hit_attempt_result.runner_time,
            time_difference: hit_attempt_result.time_difference,
            throw_target_base: defense_play_result.throw_target_base,
            target_runner: hit_attempt_result.target_runner,
            play_type: defense_play_result.play_type,
            ruling: hit_attempt_result.ruling,
            batting_result: hit_attempt_result.batting_result,
            runs_scored: runs_scored,
            unsaved_runners: unsaved_runners,
        };
        Ok(runner_advance_result)
    }

    pub(super) fn liner_retouch_time(&self, base: Base, catch_time: f64) -> Option<f64> {
        let runner = self.runner_on(base).ok()?;
        let speed = runner.skills.speed;
        if !speed.is_finite() || speed <= 0.0 {
            return None;
        }

        // A normal secondary lead builds at half speed as the runner reads contact.
        // Limit it to the first steps so a longer flight does not imply a steal.
        let advance_time = if base == Base::First && self.hit_and_run_head_start > 0.0 {
            // The runner broke with the pitch and reads the catch farther from the bag.
            self.hit_and_run_head_start + catch_time.min(0.75)
        } else {
            0.5 * catch_time.min(0.75)
        };
        let primary_lead = self.lead_distance_at(runner, base).max(0.0);
        let distance = (primary_lead + speed * advance_time).min(BASE_DISTANCE);
        let turn_time = runner.skills.start_reaction.max(0.0) + ACCELERATION_LAG_AFTER_FIRST_BASE;
        Some(catch_time + turn_time + distance / speed)
    }

    pub(crate) fn after_liner_retouch(
        &self,
        defense: &DefensePlayResult,
        runner_time: f64,
    ) -> Result<RunnerAdvanceResult, GameError> {
        let base = defense.throw_target_base;
        let runner = self.runner_on(base)?;
        let (ruling, time_difference) = judge(defense.defense_time, runner_time);
        let mut unsaved_runners = self.current_runners();
        if ruling == Ruling::Out {
            match base {
                Base::First => unsaved_runners.runner_1st = None,
                Base::Second => unsaved_runners.runner_2nd = None,
                Base::Third => unsaved_runners.runner_3rd = None,
                Base::Home => return Err(GameError::UnsupportedPath),
            }
        }
        Ok(RunnerAdvanceResult {
            defense_time: defense.defense_time,
            runner_time,
            time_difference,
            throw_target_base: base,
            target_runner: Some(runner),
            play_type: defense.play_type,
            ruling,
            batting_result: BattingResult::Out,
            runs_scored: 0,
            unsaved_runners,
        })
    }

    pub fn after_tagup(
        &self,
        defense_play_result: &DefensePlayResult,
    ) -> Result<RunnerAdvanceResult, GameError> {
        let mut target_runner = None;
        let mut runner_time = 0.0;
        let mut time_difference = 0.0;
        let mut unsaved_runners: RunnersUnsaved = RunnersUnsaved::default();
        let mut ruling = Ruling::Safe;
        let mut runs_scored: u8 = 0;

        match defense_play_result.throw_target_base {
            Base::Home => {
                target_runner = self.runner_3rd;
                runner_time = self.total_runner_time(Base::Third, Base::Home)?;
                (ruling, time_difference) = judge(defense_play_result.defense_time, runner_time);

                if ruling == Ruling::Safe {
                    runs_scored += 1;
                };

                // 1st and 2nd runners does not move
                unsaved_runners.runner_2nd = self.runner_2nd;
                unsaved_runners.runner_1st = self.runner_1st;
            }
            Base::Third => {
                // 1st runner does not move
                unsaved_runners.runner_1st = self.runner_1st;

                let runner = self.runner_on(Base::Second)?;
                target_runner = Some(runner);
                // A tag-up starts back at the bag, without the extra lead off second.
                runner_time = Self::runner_advance_time(runner, 1, runner.skills.lead_distance);
                (ruling, time_difference) = judge(defense_play_result.defense_time, runner_time);

                if ruling == Ruling::Safe {
                    unsaved_runners.put(Base::Third, self.runner_on(Base::Second)?);
                };

                runs_scored += RunnersUnsaved::score_if_some(self.runner_3rd);
            }
            _ => {
                // 1st and 2nd runners does not move
                unsaved_runners.runner_2nd = self.runner_2nd;
                unsaved_runners.runner_1st = self.runner_1st;
                runs_scored += RunnersUnsaved::score_if_some(self.runner_3rd);
            }
        }

        let runner_advance_result = RunnerAdvanceResult {
            defense_time: defense_play_result.defense_time,
            runner_time: runner_time,
            time_difference: time_difference,
            throw_target_base: defense_play_result.throw_target_base,
            target_runner: target_runner,
            play_type: defense_play_result.play_type,
            ruling: ruling,
            batting_result: BattingResult::Out,
            runs_scored: runs_scored,
            unsaved_runners: unsaved_runners,
        };
        Ok(runner_advance_result)
    }

    // CONSTRAINT: Temporary runners do not go to the next base.
    pub fn after_double_play(
        &self,
        double_play_defense_play_result: &DoublePlayDefensePlayResult,
        previous_runner_advanced_result: &RunnerAdvanceResult,
        batting_side: RL,
    ) -> Result<DoublePlayRunnerAdvanceResult, GameError> {
        let target = double_play_defense_play_result.throw_target_base;
        let first_out = previous_runner_advanced_result.ruling == Ruling::Out;
        // Retiring the batter at first removes the force on the runner from first.
        let needs_tag = first_out
            && previous_runner_advanced_result.throw_target_base == Base::First
            && target == Base::Second;
        let play_type = if needs_tag {
            PlayType::TouchPlay
        } else {
            PlayType::ForcePlay
        };
        let defense_time = previous_runner_advanced_result.defense_time
            + double_play_defense_play_result.defense_time
            + if needs_tag { TOUCH_PENALTY_TIME } else { 0.0 };
        let mut unsaved_runners = previous_runner_advanced_result.unsaved_runners;
        let (target_runner, runner_time, runner_at_target) = match target {
            Base::First => (
                self.batter_runner,
                self.batter_runner_time_to(target, true, batting_side)?,
                &mut unsaved_runners.runner_1st,
            ),
            Base::Second => (
                self.runner_1st,
                self.total_runner_time(Base::First, target)?,
                &mut unsaved_runners.runner_2nd,
            ),
            Base::Third => (
                self.runner_2nd,
                self.total_runner_time(Base::Second, target)?,
                &mut unsaved_runners.runner_3rd,
            ),
            _ => return Err(GameError::DoublePlayTargetBase),
        };
        let (ruling, time_difference) = judge(defense_time, runner_time);
        let mut batting_result = previous_runner_advanced_result.batting_result;
        if ruling == Ruling::Out {
            *runner_at_target = None;
            batting_result = if first_out {
                BattingResult::DoublePlay
            } else if target == Base::First {
                BattingResult::Out
            } else {
                batting_result
            };
        } else if first_out && previous_runner_advanced_result.throw_target_base != Base::First {
            batting_result = BattingResult::FieldersChoice;
        }

        Ok(DoublePlayRunnerAdvanceResult {
            defense_time,
            runner_time,
            time_difference,
            throw_target_base: target,
            target_runner,
            play_type,
            ruling,
            batting_result,
            runs_scored: 0,
            unsaved_runners,
        })
    }

    pub fn after_base_stealing(
        &mut self,
        defense: StealDefensePlayResult,
        jump_offset_seconds: f64,
    ) -> Result<StealRunnerAdvanceResult, GameError> {
        let target = defense.throw_target_base;
        if !matches!(target, Base::Second | Base::Third) || self.has_runner_on(target) {
            return Err(GameError::StealTargetBase);
        }
        let result = self.steal_result(
            target,
            Some(defense.defense_time),
            jump_offset_seconds,
            RL::Right,
        )?;
        self.apply_steal_results(std::slice::from_ref(&result));
        Ok(result)
    }

    pub(crate) fn steal_result(
        &self,
        target: Base,
        defense_time: Option<f64>,
        jump_offset_seconds: f64,
        pitcher_hand: RL,
    ) -> Result<StealRunnerAdvanceResult, GameError> {
        let origin = steal_origin(target).ok_or(GameError::StealTargetBase)?;
        let runner = self.runner_on(origin)?;
        let runner_time = self.steal_base_runner_time_against(origin, target, pitcher_hand)?
            + jump_offset_seconds;
        let (ruling, time_difference) = defense_time
            .map(|time| judge(time, runner_time))
            .unwrap_or((Ruling::Safe, 0.0));

        Ok(StealRunnerAdvanceResult {
            defense_time: defense_time.unwrap_or(0.0),
            runner_time,
            time_difference,
            throw_target_base: target,
            target_runner: Some(runner),
            ruling,
        })
    }

    pub(crate) fn apply_steal_results(&mut self, results: &[StealRunnerAdvanceResult]) {
        // Clear all participating origins before placing any safe runners.
        // The runner from first can take second even if the other runner is
        // still on the way to third when that runner arrives.
        for result in results {
            match result.throw_target_base {
                Base::Second => self.runner_1st = None,
                Base::Third => self.runner_2nd = None,
                Base::Home => self.runner_3rd = None,
                Base::First => unreachable!("first base cannot be stolen"),
            }
        }
        for result in results.iter().filter(|result| result.ruling == Ruling::Safe) {
            match result.throw_target_base {
                Base::Second => self.runner_2nd = result.target_runner,
                Base::Third => self.runner_3rd = result.target_runner,
                Base::Home => {}
                Base::First => unreachable!("first base cannot be stolen"),
            }
        }
    }

}

pub(crate) fn steal_origin(target: Base) -> Option<Base> {
    match target {
        Base::Second => Some(Base::First),
        Base::Third => Some(Base::Second),
        Base::Home => Some(Base::Third),
        Base::First => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::shared::player::{Position, RL, RunningSkills};

    const EPSILON: f64 = 1e-9;

    fn assert_near(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() < EPSILON,
            "expected {actual} to be near {expected}"
        );
    }

    fn runner(speed: f64) -> ActiveRunner {
        ActiveRunner {
            id: 0,
            skills: RunningSkills {
                extra_base_tendency: Default::default(),
                speed: speed,
                lead_distance: 0.0,
                start_reaction: 0.1,
            },
        }
    }

    fn runner_with_lead(speed: f64, lead_distance: f64) -> ActiveRunner {
        ActiveRunner {
            id: 0,
            skills: RunningSkills {
                extra_base_tendency: Default::default(),
                speed: speed,
                lead_distance: lead_distance,
                start_reaction: 0.1,
            },
        }
    }

    fn runners(
        batter_runner: Option<ActiveRunner>,
        runner_1st: Option<ActiveRunner>,
        runner_2nd: Option<ActiveRunner>,
        runner_3rd: Option<ActiveRunner>,
    ) -> RunnersOnBase {
        RunnersOnBase {
            batter_runner,
            runner_1st,
            runner_2nd,
            runner_3rd,
            ..Default::default()
        }
    }

    #[test]
    fn occupancy_returns_base_runner_bitmask() {
        let runner = Some(runner(8.0));
        let cases = [
            ((None, None, None), 0b000),
            ((runner, None, None), 0b001),
            ((None, runner, None), 0b010),
            ((None, None, runner), 0b100),
            ((runner, runner, None), 0b011),
            ((runner, None, runner), 0b101),
            ((None, runner, runner), 0b110),
            ((runner, runner, runner), 0b111),
        ];

        for ((runner_1st, runner_2nd, runner_3rd), expected) in cases {
            assert_eq!(
                runners(None, runner_1st, runner_2nd, runner_3rd).base_mask(),
                expected
            );
        }
    }

    fn defense_result(
        throw_target_base: Base,
        play_type: PlayType,
        time_to_field: f64,
        defense_time: f64,
    ) -> DefensePlayResult {
        DefensePlayResult {
            time_to_field,
            throw_target_base,
            play_type,
            final_fielder_id: 0,
            final_fielder_position: Position::FB,
            cutoff_fielder_id: None,
            cutoff_fielder_position: None,
            defense_time,
        }
    }

    fn double_play_result(
        throw_target_base: Base,
        defense_time: f64,
    ) -> DoublePlayDefensePlayResult {
        DoublePlayDefensePlayResult {
            throw_target_base,
            thrower_fielder_id: 0,
            thrower_fielder_position: Position::SS,
            final_fielder_id: 0,
            final_fielder_position: Position::FB,
            defense_time,
        }
    }

    fn steal_result(throw_target_base: Base, defense_time: f64) -> StealDefensePlayResult {
        StealDefensePlayResult {
            throw_target_base,
            final_fielder_position: Position::SB,
            cutoff_fielder_position: None,
            defense_time,
        }
    }

    fn runner_advance_result(
        batting_result: BattingResult,
        unsaved_runners: RunnersUnsaved,
    ) -> RunnerAdvanceResult {
        RunnerAdvanceResult {
            defense_time: 0.0,
            runner_time: 0.0,
            time_difference: 0.0,
            throw_target_base: Base::First,
            target_runner: None,
            play_type: PlayType::ForcePlay,
            ruling: Ruling::Safe,
            batting_result,
            runs_scored: 0,
            unsaved_runners,
        }
    }

    #[test]
    fn total_runner_time_applies_batter_side_penalty_lag_and_runner_lead() {
        let runners = runners(
            Some(runner(8.0)),
            Some(runner_with_lead(7.0, 3.0)),
            None,
            None,
        );

        let batter_to_second = runners
            .batter_runner_time_to(Base::Second, true, RL::Right)
            .unwrap();
        let runner_to_third = runners.total_runner_time(Base::First, Base::Third).unwrap();

        assert_near(
            batter_to_second,
            ((BASE_DISTANCE * 2.0) + 2.0) / 8.0
                + ACCELERATION_LAG_TO_FIRST_BASE
                + ACCELERATION_LAG_AFTER_FIRST_BASE,
        );
        assert_near(
            runner_to_third,
            ((BASE_DISTANCE * 2.0) - 3.0) / 7.0 + (ACCELERATION_LAG_AFTER_FIRST_BASE * 2.0),
        );
    }

    #[test]
    fn total_runner_time_rejects_same_or_missing_runner_paths() {
        let empty_runners = runners(Some(runner(8.0)), None, None, None);

        assert!(matches!(
            empty_runners.total_runner_time(Base::First, Base::First),
            Err(GameError::SameTargetBase)
        ));
        assert!(matches!(
            empty_runners.total_runner_time(Base::Second, Base::Home),
            Err(GameError::Runner2nd)
        ));
        let runners_with_second = runners(Some(runner(8.0)), None, Some(runner(7.0)), None);
        assert!(matches!(
            runners_with_second.total_runner_time(Base::Second, Base::First),
            Err(GameError::UnsupportedPath)
        ));
    }

    #[test]
    fn after_homerun_scores_all_occupied_bases_and_clears_runners() {
        let mut runners = runners(
            Some(runner(8.0)),
            Some(runner(7.0)),
            Some(runner(7.1)),
            Some(runner(7.2)),
        );

        let runs_scored = runners.after_homerun();

        assert_eq!(runs_scored, 4);
        assert!(runners.batter_runner.is_none());
        assert!(runners.runner_1st.is_none());
        assert!(runners.runner_2nd.is_none());
        assert!(runners.runner_3rd.is_none());
    }

    #[test]
    fn after_walk_moves_batter_to_first_without_forcing_unoccupied_bases() {
        let mut runners = runners(Some(runner(8.0)), None, Some(runner(7.1)), None);

        let runs_scored = runners.after_walk();

        assert_eq!(runs_scored, 0);
        assert!(runners.batter_runner.is_none());
        assert!(runners.runner_1st.is_some());
        assert!(runners.runner_2nd.is_some());
        assert!(runners.runner_3rd.is_none());
    }

    #[test]
    fn after_walk_forces_runners_and_scores_with_bases_loaded() {
        let mut runners = runners(
            Some(runner(8.0)),
            Some(runner(7.0)),
            Some(runner(7.1)),
            Some(runner(7.2)),
        );

        let runs_scored = runners.after_walk();

        assert_eq!(runs_scored, 1);
        assert!(runners.batter_runner.is_none());
        assert!(runners.runner_1st.is_some());
        assert!(runners.runner_2nd.is_some());
        assert!(runners.runner_3rd.is_some());
    }

    #[test]
    fn after_wild_pitch_advances_only_existing_base_runners_without_walk() {
        let mut runners = runners(
            Some(runner(8.0)),
            Some(runner(7.0)),
            None,
            Some(runner(7.2)),
        );

        let runs_scored = runners.after_wild_pitch(false);

        assert_eq!(runs_scored, 1);
        assert!(runners.batter_runner.is_some());
        assert!(runners.runner_1st.is_none());
        assert!(runners.runner_2nd.is_some());
        assert!(runners.runner_3rd.is_none());
    }

    #[test]
    fn after_wild_pitch_moves_batter_to_first_on_walk() {
        let mut runners = runners(
            Some(runner(8.0)),
            Some(runner(7.0)),
            Some(runner(7.1)),
            None,
        );

        let runs_scored = runners.after_wild_pitch(true);

        assert_eq!(runs_scored, 0);
        assert!(runners.batter_runner.is_none());
        assert!(runners.runner_1st.is_some());
        assert!(runners.runner_2nd.is_some());
        assert!(runners.runner_3rd.is_some());
    }

    #[test]
    fn after_ground_rule_double_scores_two_forces_batter_to_second_and_first_to_third() {
        let mut runners = runners(
            Some(runner(8.0)),
            Some(runner(7.0)),
            Some(runner(7.1)),
            Some(runner(7.2)),
        );

        let runs_scored = runners.after_ground_rule_double();

        assert_eq!(runs_scored, 2);
        assert!(runners.batter_runner.is_none());
        assert!(runners.runner_1st.is_none());
        assert!(runners.runner_2nd.is_some());
        assert!(runners.runner_3rd.is_some());
    }

    #[test]
    fn after_ground_rule_double_scores_none_with_only_batter_runner() {
        let mut runners = runners(Some(runner(8.0)), None, None, None);

        let runs_scored = runners.after_ground_rule_double();

        assert_eq!(runs_scored, 0);
        assert!(runners.batter_runner.is_none());
        assert!(runners.runner_1st.is_none());
        assert!(runners.runner_2nd.is_some());
        assert!(runners.runner_3rd.is_none());
    }

    #[test]
    fn after_infield_grounder_safe_at_first_records_single_and_forced_advances() {
        let runners = runners(
            Some(runner(8.0)),
            Some(runner(7.0)),
            Some(runner(7.0)),
            Some(runner(7.0)),
        );
        let batter_time = runners
            .batter_runner_time_to(Base::First, true, RL::Left)
            .unwrap();

        let result = runners
            .after_infield_grounder(
                &defense_result(Base::First, PlayType::ForcePlay, 1.0, batter_time + 0.01),
                RL::Left,
            )
            .unwrap();

        assert_eq!(result.ruling, Ruling::Safe);
        assert_eq!(result.batting_result, BattingResult::Single);
        assert_eq!(result.runs_scored, 1);
        assert!(result.unsaved_runners.runner_1st.is_some());
        assert!(result.unsaved_runners.runner_2nd.is_some());
        assert!(result.unsaved_runners.runner_3rd.is_some());
    }

    #[test]
    fn after_infield_grounder_out_at_home_keeps_force_advances_without_scoring() {
        let runners = runners(
            Some(runner(8.0)),
            Some(runner(7.0)),
            Some(runner(7.0)),
            Some(runner(7.0)),
        );
        let runner_time = runners.total_runner_time(Base::Third, Base::Home).unwrap();

        let result = runners
            .after_infield_grounder(
                &defense_result(Base::Home, PlayType::ForcePlay, 1.0, runner_time - 0.01),
                RL::Left,
            )
            .unwrap();

        assert_eq!(result.ruling, Ruling::Out);
        assert_eq!(result.batting_result, BattingResult::Out);
        assert_eq!(result.runs_scored, 0);
        assert!(result.unsaved_runners.runner_1st.is_some());
        assert!(result.unsaved_runners.runner_2nd.is_some());
        assert!(result.unsaved_runners.runner_3rd.is_some());
    }

    #[test]
    fn outfield_planning_holds_at_first_during_second_base_acceleration_gap() {
        for side in [RL::Left, RL::Right] {
            let runners = runners(Some(runner(8.0)), None, None, None);
            let no_lag = runners
                .batter_runner_time_to(Base::Second, false, side)
                .unwrap();
            let with_lag = runners
                .batter_runner_time_to(Base::Second, true, side)
                .unwrap();
            for time in [(no_lag + with_lag) / 2.0, with_lag] {
                let result = runners
                    .after_outfield_hit(
                        &defense_result(Base::Second, PlayType::TouchPlay, 2.0, time),
                        side,
                    )
                    .unwrap();
                assert_eq!(result.batting_result, BattingResult::Single);
                assert_eq!(result.ruling, Ruling::Safe);
                assert!(result.unsaved_runners.runner_1st.is_some());
                assert!(result.unsaved_runners.runner_2nd.is_none());
            }
            let result = runners
                .after_outfield_hit(
                    &defense_result(Base::Second, PlayType::TouchPlay, 2.0, with_lag + 0.01),
                    side,
                )
                .unwrap();
            assert_eq!(result.batting_result, BattingResult::Double);
            assert_eq!(result.ruling, Ruling::Safe);
            assert!(result.unsaved_runners.runner_2nd.is_some());
        }
    }

    #[test]
    fn outfield_planning_holds_at_second_during_third_base_acceleration_gap() {
        let runners = runners(Some(runner(8.0)), Some(runner(7.0)), None, None);
        let no_lag = runners
            .batter_runner_time_to(Base::Third, false, RL::Left)
            .unwrap();
        let with_lag = runners
            .batter_runner_time_to(Base::Third, true, RL::Left)
            .unwrap();
        let result = runners
            .after_outfield_hit(
                &defense_result(
                    Base::Third,
                    PlayType::TouchPlay,
                    2.0,
                    (no_lag + with_lag) / 2.0,
                ),
                RL::Left,
            )
            .unwrap();
        assert_eq!(result.batting_result, BattingResult::Double);
        assert!(result.unsaved_runners.runner_2nd.is_some());
        let result = runners
            .after_outfield_hit(
                &defense_result(Base::Third, PlayType::TouchPlay, 2.0, with_lag + 0.01),
                RL::Left,
            )
            .unwrap();
        assert_eq!(result.batting_result, BattingResult::Triple);
        assert_eq!(result.ruling, Ruling::Safe);
        assert!(result.unsaved_runners.runner_3rd.is_some());
    }

    #[test]
    fn after_outfield_hit_late_fielding_attempts_double_and_scores_existing_runners() {
        let runners = runners(
            Some(runner(8.0)),
            Some(runner(7.0)),
            Some(runner(7.0)),
            Some(runner(7.0)),
        );
        let batter_to_first_without_lag = runners
            .batter_runner_time_to(Base::First, false, RL::Left)
            .unwrap();
        let batter_to_second = runners
            .batter_runner_time_to(Base::Second, true, RL::Left)
            .unwrap();

        let result = runners
            .after_outfield_hit(
                &defense_result(
                    Base::Second,
                    PlayType::TouchPlay,
                    batter_to_first_without_lag + 0.01,
                    batter_to_second + 0.01,
                ),
                RL::Left,
            )
            .unwrap();

        assert_eq!(result.ruling, Ruling::Safe);
        assert_eq!(result.batting_result, BattingResult::Double);
        assert_eq!(result.runs_scored, 3);
        assert!(result.unsaved_runners.runner_1st.is_none());
        assert!(result.unsaved_runners.runner_2nd.is_some());
        assert!(result.unsaved_runners.runner_3rd.is_none());
    }

    #[test]
    fn after_outfield_hit_batter_out_still_scores_existing_runner_from_third() {
        let runners = runners(
            Some(runner(8.0)),
            Some(runner(7.0)),
            None,
            Some(runner(7.0)),
        );
        let batter_to_first_without_lag = runners
            .batter_runner_time_to(Base::First, false, RL::Left)
            .unwrap();
        let batter_to_first = runners
            .batter_runner_time_to(Base::First, true, RL::Left)
            .unwrap();

        let result = runners
            .after_outfield_hit(
                &defense_result(
                    Base::First,
                    PlayType::ForcePlay,
                    batter_to_first_without_lag - 0.01,
                    batter_to_first - 0.01,
                ),
                RL::Left,
            )
            .unwrap();

        assert_eq!(result.ruling, Ruling::Out);
        assert_eq!(result.batting_result, BattingResult::Out);
        assert_eq!(result.runs_scored, 1);
        assert!(result.unsaved_runners.runner_1st.is_none());
        assert!(result.unsaved_runners.runner_2nd.is_some());
        assert!(result.unsaved_runners.runner_3rd.is_none());
    }

    #[test]
    fn after_tagup_safe_at_home_scores_and_holds_other_runners() {
        let runners = runners(
            Some(runner(8.0)),
            Some(runner(7.0)),
            Some(runner(7.0)),
            Some(runner(7.0)),
        );
        let runner_time = runners.total_runner_time(Base::Third, Base::Home).unwrap();

        let result = runners
            .after_tagup(&defense_result(
                Base::Home,
                PlayType::TouchPlay,
                1.0,
                runner_time + 0.01,
            ))
            .unwrap();

        assert_eq!(result.ruling, Ruling::Safe);
        assert_eq!(result.batting_result, BattingResult::Out);
        assert_eq!(result.runs_scored, 1);
        assert!(result.unsaved_runners.runner_1st.is_some());
        assert!(result.unsaved_runners.runner_2nd.is_some());
        assert!(result.unsaved_runners.runner_3rd.is_none());
    }

    #[test]
    fn after_double_play_removes_runner_when_second_throw_wins() {
        let runners = runners(Some(runner(8.0)), Some(runner(7.0)), None, None);
        let previous_unsaved = RunnersUnsaved {
            runner_1st: None,
            runner_2nd: Some(runner(7.0)),
            runner_3rd: None,
        };
        let runner_time = runners
            .total_runner_time(Base::First, Base::Second)
            .unwrap();

        let mut first = runner_advance_result(BattingResult::Out, previous_unsaved);
        first.ruling = Ruling::Out;
        first.defense_time = 1.0;
        let result = runners
            .after_double_play(
                &double_play_result(Base::Second, runner_time - 1.0 - TOUCH_PENALTY_TIME - 0.01),
                &first,
                RL::Left,
            )
            .unwrap();

        assert_eq!(result.ruling, Ruling::Out);
        assert_eq!(result.play_type, PlayType::TouchPlay);
        assert!((result.defense_time - (runner_time - 0.01)).abs() < 1e-10);
        assert_eq!(result.batting_result, BattingResult::DoublePlay);
        assert!(result.unsaved_runners.runner_2nd.is_none());
    }

    #[test]
    fn after_double_play_keeps_previous_batting_result_when_second_throw_loses() {
        let runners = runners(Some(runner(8.0)), Some(runner(7.0)), None, None);
        let previous_unsaved = RunnersUnsaved {
            runner_1st: runners.batter_runner,
            ..Default::default()
        };
        let mut previous_result = runner_advance_result(BattingResult::Out, previous_unsaved);
        previous_result.defense_time = 1.0;
        previous_result.throw_target_base = Base::Second;
        previous_result.ruling = Ruling::Out;
        let runner_time = runners
            .batter_runner_time_to(Base::First, true, RL::Left)
            .unwrap();

        let result = runners
            .after_double_play(
                &double_play_result(Base::First, runner_time - 0.99),
                &previous_result,
                RL::Left,
            )
            .unwrap();

        assert_eq!(result.ruling, Ruling::Safe);
        assert_eq!(result.batting_result, BattingResult::FieldersChoice);
        assert!(result.unsaved_runners.runner_1st.is_some());
    }

    #[test]
    fn after_double_play_records_a_groundout_when_only_the_relay_retires_the_batter() {
        let runners = runners(Some(runner(7.0)), Some(runner(8.0)), None, None);
        let mut first = runner_advance_result(
            BattingResult::FieldersChoice,
            RunnersUnsaved {
                runner_1st: runners.batter_runner,
                runner_2nd: runners.runner_1st,
                ..Default::default()
            },
        );
        first.throw_target_base = Base::Second;
        first.defense_time = 3.0;
        let result = runners
            .after_double_play(&double_play_result(Base::First, 1.0), &first, RL::Left)
            .unwrap();
        assert_eq!(result.ruling, Ruling::Out);
        assert_eq!(result.batting_result, BattingResult::Out);
        assert!(result.unsaved_runners.runner_1st.is_none());
        assert!(result.unsaved_runners.runner_2nd.is_some());
    }

    #[test]
    fn after_double_play_rejects_home_target() {
        let runners = runners(Some(runner(8.0)), None, None, None);

        assert!(matches!(
            runners.after_double_play(
                &double_play_result(Base::Home, 1.0),
                &runner_advance_result(BattingResult::Out, RunnersUnsaved::default()),
                RL::Left
            ),
            Err(GameError::DoublePlayTargetBase)
        ));
    }

    #[test]
    fn breaking_with_pitch_helps_advance_and_exposes_the_runner_on_a_catch() {
        let mut runners = RunnersOnBase {
            runner_1st: Some(runner_with_lead(8.0, 4.0)),
            ..Default::default()
        };
        let ordinary_advance = runners.total_runner_time(Base::First, Base::Third).unwrap();
        let ordinary_return = runners.liner_retouch_time(Base::First, 0.5).unwrap();
        runners.hit_and_run_head_start = 0.5;
        let advance = runners.total_runner_time(Base::First, Base::Third).unwrap();
        let retouch = runners.liner_retouch_time(Base::First, 0.5).unwrap();
        assert!((ordinary_advance - advance - 0.5).abs() < EPSILON);
        assert!((retouch - ordinary_return - 0.75).abs() < EPSILON);
    }

    #[test]
    fn longer_second_base_lead_helps_advances_and_delays_return() {
        let runner = runner_with_lead(8.0, 4.0);
        let runners = RunnersOnBase {
            runner_1st: Some(runner),
            runner_2nd: Some(runner),
            runner_3rd: Some(runner),
            ..Default::default()
        };
        let lead_time = 0.5 / runner.skills.speed;
        let from_first = runners.total_runner_time(Base::First, Base::Second).unwrap();
        let from_second = runners.total_runner_time(Base::Second, Base::Third).unwrap();
        let from_third = runners.total_runner_time(Base::Third, Base::Home).unwrap();
        assert!((from_first - from_second - lead_time).abs() < EPSILON);
        assert_eq!(from_first, from_third);

        let second_to_home = runners.total_runner_time(Base::Second, Base::Home).unwrap();
        let first_to_third = runners.total_runner_time(Base::First, Base::Third).unwrap();
        assert!((first_to_third - second_to_home - lead_time).abs() < EPSILON);

        let before_lead_bonus = from_third + runner.skills.start_reaction;
        let tag_time = before_lead_bonus - lead_time / 2.0;
        let result = runners
            .steal_result(Base::Third, Some(tag_time), 0.0, RL::Right)
            .unwrap();
        assert_eq!(result.ruling, Ruling::Safe);
        assert!((before_lead_bonus - result.runner_time - lead_time).abs() < EPSILON);

        let tagup = runners
            .after_tagup(&defense_result(Base::Third, PlayType::TouchPlay, 1.0, from_first))
            .unwrap();
        assert_eq!(tagup.runner_time, from_first);

        let return_from_first = runners.liner_retouch_time(Base::First, 0.4).unwrap();
        let return_from_second = runners.liner_retouch_time(Base::Second, 0.4).unwrap();
        assert!((return_from_second - return_from_first - lead_time).abs() < EPSILON);
        assert_eq!(runners.runner_2nd.unwrap().skills.lead_distance, 4.0);
    }

    #[test]
    fn left_handed_pitcher_shortens_only_the_lead_from_first() {
        let runner = runner_with_lead(8.0, 4.0);
        let runners = RunnersOnBase {
            runner_1st: Some(runner),
            runner_2nd: Some(runner),
            runner_3rd: Some(runner),
            ..Default::default()
        };
        let time = |from, to, hand| {
            runners.steal_base_runner_time_against(from, to, hand).unwrap()
        };
        let right = time(Base::First, Base::Second, RL::Right);
        let left = time(Base::First, Base::Second, RL::Left);
        assert!((left - right - 0.5 / 8.0).abs() < EPSILON);
        let tag_time = Some((left + right) / 2.0);
        for (hand, ruling) in [(RL::Right, Ruling::Safe), (RL::Left, Ruling::Out)] {
            let result = runners.steal_result(Base::Second, tag_time, 0.0, hand).unwrap();
            assert_eq!(result.ruling, ruling);
        }
        for (from, to) in [(Base::Second, Base::Third), (Base::Third, Base::Home)] {
            assert_eq!(time(from, to, RL::Right), time(from, to, RL::Left));
        }
        // The saved lead is intact, and a short lead can only be reduced to zero.
        assert_eq!(runners.runner_1st.unwrap().skills.lead_distance, 4.0);
        let short = RunnersOnBase {
            runner_1st: Some(runner_with_lead(8.0, 0.25)),
            ..Default::default()
        };
        let short_time = |hand| {
            short.steal_base_runner_time_against(Base::First, Base::Second, hand).unwrap()
        };
        assert!((short_time(RL::Left) - short_time(RL::Right) - 0.25 / 8.0).abs() < EPSILON);
    }

    #[test]
    fn after_base_stealing_safe_to_second_moves_runner() {
        let mut runners = runners(None, Some(runner(7.0)), None, None);
        let runner_time = runners
            .total_runner_time(Base::First, Base::Second)
            .unwrap();

        let result = runners
            .after_base_stealing(steal_result(Base::Second, runner_time + 0.11), 0.0)
            .unwrap();

        assert_eq!(result.ruling, Ruling::Safe);
        assert!(runners.runner_1st.is_none());
        assert!(runners.runner_2nd.is_some());
    }

    #[test]
    fn after_base_stealing_out_to_third_removes_runner() {
        let mut runners = runners(None, None, Some(runner(7.0)), None);
        let runner_time = runners
            .total_runner_time(Base::Second, Base::Third)
            .unwrap();

        let result = runners
            .after_base_stealing(steal_result(Base::Third, runner_time - 0.01), 0.0)
            .unwrap();

        assert_eq!(result.ruling, Ruling::Out);
        assert!(runners.runner_2nd.is_none());
        assert!(runners.runner_3rd.is_none());
    }

    #[test]
    fn after_base_stealing_rejects_unsupported_target() {
        let mut runners = runners(None, Some(runner(7.0)), None, None);

        assert!(matches!(
            runners.after_base_stealing(steal_result(Base::Home, 1.0), 0.0),
            Err(GameError::StealTargetBase)
        ));
    }
}
