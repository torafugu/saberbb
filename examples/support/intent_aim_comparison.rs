use super::{
    Args, Counts, GameSchedule, accumulate, batting_ability_sweep::is_power_window, derived_seed,
    bip_audit::is_bip, outfield_alignment::PULL_EDGE_DEG, simulate_game,
    single_profile::HARD_LINER_SPEED_MS,
};
use anyhow::{Context, Result, ensure};
use saberbb::domain::{
    game_service::{
        GAME_BATTING_EYE_REDUCTION,
        ScheduledGameSimulation,
    },
    random_provider::RealRng,
    resolver::{
        batting_resolver::{SwingContactType, with_bat_control_correction_trial},
        pitching_resolver::{
            DEFAULT_PITCH_TIMING_OBSERVATION_NOISE_FLOOR_MM, pitch_timing_observation_sigma_m,
        },
    },
    shared::{
        ball::{BattedBall, OutboundResult, TrajectoryType},
        game::{BattingResult, GameResult},
        game_state::{
            DoubleFenceObservation, IntentAimOffsets, IntentAimPlay, IntentAimSwing,
            LineDriveAttackTimingTrial, PitchBatTimingTrial, PitchTimingTrial, SwingReplay,
            SwingTimingCompressionTrial, with_attack_angle_audit,
            BatControlAxesTrial, with_bat_control_audit, with_bat_control_axes_audit, with_contact_approach_audit,
            with_contact_first_speed_audit,
            with_contact_length_audit, with_downward_timing_height_audit, with_intent_aim_audit,
            with_intent_aim_trial, with_line_drive_attack_timing_audit,
            with_pitch_bat_timing_audit, with_pitch_timing_audit, with_predicted_contact_correction_audit,
            with_swing_timing_compression_audit, with_two_strike_bat_control_correction_audit,
        },
    },
    strategy::batting_strategy::{BattedBallIntent, BattingStrategySettings},
    util::compress_centered_ability,
};
use saberbb::repositories::game_repository::SqlGameRepository;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[path = "intent_aim_infield.rs"]
mod intent_aim_infield;
use intent_aim_infield::InfieldCounts;

#[path = "contact_approach_quality.rs"]
mod contact_approach_quality;
use contact_approach_quality::ContactApproachQuality;

#[path = "two_strike_approach.rs"]
mod two_strike_approach;
use two_strike_approach::TwoStrikeApproach;

#[path = "contact_protection.rs"]
mod contact_protection;
use contact_protection::ContactProtection;

#[path = "contact_launch_profile.rs"]
mod contact_launch_profile;
use contact_launch_profile::ContactLaunchProfile;

#[path = "pitch_spin_impact.rs"]
mod pitch_spin_impact;
use pitch_spin_impact::PitchSpinImpact;

#[path = "timing_vertical_alignment.rs"]
mod timing_vertical_alignment;
use timing_vertical_alignment::TimingVerticalAlignment;

#[path = "timing_thickness_crossings.rs"]
mod timing_thickness_crossings;
use timing_thickness_crossings::TimingThicknessCrossings;

#[path = "high_vla_reachability.rs"]
mod high_vla_reachability;
use high_vla_reachability::{HIGH_VLA_DEG, HighVlaReachability};

#[path = "predicted_contact_correction.rs"]
mod predicted_contact_correction;
use predicted_contact_correction::PredictedContactCorrectionCounts;

fn arms(args: &Args) -> Vec<(&'static str, IntentAimOffsets)> {
    let baseline = IntentAimOffsets::default();
    let alternative = IntentAimOffsets {
        contact_first_mm: i32::from(args.contact_first_aim_mm.unwrap_or(8)),
        line_drive_mm: i32::from(args.line_drive_aim_mm.unwrap_or(32)),
    };
    let mut arms = vec![("baseline", baseline)];
    if baseline.contact_first_mm != alternative.contact_first_mm {
        arms.push((
            "contact_first_only",
            IntentAimOffsets {
                contact_first_mm: alternative.contact_first_mm,
                ..baseline
            },
        ));
    }
    if baseline.line_drive_mm != alternative.line_drive_mm {
        arms.push((
            "line_drive_only",
            IntentAimOffsets {
                line_drive_mm: alternative.line_drive_mm,
                ..baseline
            },
        ));
    }
    if arms.len() == 3 {
        arms.push(("both", alternative));
    }
    arms
}

const FAIR_ANGLE_BANDS: [&str; 5] = ["below_5", "5_to_10", "10_to_20", "20_to_40", "at_least_40"];

fn fair_angle_band(angle: f64) -> &'static str {
    FAIR_ANGLE_BANDS[if angle < 5.0 {
        0
    } else if angle < 10.0 {
        1
    } else if angle < 20.0 {
        2
    } else if angle < 40.0 {
        3
    } else {
        4
    }]
}

fn target_single(play: SwingReplay) -> bool {
    play.outcome == Some(BattingResult::Single)
        && play
            .flight
            .is_some_and(|(_, _, angle)| (5.0..10.0).contains(&angle))
}

const HARD_LOW: &str = "hard_fair_0_to_10_deg";
const SWING_BANDS: &[&str] = &[
    "whiff",
    "foul",
    HARD_LOW,
    "hard_fair_10_to_20_deg",
    "hard_fair_20_to_30_deg",
    "hard_fair_30_to_40_deg",
    "hard_fair_at_least_40_deg",
    "other_fair",
];

fn swing_band(play: SwingReplay) -> &'static str {
    let Some((outbound, ev, angle)) = play.flight else {
        return "whiff";
    };
    if outbound == OutboundResult::Foul || play.outcome == Some(BattingResult::Foul) {
        return "foul";
    }
    if ev < 45.0 || angle < 0.0 {
        return "other_fair";
    }
    if angle < 10.0 {
        HARD_LOW
    } else if angle < 20.0 {
        "hard_fair_10_to_20_deg"
    } else if angle < 30.0 {
        "hard_fair_20_to_30_deg"
    } else if angle < 40.0 {
        "hard_fair_30_to_40_deg"
    } else {
        "hard_fair_at_least_40_deg"
    }
}

#[derive(Default, serde::Serialize)]
struct DoubleFenceCounts {
    doubles: u64,
    launch_angle_deg: BTreeMap<&'static str, u64>,
    airborne_wall_shortfall_m: BTreeMap<&'static str, u64>,
    projected_first_bounce_fence_gap_m: BTreeMap<&'static str, u64>,
    pickup_fence_gap_m: BTreeMap<&'static str, u64>,
}

impl DoubleFenceCounts {
    fn observe(&mut self, observation: DoubleFenceObservation, angle: f64) {
        self.doubles += 1;
        *self
            .launch_angle_deg
            .entry(fair_angle_band(angle))
            .or_default() += 1;
        if let Some(shortfall) = observation.airborne_wall_shortfall_m {
            let band = if shortfall < 0.25 {
                "below_0_25"
            } else if shortfall < 0.5 {
                "0_25_to_0_5"
            } else if shortfall < 1.0 {
                "0_5_to_1"
            } else {
                "at_least_1"
            };
            *self.airborne_wall_shortfall_m.entry(band).or_default() += 1;
        }
        for (gap, histogram) in [
            (
                observation.first_bounce_fence_gap_m,
                &mut self.projected_first_bounce_fence_gap_m,
            ),
            (observation.pickup_fence_gap_m, &mut self.pickup_fence_gap_m),
        ] {
            if let Some(gap) = gap {
                let band = if gap < 0.0 {
                    "beyond_fence"
                } else if gap < 5.0 {
                    "0_to_5"
                } else if gap < 10.0 {
                    "5_to_10"
                } else if gap < 20.0 {
                    "10_to_20"
                } else if gap < 40.0 {
                    "20_to_40"
                } else {
                    "at_least_40"
                };
                *histogram.entry(band).or_default() += 1;
            }
        }
    }
}

fn outcome_stage(play: SwingReplay) -> &'static str {
    match play.flight {
        None => "whiff",
        Some((OutboundResult::Foul, _, _)) => "foul",
        Some(_) => match play.outcome {
            Some(BattingResult::Foul) => "foul",
            Some(
                BattingResult::Single
                | BattingResult::Double
                | BattingResult::Triple
                | BattingResult::HomeRun,
            ) => "fair_hit",
            Some(_) => "fair_non_hit",
            None => "fair_unresolved",
        },
    }
}

fn paired_hit_outcome(play: SwingReplay) -> &'static str {
    match play.outcome {
        Some(BattingResult::Single) => "single",
        Some(BattingResult::Double) => "double",
        Some(BattingResult::Triple) => "triple",
        Some(BattingResult::HomeRun) => "home_run",
        Some(BattingResult::Out | BattingResult::DoublePlay) => "out",
        Some(BattingResult::FieldersChoice) => "fielders_choice",
        Some(BattingResult::ReachedOnError) => "reached_on_error",
        _ => outcome_stage(play),
    }
}

#[derive(Default)]
struct SwingCounts {
    swings: u64,
    contact_types: BTreeMap<String, u64>,
    outcome_stages: BTreeMap<&'static str, u64>,
    bands: BTreeMap<&'static str, u64>,
    transitions: BTreeMap<&'static str, BTreeMap<&'static str, u64>>,
    low_single_transitions: BTreeMap<String, u64>,
    target_single_destinations: BTreeMap<String, BTreeMap<&'static str, u64>>,
    fair_launch_angles: BTreeMap<&'static str, u64>,
    hard_low_singles: u64,
    singles_5_to_10_deg: u64,
    doubles: u64,
    double_fence: BTreeMap<&'static str, DoubleFenceCounts>,
    triples: u64,
    singles: u64,
    home_runs: u64,
    no_batting_result: u64,
    infield: InfieldCounts,
    baseline_fair_retention_by_angle: BTreeMap<&'static str, BTreeMap<u8, u64>>,
    hard_fair_5_to_10_deg: u64,
    retention_launches: u64,
    retention_at_least_80_pct: u64,
    retention_at_least_95_pct: u64,
    outfield_direct_outs: u64,
}

impl SwingCounts {
    fn observe(&mut self, baseline: IntentAimPlay, play: IntentAimPlay) {
        self.infield.observe(baseline, play);
        let (baseline, play) = (baseline.batting, play.batting);
        let destination = match play.flight {
            None => "no_launch",
            Some((OutboundResult::Foul, _, _)) => "foul_flight",
            Some((_, speed, angle)) => {
                let angle_band = fair_angle_band(angle);
                *self.fair_launch_angles.entry(angle_band).or_default() += 1;
                self.hard_fair_5_to_10_deg +=
                    u64::from(speed >= 45.0 && (5.0..10.0).contains(&angle));
                angle_band
            }
        };
        if target_single(baseline) {
            let result = play
                .outcome
                .as_ref()
                .map_or("NoBattingResult", AsRef::as_ref);
            *self
                .target_single_destinations
                .entry(result.to_owned())
                .or_default()
                .entry(destination)
                .or_default() += 1;
        }
        if let Some((outbound, _, angle)) = baseline.flight
            && outbound != OutboundResult::Foul
            && let Some(retention) = play.exit_speed_retention
        {
            let bin = ((retention * 20.0).floor() as u8).min(19) * 5;
            *self
                .baseline_fair_retention_by_angle
                .entry(fair_angle_band(angle))
                .or_default()
                .entry(bin)
                .or_default() += 1;
        }
        let source = swing_band(baseline);
        let band = swing_band(play);
        self.swings += 1;
        *self
            .contact_types
            .entry(play.contact_type.as_ref().to_owned())
            .or_default() += 1;
        *self.outcome_stages.entry(outcome_stage(play)).or_default() += 1;
        *self.bands.entry(band).or_default() += 1;
        *self
            .transitions
            .entry(source)
            .or_default()
            .entry(band)
            .or_default() += 1;
        self.singles += u64::from(play.outcome == Some(BattingResult::Single));
        self.singles_5_to_10_deg += u64::from(target_single(play));
        if let Some(retention) = play.exit_speed_retention {
            self.retention_launches += 1;
            self.retention_at_least_80_pct += u64::from(retention >= 0.80);
            self.retention_at_least_95_pct += u64::from(retention >= 0.95);
        }
        self.outfield_direct_outs += u64::from(play.outfield_direct_out);
        self.doubles += u64::from(play.outcome == Some(BattingResult::Double));
        if let (Some(observation), Some((_, _, angle))) = (play.double_fence, play.flight) {
            self.double_fence
                .entry(observation.category)
                .or_default()
                .observe(observation, angle);
        }
        self.triples += u64::from(play.outcome == Some(BattingResult::Triple));
        self.home_runs += u64::from(play.outcome == Some(BattingResult::HomeRun));
        self.hard_low_singles +=
            u64::from(band == HARD_LOW && play.outcome == Some(BattingResult::Single));
        self.no_batting_result += u64::from(play.outcome.is_none());
        if source == HARD_LOW && baseline.outcome == Some(BattingResult::Single) {
            let result = play
                .outcome
                .as_ref()
                .map_or("NoBattingResult", AsRef::as_ref);
            *self
                .low_single_transitions
                .entry(format!("{band}:{result}"))
                .or_default() += 1;
        }
    }

    fn report(&self) -> Value {
        let rate = |count| (self.swings > 0).then(|| count as f64 / self.swings as f64);
        let bands: BTreeMap<_, _> = SWING_BANDS
            .iter()
            .map(|&band| {
                let n = self.bands.get(band).copied().unwrap_or_default();
                (band, json!({"swings":n,"per_swing":rate(n)}))
            })
            .collect();
        let fair_launches: u64 = self.fair_launch_angles.values().sum();
        let fair_angles: BTreeMap<_, _> = FAIR_ANGLE_BANDS
            .iter()
            .map(|&band| {
                let count = self
                    .fair_launch_angles
                    .get(band)
                    .copied()
                    .unwrap_or_default();
                let share = (fair_launches > 0).then(|| count as f64 / fair_launches as f64);
                (band, json!({"launches":count,"share_of_fair":share}))
            })
            .collect();
        let fair_hits = self
            .outcome_stages
            .get("fair_hit")
            .copied()
            .unwrap_or_default();
        let fair_non_hits = self
            .outcome_stages
            .get("fair_non_hit")
            .copied()
            .unwrap_or_default();
        let resolved_fair = fair_hits + fair_non_hits;
        let mut report = json!({
            "swings": self.swings, "by_swing_band": bands,
            "adjusted_contact_type_counts": self.contact_types,
            "outcome_stages": self.outcome_stages,
            "resolved_fair_swings": resolved_fair,
            "hits_per_resolved_fair_swing": (resolved_fair > 0).then(|| fair_hits as f64 / resolved_fair as f64),
            "baseline_to_trial_swing_bands": self.transitions,
            "baseline_hard_low_single_destinations": self.low_single_transitions,
            "baseline_5_to_10_deg_single_destinations": self.target_single_destinations,
            "fair_launches": fair_launches,
            "fair_launch_angle_distribution": fair_angles,
            "singles": self.singles, "singles_per_swing": rate(self.singles),
            "singles_5_to_10_deg": self.singles_5_to_10_deg,
            "singles_5_to_10_deg_per_swing": rate(self.singles_5_to_10_deg),
            "doubles": self.doubles, "triples": self.triples,
            "home_runs": self.home_runs, "home_runs_per_swing": rate(self.home_runs),
            "hard_fair_5_to_10_deg": self.hard_fair_5_to_10_deg,
            "outfield_direct_outs": self.outfield_direct_outs,
            "outfield_direct_outs_per_swing": rate(self.outfield_direct_outs),
            "retention_launches": self.retention_launches,
            "retention_at_least_80_pct": self.retention_at_least_80_pct,
            "retention_at_least_80_pct_per_swing": rate(self.retention_at_least_80_pct),
            "retention_at_least_95_pct": self.retention_at_least_95_pct,
            "retention_at_least_95_pct_per_swing": rate(self.retention_at_least_95_pct),
            "baseline_fair_retention_by_angle_deg": self.baseline_fair_retention_by_angle,
            "hard_low_singles": self.hard_low_singles, "hard_low_singles_per_swing": rate(self.hard_low_singles),
            "no_batting_result": self.no_batting_result,
            "hard_5_to_15_deg_infield": self.infield.report(),
        });
        if !self.double_fence.is_empty() {
            report["double_fence_diagnostics"] = json!(self.double_fence);
        }
        report
    }
}

#[derive(Default)]
struct PairedCounts {
    all: SwingCounts,
    contact_first: SwingCounts,
    line_drive: SwingCounts,
}

impl PairedCounts {
    fn observe(&mut self, intent: BattedBallIntent, baseline: IntentAimPlay, play: IntentAimPlay) {
        self.all.observe(baseline, play);
        match intent {
            BattedBallIntent::ContactFirst => &mut self.contact_first,
            BattedBallIntent::LineDrive => &mut self.line_drive,
        }
        .observe(baseline, play);
    }

    fn report(&self) -> Value {
        json!({
            "all": self.all.report(), "contact_first": self.contact_first.report(),
            "line_drive": self.line_drive.report(),
        })
    }
}

fn observe_paired(
    result: &GameResult,
    swings: Vec<IntentAimSwing>,
    pooled: &mut [PairedCounts],
    seed_counts: &mut [PairedCounts],
) -> Result<()> {
    visit_paired(result, swings, pooled.len(), false, |swing| {
        let baseline = swing.plays[0];
        for ((total, seed), play) in pooled
            .iter_mut()
            .zip(seed_counts.iter_mut())
            .zip(swing.plays)
        {
            total.observe(swing.intent, baseline, play);
            seed.observe(swing.intent, baseline, play);
        }
    })
}

fn visit_paired(
    result: &GameResult,
    swings: Vec<IntentAimSwing>,
    arm_count: usize,
    two_strike_only: bool,
    mut observe: impl FnMut(IntentAimSwing),
) -> Result<()> {
    let mut live: BTreeMap<_, _> = result
        .player_battings
        .iter()
        .filter(|b| {
            b.swing_decision
                .as_ref()
                .is_some_and(|decision| {
                    decision.swung && (!two_strike_only || decision.count_status.is_strike_two())
                })
        })
        .map(|b| (b.count_seq, b))
        .collect();
    for swing in swings {
        ensure!(
            swing.plays.len() == arm_count,
            "paired swing arm count mismatch"
        );
        let baseline = swing.plays[0];
        let recorded = live.remove(&swing.count_seq);
        ensure!(
            baseline.batting.outcome == recorded.map(|b| b.result)
                && recorded.is_none_or(|b| match baseline.batting.flight {
                    None => b.ball.launch_speed == 0.0,
                    Some((_, ev, angle)) =>
                        b.ball.launch_speed == ev && b.ball.launch_angle == angle,
                }),
            "baseline swing mismatch in game {}, count {}",
            result.id,
            swing.count_seq
        );
        observe(swing);
    }
    ensure!(
        live.is_empty(),
        "unpaired live swings in game {}",
        result.id
    );
    Ok(())
}

pub(super) fn run_speed(args: &Args, games: &[GameSchedule]) -> Result<Value> {
    const FACTORS: [f64; 3] = [1.0, 0.97, 0.94];
    run_replays(
        args,
        games,
        "ContactFirst swing speed",
        "contact_first_speed_factor",
        &FACTORS,
        "Paired live swing decisions from the same pitch, intent, count and pre-contact RNG state. Scale only ContactFirst bat speed before contact geometry. Timing displacement, the existing EV-dependent contact window, collision, flight, fielding and baserunning are recalculated. Later pitches follow the live baseline. Rates use the same swings, including whiffs, fouls and interrupted plays.",
        |simulate| with_contact_first_speed_audit(&FACTORS, simulate),
    )
}

pub(super) fn run_length(args: &Args, games: &[GameSchedule]) -> Result<Value> {
    const LOSSES: [f64; 3] = [0.0, 0.20, 0.35];
    run_replays(
        args,
        games,
        "Contact length retention",
        "max_additional_length_loss",
        &LOSSES,
        "Freeze contact geometry and classification, bat speed, launch angles and spin for both intents. Multiply the existing length retention by one minus the additional loss. Loss is zero through 2 cm from the sweet spot, increases by smoothstep to the arm maximum at 10 cm, and stays at that maximum beyond 10 cm. Recalculate flight, fielding and baserunning. Later pitches follow the live baseline. The retention histogram is grouped by baseline angle among baseline fair flights. Numeric keys are lower edges of 5 percentage point intervals; the 95 bin includes 100%. Retention uses both the thickness and length factors relative to the same pitch-plus-bat speed before either factor.",
        |simulate| {
            let (result, swings) = with_contact_length_audit(&LOSSES, simulate);
            for swing in &swings {
                let baseline = swing.plays[0].batting;
                for arm in &swing.plays[1..] {
                    let play = arm.batting;
                    if !matches!((baseline.flight, play.flight), (None, None))
                        && !matches!((baseline.flight, play.flight), (Some((_, before, angle)), Some((_, after, trial_angle))) if angle == trial_angle && after <= before)
                    {
                        return (
                            Err(anyhow::anyhow!(
                                "contact or launch angle changed, or exit speed increased at count {}",
                                swing.count_seq
                            )),
                            swings,
                        );
                    }
                }
            }
            (result, swings)
        },
    )
}

fn run_downward_timing_height(args: &Args, games: &[GameSchedule]) -> Result<Value> {
    const FACTORS: [Option<f64>; 4] = [None, Some(1.0), Some(1.5), Some(2.0)];
    const THICKNESS_PAIRS: [(usize, usize); 2] = [(0, 1), (1, 3)];
    let mut alignment: [TimingVerticalAlignment; 3] = Default::default();
    let mut high_vla: [HighVlaReachability; FACTORS.len()] = Default::default();
    let mut thickness_crossings: [TimingThicknessCrossings; THICKNESS_PAIRS.len()] =
        Default::default();
    let mut report = run_replays(
        args,
        games,
        "Downward timing height",
        "downward_timing_height_scale",
        &FACTORS,
        "Keep the original pitch, swing decision, aim, attack angle, and pre-contact RNG. Null is the live control with timing height off. At 1x use the signed timing height from the local pitch and bat paths. At 1.5x and 2x multiply only positive ball-minus-bat timing height; negative and zero timing height are unchanged. Recalculate contact, flight, and ruling. Later pitches follow the live baseline.",
        |simulate| {
            let (result, swings) = with_downward_timing_height_audit(&FACTORS, simulate);
            for swing in &swings {
                let baseline = swing.plays[0].batting;
                for (counts, play) in high_vla.iter_mut().zip(&swing.plays) {
                    counts.observe(swing.intent, play.batting);
                }
                for (counts, play) in alignment.iter_mut().zip(&swing.plays[1..]) {
                    counts.observe(swing.intent, baseline, play.batting);
                }
                for (counts, (before, after)) in thickness_crossings.iter_mut().zip(THICKNESS_PAIRS) {
                    counts.observe(
                        swing.intent,
                        swing.plays[before].batting,
                        swing.plays[after].batting,
                    );
                }
            }
            (result, swings)
        },
    )?;
    report["high_vla_reachability"] = json!({
        "vla_threshold_deg": HIGH_VLA_DEG,
        "definition": "Hold horizontal position, bat angle and attack angle fixed and increase world Z (ball minus bat). Solve for Z strictly above the VLA boundary and inside both inclusive contact limits. Distances are lower bounds; exact equality at the angle boundary is insufficient. Blocked counts show why Z cannot reach a valid launch from its current value. HLA bands describe actual launches by replay outcome, and do not infer the ruling of hypothetical launches.",
        "by_downward_timing_height_scale": FACTORS
            .into_iter()
            .zip(&high_vla)
            .map(|(scale, counts)| json!({
                "downward_timing_height_scale": scale,
                "counts": counts.report(),
            }))
            .collect::<Vec<_>>(),
    });
    report["paired_thickness_crossings"] = json!({
        "definition": "All replayed swings paired with the same horizontal timing coefficient. Each crossing compares the absolute bat-local thickness offset with the inclusive live limit. The length flag requires the length offset to stay inside its own limit at both settings. Contact changes within a crossing come from the replayed contact types. The total contact-to-whiff and whiff-to-contact counts also include pairs without a thickness crossing.",
        "retained_contact_definition": "Only pairs with SolidContact, WeakContact, or MarginalContact in both arms. Signed thickness is the projection of ball minus bat onto the local thickness axis. The VLA crossing uses all tracked launches, including fouls. The fair-above-threshold counts follow the replayed launch or ruling and include unresolved fair balls.",
        "retained_contact_vla_threshold_deg": TimingThicknessCrossings::RETAINED_CONTACT_VLA_THRESHOLD_DEG,
        "thickness_limit_mm": saberbb::domain::resolver::batting_resolver::CONTACT_THICKNESS_LIMIT_M * 1000.0,
        "length_limit_mm": saberbb::domain::resolver::batting_resolver::CONTACT_LENGTH_LIMIT_M * 1000.0,
        "comparisons": THICKNESS_PAIRS
            .into_iter()
            .zip(&thickness_crossings)
            .map(|((before, after), counts)| json!({
                "from_downward_timing_height_scale": FACTORS[before],
                "to_downward_timing_height_scale": FACTORS[after],
                "counts": counts.report(),
            }))
            .collect::<Vec<_>>(),
    });
    report["vertical_alignment_by_swing_outcome"] = json!(
        FACTORS[1..]
            .iter()
            .zip(alignment.iter())
            .map(|(scale, counts)| {
                json!({
                    "downward_timing_height_scale": scale,
                    "alignment": counts.report(),
                })
            })
            .collect::<Vec<_>>()
    );
    Ok(report)
}

fn run_predicted_contact_correction(args: &Args, games: &[GameSchedule]) -> Result<Value> {
    let mut counts = PredictedContactCorrectionCounts::default();
    let mut report = run_replays(
        args,
        games,
        "Predicted contact correction",
        "predicted_contact_correction",
        &["live_reference", "uncorrected", "corrected"],
        "Keep a live reference with timing height off for replay validation. Replay the original aim, attack angle and horizontal timing with 1x timing height. The trial anchors the planned swing to the initial plate forecast and estimates the offset from a second forecast based on three noisy pre-plate observations. Correct only Z toward the closest point inside the estimated length/thickness contact range, using an 8 mm Z margin and a smooth 30 mm correction cap. If the estimate is unavailable, leave the replay uncorrected. The actual pitch decides contact in both arms; later pitches follow the live baseline.",
        |simulate| {
            let (result, swings) = with_predicted_contact_correction_audit(simulate);
            for swing in &swings {
                counts.observe(swing);
            }
            (result, swings)
        },
    )?;
    report["paired_predicted_contact_correction"] = counts.report();
    report["corrected_thickness_direction_definition"] = json!(
        "Only nonzero forecast corrections. Compare the magnitude of actual signed bat-local thickness offsets before and after correction. An increase after crossing the center is a shift past zero with a larger final magnitude. Baseline clearance is the smaller remaining margin to either contact limit. Negative clearance indicates a miss. Actual replay geometry is used for measurement only."
    );
    Ok(report)
}

pub(super) fn run_timing_geometry(args: &Args, games: &[GameSchedule]) -> Result<Value> {
    if args.downward_timing_error_comparison {
        return run_downward_timing_height(args, games);
    }
    if args.predicted_contact_correction_comparison {
        return run_predicted_contact_correction(args, games);
    }
    let trials: [PitchBatTimingTrial; 6] = std::array::from_fn(|index| {
        let (contact_first_z_mm, contact_first_attack_deg) = [(0, 0), (8, 0), (0, 10)][index % 3];
        PitchBatTimingTrial {
            contact_first_z_mm,
            contact_first_attack_deg,
            use_path_mismatch: index >= 3,
            contact_first_vertical_bat_control_delta: 0.0,
        }
    });
    // Arms 0 and 3 keep the live aim and attack angle for both intents.
    let mut alignment = TimingVerticalAlignment::default();
    let mut report = run_replays(
        args,
        games,
        "Pitch–bat timing geometry",
        "trial",
        &trials,
        "Replay realized swings from the same pitch, intent, count, and RNG position. ContactFirst uses the current aim, an 8 mm undercut, or a 10 degree steeper attack. Each runs with and without the added timing height error from the local pitch and bat velocities in the vertical plane. The calculation uses signed adapted timing error, plate velocity, and the trial attack angle. LineDrive keeps its live aim and attack angle. Existing horizontal timing displacement and contact rules still apply. Strong contact counts include any launch that retains at least 80% or 95% of the modeled pre-offset EV, including fouls. Outfield direct outs require a recorded batting out and a clean air catch by an outfielder. Divide by all swings. Later pitches follow the live baseline.",
        |simulate| {
            let (result, swings) = with_pitch_bat_timing_audit(&trials, false, simulate);
            for swing in &swings {
                alignment.observe(swing.intent, swing.plays[0].batting, swing.plays[3].batting);
            }
            (result, swings)
        },
    )?;
    report["vertical_alignment_by_swing_outcome"] = alignment.report();
    Ok(report)
}

#[derive(Default, serde::Serialize)]
struct PairedAttributeCounts {
    swings: u64,
    whiffs: u64,
    fouls: u64,
    fair_contacts: u64,
    hard_fair_contacts: u64,
    power_window_contacts: u64,
    power_window_gained: u64,
    power_window_lost: u64,
    home_runs: u64,
    #[serde(skip)]
    hard_low_destinations: HardLowDestinations,
    #[serde(skip)]
    contact_quality: ContactQualityCounts,
    #[serde(skip)]
    geometry: ContactGeometry,
    #[serde(skip)]
    baseline_hard_lift_geometry: ContactGeometry,
    #[serde(skip)]
    home_runs_gained: u64,
    #[serde(skip)]
    home_runs_lost: u64,
    #[serde(skip)]
    bat_control_contact_outcomes: BatControlContactOutcomes,
    #[serde(skip)]
    outcome_transitions: BTreeMap<&'static str, BTreeMap<&'static str, u64>>,
}

#[derive(Default, serde::Serialize)]
struct BatControlContactOutcomes {
    singles: u64,
    doubles: u64,
    fair_ev_45_to_50_vla_10_to_15: u64,
    singles_ev_45_to_50_vla_10_to_15: u64,
    hard_center_liners: u64,
    hard_center_liner_singles: u64,
}

impl BatControlContactOutcomes {
    fn observe(&mut self, play: SwingReplay, launch: Option<(f64, f64)>) {
        let single = play.outcome == Some(BattingResult::Single);
        self.singles += u64::from(single);
        self.doubles += u64::from(play.outcome == Some(BattingResult::Double));
        let Some((_, vla)) = launch.filter(|(ev, _)| HARD_LINER_SPEED_MS.contains(ev)) else {
            return;
        };
        if (10.0..15.0).contains(&vla) {
            self.fair_ev_45_to_50_vla_10_to_15 += 1;
            self.singles_ev_45_to_50_vla_10_to_15 += u64::from(single);
        }
        if play.outcome.is_some_and(is_bip)
            && play.launch_hla_deg.is_some_and(|angle| angle.abs() < PULL_EDGE_DEG)
            && let Some((spin, axis)) = play.launch_spin
            && BattedBall::trajectory_from_launch(vla, spin, axis) == TrajectoryType::Liner
        {
            self.hard_center_liners += 1;
            self.hard_center_liner_singles += u64::from(single);
        }
    }
}

#[derive(Default)]
struct ContactGeometry {
    swings: u64,
    length_sum_m: f64,
    thickness_sum_m: f64,
}

impl ContactGeometry {
    fn observe(&mut self, play: SwingReplay) {
        self.swings += 1;
        self.length_sum_m += play.length_offset_m;
        self.thickness_sum_m += play.thickness_offset_m;
    }

    fn report(&self) -> Value {
        json!({
            "swings": self.swings,
            "mean_abs_length_offset_mm": (self.swings > 0)
                .then(|| 1000.0 * self.length_sum_m / self.swings as f64),
            "mean_abs_thickness_offset_mm": (self.swings > 0)
                .then(|| 1000.0 * self.thickness_sum_m / self.swings as f64),
        })
    }
}

#[derive(Default, serde::Serialize)]
struct ContactQualityCounts {
    solid: u64,
    weak: u64,
    marginal: u64,
}

#[derive(Default, serde::Serialize)]
struct HardLowDestinations {
    power_window_hard: u64,
    power_window_below_45_ms: u64,
    other_hard_fair: u64,
    softer_fair: u64,
    foul: u64,
    whiff: u64,
}

fn fair_launch(play: SwingReplay) -> Option<(f64, f64)> {
    let (outbound, ev, vla) = play.flight?;
    (outbound != OutboundResult::Foul && play.outcome != Some(BattingResult::Foul))
        .then_some((ev, vla))
}

impl PairedAttributeCounts {
    fn observe(&mut self, baseline: SwingReplay, play: SwingReplay) {
        let launch = fair_launch(play);
        let candidate = launch.is_some_and(|(ev, vla)| is_power_window(ev, vla));
        let baseline_launch = fair_launch(baseline);
        let original = baseline_launch.is_some_and(|(ev, vla)| is_power_window(ev, vla));
        self.swings += 1;
        self.whiffs += u64::from(play.flight.is_none());
        self.fouls += u64::from(play.flight.is_some() && launch.is_none());
        self.fair_contacts += u64::from(launch.is_some());
        self.hard_fair_contacts += u64::from(launch.is_some_and(|(ev, _)| ev >= 45.0));
        self.power_window_contacts += u64::from(candidate);
        self.power_window_gained += u64::from(candidate && !original);
        self.power_window_lost += u64::from(original && !candidate);
        let home_run = play.outcome == Some(BattingResult::HomeRun);
        let baseline_home_run = baseline.outcome == Some(BattingResult::HomeRun);
        self.home_runs += u64::from(home_run);
        self.home_runs_gained += u64::from(home_run && !baseline_home_run);
        self.home_runs_lost += u64::from(!home_run && baseline_home_run);
        self.bat_control_contact_outcomes.observe(play, launch);
        self.geometry.observe(play);
        if baseline_launch.is_some_and(|(ev, vla)| ev >= 40.0 && (30.0..40.0).contains(&vla)) {
            self.baseline_hard_lift_geometry.observe(play);
        }
        match play.contact_type {
            SwingContactType::SolidContact => self.contact_quality.solid += 1,
            SwingContactType::WeakContact => self.contact_quality.weak += 1,
            SwingContactType::MarginalContact => self.contact_quality.marginal += 1,
            SwingContactType::SwungAndMiss | SwingContactType::Take => {}
        }
        if baseline_launch.is_some_and(|(ev, vla)| ev >= 45.0 && (5.0..15.0).contains(&vla)) {
            let destinations = &mut self.hard_low_destinations;
            match launch {
                Some((ev, _)) if candidate && ev >= 45.0 => destinations.power_window_hard += 1,
                Some(_) if candidate => destinations.power_window_below_45_ms += 1,
                Some((ev, _)) if ev >= 45.0 => destinations.other_hard_fair += 1,
                Some(_) => destinations.softer_fair += 1,
                None if play.flight.is_some() => destinations.foul += 1,
                None => destinations.whiff += 1,
            }
        }
    }

    fn report(&self, include_destinations: bool, include_contact_quality: bool) -> Value {
        let mut report = json!(self);
        if include_destinations {
            report["baseline_hard_low_destinations"] = json!(self.hard_low_destinations);
        }
        if include_contact_quality {
            report["contact_quality"] = json!(self.contact_quality);
        }
        report["power_window_per_100_swings"] = (self.swings != 0)
            .then(|| 100.0 * self.power_window_contacts as f64 / self.swings as f64)
            .into();
        report
    }
}

pub(super) fn run_bat_control(
    args: &Args,
    games: &[GameSchedule],
    repo: &SqlGameRepository,
) -> Result<Value> {
    let live = if args.paired_bat_control_live {
        let simulation =
            ScheduledGameSimulation::new(repo.replay_simulation_settings()?)?;
        Some(simulation)
    } else {
        None
    };
    let simulate = |game: &GameSchedule, seed| {
        if let Some(simulation) = &live {
            let run = || {
                simulation.simulate(
                    repo,
                    game.clone(),
                    Box::new(RealRng::from_seed(derived_seed(seed, game.id))),
                    Some(args.max_pitches),
                    false,
                )
            };
            if args.paired_bat_control_two_strike {
                with_bat_control_correction_trial(1.0, run)
            } else {
                run()
            }
        } else {
            simulate_paired_game(game, seed, args.max_pitches)
        }
    };
    let mut report = if args.paired_bat_control_two_strike {
        run_paired_attribute(
            args,
            games,
            args.paired_bat_control_batter_id,
            &super::scheduled_batting_comparison::TWO_STRIKE_RETENTIONS,
            "retained_fraction_above_half_correction",
            false,
            |fractions, run| with_two_strike_bat_control_correction_audit(fractions, run),
            simulate,
        )?
    } else if args.paired_swing_timing_compression {
        let scale = Some(0.50);
        let trials = [(None, None), (scale, None), (None, scale), (scale, scale)]
            .map(|(correction_scale, execution_scale)| SwingTimingCompressionTrial {
                correction_scale,
                execution_scale,
            });
        run_paired_attribute(
            args,
            games,
            args.paired_bat_control_batter_id,
            &trials,
            "swing_timing_compression",
            false,
            |trials, run| with_swing_timing_compression_audit(trials, run),
            simulate,
        )?
    } else if args.paired_bat_control_axes {
        let delta = if args.paired_bat_control_outer_two_strike {
            -0.25
        } else {
            -1.0
        };
        let trials = [(0.0, 0.0), (0.0, delta), (delta, 0.0), (delta, delta)]
            .map(|(spatial_delta, timing_delta)| BatControlAxesTrial {
                spatial_delta,
                timing_delta,
            });
        run_paired_attribute(
            args,
            games,
            args.paired_bat_control_batter_id,
            &trials,
            "bat_control_axes",
            false,
            |trials, run| with_bat_control_axes_audit(trials, run),
            simulate,
        )?
    } else {
        run_paired_attribute(
            args,
            games,
            args.paired_bat_control_batter_id,
            &[0.0, -2.0, -1.0, 1.0, 2.0],
            "bat_control_delta",
            false,
            |deltas, run| with_bat_control_audit(deltas, run),
            simulate,
        )?
    };
    if let Some(simulation) = live {
        report["simulation"] = json!({
            "mode": "scheduled_game",
            "settings": simulation.settings(),
            "batting_eye_reduction": GAME_BATTING_EYE_REDUCTION,
            "bat_transfer_scale": simulation.settings().bat_transfer_scale,
            "history": "Read the saved pregame history for each scheduled game.",
            "seed_source": "The diagnostic seeds; the configured scheduled-game seed is informational.",
        });
        report["contact_geometry_definition"] = json!(
            "Absolute distance from the sweet spot along the bat and along its thickness. Both cohorts keep the same swings in every arm, including misses. The baseline hard-lift cohort is fixed at the zero-delta fair contacts with EV >=40 m/s and VLA [30,40)."
        );
    }
    Ok(report)
}

pub(super) fn run_attack_angle(args: &Args, games: &[GameSchedule]) -> Result<Value> {
    let simulate = |game: &GameSchedule, seed| simulate_paired_game(game, seed, args.max_pitches);
    if args.line_drive_attack_timing {
        let trials = [(0.0, false), (5.0, false), (0.0, true), (5.0, true)].map(
            |(attack_delta_deg, timing_height)| LineDriveAttackTimingTrial {
                attack_delta_deg,
                timing_height,
            },
        );
        return run_paired_attribute(
            args,
            games,
            args.paired_attack_angle_batter_id,
            &trials,
            "line_drive_trial",
            true,
            |trials, run| with_line_drive_attack_timing_audit(trials, run),
            simulate,
        );
    }
    run_paired_attribute(
        args,
        games,
        args.paired_attack_angle_batter_id,
        &[0.0, -5.0, 5.0, 10.0],
        "attack_angle_delta_deg",
        true,
        |deltas, run| with_attack_angle_audit(deltas, run),
        simulate,
    )
}

#[derive(Default)]
struct EyeTimingCounts {
    offsets_ms: [Vec<f64>; 3],
    outcomes: PairedAttributeCounts,
    whiffs_gained: u64,
    whiffs_lost: u64,
}

impl EyeTimingCounts {
    fn observe(&mut self, offsets_sec: [f64; 3], baseline: SwingReplay, trial: SwingReplay) {
        for (stage, offset) in self.offsets_ms.iter_mut().zip(offsets_sec) {
            stage.push(offset * 1000.0);
        }
        self.outcomes.observe(baseline, trial);
        self.whiffs_gained += u64::from(baseline.flight.is_some() && trial.flight.is_none());
        self.whiffs_lost += u64::from(baseline.flight.is_none() && trial.flight.is_some());
    }

    fn report(&self) -> Value {
        let mut report = self.outcomes.report(false, false);
        let [before, adapted, executed] = &self.offsets_ms;
        report["singles"] = json!(self.outcomes.bat_control_contact_outcomes.singles);
        report["doubles"] = json!(self.outcomes.bat_control_contact_outcomes.doubles);
        report["whiff_rate"] = json!((self.outcomes.swings > 0)
            .then(|| self.outcomes.whiffs as f64 / self.outcomes.swings as f64));
        report["timing_error_ms"] = json!({
            "before_adaptation": timing_distribution(before),
            "after_adaptation": timing_distribution(adapted),
            "after_execution": timing_distribution(executed),
        });
        report
    }
}

fn timing_distribution(values: &[f64]) -> Value {
    if values.is_empty() {
        return Value::Null;
    }
    let mut absolute: Vec<_> = values.iter().map(|v| v.abs()).collect();
    absolute.sort_by(f64::total_cmp);
    let n = values.len();
    json!({
        "mean": values.iter().sum::<f64>() / n as f64,
        "mean_abs": absolute.iter().sum::<f64>() / n as f64,
        "p50_abs": absolute[n.div_ceil(2) - 1],
        "p90_abs": absolute[(9 * n).div_ceil(10) - 1],
    })
}

pub(super) fn run_batting_eye_timing(
    args: &Args,
    games: &[GameSchedule],
    repo: &SqlGameRepository,
) -> Result<Value> {
    let simulation = ScheduledGameSimulation::new(repo.replay_simulation_settings()?)?;
    let mut eyes = repo.load_season_roster_batting_eyes(args.season)?;
    ensure!(!eyes.is_empty(), "no roster batters for the batting-eye median");
    ensure!(eyes.iter().all(|eye| eye.is_finite()), "invalid roster batting eye");
    eyes.sort_by(f64::total_cmp);
    let n = eyes.len();
    let roster_median = eyes[(n - 1) / 2].midpoint(eyes[n / 2]);
    let live_median = roster_median - GAME_BATTING_EYE_REDUCTION;
    let median_sigma_m = pitch_timing_observation_sigma_m(live_median);
    let live_floor_mm = simulation
        .settings()
        .observe_pitch_timing
        .then_some(DEFAULT_PITCH_TIMING_OBSERVATION_NOISE_FLOOR_MM);
    let floor_fractions = [0.35, 0.45, 0.55];
    let floor_sweep = args.pitch_timing_noise_floor_sweep;
    let compression_scales = [1.25, 0.75, 0.50, 0.375];
    let compression_sweep = args.batting_eye_compression_sweep;
    let rating_offset = -GAME_BATTING_EYE_REDUCTION;
    let trials = if floor_sweep {
        floor_fractions.map(|fraction| PitchTimingTrial::ObservationNoiseFloorM(fraction * median_sigma_m)).to_vec()
    } else if compression_sweep {
        compression_scales
            .map(|scale| PitchTimingTrial::CenteredEye { scale, rating_offset })
            .to_vec()
    } else {
        vec![PitchTimingTrial::MedianEye(live_median)]
    };
    let arm_count = trials.len() + 1;
    let new_counts = || std::array::from_fn(|_| {
        (0..arm_count).map(|_| EyeTimingCounts::default()).collect::<Vec<_>>()
    });
    let mut pooled: [Vec<EyeTimingCounts>; 3] = new_counts();
    let mut by_batter = BTreeMap::<i64, (f64, [Vec<EyeTimingCounts>; 3])>::new();
    let mut reports = Vec::new();
    let report = |counts: &[Vec<EyeTimingCounts>; 3]| counts.each_ref().map(|arms| {
        if floor_sweep {
            json!({
                "live": arms[0].report(),
                "floor_trials": arms[1..].iter().zip(floor_fractions).map(|(arm, fraction)| json!({
                    "fraction_of_median_sigma": fraction,
                    "floor_mm": fraction * median_sigma_m * 1000.0,
                    "outcomes": arm.report(),
                    "whiffs_gained": arm.whiffs_gained,
                    "whiffs_lost": arm.whiffs_lost,
                    "home_runs_gained": arm.outcomes.home_runs_gained,
                    "home_runs_lost": arm.outcomes.home_runs_lost,
                })).collect::<Vec<_>>(),
            })
        } else if compression_sweep {
            json!({
                "live": arms[0].report(),
                "compression_trials": arms[1..].iter().zip(compression_scales).map(|(arm, scale)| json!({
                    "scale": scale,
                    "outcomes": arm.report(),
                    "whiffs_gained": arm.whiffs_gained,
                    "whiffs_lost": arm.whiffs_lost,
                    "home_runs_gained": arm.outcomes.home_runs_gained,
                    "home_runs_lost": arm.outcomes.home_runs_lost,
                })).collect::<Vec<_>>(),
            })
        } else {
            json!({
                "live": arms[0].report(),
                "median_eye": arms[1].report(),
                "whiffs_gained": arms[1].whiffs_gained,
                "whiffs_lost": arms[1].whiffs_lost,
            })
        }
    });
    for &seed in &args.seeds {
        let mut per_seed = new_counts();
        for game in games {
            let (result, swings) = with_pitch_timing_audit(&trials, || {
                simulation.simulate(
                    repo,
                    game.clone(),
                    Box::new(RealRng::from_seed(derived_seed(seed, game.id))),
                    Some(args.max_pitches),
                    false,
                )
            });
            let result = result.with_context(|| format!("batting-eye replay in game {}, seed {seed}", game.id))?;
            ensure!(swings.iter().all(|swing| swing.batting_eye_timing.as_ref().is_some_and(|timing| {
                timing.strikes < 3 && timing.offsets_sec.len() == arm_count
                    && timing.offsets_sec.iter().flatten().all(|offset| offset.is_finite())
            })), "invalid batting-eye timing inputs in game {}", game.id);
            visit_paired(&result, swings, arm_count, false, |swing| {
                let timing = swing.batting_eye_timing.expect("validated batting-eye timing");
                let strikes = usize::from(timing.strikes);
                let baseline = swing.plays[0].batting;
                let (_, batter) = by_batter.entry(swing.batter_id)
                    .or_insert_with(|| (timing.live_batting_eye, new_counts()));
                for counts in [&mut pooled, &mut per_seed, batter] {
                    for ((arm, play), &offsets) in counts[strikes].iter_mut().zip(&swing.plays).zip(&timing.offsets_sec) {
                        arm.observe(offsets, baseline, play.batting);
                    }
                }
            })?;
        }
        reports.push(json!({"seed": seed.to_string(), "by_strikes": report(&per_seed)}));
        eprintln!("batting-eye timing, seed {seed}: {} games complete", games.len());
    }
    ensure!(!by_batter.is_empty(), "no live swings for batting-eye timing");
    let intervention = if floor_sweep {
        "Each trial replaces the live floor and limits how low the batter-specific position uncertainty can go. The floor applies to both simulated position error and the estimator's assumed uncertainty. Each trial keeps the configured batting-eye timing rating and the legacy timing fallback."
    } else if compression_sweep {
        "Each trial applies scale * asinh(roster batting eye / scale) before adding the usual rating offset. The compressed rating is used only in pitch timing. Spatial tracking and the observation noise floor use their normal settings."
    } else {
        "The median arm changes batting eye only in pitch timing."
    };
    let batter_rows = by_batter.iter().map(|(&id, (eye, counts))| {
        let mut row = json!({"batter_id": id, "live_batting_eye": eye, "by_strikes": report(counts)});
        let observation_sigma_without_familiarity_mm = |rating| {
            live_floor_mm.map(|floor| (pitch_timing_observation_sigma_m(rating) * 1000.0).max(floor))
        };
        if floor_sweep || compression_sweep {
            let timing_eye = simulation.settings().batting_eye_timing_compression_scale
                .map_or(*eye, |scale| {
                    compress_centered_ability(*eye - rating_offset, scale) + rating_offset
                });
            row["live_timing_batting_eye"] = json!(timing_eye);
            row["live_observation_sigma_mm"] = json!(
                observation_sigma_without_familiarity_mm(timing_eye)
            );
        }
        if compression_sweep {
            row["compressed_batting_eyes"] = json!(compression_scales.map(|scale| {
                let timing_batting_eye =
                    compress_centered_ability(*eye - rating_offset, scale) + rating_offset;
                json!({
                    "scale": scale,
                    "timing_batting_eye": timing_batting_eye,
                    "observation_sigma_without_familiarity_mm":
                        observation_sigma_without_familiarity_mm(timing_batting_eye),
                })
            }));
        }
        row
    }).collect::<Vec<_>>();
    let mut result = json!({
        "definition": format!("The live arm determines the game and all swing decisions. All arms use the same actual pitch, expected pitch, standardized timing noise draws, and swing execution draws. {intervention} Strike-count arrays are indexed by the pre-pitch count, from zero to two."),
        "season_roster_batters": n,
        "roster_median_batting_eye": roster_median,
        "live_median_batting_eye": live_median,
        "live_observation_noise_floor_mm": live_floor_mm,
        "simulation_settings": simulation.settings(),
        "pooled_by_strikes": report(&pooled),
        "by_batter": batter_rows,
        "reports": reports,
    });
    if floor_sweep {
        result["median_observation_sigma_mm"] = json!(median_sigma_m * 1000.0);
    } else if compression_sweep {
        result["rating_offset"] = json!(rating_offset);
    }
    Ok(result)
}

fn simulate_paired_game(game: &GameSchedule, seed: u64, max_pitches: u32) -> Result<GameResult> {
    simulate_game(
        game.clone(),
        Box::new(RealRng::from_seed(derived_seed(seed, game.id))),
        BattingStrategySettings::player_driven(),
        Some(max_pitches),
        false,
    )
}

fn run_paired_attribute<A: serde::Serialize, const N: usize>(
    args: &Args,
    games: &[GameSchedule],
    batter_id: Option<i64>,
    trials: &[A; N],
    trial_key: &str,
    attack_angle: bool,
    mut audit: impl FnMut(
        &[A],
        &mut dyn FnMut() -> Result<GameResult>,
    ) -> (Result<GameResult>, Vec<IntentAimSwing>),
    mut simulate: impl FnMut(&GameSchedule, u64) -> Result<GameResult>,
) -> Result<Value>
where
    [[PairedAttributeCounts; 3]; N]: Default,
{
    let mut pooled: [[PairedAttributeCounts; 3]; N] = Default::default();
    let mut by_batter = BTreeMap::<i64, [[PairedAttributeCounts; 3]; N]>::new();
    let mut reports = Vec::new();
    let report = |counts: &[[PairedAttributeCounts; 3]; N]| {
        trials
            .iter()
            .zip(counts)
            .map(|(trial, [all, contact_first, line_drive])| {
                let counts = |group: &PairedAttributeCounts| {
                    let mut report = group.report(attack_angle, args.line_drive_attack_timing);
                    if args.paired_bat_control_live {
                        report["all_swings_geometry"] = group.geometry.report();
                        report["baseline_hard_lift_geometry"] =
                            group.baseline_hard_lift_geometry.report();
                        report["home_runs_gained"] = json!(group.home_runs_gained);
                        report["home_runs_lost"] = json!(group.home_runs_lost);
                        report["contact_outcomes"] = json!(group.bat_control_contact_outcomes);
                    }
                    if args.paired_bat_control_outer_two_strike {
                        report["outcome_transitions"] = json!(group.outcome_transitions);
                    }
                    report
                };
                json!({
                    (trial_key): trial, "all": counts(all),
                    "contact_first": counts(contact_first), "line_drive": counts(line_drive),
                })
            })
            .collect::<Vec<_>>()
    };
    for &seed in &args.seeds {
        let mut per_seed: [[PairedAttributeCounts; 3]; N] = Default::default();
        for game in games {
            let (result, swings) = audit(trials, &mut || simulate(game, seed));
            let result = result.with_context(|| {
                format!("{trial_key} replay failed in game {}, seed {seed}", game.id)
            })?;
            let target_swings = args.paired_bat_control_outer_two_strike.then(|| {
                result
                    .player_battings
                    .iter()
                    .filter(|b| {
                        Some(b.batter_id) == batter_id
                            && b.swing_decision.as_ref().is_some_and(|decision| {
                                decision.swung
                                    && decision.count_status.is_strike_two()
                                    && decision.location_x > 1.0 / 3.0
                                    && decision.location_x <= 1.0
                                    && (-1.0 / 3.0..=1.0).contains(&decision.location_y)
                            })
                    })
                    .map(|b| b.count_seq)
                    .collect::<BTreeSet<_>>()
            });
            visit_paired(&result, swings, N, args.paired_bat_control_two_strike, |swing| {
                if batter_id.is_some_and(|id| swing.batter_id != id)
                    || target_swings.as_ref().is_some_and(|seqs| !seqs.contains(&swing.count_seq))
                {
                    return;
                }
                let baseline = swing.plays[0].batting;
                let group = match swing.intent {
                    BattedBallIntent::ContactFirst => 1,
                    BattedBallIntent::LineDrive => 2,
                };
                let mut batter = (batter_id.is_none()
                    && (attack_angle || args.paired_bat_control_two_strike
                        || args.paired_swing_timing_compression))
                    .then(|| by_batter.entry(swing.batter_id).or_default());
                for (index, play) in swing.plays.into_iter().enumerate() {
                    let batter = batter.as_deref_mut().map(|counts| &mut counts[index]);
                    for counts in [Some(&mut pooled[index]), Some(&mut per_seed[index]), batter]
                        .into_iter()
                        .flatten()
                    {
                        for cohort in [0, group] {
                            let counts = &mut counts[cohort];
                            counts.observe(baseline, play.batting);
                            if args.paired_bat_control_outer_two_strike {
                                *counts.outcome_transitions
                                    .entry(paired_hit_outcome(baseline))
                                    .or_default()
                                    .entry(paired_hit_outcome(play.batting))
                                    .or_default() += 1;
                            }
                        }
                    }
                }
            })?;
        }
        eprintln!("{trial_key}, seed {seed}: {} games complete", games.len());
        reports.push(json!({"seed": seed.to_string(), "arms": report(&per_seed)}));
    }
    ensure!(pooled[0][0].swings > 0, "no live swings for {trial_key}");
    let definition = if args.paired_bat_control_outer_two_strike {
        "Replay the selected batter's swings with two strikes at outer, middle-to-high strikes. Coordinates are batter-relative: 1/3 < x <= 1 and -1/3 <= y <= 1. Reduce position control or swing timing by 0.25 points, individually and together. Pitch, swing decision, intent, pregame history and starting RNG are shared. Transitions pair each trial ruling with its baseline ruling. Later pitches follow the baseline."
    } else if args.paired_bat_control_two_strike {
        "Replay the same two-strike swings, pitches, intent and starting RNG state. Each arm changes only the part of pitch-displacement correction above 50%. The live baseline determines later pitches."
    } else if args.paired_swing_timing_compression {
        "Replay the same swings with zero-centered asinh compression of swing_timing for pitch timing correction, swing execution timing jitter, or both. Null scales use the live rating. Each arm shares pitch, swing decision, intent, and starting RNG state. The live game determines later pitches."
    } else if args.paired_bat_control_axes {
        "Replay the same swings with swing_timing reduced by one point, bat_control reduced by one point, or both. Timing changes displacement correction and execution noise in time. Spatial execution changes horizontal and vertical correction, execution noise, and bat angle. The pitch prediction, swing decision, intent, and continuing game follow the live baseline. Contact geometry is recomputed, so timing can still change where the ball meets the bat."
    } else if args.line_drive_attack_timing {
        "Replay only LineDrive changes in a 2x2 comparison: existing angle or +5 degrees, and vertical timing displacement off or on. The displacement uses the signed adapted timing error and the local paths of the incoming pitch and bat at the trial angle. ContactFirst and the continuing game use the live baseline. Contact quality is the adjusted collision label, including foul contacts. The power window counts fair contacts with EV >=40 m/s and VLA [20,50), including home runs. Gains and losses compare individual swings against the zero-delta, timing-off arm. Baseline hard-low destinations follow that arm's fair swings with EV >=45 m/s and VLA [5,15)."
    } else if attack_angle {
        "Shift the batter's attack angle after the live swing decision, using identical realized pitches, intents, and starting RNG states. The existing contact geometry and bat speed stay fixed, and the continuing game uses the baseline. The power window counts fair contacts with EV >=40 m/s and VLA [20,50), including home runs. Gains and losses compare individual swings with the zero-delta replay. Hard fair contacts use EV >=45 m/s. Baseline hard-low destinations follow the very same baseline fair swings with EV >=45 m/s and VLA [5,15)."
    } else {
        "Apply each delta to the live batter's bat_control and swing_timing and recompute position, timing and bat-angle geometry on the same realized swings, pitches, intents and starting RNG states. Live game state and future pitches follow the baseline. The power window counts fair contacts with EV >=40 m/s and VLA [20,50), including home runs. Gains and losses count individual swings entering or leaving that window versus the zero-delta replay. Hard fair contacts use EV >=45 m/s."
    };
    let mut output = json!({
        "batter_id": batter_id,
        "definition": definition,
        "pooled": report(&pooled),
        "reports": reports,
    });
    if (args.paired_bat_control_two_strike || args.paired_swing_timing_compression)
        && batter_id.is_none()
    {
        output["by_batter"] = json!(by_batter.iter().map(|(&id, counts)| {
            json!({"batter_id": id, "arms": report(counts)})
        }).collect::<Vec<_>>());
    } else if attack_angle && batter_id.is_none() {
        output["line_drive_comparison_batter"] = by_batter
            .iter()
            .filter(|(_, counts)| counts[0][2].swings > 0)
            .max_by_key(|(id, counts)| (counts[0][2].swings, std::cmp::Reverse(**id)))
            .map(|(id, counts)| json!({"batter_id": id, "arms": report(counts)}))
            .unwrap_or(Value::Null);
    }
    Ok(output)
}

pub(super) fn run_vertical_bat_control(args: &Args, games: &[GameSchedule]) -> Result<Value> {
    let trials = [
        (0, false, 0.0),
        (0, true, 0.0),
        (10, true, 0.0),
        (10, true, -1.0),
    ]
    .map(
        |(
            contact_first_attack_deg,
            use_path_mismatch,
            contact_first_vertical_bat_control_delta,
        )| {
            PitchBatTimingTrial {
                contact_first_z_mm: 0,
                contact_first_attack_deg,
                use_path_mismatch,
                contact_first_vertical_bat_control_delta,
            }
        },
    );
    let mut destinations: BTreeMap<&str, BTreeMap<String, u64>> = BTreeMap::new();
    let mut report = run_replays(
        args,
        games,
        "ContactFirst vertical bat control",
        "trial",
        &trials,
        "Arm 0 verifies the live baseline. Compare arms 1–3 with the same pitch–bat timing geometry: current approach, ContactFirst attack +10 degrees, and attack +10 degrees with a 1-point bat_control reduction solely in the vertical pitch-offset correction. Stored bat_control, horizontal correction, timing correction, swing decision and later pitches follow the baseline. The destination table follows all control-arm doubles and home runs to their outcomes in the reduced-control arm. Double fence diagnostics classify official doubles by automatic award, wall contact before or after the first bounce, a clean fielding event before the projected wall contact, or no projected wall contact. Bounce and pickup gaps are the fence distance from home plate minus the point's distance from home plate at the same spray angle. Wall shortfall is fence height minus sampled ball height before the first bounce.",
        |simulate| {
            let (result, swings) = with_pitch_bat_timing_audit(&trials, true, simulate);
            for swing in &swings {
                if swing.intent != BattedBallIntent::ContactFirst {
                    continue;
                }
                let source = match swing.plays[2].batting.outcome {
                    Some(BattingResult::Double) => "Double",
                    Some(BattingResult::HomeRun) => "HomeRun",
                    _ => continue,
                };
                let replay = &swing.plays[3].batting;
                let destination = if replay.flight.is_none() {
                    "Whiff"
                } else {
                    replay
                        .outcome
                        .as_ref()
                        .map_or("NoBattingResult", AsRef::as_ref)
                };
                *destinations
                    .entry(source)
                    .or_default()
                    .entry(destination.to_owned())
                    .or_default() += 1;
            }
            (result, swings)
        },
    )?;
    report["plus_ten_extra_base_hit_destinations"] = json!(destinations);
    Ok(report)
}

pub(super) fn run_contact_approaches(args: &Args, games: &[GameSchedule]) -> Result<Value> {
    let live = IntentAimOffsets::default();
    let offsets = [
        live,
        IntentAimOffsets {
            contact_first_mm: live.contact_first_mm,
            line_drive_mm: live.contact_first_mm,
        },
        IntentAimOffsets {
            contact_first_mm: live.line_drive_mm,
            line_drive_mm: live.line_drive_mm,
        },
    ];
    let mut transitions: BTreeMap<&str, BTreeMap<&str, u64>> = BTreeMap::new();
    let mut quality = ContactApproachQuality::default();
    let mut two_strike = TwoStrikeApproach::default();
    let mut protection = ContactProtection::default();
    let mut pitch_spin = PitchSpinImpact::default();
    let approach_names = ["live", "contact_first", "line_drive"];
    let mut launch_profiles: [ContactLaunchProfile; 3] = Default::default();
    let mut report = run_replays(
        args,
        games,
        "ContactFirst vs LineDrive",
        "approach",
        &approach_names,
        "Every live swing is replayed with its original aim and with each approach's live vertical contact offset, before evaluating contact. Pitch, swing decision, batter, count, starting game state and pre-contact RNG are shared. Existing vertical contact policy, fielding and running are reapplied. Later pitches follow the live baseline. The all group combines all swings; contact_first and line_drive subgroups use the originally selected intent. Contact types use the adjusted contact classifier. A resolved fair swing has a non-foul flight and a non-foul recorded batting outcome; its hit rate includes home runs. Fair interrupted plays are kept in their own outcome stage.",
        |simulate| {
            let (result, swings, pitches) = with_contact_approach_audit(
                &offsets,
                args.two_strike_contact_protection,
                args.vertical_prediction_break_comparison,
                simulate,
            );
            let result = result.and_then(|result| {
                two_strike
                    .observe_game(pitches, &swings)
                    .with_context(|| format!("two-strike audit failed in game {}", result.id))?;
                pitch_spin
                    .observe_game(&result, &swings)
                    .with_context(|| format!("pitch spin audit failed in game {}", result.id))?;
                Ok(result)
            });
            for swing in &swings {
                for (profile, play) in launch_profiles.iter_mut().zip(&swing.plays) {
                    profile.observe(play.batting);
                }
                let contact_first = swing.plays[1].batting;
                let line_drive = swing.plays[2].batting;
                quality.observe(contact_first, line_drive);
                if let Some(plays) = swing.protection_plays {
                    protection.observe(swing.plays[0].batting, plays);
                }
                let source = outcome_stage(contact_first);
                let destination = outcome_stage(line_drive);
                *transitions
                    .entry(source)
                    .or_default()
                    .entry(destination)
                    .or_default() += 1;
            }
            (result, swings)
        },
    )?;
    report["contact_first_to_line_drive_outcome_stages"] = json!(transitions);
    report["paired_contact_quality"] = quality.report();
    let approaches: BTreeMap<_, _> = approach_names
        .into_iter()
        .zip(launch_profiles.iter().map(ContactLaunchProfile::report))
        .collect();
    report["contact_launch_profiles"] = json!({
        "definition": ContactLaunchProfile::DEFINITION,
        "approaches": approaches,
    });
    report["two_strike_by_location"] = two_strike.report();
    report["pitch_spin_impact"] = pitch_spin.report();
    if args.two_strike_contact_protection {
        report["two_strike_contact_protection"] = protection.report();
    }
    Ok(report)
}

fn run_replays<const N: usize, V: serde::Serialize>(
    args: &Args,
    games: &[GameSchedule],
    name: &str,
    parameter: &str,
    values: &[V; N],
    definition: &str,
    mut audit: impl FnMut(
        &mut dyn FnMut() -> Result<GameResult>,
    ) -> (Result<GameResult>, Vec<IntentAimSwing>),
) -> Result<Value> {
    let empty = || std::array::from_fn::<_, N, _>(|_| PairedCounts::default());
    let report = |counts: &[PairedCounts]| {
        values
            .iter()
            .zip(counts)
            .map(|(value, summary)| json!({(parameter):value,"summary":summary.report()}))
            .collect::<Vec<_>>()
    };
    let mut pooled = empty();
    let mut reports = Vec::new();
    for &seed in &args.seeds {
        let mut per_seed = empty();
        for game in games {
            let (result, swings) = audit(&mut || {
                simulate_game(
                    game.clone(),
                    Box::new(RealRng::from_seed(derived_seed(seed, game.id))),
                    BattingStrategySettings::player_driven(),
                    Some(args.max_pitches),
                    false,
                )
            });
            let result = result.with_context(|| {
                format!("{name} replay failed in game {}, seed {seed}", game.id)
            })?;
            observe_paired(&result, swings, &mut pooled, &mut per_seed)?;
        }
        eprintln!("{name}, seed {seed}: {} games complete", games.len());
        reports.push(json!({"seed":seed.to_string(),"arms":report(&per_seed)}));
    }
    Ok(json!({"definition":definition,"pooled":report(&pooled),"reports":reports}))
}

pub(super) fn run(args: &Args, games: &[GameSchedule]) -> Result<Value> {
    let arms = arms(args);
    ensure!(
        arms.len() > 1,
        "at least one aim must differ from the baseline"
    );
    let offsets: Vec<_> = arms.iter().map(|&(_, offsets)| offsets).collect();
    let mut paired_totals: Vec<_> = offsets.iter().map(|_| PairedCounts::default()).collect();
    let mut paired_reports = Vec::new();
    let mut full_games = Vec::new();
    for (index, &(name, arm_offsets)) in arms.iter().enumerate() {
        let mut total = Counts::default();
        let mut reports = Vec::new();
        for &seed in &args.seeds {
            let mut per_seed = Counts::default();
            let mut teams = BTreeMap::new();
            let mut players = BTreeMap::new();
            let mut seed_paired: Vec<_> = if index == 0 {
                offsets.iter().map(|_| PairedCounts::default()).collect()
            } else {
                Vec::new()
            };
            for game in games {
                let simulate = || {
                    simulate_game(
                        game.clone(),
                        Box::new(RealRng::from_seed(derived_seed(seed, game.id))),
                        BattingStrategySettings::player_driven(),
                        Some(args.max_pitches),
                        false,
                    )
                };
                let (result, paired_swings) = if index == 0 {
                    with_intent_aim_audit(&offsets, simulate)
                } else {
                    (with_intent_aim_trial(arm_offsets, simulate).0, Vec::new())
                };
                let result = result.with_context(|| {
                    format!("intent aim {name}, seed {seed}, game {} failed", game.id)
                })?;
                if index == 0 {
                    observe_paired(&result, paired_swings, &mut paired_totals, &mut seed_paired)?;
                }
                accumulate(&mut per_seed, &mut teams, &mut players, game, &result)?;
            }
            if index == 0 {
                paired_reports.push(json!({
                    "seed":seed.to_string(),
                    "arms":arms.iter().zip(&seed_paired).map(|(&(name, _), counts)| (name, counts.report()))
                        .collect::<BTreeMap<_, _>>(),
                }));
            }
            reports.push(
                json!({"seed": seed.to_string(), "total": per_seed.vertical_contact_json(true)}),
            );
            total.merge(per_seed);
            eprintln!(
                "Intent aim {name}, seed {seed}: {} games complete",
                games.len()
            );
        }
        full_games.push(json!({
            "name":name, "aim_offsets":arm_offsets, "total":total.vertical_contact_json(true), "reports":reports,
        }));
    }
    Ok(json!({
        "definitions": {
            "paired_swings":"Every live baseline swing is replayed from the same pitch, selected intent, count, fielding and baserunning state, and pre-contact RNG position. Only the selected intent's world-vertical aim changes. The existing EV-dependent contact window is recomputed. The live baseline determines later swings.",
            "fair_launch_angle_distribution":"All non-foul simulated flights before fielding, including any exit speed and interrupted plays. Shares use the arm's fair flights as denominator. Angle intervals include their lower bound and exclude their upper bound.",
            "baseline_5_to_10_deg_single_destinations":"Every baseline official single at launch angle [5,10) degrees and any exit speed. Each arm counts its batting result first and then its fair angle band, foul flight, or no launch. A missing batting result is counted as NoBattingResult.",
            "bands":"Every swing has one band. Hard fair bands use non-foul flights at EV >=45 m/s and half-open angle ranges. Other fair includes downwards hard flights and slower fair flights. Rulings such as singles and home runs are counted separately. An interrupted fair play can lack a batting ruling.",
            "hard_5_to_15_deg_infield":"Fair InField flights at EV >=45 m/s and VLA [5,15) degrees. Fielding location uses the selected glove/pickup point and the engine's 50 m radius. Reach scans end at the estimated first 50 m crossing or known outfielder touch, whichever comes first. The scan uses live lane/distance filters, air risk and sampling, then relaxed filters and 10 ms sampling. These are clean opportunities. The first bounce is projected, including on air catches. Fielding selections before an interrupted baserunning play are included with NoBattingResult. Transitions include swings in the target population on either side.",
            "full_games":"All aim settings use the same schedule, source rosters and initial game seeds. Each arm advances its own games, so decisions and later situations may diverge. Singles and home runs are measured per PA.",
        },
        "paired_swings":{
            "pooled":arms.iter().zip(&paired_totals).map(|(&(name, _), counts)| (name, counts.report()))
                .collect::<BTreeMap<_, _>>(),
            "reports":paired_reports,
        },
        "full_games":full_games,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn aim_settings_cross_the_two_intents_and_deduplicate_controls() {
        let parse = |extra: &[&str]| {
            let mut args = vec!["check", "--season", "2026", "--intent-aim-comparison"];
            args.extend_from_slice(extra);
            Args::try_parse_from(args).unwrap()
        };
        let configs = arms(&parse(&[]));
        let millimeters: Vec<_> = configs
            .iter()
            .map(|(_, offset)| (offset.contact_first_mm, offset.line_drive_mm))
            .collect();
        assert_eq!(millimeters, [(0, 20), (8, 20), (0, 32), (8, 32)]);
        let control = arms(&parse(&[
            "--contact-first-aim-mm",
            "-5",
            "--line-drive-aim-mm",
            "20",
        ]));
        assert_eq!(control.len(), 2);
        assert_eq!(control[1].1.contact_first_mm, -5);
        assert!(
            Args::try_parse_from(["check", "--season", "2026", "--contact-first-aim-mm", "8"])
                .is_err()
        );
    }

    #[test]
    fn target_single_destinations_cover_all_speeds_and_keep_fouls_out_of_fair_angles() {
        let replay = |outcome, flight| IntentAimPlay {
            batting: SwingReplay {
                launch_hla_deg: None,
                contact_z_m: 0.0,
                launch_spin: None,
                length_offset_terms: None,
                signed_thickness_offset_m: None,
                launch_geometry: None,
                exit_speed_retention: None,
                length_offset_m: 0.0,
                thickness_offset_m: 0.0,
                outfield_direct_out: false,
                contact_type:
                    saberbb::domain::resolver::batting_resolver::SwingContactType::SolidContact,
                double_fence: None,
                outcome,
                flight,
            },
            infield: None,
        };
        let single = replay(
            Some(BattingResult::Single),
            Some((OutboundResult::InField, 37.0, 5.0)),
        );
        let boundary = replay(
            Some(BattingResult::Single),
            Some((OutboundResult::InField, 50.0, 10.0)),
        );
        let mut counts = SwingCounts::default();
        counts.observe(
            single,
            replay(
                Some(BattingResult::Double),
                Some((OutboundResult::InField, 46.0, 20.0)),
            ),
        );
        counts.observe(
            single,
            replay(
                Some(BattingResult::Foul),
                Some((OutboundResult::Foul, 48.0, 9.0)),
            ),
        );
        counts.observe(single, replay(None, None));
        counts.observe(boundary, boundary);
        assert_eq!(counts.target_single_destinations["Double"]["20_to_40"], 1);
        assert_eq!(counts.target_single_destinations["Foul"]["foul_flight"], 1);
        assert_eq!(
            counts.target_single_destinations["NoBattingResult"]["no_launch"],
            1
        );
        assert!(!counts.target_single_destinations.contains_key("Single"));
        let report = counts.report();
        assert_eq!(report["fair_launches"], 2);
        assert_eq!(report["resolved_fair_swings"], 2);
        assert_eq!(report["hits_per_resolved_fair_swing"], 1.0);
        assert_eq!(report["outcome_stages"]["foul"], 1);
        assert_eq!(report["outcome_stages"]["whiff"], 1);
        assert_eq!(
            report["fair_launch_angle_distribution"]["10_to_20"]["share_of_fair"],
            0.5
        );
        assert_eq!(
            report["fair_launch_angle_distribution"]["5_to_10"]["launches"],
            0
        );
    }

    #[test]
    fn paired_ground_ball_single_can_move_to_a_foul_or_a_high_angle_home_run() {
        let replay = |batting| IntentAimPlay {
            batting,
            infield: None,
        };
        let single = replay(SwingReplay {
            launch_hla_deg: None,
            contact_z_m: 0.0,
            launch_spin: None,
            length_offset_terms: None,
            signed_thickness_offset_m: None,
            launch_geometry: None,
            exit_speed_retention: None,
            length_offset_m: 0.0,
            thickness_offset_m: 0.0,
            outfield_direct_out: false,
            contact_type:
                saberbb::domain::resolver::batting_resolver::SwingContactType::SolidContact,
            double_fence: None,
            outcome: Some(BattingResult::Single),
            flight: Some((OutboundResult::InField, 45.0, 0.0)),
        });
        let mut counts = SwingCounts::default();
        counts.observe(
            single,
            replay(SwingReplay {
                launch_hla_deg: None,
                contact_z_m: 0.0,
                launch_spin: None,
                length_offset_terms: None,
                signed_thickness_offset_m: None,
                launch_geometry: None,
                exit_speed_retention: None,
                length_offset_m: 0.0,
                thickness_offset_m: 0.0,
                outfield_direct_out: false,
                contact_type:
                    saberbb::domain::resolver::batting_resolver::SwingContactType::SolidContact,
                double_fence: None,
                outcome: Some(BattingResult::Foul),
                flight: Some((OutboundResult::Foul, 48.0, 31.0)),
            }),
        );
        counts.observe(
            single,
            replay(SwingReplay {
                launch_hla_deg: None,
                contact_z_m: 0.0,
                launch_spin: None,
                length_offset_terms: None,
                signed_thickness_offset_m: None,
                launch_geometry: None,
                exit_speed_retention: None,
                length_offset_m: 0.0,
                thickness_offset_m: 0.0,
                outfield_direct_out: false,
                contact_type:
                    saberbb::domain::resolver::batting_resolver::SwingContactType::SolidContact,
                double_fence: None,
                outcome: Some(BattingResult::HomeRun),
                flight: Some((OutboundResult::HomeRun, 45.0, 30.0)),
            }),
        );
        assert_eq!(counts.swings, 2);
        assert_eq!(counts.bands["foul"], 1);
        assert_eq!(counts.bands["hard_fair_30_to_40_deg"], 1);
        assert_eq!(counts.transitions[HARD_LOW]["foul"], 1);
        assert_eq!(
            counts.low_single_transitions["hard_fair_30_to_40_deg:HomeRun"],
            1
        );
        assert_eq!((counts.hard_low_singles, counts.home_runs), (0, 1));
    }
}
