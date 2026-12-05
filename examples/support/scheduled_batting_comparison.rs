use super::{
    Args, Counts, GameSchedule, accumulate, batted_ball_hit_conversion, bip_audit::is_bip,
    center_field_depth, center_liner_fielding,
    derived_seed, flight_carry_diagnostics, infield_position, lift_line_drive_transitions, outfield_alignment, outfield_depth_sweep,
    paired_airborne_lift, single_profile,
    upper_angle_batted_ball,
    upper_angle_fence_plays,
};
use anyhow::{Context, Result, ensure};
use saberbb::{
    config::load_app_config,
    domain::{
        game_service::{
            LIVE_COLLISION_POWER_RETAINED_FRACTION, ScheduledGameSimulation,
            roster_swing_power_median,
        },
        random_provider::RealRng,
        resolver::{
            batting_resolver::{
                with_bat_control_correction_trial, with_bat_transfer_trial,
                SCHEDULED_SPATIAL_BAT_CONTROL_RETENTION, SCHEDULED_TIMING_BAT_CONTROL_RETENTION,
                with_bat_control_correction_axes_trial,
                with_two_strike_bat_control_correction_trial,
            },
            fielding_physics::CatchType,
            fielding_resolver::{
                SCHEDULED_OUTFIELD_AIR_DIRECTION_EXTRA_DEG, with_outfield_air_direction_expansion,
            },
            pitching_resolver::{
                DEFAULT_PITCH_TIMING_OBSERVATION_NOISE_FLOOR_MM,
                with_pitch_timing_observation_noise_floor,
            },
        },
        shared::{
            game::{BattingResult, GameResult},
            game_state::{
                with_airborne_lift_audit, with_airborne_lift_line_drive_trace, with_fence_play_audit,
                ALIGNMENT_BASE_DEPTH_M, ALIGNMENT_DEEP_DEPTH_M, INFIELD_SHIFT_ANGLE_DEG,
                with_batter_outfield_depth_trial, with_infield_position_audit,
                with_center_field_depth_audit,
                with_center_field_depth_policy, CENTER_FIELD_DEPTH_DELTAS_M,
                with_middle_infield_shift_trial, with_outfield_alignment_audit,
                with_outfield_depth_audit, with_outfield_depth_trial,
            },
            game_stats::PlayerGameBatting,
        },
    },
    repositories::game_repository::{GameScheduleReader, SqlGameRepository},
};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

pub(super) const TWO_STRIKE_RETENTIONS: [f64; 3] = [1.0, 0.90, 0.80];
const HOME_RUN_ARMS: [(f64, f64); 6] = [
    (0.75, 0.98),
    (1.0, 0.98),
    (0.75, 0.99),
    (1.0, 0.99),
    (0.75, 1.0),
    (1.0, 1.0),
];
const CORRECTION_AXES_ARMS: [(&str, f64, f64); 3] = [
    ("baseline", 1.0, 1.0),
    ("both_75", 0.75, 0.75),
    ("spatial_75", 0.75, 1.0),
];

#[derive(Clone, Copy)]
pub(super) enum Comparison {
    BatControlCorrection,
    BatControlCorrectionAxes,
    TwoStrikeBatControlCorrection,
    BatTransfer,
    CollisionPower,
    HomeRunBalance,
    OutfieldAirDirection,
    OutfieldDepth,
    OutfieldAlignment,
    OutfieldDepthPolicy,
    InfieldPosition,
    InfieldPositionSeason,
    InfieldSingleProfile,
    CenterFieldDepthPolicy,
    PitchTimingNoiseFloor,
    BattedBallHitConversion,
}

impl Comparison {
    fn simulate<T>(self, factor: f64, run: impl FnOnce() -> T) -> T {
        match self {
            Self::BattedBallHitConversion | Self::CollisionPower | Self::HomeRunBalance => run(),
            Self::BatControlCorrection => with_bat_control_correction_trial(factor, run),
            Self::BatControlCorrectionAxes => {
                let (_, spatial, timing) = CORRECTION_AXES_ARMS[factor as usize];
                with_bat_control_correction_axes_trial(spatial, timing, run)
            }
            Self::TwoStrikeBatControlCorrection => {
                with_bat_control_correction_trial(1.0, || {
                    with_two_strike_bat_control_correction_trial(factor, run)
                })
            }
            Self::BatTransfer => with_bat_transfer_trial(factor, run),
            Self::OutfieldAirDirection => with_outfield_air_direction_expansion(factor, run),
            Self::OutfieldDepth | Self::OutfieldAlignment | Self::InfieldPosition => {
                with_outfield_depth_trial(factor as i8, run)
            }
            Self::OutfieldDepthPolicy => with_outfield_depth_trial(ALIGNMENT_BASE_DEPTH_M, run),
            Self::InfieldPositionSeason | Self::InfieldSingleProfile => with_outfield_depth_trial(ALIGNMENT_BASE_DEPTH_M, || {
                with_middle_infield_shift_trial(factor > 0.0, run)
            }),
            Self::CenterFieldDepthPolicy => with_outfield_depth_trial(ALIGNMENT_BASE_DEPTH_M, || {
                with_middle_infield_shift_trial(true, run)
            }),
            Self::PitchTimingNoiseFloor => {
                with_pitch_timing_observation_noise_floor(factor / 1000.0, run)
            }
        }
    }
}

fn required_batting_pa(team_games: u64) -> u64 {
    (31 * team_games + 5) / 10
}

fn qualified_batting(
    players: &BTreeMap<i64, Counts>,
    teams: &BTreeMap<u16, Counts>,
    roster: &BTreeMap<i64, u16>,
) -> Value {
    let mut ranked = Vec::new();
    for (&id, counts) in players {
        let required_pa = required_batting_pa(teams[&roster[&id]].games);
        if counts.ab > 0 && counts.pa >= required_pa {
            let hits = counts.single + counts.double + counts.triple + counts.hr;
            ranked.push((id, hits as f64 / counts.ab as f64, counts));
        }
    }
    ranked.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let mut ba_bands = BTreeMap::from([
        ("below_200", 0),
        ("200_to_249", 0),
        ("250_to_299", 0),
        ("300_to_349", 0),
        ("350_to_399", 0),
        ("400_or_higher", 0),
    ]);
    for &(_, ba, _) in &ranked {
        let band = if ba < 0.200 {
            "below_200"
        } else if ba < 0.250 {
            "200_to_249"
        } else if ba < 0.300 {
            "250_to_299"
        } else if ba < 0.350 {
            "300_to_349"
        } else if ba < 0.400 {
            "350_to_399"
        } else {
            "400_or_higher"
        };
        *ba_bands.get_mut(band).unwrap() += 1;
    }
    json!({
        "qualified_batters": ranked.len(),
        "ba_bands": ba_bands,
        "qualified_at_least_400": ranked.iter().take_while(|(_, ba, _)| *ba >= 0.400).count(),
        "max_qualified_ba": ranked.first().map(|(_, ba, _)| *ba),
        "max_home_runs": players.values().map(|counts| counts.hr).max(),
        "top_qualified": ranked.iter().take(10).map(|(id, ba, counts)| json!({
            "batter_id": id, "ba": ba, "pa": counts.pa, "ab": counts.ab,
            "strikeouts": counts.strikeouts, "hr": counts.hr,
        })).collect::<Vec<_>>(),
    })
}

#[derive(Default, Serialize)]
struct LaunchCounts {
    fair_launches: u64,
    hard_fair_ev_ge_45: u64,
    hard_lift_ev_ge_40_vla_30_to_40: u64,
    home_runs_in_hard_lift_ev_ge_40_vla_30_to_40: u64,
}

impl LaunchCounts {
    fn observe(&mut self, batting: &PlayerGameBatting) {
        if !is_bip(batting.result) && batting.result != BattingResult::HomeRun {
            return;
        }
        let ball = &batting.ball;
        if !ball.launch_speed.is_finite() || ball.launch_speed <= 0.0 {
            return;
        }
        self.fair_launches += 1;
        self.hard_fair_ev_ge_45 += u64::from(ball.launch_speed >= 45.0);
        if ball.launch_speed >= 40.0 && (30.0..40.0).contains(&ball.launch_angle) {
            self.hard_lift_ev_ge_40_vla_30_to_40 += 1;
            self.home_runs_in_hard_lift_ev_ge_40_vla_30_to_40 +=
                u64::from(batting.result == BattingResult::HomeRun);
        }
    }

    fn merge(&mut self, other: Self) {
        self.fair_launches += other.fair_launches;
        self.hard_fair_ev_ge_45 += other.hard_fair_ev_ge_45;
        self.hard_lift_ev_ge_40_vla_30_to_40 += other.hard_lift_ev_ge_40_vla_30_to_40;
        self.home_runs_in_hard_lift_ev_ge_40_vla_30_to_40 +=
            other.home_runs_in_hard_lift_ev_ge_40_vla_30_to_40;
    }
}

#[derive(Default, Serialize)]
struct FieldingCounts {
    outfield_fly_outs: u64,
    direction_excluded_outfield_fly_outs: u64,
}

impl FieldingCounts {
    fn observe(&mut self, result: &GameResult) {
        let excluded: BTreeSet<_> = result
            .player_fielding_candidates
            .iter()
            .filter(|candidate| {
                let diagnostics = candidate.diagnostics;
                diagnostics.selected && !diagnostics.lane_eligible && diagnostics.distance_eligible
            })
            .map(|candidate| (candidate.count_seq, candidate.diagnostics.fielder_id))
            .collect();
        for play in &result.player_fieldings {
            if play.seq == 1
                && play.catch_diagnostics.is_some_and(|catch| {
                    catch.fielder_position.is_outfielder()
                        && catch.catch_type == CatchType::DirectFly
                        && catch.error_type.is_none()
                })
            {
                self.outfield_fly_outs += 1;
                self.direction_excluded_outfield_fly_outs += u64::from(
                    excluded.contains(&(play.count_seq, play.catch_fielder_id)),
                );
            }
        }
    }

    fn merge(&mut self, other: Self) {
        self.outfield_fly_outs += other.outfield_fly_outs;
        self.direction_excluded_outfield_fly_outs += other.direction_excluded_outfield_fly_outs;
    }
}

/// Exact decomposition of H/AB versus the same arm's league without this hitter.
fn batting_average_drivers(batter: &Counts, league: &Counts) -> Value {
    let batter_bip = batter.ab - batter.strikeouts - batter.hr;
    let league_bip = league.ab - league.strikeouts - league.hr;
    let rest_bip = league_bip - batter_bip;
    if batter_bip == 0 || rest_bip == 0 {
        return Value::Null;
    }
    let rest_ab = (league.ab - batter.ab) as f64;
    let batter_ab = batter.ab as f64;
    let k = batter.strikeouts as f64 / batter_ab;
    let rest_k = (league.strikeouts - batter.strikeouts) as f64 / rest_ab;
    let hr = batter.hr as f64 / batter_ab;
    let rest_hr = (league.hr - batter.hr) as f64 / rest_ab;
    let bip = batter_bip as f64 / batter_ab;
    let rest_bip_rate = rest_bip as f64 / rest_ab;
    let hit_on_bip = [batter.single, batter.double, batter.triple]
        .map(|hits| hits as f64 / batter_bip as f64);
    let rest_hit_on_bip = [league.single - batter.single, league.double - batter.double, league.triple - batter.triple]
        .map(|hits| hits as f64 / rest_bip as f64);
    let babip = hit_on_bip.iter().sum::<f64>();
    let rest_babip = rest_hit_on_bip.iter().sum::<f64>();
    // Symmetric product decomposition of BA = HR/AB + (1 - K/AB - HR/AB) * BABIP.
    let mean_babip = (babip + rest_babip) / 2.0;
    let mean_bip_rate = (bip + rest_bip_rate) / 2.0;
    let strikeout_effect = (rest_k - k) * mean_babip;
    let home_run_effect = (hr - rest_hr) * (1.0 - mean_babip);
    let conversion = std::array::from_fn::<_, 3, _>(|i| {
        (hit_on_bip[i] - rest_hit_on_bip[i]) * mean_bip_rate
    });
    json!({
        "batter": { "ba": hr + bip * babip, "k_per_ab": k, "hr_per_ab": hr, "bip_per_ab": bip, "babip": babip },
        "rest_of_league": { "ba": rest_hr + rest_bip_rate * rest_babip, "k_per_ab": rest_k, "hr_per_ab": rest_hr, "bip_per_ab": rest_bip_rate, "babip": rest_babip },
        "ba_difference": (hr + bip * babip) - (rest_hr + rest_bip_rate * rest_babip),
        "ba_effects": {
            "strikeouts": strikeout_effect,
            "home_runs": home_run_effect,
            "hit_conversion": conversion.iter().sum::<f64>(),
            "hit_conversion_by_result": {
                "single": conversion[0], "double": conversion[1], "triple": conversion[2],
            },
        },
    })
}

#[derive(Default)]
struct Summary {
    league: Counts,
    league_launches: LaunchCounts,
    fielding: FieldingCounts,
    batter: Counts,
    batter_launches: LaunchCounts,
    tracked_batters: BTreeMap<i64, Counts>,
}

impl Summary {
    fn report_batting_average_drivers(&self) -> Value {
        json!(self.tracked_batters.iter().map(|(&id, counts)| {
            json!({"batter_id": id, "decomposition": batting_average_drivers(counts, &self.league)})
        }).collect::<Vec<_>>())
    }

    fn report(&self, batter_id: Option<i64>, required_pa: Option<&BTreeMap<i64, u64>>) -> Value {
        let mut league = self.league.json();
        league["doubles_per_pa"] = json!((self.league.pa > 0)
            .then(|| self.league.double as f64 / self.league.pa as f64));
        let mut report = json!({
            "league": league,
            "league_launches": self.league_launches,
            "league_fielding": self.fielding,
            "selected_batter": batter_id.map(|id| json!({
                "batter_id": id,
                "batting": self.batter.json(),
                "launches": self.batter_launches,
            })),
        });
        if !self.tracked_batters.is_empty() {
            report["tracked_batters"] = json!(
                self.tracked_batters
                    .iter()
                    .map(|(&id, counts)| {
                        let mut row = json!({"batter_id": id, "batting": counts.json()});
                        if let Some(required_pa) = required_pa {
                            let minimum = required_pa[&id];
                            row["required_pa"] = json!(minimum);
                            row["qualified"] = json!(counts.ab > 0 && counts.pa >= minimum);
                        }
                        row
                    })
                    .collect::<Vec<_>>()
            );
        }
        report
    }

    fn merge(&mut self, other: Self) {
        self.league.merge(other.league);
        self.league_launches.merge(other.league_launches);
        self.fielding.merge(other.fielding);
        self.batter.merge(other.batter);
        self.batter_launches.merge(other.batter_launches);
        for (id, counts) in other.tracked_batters {
            self.tracked_batters.entry(id).or_default().merge(counts);
        }
    }
}

pub(super) fn run(
    args: &Args,
    games: &[GameSchedule],
    repo: &SqlGameRepository,
    input_hash: &str,
    comparison: Comparison,
) -> Result<Value> {
    let (batter_id, factors, factor_key, intervention): (_, &[f64], _, _) = match comparison {
        Comparison::BatControlCorrection => (
            args.bat_control_correction_batter_id,
            &[1.0, 0.75, 0.50],
            "retained_fraction_above_half_correction",
            "Each arm scales only the part of the adapt_to_pitch correction above 50%.",
        ),
        Comparison::BatControlCorrectionAxes => (
            args.bat_control_correction_batter_id,
            &[0.0, 1.0, 2.0],
            "bat_control_correction_arm",
            "Compare 100% retention, 75% retention on position and timing, and 75% retention on position only. Retention applies only to the part of the adapt_to_pitch correction above 50%. Hitter attributes, swing execution noise, and batting angle calculations use the ordinary model.",
        ),
        Comparison::TwoStrikeBatControlCorrection => (
            args.bat_control_correction_batter_id,
            &TWO_STRIKE_RETENTIONS,
            "retained_fraction_above_half_correction",
            "Each arm scales only the part of the adapt_to_pitch correction above 50%, and only on two-strike swings. Qualification is 3.1 PA per simulated team game, rounded half up. The diagnostic AB counts sacrifice-fly outs as at-bats.",
        ),
        Comparison::BatTransfer => (
            args.bat_transfer_batter_id,
            &[1.0, 0.99, 0.98],
            "bat_transfer_scale",
            "Each arm scales the bat contribution to final exit speed after contact evaluation.",
        ),
        Comparison::CollisionPower => (
            args.bat_transfer_batter_id,
            &[LIVE_COLLISION_POWER_RETAINED_FRACTION, 0.375, 0.5, 0.75],
            "collision_power_retained_fraction",
            "Each arm changes the retained difference between each batter's collision coefficient and the roster-median coefficient. The ordinary scheduled game uses the other configured settings.",
        ),
        Comparison::HomeRunBalance => (
            args.bat_transfer_batter_id,
            &[0.0, 1.0, 2.0, 3.0, 4.0, 5.0],
            "home_run_balance_arm",
            "Compare collision-power retention of 0.75 and 1.0 at bat transfer scales of 0.98, 0.99, and 1.0.",
        ),
        Comparison::OutfieldAirDirection => (
            args.outfield_air_direction_batter_id,
            if args.outfield_air_direction_small_angle_sweep {
                &[0.0, 1.0, 2.0, 3.0, 5.0]
            } else if args.outfield_air_direction_sweep {
                &[0.0, 5.0, 10.0, f64::INFINITY]
            } else {
                &[0.0, f64::INFINITY]
            },
            "outfield_air_direction_trial",
            "When the ordinary search finds no airborne attempt, the trial admits direction-excluded outfielders that pass the distance filter to the pre-impact search. The sweep widens each side of the usual direction range by the recorded angle. A null angle allows all directions.",
        ),
        Comparison::PitchTimingNoiseFloor => (
            None,
            &[0.0, 18.9, DEFAULT_PITCH_TIMING_OBSERVATION_NOISE_FLOOR_MM],
            "pitch_timing_observation_noise_floor_mm",
            "The position-noise floor is an absolute value in millimeters and applies to both sampled observations and estimated uncertainty. Qualification is 3.1 PA per simulated team game, rounded half up. The diagnostic AB counts sacrifice-fly outs as at-bats.",
        ),
        Comparison::OutfieldDepth => (
            None,
            &[0.0, 3.0, 6.0],
            "outfield_depth_offset_m",
            "Each arm moves all three outfielders radially farther from home by the specified \
             depth, with their usual starting angles. Qualification is 3.1 PA per simulated \
             team game, rounded half up. Diagnostic AB counts sacrifice-fly outs as at-bats.",
        ),
        Comparison::OutfieldAlignment => (
            None,
            &[ALIGNMENT_BASE_DEPTH_M as f64],
            "outfield_depth_offset_m",
            "The scheduled game uses the fixed baseline depth. Depth-only, pull-side-only and \
             combined alignments replay the same contacts using a separately scouted batter profile.",
        ),
        Comparison::OutfieldDepthPolicy => (
            None,
            &[0.0, 1.0],
            "outfield_depth_policy",
            "The fixed arm uses +3 m against every batter. The batter-specific arm uses +6 m \
             against hitters flagged by the separate scouting seed, and +3 m otherwise. \
             Qualification is 3.1 PA per simulated team game, rounded half up. Diagnostic AB \
             counts sacrifice-fly outs as at-bats.",
        ),
        Comparison::InfieldPosition => (
            None,
            &[ALIGNMENT_BASE_DEPTH_M as f64],
            "outfield_depth_offset_m",
            "The live game plays at the usual infield angles. The infield position audit \
             replays its fair grounders at three alternate middle-infield alignments.",
        ),
        Comparison::InfieldPositionSeason => (
            None,
            &[0.0, INFIELD_SHIFT_ANGLE_DEG],
            "middle_infield_angle_toward_second_deg",
            "Both arms keep the outfield depth at +3 m. The trial plays both teams with the \
             shortstop and second baseman 4 degrees toward second base. Double plays count \
             batting results scored as DoublePlay. Qualification is 3.1 PA per simulated \
             team game, rounded half up. Diagnostic AB counts sacrifice-fly outs as at-bats.",
        ),
        Comparison::InfieldSingleProfile => (
            None,
            &[INFIELD_SHIFT_ANGLE_DEG],
            "middle_infield_angle_toward_second_deg",
            "The single profile uses +3 m outfield depth and the 4-degree inward middle-infield alignment.",
        ),
        Comparison::CenterFieldDepthPolicy => (
            None,
            &[0.0, CENTER_FIELD_DEPTH_DELTAS_M[0] as f64],
            "target_center_field_depth_delta_m",
            "Full games use +3 m outfield depth and 4-degree inward middle-infield alignment. The trial applies an additional 3 m toward home for center field only, while the selected batter is at the plate.",
        ),
        Comparison::BattedBallHitConversion => (
            None,
            &[DEFAULT_PITCH_TIMING_OBSERVATION_NOISE_FLOOR_MM],
            "pitch_timing_observation_noise_floor_mm",
            "Batted-ball hit conversion uses the live timing floor. Hit rates count singles, doubles \
             and triples per non-home-run ball in play. Home runs are counted separately. Matched \
             comparisons use bands with known launch inputs and balls in play for both the batter \
             and the rest of the league. The mix difference is the rest-of-league hit rate weighted \
             by the batter's mix minus the rest-of-league rate across common bands. The conversion \
             difference is the batter's actual rate minus the mix-weighted rate. Detailed band \
             counts are pooled across seeds.",
        ),
    };
    if let Some(id) = batter_id {
        ensure!(
            games.iter().any(|game| {
                game.away_team
                    .players
                    .iter()
                    .chain(&game.home_team.players)
                    .any(|player| player.info.id == id)
            }),
            "batter {id} is missing from the selected regular-season rosters"
        );
    }
    let simulation = ScheduledGameSimulation::new(load_app_config()?.simulation)?;
    let audit_hit_conversion = matches!(comparison, Comparison::BattedBallHitConversion);
    if audit_hit_conversion || matches!(comparison, Comparison::PitchTimingNoiseFloor) {
        ensure!(
            simulation.settings().observe_pitch_timing,
            "the timing floor comparison and hit conversion audit require simulation.observe_pitch_timing=true"
        );
    }
    let power_median = roster_swing_power_median(repo.load_season_roster_swing_powers(args.season)?)?;
    let roster = matches!(
        comparison,
        Comparison::TwoStrikeBatControlCorrection
            | Comparison::CollisionPower
            | Comparison::HomeRunBalance
            | Comparison::BatControlCorrectionAxes
            | Comparison::PitchTimingNoiseFloor
            | Comparison::BattedBallHitConversion
            | Comparison::OutfieldDepth
            | Comparison::OutfieldAlignment
            | Comparison::OutfieldDepthPolicy
            | Comparison::InfieldPosition
            | Comparison::InfieldPositionSeason
            | Comparison::InfieldSingleProfile
            | Comparison::CenterFieldDepthPolicy
    )
    .then(|| {
        games
            .iter()
            .flat_map(|game| [&game.away_team, &game.home_team])
            .flat_map(|team| team.players.iter().map(move |player| (player.info.id, team.id)))
            .collect::<BTreeMap<_, _>>()
    });
    let tracked_ids: BTreeSet<_> = match comparison {
        Comparison::BatControlCorrectionAxes => args.bat_control_correction_batter_ids.as_slice(),
        Comparison::BattedBallHitConversion => args.batted_ball_hit_conversion_batter_ids.as_slice(),
        Comparison::PitchTimingNoiseFloor => args.pitch_timing_noise_floor_batter_ids.as_slice(),
        Comparison::OutfieldDepth => args.outfield_depth_batter_ids.as_slice(),
        Comparison::OutfieldAlignment => args.outfield_alignment_batter_ids.as_slice(),
        Comparison::OutfieldDepthPolicy => args.outfield_depth_policy_batter_ids.as_slice(),
        Comparison::InfieldPosition => args.infield_position_batter_ids.as_slice(),
        Comparison::InfieldPositionSeason => args.infield_position_comparison_batter_ids.as_slice(),
        Comparison::InfieldSingleProfile | Comparison::CenterFieldDepthPolicy => args.single_profile_batter_ids.as_slice(),
        _ => &[],
    }
    .iter()
    .copied()
    .collect();
    let report_ba_drivers = matches!(comparison, Comparison::BatControlCorrectionAxes) && !tracked_ids.is_empty();
    for id in &tracked_ids {
        ensure!(
            roster.as_ref().is_some_and(|roster| roster.contains_key(id)),
            "batter {id} is missing from the selected regular-season rosters"
        );
    }
    let is_depth_policy = matches!(comparison, Comparison::OutfieldDepthPolicy);
    let scouting = if is_depth_policy || matches!(comparison, Comparison::OutfieldAlignment) {
        Some(outfield_alignment::Scouting::run(args, games, repo, &simulation, power_median)?)
    } else {
        None
    };
    let deep_batters = scouting.as_ref().filter(|_| is_depth_policy).map(|scouting| {
        Arc::new(
            scouting.alignments.iter()
                .filter_map(|(&id, alignment)| alignment.deeper.then_some(id))
                .collect::<BTreeSet<_>>(),
        )
    });
    let mut arms = Vec::new();
    let policy_batters = matches!(comparison, Comparison::CenterFieldDepthPolicy)
        .then(|| Arc::new(tracked_ids.clone()));
    let is_infield_season = matches!(comparison, Comparison::InfieldPositionSeason | Comparison::InfieldSingleProfile | Comparison::CenterFieldDepthPolicy);
    let new_single_profile = || matches!(comparison, Comparison::InfieldSingleProfile | Comparison::CenterFieldDepthPolicy)
        .then(|| single_profile::Audit::new(&tracked_ids));
    let new_center_policy = || policy_batters.as_ref()
        .map(|batters| center_field_depth::PolicyAudit::new(batters));
    for &factor in factors {
        let arm_simulation = match comparison {
            Comparison::HomeRunBalance => {
                let (power, transfer) = HOME_RUN_ARMS[factor as usize];
                let mut settings = simulation.settings().clone();
                settings.collision_power_retained_fraction = power;
                settings.bat_transfer_scale = transfer;
                Some(ScheduledGameSimulation::new(settings)?)
            }
            Comparison::CollisionPower => {
                let mut settings = simulation.settings().clone();
                settings.collision_power_retained_fraction = factor;
                Some(ScheduledGameSimulation::new(settings)?)
            }
            _ => None,
        };
        let game_simulation = arm_simulation.as_ref().unwrap_or(&simulation);
        let correction_axes = matches!(comparison, Comparison::BatControlCorrectionAxes)
            .then(|| CORRECTION_AXES_ARMS[factor as usize]);
        let deep_batters_for_arm = deep_batters.as_ref().filter(|_| factor == 1.0);
        let depth_policy = is_depth_policy.then_some(if deep_batters_for_arm.is_some() {
            "batter_specific"
        } else {
            "fixed"
        });
        let label = if matches!(comparison, Comparison::OutfieldAirDirection) {
            if factor.is_infinite() {
                "outfield direction unrestricted".to_owned()
            } else {
                format!("outfield direction extra angle {factor} deg")
            }
        } else if let Some((arm, _, _)) = correction_axes {
            format!("{factor_key}={arm}")
        } else if let Some(policy) = depth_policy {
            format!("{factor_key}={policy}")
        } else {
            format!("{factor_key}={factor}")
        };
        let mut pooled = Summary::default();
        let new_audit =
            || audit_hit_conversion.then(|| batted_ball_hit_conversion::Audit::new(&tracked_ids));
        let mut pooled_hit_conversion = new_audit();
        let new_upper_angle = || {
            args.upper_angle_batted_ball_diagnostics
                .then(|| upper_angle_batted_ball::Audit::new(&tracked_ids))
        };
        let mut pooled_upper_angle = new_upper_angle();
        let new_fence_audit = || {
            args.upper_angle_fence_play_diagnostics
                .then(|| upper_angle_fence_plays::Audit::new(&tracked_ids))
        };
        let mut pooled_fence = new_fence_audit();
        let new_carry_audit = || {
            args.flight_carry_diagnostics
                .then(|| flight_carry_diagnostics::Audit::new(&tracked_ids))
        };
        let mut pooled_carry = new_carry_audit();
        let new_lift_audit = || {
            args.paired_airborne_lift_diagnostics
                .then(|| paired_airborne_lift::Audit::new(&tracked_ids))
        };
        let mut pooled_lift = new_lift_audit();
        let new_line_drive_audit = || {
            args.lift_line_drive_transitions
                .then(|| lift_line_drive_transitions::Audit::new(&tracked_ids))
        };
        let mut pooled_line_drives = new_line_drive_audit();
        let new_depth_audit = || {
            args.outfield_depth_sweep
                .then(|| outfield_depth_sweep::Audit::new(&tracked_ids))
        };
        let mut pooled_depth = new_depth_audit();
        let new_alignment_audit = || {
            matches!(comparison, Comparison::OutfieldAlignment)
                .then(|| outfield_alignment::Audit::new(&tracked_ids))
        };
        let mut pooled_alignment = new_alignment_audit();
        let new_infield_audit = || matches!(comparison, Comparison::InfieldPosition)
            .then(|| infield_position::Audit::new(&tracked_ids));
        let mut pooled_infield = new_infield_audit();
        let mut pooled_single_profile = new_single_profile();
        let mut pooled_center_liners = args.center_liner_fielding.then(center_liner_fielding::Audit::default);
        let new_center_depth = || {
            args.center_field_depth_sweep
                .then(|| center_field_depth::Audit::new(&tracked_ids))
        };
        let mut pooled_center_depth = new_center_depth();
        let mut pooled_center_policy = new_center_policy();
        let mut pooled_double_plays = 0_u64;
        let mut reports = Vec::new();
        for &seed in &args.seeds {
            let mut summary = Summary::default();
            let mut hit_conversion = new_audit();
            let mut upper_angle = new_upper_angle();
            let mut fence = new_fence_audit();
            let mut carry = new_carry_audit();
            let mut lift = new_lift_audit();
            let mut line_drives = new_line_drive_audit();
            let mut depth = new_depth_audit();
            let mut alignment = new_alignment_audit();
            let mut infield = new_infield_audit();
            let mut single_profile = new_single_profile();
            let mut center_liners = args.center_liner_fielding.then(center_liner_fielding::Audit::default);
            let mut center_depth = new_center_depth();
            let mut center_policy = new_center_policy();
            let mut double_plays = 0_u64;
            let mut teams = BTreeMap::new();
            let mut players = BTreeMap::new();
            for game in games {
                let simulate = || {
                    let play_game = || {
                        game_simulation.simulate(
                            repo,
                            game.clone(),
                            Box::new(RealRng::from_seed(derived_seed(seed, game.id))),
                            power_median,
                            Some(args.max_pitches),
                            false,
                        )
                    };
                    if let Some(deep_batters) = deep_batters_for_arm {
                        with_batter_outfield_depth_trial(Arc::clone(deep_batters), play_game)
                    } else {
                        comparison.simulate(factor, play_game)
                    }
                };
                let alignment_audit = alignment.as_mut();
                let infield_audit = infield.as_mut();
                let simulate_with_alignment = || {
                    if let Some(audit) = infield_audit {
                        let (result, plays) = with_infield_position_audit(simulate);
                        audit.observe(&plays);
                        result
                    } else if let Some((scouting, audit)) = scouting.as_ref().zip(alignment_audit) {
                        let (result, plays) = with_outfield_alignment_audit(scouting.alignments.clone(), simulate);
                        audit.observe(&plays);
                        result
                    } else {
                        simulate()
                    }
                };
                let simulate_and_capture_fence = || {
                    if fence.is_some() {
                        with_fence_play_audit(simulate_with_alignment)
                    } else {
                        (simulate_with_alignment(), Vec::new())
                    }
                };
                let simulate_and_capture_lift = || {
                    if line_drives.is_some() {
                        with_airborne_lift_line_drive_trace(simulate_and_capture_fence)
                    } else if lift.is_some() {
                        with_airborne_lift_audit(simulate_and_capture_fence)
                    } else {
                        (simulate_and_capture_fence(), Vec::new())
                    }
                };
                let simulate_with_depth_audit = || {
                    if depth.is_some() {
                        with_outfield_depth_audit(simulate_and_capture_lift)
                    } else {
                        (simulate_and_capture_lift(), Vec::new())
                    }
                };
                let simulate_with_center_sweep = || {
                    if center_depth.is_some() {
                        with_center_field_depth_audit(simulate_with_depth_audit)
                    } else {
                        (simulate_with_depth_audit(), Vec::new())
                    }
                };
                let ((simulation_result, center_depth_plays), policy_plays) = if let Some(ids) = &policy_batters {
                    with_center_field_depth_policy(Arc::clone(ids), factor as i8, simulate_with_center_sweep)
                } else {
                    (simulate_with_center_sweep(), Vec::new())
                };
                let (((result, fence_plays), lift_plays), depth_plays) = simulation_result;
                if let Some(audit) = &mut depth {
                    audit.observe(&depth_plays);
                }
                if let Some(audit) = &mut lift {
                    audit.observe(&lift_plays);
                }
                if let Some(audit) = &mut line_drives {
                    audit.observe(seed, game.id, game.stadium.id, lift_plays);
                }
                let result = result.with_context(|| format!("{label}, seed {seed}, game {}", game.id))?;
                if let Some(audit) = &mut center_depth {
                    audit.observe(&center_depth_plays, &result);
                }
                if let Some(audit) = &mut center_policy {
                    audit.observe(&policy_plays, &result);
                }
                if let Some(audit) = &mut fence {
                    audit.observe(seed, game, &result, fence_plays)?;
                }
                accumulate(&mut summary.league, &mut teams, &mut players, game, &result)?;
                summary.fielding.observe(&result);
                if let Some(audit) = &mut carry {
                    audit.observe(game, &result);
                }
                if let Some(audit) = &mut upper_angle {
                    audit.observe(game, &result);
                }
                if let Some(audit) = &mut center_liners {
                    audit.observe(seed, game, &result);
                }
                for batting in &result.player_battings {
                    summary.league_launches.observe(batting);
                    if is_infield_season && batting.result == BattingResult::DoublePlay {
                        double_plays += 1;
                    }
                    if let Some(audit) = &mut hit_conversion {
                        audit.observe(batting);
                    }
                    if let Some(audit) = &mut single_profile {
                        audit.observe(batting);
                    }
                    if Some(batting.batter_id) == batter_id {
                        summary.batter_launches.observe(batting);
                    }
                }
            }
            let qualified = roster.as_ref().map(|roster| qualified_batting(&players, &teams, roster));
            let mut tracked_required_pa = BTreeMap::new();
            if let Some(roster) = &roster {
                for &id in &tracked_ids {
                    tracked_required_pa.insert(id, required_batting_pa(teams[&roster[&id]].games));
                    summary
                        .tracked_batters
                        .insert(id, players.remove(&id).unwrap_or_default());
                }
            }
            if let Some(id) = batter_id {
                summary.batter = players.remove(&id).unwrap_or_default();
            }
            let mut report = summary.report(batter_id, Some(&tracked_required_pa));
            report["seed"] = json!(seed.to_string());
            if report_ba_drivers {
                report["batting_average_drivers"] = summary.report_batting_average_drivers();
            }
            if is_infield_season {
                report["league_fielding"]["double_plays"] = json!(double_plays);
                pooled_double_plays += double_plays;
            }
            if matches!(comparison, Comparison::CollisionPower | Comparison::HomeRunBalance) {
                let mut hitters = players.iter().collect::<Vec<_>>();
                hitters.extend(batter_id.as_ref().map(|id| (id, &summary.batter)));
                hitters.retain(|(_, line)| line.hr > 0);
                hitters.sort_unstable_by_key(|(id, line)| (std::cmp::Reverse(line.hr), **id));
                report["top_home_run_hitters"] = json!(hitters
                    .iter()
                    .take(10)
                    .map(|(id, line)| json!({
                        "batter_id": id, "hr": line.hr, "pa": line.pa,
                    }))
                    .collect::<Vec<_>>());
            }
            if let Some(qualified) = qualified {
                report["qualified_batting"] = qualified;
            }
            if let Some(audit) = hit_conversion {
                report["batted_ball_hit_conversion"] = audit.report(false);
                if let Some(pooled_audit) = &mut pooled_hit_conversion {
                    pooled_audit.merge(audit);
                }
            }
            if let Some(audit) = upper_angle {
                report["upper_angle_batted_ball"] = audit.report(false);
                if let Some(pooled_audit) = &mut pooled_upper_angle {
                    pooled_audit.merge(audit);
                }
            }
            if let Some(audit) = fence {
                report["upper_angle_fence_plays"] = audit.report(false);
                if let Some(pooled_audit) = &mut pooled_fence {
                    pooled_audit.merge(audit);
                }
            }
            if let Some(audit) = carry {
                report["flight_carry_diagnostics"] = audit.report(false);
                if let Some(pooled_audit) = &mut pooled_carry {
                    pooled_audit.merge(audit);
                }
            }
            if let Some(audit) = lift {
                report["paired_airborne_lift"] = audit.report(false);
                if let Some(pooled_audit) = &mut pooled_lift {
                    pooled_audit.merge(audit);
                }
            }
            if let Some(audit) = line_drives {
                report["lift_line_drive_transitions"] = audit.report(false);
                if let Some(pooled_audit) = &mut pooled_line_drives {
                    pooled_audit.merge(audit);
                }
            }
            if let Some(audit) = depth {
                report["outfield_depth_sweep"] = audit.report(false);
                if let Some(pooled_audit) = &mut pooled_depth {
                    pooled_audit.merge(audit);
                }
            }
            if let Some(audit) = alignment {
                report["outfield_alignment"] = audit.report();
                if let Some(pooled_audit) = &mut pooled_alignment {
                    pooled_audit.merge(audit);
                }
            }
            if let Some(audit) = infield {
                report["infield_position"] = audit.report();
                if let Some(pooled_audit) = &mut pooled_infield {
                    pooled_audit.merge(audit);
                }
            }
            if let Some(audit) = single_profile {
                report["single_profile"] = audit.report(false);
                if let Some(pooled_audit) = &mut pooled_single_profile {
                    pooled_audit.merge(audit);
                }
            }
            if let Some(audit) = center_liners {
                report["center_liner_fielding"] = audit.report(&tracked_ids, false);
                if let Some(pooled_audit) = &mut pooled_center_liners {
                    pooled_audit.merge(audit);
                }
            }
            if let Some(audit) = center_depth {
                report["center_field_depth_sweep"] = audit.report();
                if let Some(pooled_audit) = &mut pooled_center_depth {
                    pooled_audit.merge(audit);
                }
            }
            if let Some(audit) = center_policy {
                report["center_field_depth_policy"] = audit.report();
                if let Some(pooled_audit) = &mut pooled_center_policy {
                    pooled_audit.merge(audit);
                }
            }
            reports.push(report);
            pooled.merge(summary);
            eprintln!(
                "{label}, seed {seed}: {} games complete",
                games.len()
            );
        }
        let value = if let Some((arm, _, _)) = correction_axes {
            json!(arm)
        } else if let Some(policy) = depth_policy {
            json!(policy)
        } else if matches!(comparison, Comparison::OutfieldAirDirection) {
            json!(factor > 0.0)
        } else {
            json!(factor)
        };
        let mut arm = json!({
            (factor_key): value,
            "pooled": pooled.report(batter_id, None),
            "reports": reports,
        });
        if let Some((_, spatial, timing)) = correction_axes {
            arm["retained_spatial_fraction_above_half_correction"] = json!(spatial);
            arm["retained_timing_fraction_above_half_correction"] = json!(timing);
        }
        if matches!(comparison, Comparison::HomeRunBalance) {
            arm["collision_power_retained_fraction"] =
                json!(game_simulation.settings().collision_power_retained_fraction);
            arm["bat_transfer_scale"] = json!(game_simulation.settings().bat_transfer_scale);
        }
        if report_ba_drivers {
            arm["pooled"]["batting_average_drivers"] = pooled.report_batting_average_drivers();
        }
        if is_infield_season {
            arm["outfield_depth_offset_m"] = json!(ALIGNMENT_BASE_DEPTH_M);
            arm["pooled"]["league_fielding"]["double_plays"] = json!(pooled_double_plays);
        }
        if policy_batters.is_some() {
            arm["middle_infield_angle_toward_second_deg"] = json!(INFIELD_SHIFT_ANGLE_DEG);
        }
        if depth_policy.is_some() {
            arm["outfield_depth_offset_m"] = json!(ALIGNMENT_BASE_DEPTH_M);
            arm["eligible_batter_depth_offset_m"] = json!(if deep_batters_for_arm.is_some() {
                ALIGNMENT_DEEP_DEPTH_M
            } else {
                ALIGNMENT_BASE_DEPTH_M
            });
        }
        if matches!(comparison, Comparison::OutfieldAirDirection)
            && (args.outfield_air_direction_sweep || args.outfield_air_direction_small_angle_sweep)
        {
            arm["outfield_air_direction_extra_deg"] = json!(factor.is_finite().then_some(factor));
        }
        if let Some(audit) = pooled_hit_conversion {
            arm["pooled"]["batted_ball_hit_conversion"] = audit.report(true);
        }
        if let Some(audit) = pooled_upper_angle {
            arm["pooled"]["upper_angle_batted_ball"] = audit.report(true);
            arm["stadiums"] = json!(
                games.iter()
                    .map(|game| (game.stadium.id, &game.stadium.name))
                    .collect::<BTreeMap<_, _>>()
            );
        }
        if let Some(audit) = pooled_fence {
            arm["pooled"]["upper_angle_fence_plays"] = audit.report(true);
        }
        if let Some(audit) = pooled_carry {
            arm["pooled"]["flight_carry_diagnostics"] = audit.report(true);
        }
        if let Some(audit) = pooled_lift {
            arm["pooled"]["paired_airborne_lift"] = audit.report(true);
        }
        if let Some(audit) = pooled_line_drives {
            arm["pooled"]["lift_line_drive_transitions"] = audit.report(true);
        }
        if let Some(audit) = pooled_depth {
            arm["pooled"]["outfield_depth_sweep"] = audit.report(true);
        }
        if let Some((scouting, audit)) = scouting.as_ref().zip(pooled_alignment) {
            arm["outfield_scouting"] = scouting.report(&tracked_ids);
            arm["pooled"]["outfield_alignment"] = audit.report();
        }
        if let Some(audit) = pooled_infield {
            arm["pooled"]["infield_position"] = audit.report();
        }
        if let Some(audit) = pooled_single_profile {
            arm["pooled"]["single_profile"] = audit.report(true);
        }
        if let Some(audit) = pooled_center_liners {
            arm["pooled"]["center_liner_fielding"] = audit.report(&tracked_ids, true);
        }
        if let Some(audit) = pooled_center_depth {
            arm["pooled"]["center_field_depth_sweep"] = audit.report();
        }
        if let Some(audit) = pooled_center_policy {
            arm["pooled"]["center_field_depth_policy"] = audit.report();
        }
        arms.push(arm);
    }
    let mut report = json!({
        "season": args.season,
        "games_per_seed": games.len(),
        "inputs_sha256": input_hash,
        "engine_source_sha256": saberbb::domain::seeded_diagnostic::ENGINE,
        "simulation_settings": simulation.settings(),
        "roster_swing_power_median": power_median,
        "collision_power_retained_fraction": simulation.settings().collision_power_retained_fraction,
        "scheduled_bat_transfer_scale": simulation.settings().bat_transfer_scale,
        "scheduled_default_upper_spatial_bat_control_retention": SCHEDULED_SPATIAL_BAT_CONTROL_RETENTION,
        "scheduled_default_upper_timing_bat_control_retention": SCHEDULED_TIMING_BAT_CONTROL_RETENTION,
        "scheduled_outfield_air_direction_extra_deg": SCHEDULED_OUTFIELD_AIR_DIRECTION_EXTRA_DEG,
        "definition": format!(
            "Reuse the same regular-season games, diagnostic seeds and saved pregame history. \
             {intervention} A full game follows its own outcomes. Subsequent games use source DB history. \
             Fair launch counts include recorded home runs and fair balls in play with positive exit speed. \
             Launch angle bounds are inclusive below and exclusive above."
        ),
        "arms": arms,
    });
    if let Some(scouting) = scouting.filter(|_| is_depth_policy) {
        report["outfield_scouting"] = scouting.report(&tracked_ids);
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batting_average_drivers_reconcile_with_the_league_excluding_the_batter() {
        let batter = Counts {
            ab: 100, strikeouts: 10, hr: 10, single: 25, double: 6, triple: 1,
            ..Counts::default()
        };
        let league = Counts {
            ab: 200, strikeouts: 40, hr: 15, single: 41, double: 9, triple: 1,
            ..Counts::default()
        };
        let report = batting_average_drivers(&batter, &league);
        let near = |actual: f64, expected: f64| assert!((actual - expected).abs() < 1e-12);
        let number = |value: &Value| value.as_f64().unwrap();
        near(number(&report["batter"]["ba"]), 0.42);
        near(number(&report["rest_of_league"]["ba"]), 0.24);
        let effects = &report["ba_effects"];
        near(
            number(&effects["strikeouts"]) + number(&effects["home_runs"])
                + number(&effects["hit_conversion"]),
            0.18,
        );
        near(
            effects["hit_conversion_by_result"].as_object().unwrap().values().map(number).sum(),
            number(&effects["hit_conversion"]),
        );
        assert!(batting_average_drivers(&Counts::default(), &league).is_null());
    }
}
