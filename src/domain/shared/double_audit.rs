//! Read-only snapshots before the batter tries to stretch a double into a triple.
use super::{player::RL, stadium::Base};
use crate::domain::resolver::fielding_resolver::{DefensePlayResult, PlayContext, ThrowPlan};
use serde::Serialize;
use std::cell::RefCell;

#[derive(Serialize)]
pub struct Decision {
    pub count_seq: u16,
    pub distance_m: f64,
    pub angle_deg: f64,
    pub field_sec: f64,
    pub decision_target: String,
    pub relay: bool,
    pub return_sec: f64,
    pub runner_second_sec: f64,
    pub decision_margin_sec: f64,
    pub required_margin_sec: f64,
    pub forecast_error_sec: f64,
    pub second_margin_sec: f64,
    pub initial_target: String,
    pub planned_base: u8,
    pub turn_sec: f64,
}

thread_local! {
    static ACTIVE: RefCell<Option<Vec<Decision>>> = const {RefCell::new(None)};
}

pub fn observe<T>(run: impl FnOnce() -> T) -> (T, Vec<Decision>) {
    struct Restore(Option<Vec<Decision>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            ACTIVE.set(self.0.take());
        }
    }
    let _restore = Restore(ACTIVE.replace(Some(Vec::new())));
    let result = run();
    (result, ACTIVE.take().unwrap())
}

pub(crate) fn record(
    count: Option<u16>,
    ctx: &PlayContext,
    side: RL,
    normal: &DefensePlayResult,
    second_clock: f64,
    legs: ThrowPlan,
    chosen: &DefensePlayResult,
) {
    let Some(count_seq) = count else { return };
    if ctx.fielded_ball.is_fly_catch {
        return;
    }
    ACTIVE.with_borrow_mut(|active| {
        let Some(rows) = active else { return };
        let (Ok(second), Ok(third)) = (
            ctx.runners.batter_runner_time_to(Base::Second, true, side),
            ctx.runners.batter_runner_time_to(Base::Third, true, side),
        ) else {
            return;
        };
        let pickup = ctx.fielded_ball.catch_position;
        let (required_margin_sec, forecast_error_sec) =
            crate::domain::resolver::second_decision::forecast();
        rows.push(Decision {
            required_margin_sec,
            forecast_error_sec,
            count_seq,
            distance_m: pickup.distance,
            angle_deg: pickup.angle,
            field_sec: normal.time_to_field,
            decision_target: normal.throw_target_base.as_ref().into(),
            relay: legs[1].is_some(),
            return_sec: normal.defense_time - normal.time_to_field,
            runner_second_sec: second,
            decision_margin_sec: normal.defense_time - second,
            second_margin_sec: second_clock - second,
            initial_target: chosen.throw_target_base.as_ref().into(),
            planned_base: if normal.defense_time > third {
                3
            } else if crate::domain::resolver::second_decision::take_second(
                normal.defense_time,
                second,
            ) {
                2
            } else {
                1
            },
            turn_sec: legs[0].map_or(0., |leg| {
                leg.thrower_prep_sec - ctx.try_catch_fielder.info.prep_time
            }),
        });
    });
}
