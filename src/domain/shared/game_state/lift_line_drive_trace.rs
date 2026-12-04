//! Trace low top-spun drives that swap between an out and a single.

use super::{ActiveFielder, GameState, fence_play_audit::same_flight, paired_contact::Play};
use crate::domain::util::PolarPosition;
use crate::domain::{
    resolver::{
        batting_resolver::{
            AirborneLiftTrial, GrounderFlightSample, reconstruct_fence_flight,
            replay_airborne_lift_with_observer,
        },
        fielding_physics::{AirCatchProbeDiagnostics, probe_integrated_airborne_catches},
        running_resolver::RunningEvent,
    },
    shared::{
        ball::BattedBall,
        game::BattingResult,
        game_stats::{PlayerGameFielding, PlayerGameRunning},
        player::Position,
        stadium::Base,
    },
};
use serde::Serialize;

#[derive(Serialize)]
pub struct AirOpportunity {
    pub fielder_id: i64,
    pub position: Position,
    pub starting_position: PolarPosition,
    pub best_margin_position: Option<PolarPosition>,
    pub margin_sec: f64,
    pub required_margin_sec: f64,
    pub met_risk_margin: bool,
    pub probe: AirCatchProbeDiagnostics,
}

#[derive(Serialize)]
pub struct LineDriveArm {
    pub batting_result: BattingResult,
    pub ball: BattedBall,
    pub trajectory_reproduced: bool,
    pub best_outfield_air: Option<AirOpportunity>,
    pub best_other_air: Option<AirOpportunity>,
    pub primary_fielding: Option<PlayerGameFielding>,
    pub throw_against_batter_at_first: Option<PlayerGameRunning>,
}

#[derive(Serialize)]
pub struct LineDriveTrace {
    pub count_seq: u16,
    pub pitcher_id: i64,
    pub horizontal_angle_deg: f64,
    pub current: LineDriveArm,
    pub published_strength: LineDriveArm,
}

fn best_air(
    fielders: &[ActiveFielder],
    probes: &[AirCatchProbeDiagnostics],
    samples: &[GrounderFlightSample],
    outfield: bool,
) -> Option<AirOpportunity> {
    fielders
        .iter()
        .zip(probes)
        .filter(|(f, _)| f.position.is_outfielder() == outfield)
        .filter_map(|(fielder, probe)| {
            let margin_sec = probe.max_margin_sec?;
            let required_margin_sec = fielder.risk_tolerance.required_margin_sec();
            Some(AirOpportunity {
                fielder_id: fielder.id,
                position: fielder.position,
                starting_position: fielder.polar_position,
                best_margin_position: probe.max_margin_time_sec.and_then(|time| {
                    samples
                        .iter()
                        .find(|s| s.time_sec == time)
                        .map(|s| s.position)
                }),
                margin_sec,
                required_margin_sec,
                met_risk_margin: probe.risk_ok_samples > 0,
                probe: *probe,
            })
        })
        .max_by(|a, b| {
            (a.margin_sec - a.required_margin_sec)
                .total_cmp(&(b.margin_sec - b.required_margin_sec))
        })
}

impl LineDriveArm {
    fn new(
        play: &Play,
        ball: BattedBall,
        batting_result: BattingResult,
        batter_id: i64,
        samples: Option<&[GrounderFlightSample]>,
        fielders: &[ActiveFielder],
    ) -> Self {
        let probes =
            samples.map(|flight| probe_integrated_airborne_catches(&ball, flight, fielders));
        let probe_group = |outfield| {
            samples
                .zip(probes.as_deref())
                .and_then(|(flight, probes)| best_air(fielders, probes, flight, outfield))
        };
        Self {
            batting_result,
            ball,
            trajectory_reproduced: probes.is_some(),
            best_outfield_air: probe_group(true),
            best_other_air: probe_group(false),
            primary_fielding: play.fielding,
            throw_against_batter_at_first: play
                .running
                .iter()
                .find(|r| {
                    r.event == RunningEvent::GrounderPlay
                        && r.throw_target_base == Base::First
                        && r.target_runner_id == Some(batter_id)
                })
                .copied(),
        }
    }
}

pub(super) fn compare(
    state: &GameState,
    pitcher_id: i64,
    batter_id: i64,
    current: BattedBall,
    hla_deg: f64,
    control: &Play,
    strength: &Play,
) -> Option<LineDriveTrace> {
    use BattingResult::{Out, Single};
    let before = control.batting_result?;
    let after = strength.batting_result?;
    if !matches!((before, after), (Out, Single) | (Single, Out)) {
        return None;
    }
    let variant = strength.ball?;
    let mut original_samples = Vec::new();
    let original_reproduced = reconstruct_fence_flight(&current, hla_deg, &state.stadium, |s| {
        if !s.after_bounce {
            original_samples.push(s);
        }
    })
    .is_ok_and(|(replay, _)| same_flight(&current, &replay));
    let mut variant_samples = Vec::new();
    let variant_reproduced = replay_airborne_lift_with_observer(
        &current,
        hla_deg,
        &state.stadium,
        AirborneLiftTrial::PublishedStrength,
        Some(|s: GrounderFlightSample| {
            if !s.after_bounce {
                variant_samples.push(s);
            }
        }),
    )
    .is_ok_and(|replay| same_flight(&variant, &replay));

    let fielders = state.current_fielders();
    Some(LineDriveTrace {
        count_seq: state.count_seq,
        pitcher_id,
        horizontal_angle_deg: hla_deg,
        current: LineDriveArm::new(
            control,
            current,
            before,
            batter_id,
            original_reproduced.then_some(&original_samples),
            &fielders,
        ),
        published_strength: LineDriveArm::new(
            strength,
            variant,
            after,
            batter_id,
            variant_reproduced.then_some(&variant_samples),
            &fielders,
        ),
    })
}
