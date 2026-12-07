//! Compare execution models or pitch locations when the batter knows the pitch.
use anyhow::Result;
use clap::Parser;
use saberbb::domain::{
    random_provider::RealRng,
    resolver::{
        batting_resolver::{
            CONTACT_LENGTH_LIMIT_M, SwingContactType, SwingExecutionError, SwingExecutionModel,
            calculate_batted_ball_with_metrics, calculate_swing_execution_error,
            calculate_vertical_contact_deflection, evaluate_swing_contact, launch_speed_terms,
            with_swing_execution_model,
        },
        pitching_resolver::{PitchDisplacement, StrikeZoneDimensions},
    },
    shared::{
        ball::{BallLocation, OutboundResult, PitchedBall},
        player::{BatterInfo, BatterType, PitchType, RL, ZoneAptitude},
        stadium::Stadium,
    },
    strategy::pitching_strategy::TargetZone,
    util::Vector3D,
};
use serde_json::json;
use std::collections::BTreeMap;

#[derive(Parser)]
struct Args {
    #[arg(long, default_value_t = 10_000, value_parser = clap::value_parser!(u32).range(1..))]
    swings: u32,
    #[arg(long, default_value_t = 42)]
    seed: u64,
    /// Compare pitch locations with paired swings and isolate the attack-angle adjustment.
    #[arg(long)]
    location_sweep: bool,
}

fn quantiles(mut values: Vec<f64>) -> Option<[f64; 3]> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    Some([0.50, 0.90, 0.99].map(|p| values[(p * (values.len() - 1) as f64).round() as usize]))
}

fn batter(bat_control: f64) -> BatterInfo {
    BatterInfo {
        batting_side: RL::Right,
        batter_type: BatterType::ClassicAnalyst,
        zone_aptitude: ZoneAptitude::Balanced,
        hot_zone_scale: 0.0,
        batting_eye: 0.0,
        swing_speed: 33.0,
        swing_power: 1.0,
        attack_angle: 10.0,
        bat_control,
        swing_timing: None,
        consistency: 0.0,
    }
}

const LOW_PITCH_LOSS_START_Y: f64 = -1.0 / 3.0;
const LOW_PITCH_LOSS_FULL_Y: f64 = -2.0;
const LOW_PITCH_SWING_TRANSFER_LOSSES: [f64; 3] = [0.05, 0.10, 0.15];

fn low_pitch_transfer_weight(y: f64) -> f64 {
    let depth = ((LOW_PITCH_LOSS_START_Y - y) / (LOW_PITCH_LOSS_START_Y - LOW_PITCH_LOSS_FULL_Y))
        .clamp(0.0, 1.0);
    depth * depth * (3.0 - 2.0 * depth)
}

const GROUND_CLEARANCE_LOOKBACK_MS: [u32; 4] = [0, 5, 10, 15];
const BARREL_RADIUS_M: f64 = 0.034;

#[derive(Clone, Copy, Default)]
struct GroundClearanceCounts {
    constrained_swings: u32,
    contacts: u32,
    solid_contacts: u32,
    launch_window_contacts: u32,
}

fn with_ground_clearance(
    mut error: SwingExecutionError,
    ball_height_m: f64,
    bat_speed_ms: f64,
    lookback_ms: u32,
) -> SwingExecutionError {
    // Approximate a straight path at the realized attack angle over the last
    // few milliseconds. The barrel tip cannot pass below the ground surface.
    let tip_drop_m =
        CONTACT_LENGTH_LIMIT_M * error.actual_bat_angle_deg.to_radians().sin().max(0.0);
    let upward_travel_m = bat_speed_ms
        * error.actual_attack_angle_deg.to_radians().sin().max(0.0)
        * f64::from(lookback_ms)
        / 1_000.0;
    let minimum_barrel_height_m = BARREL_RADIUS_M + tip_drop_m + upward_travel_m;
    // This trial has zero pitch-reading displacement. The vertical offset
    // is ball height minus barrel height, so raising the barrel caps it.
    error.additional_z_m = error
        .additional_z_m
        .min(ball_height_m - minimum_barrel_height_m);
    error
}

fn location_sweep(args: &Args) -> serde_json::Value {
    const SPEED_MS: f64 = 42.0;
    let locations = [
        ("center", 0.0, 0.0),
        ("side_edge", 0.9, 0.0),
        ("high_edge", 0.0, 0.9),
        ("low_loss_start", 0.0, LOW_PITCH_LOSS_START_Y),
        ("low_edge", 0.0, -0.9),
        ("low_corner", 0.9, -0.9),
        ("below_zone", 0.0, -1.6),
        ("well_below_zone", 0.0, -2.0),
        ("near_ground", 0.0, -2.15),
    ];
    let zone = StrikeZoneDimensions::default();
    let mut results = Vec::new();
    for bat_control in [0.0, 1.0, 2.0] {
        let batter = batter(bat_control);
        for (name, x, y) in locations {
            let row = with_swing_execution_model(SwingExecutionModel::Gaussian, || {
                let location = BallLocation { x, y };
                let displacement = PitchDisplacement::default();
                let mut execution_rng = RealRng::from_seed(args.seed);
                let mut contacts = 0;
                let mut solid = 0;
                let mut solid_launch_angles = Vec::new();
                let mut solid_angles_fixed_attack = Vec::new();
                let mut target = 0;
                let mut target_fixed_attack = 0;
                let transfer_losses = LOW_PITCH_SWING_TRANSFER_LOSSES
                    .map(|max_loss| low_pitch_transfer_weight(y) * max_loss);
                let mut target_reduced_transfer = [0_u32; LOW_PITCH_SWING_TRANSFER_LOSSES.len()];
                let ball_height_m = zone.center_height_m + y * zone.half_height_m;
                let mut clearance =
                    [GroundClearanceCounts::default(); GROUND_CLEARANCE_LOOKBACK_MS.len()];
                for index in 0..args.swings {
                    let outcome_seed = (args.seed ^ (1 << 63)).wrapping_add(u64::from(index));
                    let mut outcome_rng = RealRng::from_seed(outcome_seed);
                    let error =
                        calculate_swing_execution_error(&mut execution_rng, &batter, &location);
                    let contact =
                        evaluate_swing_contact(&mut outcome_rng, &batter, &displacement, &error);
                    for (counts, lookback_ms) in
                        clearance.iter_mut().zip(GROUND_CLEARANCE_LOOKBACK_MS)
                    {
                        let adjusted = with_ground_clearance(
                            error,
                            ball_height_m,
                            batter.swing_speed,
                            lookback_ms,
                        );
                        let changed = adjusted.additional_z_m != error.additional_z_m;
                        counts.constrained_swings += u32::from(changed);
                        let realized = if changed {
                            evaluate_swing_contact(
                                &mut RealRng::from_seed(outcome_seed),
                                &batter,
                                &displacement,
                                &adjusted,
                            )
                        } else {
                            contact.clone()
                        };
                        if realized.adjusted_contact_type == SwingContactType::SwungAndMiss {
                            continue;
                        }
                        counts.contacts += 1;
                        counts.solid_contacts += u32::from(
                            realized.adjusted_contact_type == SwingContactType::SolidContact,
                        );
                        let angle = realized.attack_angle_deg
                            + calculate_vertical_contact_deflection(realized.offset_z_m);
                        if (30.0..40.0).contains(&angle) {
                            let speed = launch_speed_terms(
                                SPEED_MS,
                                batter.swing_speed,
                                batter.swing_power,
                                realized.timing_impact_x_m,
                                realized.thickness_offset_m,
                                realized.length_offset_m,
                            )
                            .exit_speed_ms();
                            counts.launch_window_contacts +=
                                u32::from((45.0..50.0).contains(&speed));
                        }
                    }
                    if contact.adjusted_contact_type == SwingContactType::SwungAndMiss {
                        continue;
                    }
                    contacts += 1;
                    let deflection = calculate_vertical_contact_deflection(contact.offset_z_m);
                    let angle = contact.attack_angle_deg + deflection;
                    let fixed_attack_angle = batter.attack_angle + deflection;
                    if contact.adjusted_contact_type == SwingContactType::SolidContact {
                        solid += 1;
                        solid_launch_angles.push(angle);
                        solid_angles_fixed_attack.push(fixed_attack_angle);
                    }
                    let mut speed_terms = launch_speed_terms(
                        SPEED_MS,
                        batter.swing_speed,
                        batter.swing_power,
                        contact.timing_impact_x_m,
                        contact.thickness_offset_m,
                        contact.length_offset_m,
                    );
                    if (45.0..50.0).contains(&speed_terms.exit_speed_ms()) {
                        target += u32::from((30.0..40.0).contains(&angle));
                        target_fixed_attack +=
                            u32::from((30.0..40.0).contains(&fixed_attack_angle));
                    }
                    if (30.0..40.0).contains(&angle) {
                        let swing_term_ms = speed_terms.swing_term_ms;
                        for (count, loss) in target_reduced_transfer.iter_mut().zip(transfer_losses)
                        {
                            speed_terms.swing_term_ms = swing_term_ms * (1.0 - loss);
                            *count +=
                                u32::from((45.0..50.0).contains(&speed_terms.exit_speed_ms()));
                        }
                    }
                }
                json!({
                    "location": name,
                    "x": x,
                    "y": y,
                    "ball_height_m": ball_height_m,
                    "ground_clearance_trial": GROUND_CLEARANCE_LOOKBACK_MS.into_iter().zip(clearance)
                        .map(|(lookback_ms, counts)| json!({
                            "lookback_ms": lookback_ms,
                            "constrained_swings": counts.constrained_swings,
                            "contacts": counts.contacts,
                            "solid_contacts": counts.solid_contacts,
                            "launch_window_contacts": counts.launch_window_contacts,
                        })).collect::<Vec<_>>(),
                    "bat_control": bat_control,
                    "contacts": contacts,
                    "solid_contacts": solid,
                    "solid_launch_angle_deg": quantiles(solid_launch_angles),
                    "solid_launch_angle_fixed_attack_deg": quantiles(solid_angles_fixed_attack),
                    "launch_window_contacts": target,
                    "launch_window_contacts_fixed_attack": target_fixed_attack,
                    "low_pitch_transfer_trial": LOW_PITCH_SWING_TRANSFER_LOSSES
                        .into_iter().zip(transfer_losses).zip(target_reduced_transfer)
                        .map(|((max_swing_term_loss, applied_swing_term_loss), launch_window_contacts)| {
                            json!({ "max_swing_term_loss": max_swing_term_loss,
                                    "applied_swing_term_loss": applied_swing_term_loss,
                                    "launch_window_contacts": launch_window_contacts })
                        }).collect::<Vec<_>>(),
                })
            });
            results.push(row);
        }
    }
    json!({
        "seed": args.seed,
        "swings_per_row": args.swings,
        "pitch_type": "FourSeamFastball",
        "pitch_speed_ms": SPEED_MS,
        "execution_model": "gaussian",
        "pitch_read": "known location, speed and movement; zero initial displacement",
        "launch_window": {"exit_speed_ms": [45, 50], "vertical_angle_deg": [30, 40]},
        "fixed_attack": "The same realized contact and exit speed with attack angle fixed to the batter's center-pitch angle.",
        "ground_clearance_trial": {
            "barrel_radius_m": BARREL_RADIUS_M,
            "sweet_spot_to_tip_m": CONTACT_LENGTH_LIMIT_M,
            "definition": "Keep the barrel tip above ground over an approximate straight pre-contact path, adjusting the realized height before testing contact.",
        },
        "low_pitch_transfer_trial": {
            "start_y": LOW_PITCH_LOSS_START_Y,
            "full_loss_y": LOW_PITCH_LOSS_FULL_Y,
            "definition": "Smoothly reduce the swing contribution to exit speed from the onset to the full-loss height; retain the realized contact and attack angle.",
        },
        "quantiles": [0.50, 0.90, 0.99],
        "results": results,
    })
}

fn main() -> Result<()> {
    let args = Args::parse();
    if args.location_sweep {
        println!("{}", serde_json::to_string_pretty(&location_sweep(&args))?);
        return Ok(());
    }
    let center = BallLocation { x: 0.0, y: 0.0 };
    let pitch = PitchedBall {
        pitch_type: PitchType::FourSeamFastball,
        speed: 36.0,
        spin_rate: 2_000.0,
        spin_angle: 0.0,
        spin_efficiency: 0.95,
        release_point: Vector3D {
            x: 1.6,
            y: 16.74,
            z: 1.7,
        },
        flight_time: 0.46,
        aim_zone: TargetZone::Center,
        aim_location: center,
        actual_location: center,
    };
    let stadium = Stadium::default();
    let displacement = PitchDisplacement::default();
    let mut results = Vec::new();
    for bat_control in [0.0, 1.0, 2.0] {
        let batter = batter(bat_control);
        for (name, model) in [
            ("legacy", SwingExecutionModel::Legacy),
            ("gaussian", SwingExecutionModel::Gaussian),
            ("mixture", SwingExecutionModel::Mixture),
        ] {
            let row = with_swing_execution_model(model, || -> Result<_> {
                let mut execution_rng = RealRng::from_seed(args.seed);
                let mut outcomes = BTreeMap::<&str, u32>::new();
                let mut contact_types = BTreeMap::<&str, u32>::new();
                let (mut timing_ms, mut length_cm, mut thickness_cm) =
                    (Vec::new(), Vec::new(), Vec::new());
                let (mut launch_speed, mut launch_angle) = (Vec::new(), Vec::new());
                for index in 0..args.swings {
                    // Use the same outcome seed on each swing even if another arm missed.
                    let mut outcome_rng =
                        RealRng::from_seed((args.seed ^ (1 << 63)).wrapping_add(u64::from(index)));
                    let error =
                        calculate_swing_execution_error(&mut execution_rng, &batter, &center);
                    let contact =
                        evaluate_swing_contact(&mut outcome_rng, &batter, &displacement, &error);
                    timing_ms.push(1_000.0 * contact.timing_offset_sec.abs());
                    length_cm.push(100.0 * contact.length_offset_m);
                    thickness_cm.push(100.0 * contact.thickness_offset_m);
                    let kind = match contact.adjusted_contact_type {
                        SwingContactType::SolidContact => "solid",
                        SwingContactType::WeakContact => "weak",
                        SwingContactType::MarginalContact => "marginal",
                        SwingContactType::SwungAndMiss => "miss",
                        SwingContactType::Take => unreachable!("fixed-pitch trial forces a swing"),
                    };
                    *contact_types.entry(kind).or_default() += 1;
                    let outcome = if contact.adjusted_contact_type == SwingContactType::SwungAndMiss
                    {
                        "miss"
                    } else {
                        let (ball, _) = calculate_batted_ball_with_metrics(
                            &mut outcome_rng,
                            &batter,
                            pitch,
                            &contact,
                            &stadium,
                        )?;
                        launch_speed.push(ball.launch_speed);
                        launch_angle.push(ball.launch_angle);
                        if matches!(ball.outbound_result, OutboundResult::Foul) {
                            "foul"
                        } else {
                            "fair"
                        }
                    };
                    *outcomes.entry(outcome).or_default() += 1;
                }
                Ok(json!({
                    "model": name,
                    "bat_control": bat_control,
                    "outcomes": outcomes,
                    "contact_types": contact_types,
                    "absolute_timing_ms": quantiles(timing_ms),
                    "length_cm": quantiles(length_cm),
                    "thickness_cm": quantiles(thickness_cm),
                    "launch_speed_ms": quantiles(launch_speed),
                    "launch_angle_deg": quantiles(launch_angle),
                }))
            })?;
            results.push(row);
        }
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "seed": args.seed,
            "swings_per_row": args.swings,
            "pitch_speed_ms": pitch.speed,
            "quantiles": [0.50, 0.90, 0.99],
            "results": results,
        }))?
    );
    Ok(())
}
