use super::{Args, BattingResult, GameSchedule, RealRng, SqlGameRepository, derived_seed};
use anyhow::{Context, Result, ensure};
use saberbb::domain::{
    game_service::ScheduledGameSimulation,
    resolver::batting_resolver::SwingContactType,
    shared::game_state::{
        ABILITY_NAMES, BatterAbilityReplay, JointAbilityOutcome, JointAbilityReference,
        batting_ability_values, outstanding_ability_subsets, with_joint_ability_audit,
    },
};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default, Serialize)]
struct Outcomes {
    swings: u64,
    misses: u64,
    solid_contacts: u64,
    fair_balls: u64,
    hard_fair_balls: u64,
    hard_air_balls: u64,
    doubles: u64,
    home_runs: u64,
}

impl Outcomes {
    fn observe(&mut self, outcome: JointAbilityOutcome) {
        self.swings += 1;
        self.misses += u64::from(outcome.contact_type == SwingContactType::SwungAndMiss);
        self.solid_contacts += u64::from(outcome.contact_type == SwingContactType::SolidContact);
        self.doubles += u64::from(outcome.batting.result == Some(BattingResult::Double));
        self.home_runs += u64::from(outcome.batting.result == Some(BattingResult::HomeRun));
        if let Some(ball) = outcome.batting.fair_ball {
            self.fair_balls += 1;
            self.hard_fair_balls += u64::from(ball.launch_speed >= 40.0);
            self.hard_air_balls +=
                u64::from(ball.launch_speed >= 40.0 && (20.0..50.0).contains(&ball.launch_angle));
        }
    }
}

#[derive(Default, Serialize)]
struct SubsetTotals {
    live: Outcomes,
    median_reset: Outcomes,
    or_correction: Outcomes,
    candidate_axis_counts: [u64; 6],
}

#[derive(Default, Serialize)]
struct BatterTotals {
    factorial: [Outcomes; 8],
    individual_only: Outcomes,
    individual_or_group: Outcomes,
    group_eligible_swings: u64,
    group_selected_swings: u64,
    swings_voided_by_balk: u64,
    eye_timing_factorial: [Outcomes; 4],
    eye_timing_or_correction: Outcomes,
    eye_timing_candidate_axis_counts: [u64; 6],
    outstanding_subsets: BTreeMap<u8, SubsetTotals>,
}

fn sorted_values(ratings: impl Iterator<Item = f64>) -> Vec<f64> {
    let mut values: Vec<_> = ratings.collect();
    values.sort_by(f64::total_cmp);
    values
}

fn median(sorted: &[f64]) -> f64 {
    sorted[(sorted.len() - 1) / 2].midpoint(sorted[sorted.len() / 2])
}

fn upper_threshold(sorted: &[f64]) -> f64 {
    sorted[(4 * sorted.len()).div_ceil(5) - 1]
}

pub(super) fn run(
    args: &Args,
    games: &[GameSchedule],
    conn: &rusqlite::Connection,
    repo: &SqlGameRepository,
    input_hash: &str,
) -> Result<Value> {
    let ids: BTreeSet<_> = args.joint_batting_ability_batters.iter().copied().collect();
    ensure!(
        ids.len() == args.joint_batting_ability_batters.len(),
        "duplicate batter IDs"
    );
    let roster: BTreeMap<_, _> = games
        .iter()
        .flat_map(|game| game.away_team.players.iter().chain(&game.home_team.players))
        .filter(|player| player.defense_skills.pitcher.is_none())
        .filter_map(|player| {
            player
                .offense_skills
                .batter
                .map(|batter| (player.info.id, batter))
        })
        .collect();
    for id in &ids {
        ensure!(
            roster.contains_key(id),
            "batter {id} is not on the selected schedule"
        );
    }
    let saved = repo.replay_simulation_settings()?;
    let reference_simulation = ScheduledGameSimulation::new(saved.clone())?;
    let history = SqlGameRepository::replay_pregame(conn, games)?;
    let pregame = history
        .first()
        .context("No scheduled games for batting-ability reference")?;
    let live_ratings: BTreeMap<_, _> = roster
        .iter()
        .map(|(&id, batter)| {
            (
                id,
                batting_ability_values(
                    &reference_simulation.live_batter_abilities(*batter, pregame),
                ),
            )
        })
        .collect();
    let distribution: [Vec<f64>; 6] =
        std::array::from_fn(|axis| sorted_values(live_ratings.values().map(|rating| rating[axis])));
    let medians = std::array::from_fn(|axis| median(&distribution[axis]));
    let p80 = std::array::from_fn(|axis| upper_threshold(&distribution[axis]));
    let reference = JointAbilityReference {
        swing_power: medians[0],
        live_swing_speed: medians[1],
        live_batting_eye: medians[2],
        contact_upper_thresholds: [p80[2], p80[3], p80[4]],
        ability_medians: medians,
        ability_p80: p80,
        individual_timing_scale: if saved.swing_timing.upper_correction {
            saved.swing_timing_execution_compression_scale
        } else {
            None
        },
    };
    let mut roster_subsets: BTreeMap<u8, Vec<i64>> = BTreeMap::new();
    for (&id, &ratings) in &live_ratings {
        for mask in outstanding_ability_subsets(ratings, p80) {
            roster_subsets.entry(mask).or_default().push(id);
        }
    }
    let mut pooled: BTreeMap<_, BatterTotals> = ids
        .iter()
        .map(|&id| (id, BatterTotals::default()))
        .collect();
    let mut reports = Vec::new();
    for &seed in &args.seeds {
        let mut settings = saved.clone();
        settings.scheduled_game_seed = Some(seed);
        let simulation = ScheduledGameSimulation::new(settings)?;
        let mut totals: BTreeMap<_, BatterTotals> = ids
            .iter()
            .map(|&id| (id, BatterTotals::default()))
            .collect();
        for (game, history) in games.iter().zip(&history) {
            let (result, pitches) = with_joint_ability_audit(&ids, reference, || {
                simulation.simulate_with_pregame(
                    game.clone(),
                    Box::new(RealRng::from_seed(derived_seed(seed, game.id))),
                    Some(args.max_pitches),
                    false,
                    history,
                )
            });
            let result = result.with_context(|| format!("game {}, seed {seed}", game.id))?;
            let live: BTreeMap<_, _> = result
                .player_battings
                .iter()
                .map(|row| (row.count_seq, row))
                .collect();
            for pitch in pitches {
                let row = live.get(&pitch.count_seq).context("missing live swing")?;
                if row.result.is_balk() {
                    for totals in [&mut totals, &mut pooled] {
                        totals
                            .get_mut(&pitch.batter_id)
                            .unwrap()
                            .swings_voided_by_balk += 1;
                    }
                    continue;
                }
                let control = pitch.factorial[7];
                let official = BatterAbilityReplay::new(
                    Some(row.result),
                    (row.adjusted_contact_type != SwingContactType::SwungAndMiss)
                        .then_some(row.ball),
                );
                let launch = |replay: BatterAbilityReplay| {
                    replay.fair_ball.map(|b| (b.launch_speed, b.launch_angle))
                };
                ensure!(
                    row.batter_id == pitch.batter_id
                        && control.contact_type == row.adjusted_contact_type
                        && control.batting.result == official.result
                        && launch(control.batting) == launch(official),
                    "control mismatch in game {}, count {} (live {:?}, replay {:?})",
                    game.id,
                    pitch.count_seq,
                    row.result,
                    control.batting.result,
                );
                for totals in [&mut totals, &mut pooled] {
                    let entry = totals.get_mut(&pitch.batter_id).unwrap();
                    for (total, outcome) in entry.factorial.iter_mut().zip(pitch.factorial) {
                        total.observe(outcome);
                    }
                    entry.individual_only.observe(pitch.individual_only);
                    entry.individual_or_group.observe(pitch.individual_or_group);
                    entry.group_eligible_swings += u64::from(pitch.group_eligible);
                    entry.group_selected_swings += u64::from(pitch.group_selected);
                    for (total, outcome) in entry
                        .eye_timing_factorial
                        .iter_mut()
                        .zip(pitch.eye_timing_factorial)
                    {
                        total.observe(outcome);
                    }
                    entry
                        .eye_timing_or_correction
                        .observe(pitch.eye_timing_correction);
                    if let Some(axis) = pitch.eye_timing_selected_axis {
                        entry.eye_timing_candidate_axis_counts[axis] += 1;
                    }
                    for subset in &pitch.subsets {
                        let total = entry.outstanding_subsets.entry(subset.mask).or_default();
                        total.live.observe(control);
                        total.median_reset.observe(subset.median_reset);
                        total.or_correction.observe(subset.or_correction);
                        if let Some(axis) = subset.selected_axis {
                            total.candidate_axis_counts[axis] += 1;
                        }
                    }
                }
            }
        }
        eprintln!(
            "Joint batting abilities, seed {seed}: {} games complete",
            games.len()
        );
        reports.push(json!({"seed": seed, "batters": totals}));
    }

    Ok(json!({
        "season": args.season, "scheduled_games": games.len(), "schedule_input_sha256": input_hash,
        "simulation_settings": saved,
        "factorial_bits": ["swing_power", "swing_speed", "batting_eye"],
        "factorial_definition": "Each mask uses the live value for set bits and the roster median for other bits. Mask 7 reproduces the official swing. Pitch and swing RNG are forked before the respective draws. Swing decision, intent, and pre-play state remain fixed. Swings voided by a balk are counted separately.",
        "timing_trial_definition": "Individual uses the saved timing-eye compression, or a centered 0.75 trial if none is set. Group uses uncompressed eye with a 30 mm timing observation floor. An eye, timing, or bat-control rating at its roster P80 qualifies. Use the group policy only if its effective sigma exceeds the individual policy; the two adjustments are never composed. Both trials hold spatial eye effects and live power and speed fixed.",
        "reference": {
            "swing_power": reference.swing_power, "live_swing_speed_ms": reference.live_swing_speed,
            "live_batting_eye": reference.live_batting_eye,
            "contact_group_p80": {"batting_eye": reference.contact_upper_thresholds[0], "swing_timing": reference.contact_upper_thresholds[1], "bat_control": reference.contact_upper_thresholds[2]},
        },
        "eye_timing_factorial_bits": ["batting_eye", "swing_timing"],
        "eye_timing_factorial_definition": "A set bit retains the live rating. A clear bit uses the roster median. Other abilities stay live. Batting eye affects observation; swing timing affects adaptation and swing execution.",
        "outstanding_subsets_definition": "Each two-or-more subset strictly above its per-axis roster P80 is included. The roster screen uses game speed and eye adjustments before form and fatigue. Swing totals use the live values. Median reset replaces every member of the subset for diagnosis. OR correction halves the excess above P80 for just the most outstanding axis, relative to its P80-minus-median span. The eye/timing pair also has a standalone OR replay, even when only one member exceeds P80. Eye correction affects timing observation only. For eye and swing timing, the active individual policy is reused if it is at least as strong. Otherwise the candidate replaces it. Skip candidates masked by the current eye noise floor or stronger individual compression, allowing another member to qualify. Attack angle is screened as a geometric upper tail.",
        "ability_mask_bits": ABILITY_NAMES,
        "ability_medians": medians,
        "ability_p80": p80,
        "roster_outstanding_subsets": roster_subsets,
        "hard_fair_min_ms": 40.0, "hard_air_angle_deg": [20.0, 50.0],
        "pooled": pooled, "reports": reports,
    }))
}
