//! Capture the deterministic unfielded flight and live outfield alignment at contact.

use super::{GameState, PlayerGameBattingMetrics};
use crate::domain::{
    resolver::{
        batting_resolver::{FairFenceEvent, reconstruct_fence_flight},
        fielding_physics::{AirCatchProbeDiagnostics, probe_integrated_airborne_catches},
    },
    shared::{
        ball::{BattedBall, OutboundResult},
        player::Position,
    },
    util::PolarPosition,
};
use serde::Serialize;
use std::cell::RefCell;

pub const UPPER_ANGLE_MIN_DEG: f64 = 20.0;
pub const UPPER_ANGLE_MAX_DEG: f64 = 35.0;
pub const NEAR_FENCE_BOUNCE_GAP_M: f64 = 12.0;

#[derive(Serialize)]
pub struct FencePlayOutfielder {
    pub id: i64,
    pub position: Position,
    pub starting_position: PolarPosition,
    pub reach_height_m: f64,
    pub running_speed_ms: f64,
    pub prep_time_sec: f64,
    pub required_margin_sec: f64,
    pub integrated_air_probe: AirCatchProbeDiagnostics,
}

#[derive(Serialize)]
pub struct FencePlayFlight {
    pub first_fence_event: Option<FairFenceEvent>,
    pub outfielders: Vec<FencePlayOutfielder>,
}

#[derive(Serialize)]
pub struct FencePlayAudit {
    pub count_seq: u16,
    pub batter_id: i64,
    pub first_bounce_fence_gap_m: Option<f64>,
    pub flight: Option<FencePlayFlight>,
}

thread_local! {
    static CAPTURE: RefCell<Option<Vec<FencePlayAudit>>> = const { RefCell::new(None) };
}

/// Record a synchronous simulation without changing its RNG stream or play selection.
pub fn with_fence_play_audit<T>(run: impl FnOnce() -> T) -> (T, Vec<FencePlayAudit>) {
    struct Restore(Option<Vec<FencePlayAudit>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            CAPTURE.replace(self.0.take());
        }
    }
    let _restore = Restore(CAPTURE.replace(Some(Vec::new())));
    let result = run();
    let plays = CAPTURE.take().expect("fence play audit is active");
    (result, plays)
}

pub(super) fn record(
    state: &GameState,
    batter_id: i64,
    ball: &BattedBall,
    metrics: &PlayerGameBattingMetrics,
) {
    if !CAPTURE.with_borrow(Option::is_some)
        || !(UPPER_ANGLE_MIN_DEG..UPPER_ANGLE_MAX_DEG).contains(&ball.launch_angle)
        || ball.outbound_result == OutboundResult::Foul
    {
        return;
    }

    let first_bounce_fence_gap_m = ball.first_bounce_position.and_then(|p| {
        state
            .stadium
            .fence_distance_at_angle(p.angle)
            .ok()
            .map(|distance| distance - p.distance)
    });
    if ball.outbound_result == OutboundResult::InField
        && ball.fence_impact_time.is_none()
        && !first_bounce_fence_gap_m.is_some_and(|gap| gap.abs() <= NEAR_FENCE_BOUNCE_GAP_M)
    {
        return;
    }

    let mut samples = Vec::new();
    let flight = if metrics.hla_model_version == Some(2) && metrics.final_hla_deg.is_finite() {
        reconstruct_fence_flight(ball, metrics.final_hla_deg, &state.stadium, |sample| {
            if !sample.after_bounce {
                samples.push(sample);
            }
        })
        .ok()
        .filter(|(replayed, _)| same_flight(ball, replayed))
        .map(|(_, events)| {
            let mut fielders = state.current_fielders();
            fielders.retain(|fielder| fielder.position.is_outfielder());
            let probes = probe_integrated_airborne_catches(ball, &samples, &fielders);
            FencePlayFlight {
                first_fence_event: events.first().copied(),
                outfielders: fielders
                    .into_iter()
                    .zip(probes)
                    .map(|(fielder, integrated_air_probe)| FencePlayOutfielder {
                        id: fielder.id,
                        position: fielder.position,
                        starting_position: fielder.polar_position,
                        reach_height_m: fielder.info.reach_height,
                        running_speed_ms: fielder.info.running_speed,
                        prep_time_sec: fielder.info.prep_time,
                        required_margin_sec: fielder.risk_tolerance.required_margin_sec(),
                        integrated_air_probe,
                    })
                    .collect(),
            }
        })
    } else {
        None
    };
    CAPTURE.with_borrow_mut(|slot| {
        slot.as_mut()
            .expect("fence play audit is active")
            .push(FencePlayAudit {
                count_seq: state.count_seq,
                batter_id,
                first_bounce_fence_gap_m,
                flight,
            });
    });
}

pub(super) fn same_flight(recorded: &BattedBall, replayed: &BattedBall) -> bool {
    recorded.outbound_result == replayed.outbound_result
        && recorded.final_position == replayed.final_position
        && recorded.total_time == replayed.total_time
        && recorded.max_height == replayed.max_height
        && recorded.first_bounce_position == replayed.first_bounce_position
        && recorded.first_bounce_time == replayed.first_bounce_time
        && recorded.fence_impact_position == replayed.fence_impact_position
        && recorded.fence_impact_time == replayed.fence_impact_time
}
