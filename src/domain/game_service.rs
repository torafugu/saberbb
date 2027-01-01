pub(crate) mod bench;
mod parallel;
pub(crate) mod live;
use live::CountControl;
use crate::domain::shared::batter_pitch_history::PitchAdaptationMode;
use crate::domain::resolver::fielding_resolver::PlayType;
use crate::domain::shared::pitcher_fatigue::PICKOFF_PITCH_EQUIVALENTS;
use super::shared::game_state::{
    GameProgress, GameState, InningProgress, with_scheduled_outfield_setup,
};
use crate::config::{BattingAttributeAdjustment, SimulationConfig};
use crate::domain::random_provider::RealRng;
use crate::domain::random_provider::RandomProvider;
use crate::domain::resolver::batting_calibration::with_calibrated_batting;
use crate::domain::resolver::batting_resolver::{
    SwingExecutionModel, with_scheduled_bat_control_correction,
    with_scheduled_bat_transfer, with_swing_execution_model, with_swing_timing_execution_compression,
};
use crate::domain::resolver::fielding_resolver::with_scheduled_outfield_air_direction;
use crate::domain::resolver::pitching_resolver::{PitchLocationSettings, PitchTimingEyeCompression};
use crate::domain::seeded_diagnostic::derived_seed;
use crate::domain::shared::batting_timing_or::SeasonBattingReference;
use crate::domain::shared::game::{GameResult, GameSchedule, GameType, TB, Weather};
use crate::domain::shared::injury::{apply_availability, sample_game_injuries};
use crate::domain::shared::{
    player::{BatterInfo, Position},
    player_form::apply_with_training,
};
use crate::domain::shared::stats::SeasonPitchingStats;
use crate::domain::strategy::pitcher_evaluation::PitcherAttributeWeights;
use crate::domain::strategy::pitching_strategy::PitchAroundZeroTwoEdgeScale;
use crate::domain::strategy::pitching_usage::{PitchingStaff, Plan};
use crate::domain::strategy::position_player_usage::{
    FielderPolicy, PositionPlayerPregame, PositionPlayers,
};
use std::collections::{BTreeMap, BTreeSet};
use crate::domain::strategy::batting_strategy::BattingStrategySettings;
use crate::repositories::game_repository::{GameRoundRepository, GameScheduleReader, Registration, ReplayPregame};
use crate::t;
use anyhow::{Context, Result, ensure};
use tracing::info;

/// Legacy swing-speed bonus used as the reference in diagnostic sweeps.
pub const GAME_SWING_SPEED_BONUS_MS: f64 = 2.0;
pub const GAME_BATTING_EYE_REDUCTION: f64 = 0.25;
const OPENING_LINEUP_SWING_SPEED_CAP_MS: f64 = 35.5;

fn scheduled_weather(game: &GameSchedule, master_seed: Option<u64>) -> Weather {
    if game.stadium.is_dome {
        return Weather::Indoor;
    }
    // Keep weather draws independent of the pitch-by-pitch random stream.
    let roll = match master_seed {
        Some(seed) => RealRng::from_seed(derived_seed(seed ^ 0x5745_4154_4845_5200, game.id)).random(),
        None => RealRng::new().random(),
    };
    Weather::pregame(false, roll)
}

fn adjusted_batter(
    mut batter: BatterInfo,
    settings: &SimulationConfig,
    speed: BattingAttributeAdjustment,
    upper_p80: Option<[f64; 3]>,
) -> BatterInfo {
    let [speed_p80, power_p80, angle_p80] = upper_p80.map_or([None; 3], |values| values.map(Some));
    let timing = batter.swing_timing();
    batter.swing_speed = speed.apply_with_p80(batter.swing_speed, speed_p80).max(0.0);
    batter.swing_power = settings
        .swing_power
        .apply_with_p80(batter.swing_power, power_p80);
    batter.batting_eye = settings.batting_eye.apply(batter.batting_eye);
    // Keep using the original timing fallback before applying the independent control adjustment.
    batter.swing_timing = Some(settings.swing_timing.apply(timing));
    batter.bat_control = settings.bat_control.apply(batter.bat_control);
    batter.attack_angle = settings
        .attack_angle
        .apply_with_p80(batter.attack_angle, angle_p80)
        .clamp(-90.0, 90.0);
    batter
}

fn apply_live_batting_abilities(
    schedule: &mut GameSchedule,
    settings: &SimulationConfig,
    speed: BattingAttributeAdjustment,
    upper_p80: Option<[f64; 3]>,
) {
    for player in schedule
        .away_team
        .players
        .iter_mut()
        .chain(&mut schedule.home_team.players)
    {
        if let Some(batter) = &mut player.offense_skills.batter {
            *batter = adjusted_batter(*batter, settings, speed, upper_p80);
        }
    }
}

/// Median calculated with one swing-power value per roster batter.
pub fn roster_swing_power_median(mut powers: Vec<f64>) -> Result<f64> {
    ensure!(!powers.is_empty(), "no roster batters for the collision power median");
    ensure!(powers.iter().all(|power| power.is_finite()), "invalid roster swing power");
    powers.sort_by(f64::total_cmp);
    let count = powers.len();
    Ok(powers[(count - 1) / 2].midpoint(powers[count / 2]))
}

/// The settings and simulation path shared by scheduled games and read-only replays.
pub struct ScheduledGameSimulation {
    trial: Option<char>,
    settings: SimulationConfig,
    execution_model: SwingExecutionModel,
    pitch_location_settings: PitchLocationSettings,
    edge_scale: PitchAroundZeroTwoEdgeScale,
    pitch_timing_eye_compression: Option<PitchTimingEyeCompression>,
    bat_control_correction_retentions: [f64; 2],
}

impl ScheduledGameSimulation {
    pub fn new(settings: SimulationConfig) -> Result<Self> {
        #[cfg(feature = "roster-trials")]
        let (settings, trial) = {
            let mut settings = settings;
            let trial = std::env::var("SABERBB_ROSTER_TRIAL").ok();
            if let Some(case) = &trial {
                ensure!(matches!(case.as_str(), "A" | "B" | "C" | "D" | "E"), "Invalid roster trial");
                settings.scheduled_game_seed = Some(std::env::var("SABERBB_TRIAL_SEED")?.parse()?);
                settings.pitcher_roles = case == "E";
            }
            (settings, trial.and_then(|s| s.chars().next()))
        };
        #[cfg(not(feature = "roster-trials"))]
        let trial = None;
        let execution_model = settings.swing_execution_model()?;
        settings.validate()?;
        let pitch_timing_eye_compression =
            settings
                .batting_eye_timing_compression_scale()?
                .map(|scale| PitchTimingEyeCompression {
                    scale,
                    rating_offset: settings.batting_eye.apply(0.0),
                });
        let bat_control_correction_retentions = settings.bat_control_correction_retentions()?;
        let pitch_location_error_floor = settings.pitch_location_error_floor;
        let pitch_location_irreducible_error = settings.pitch_location_irreducible_error;
        let control_cap = settings.pitch_control_cap;
        let control_above_cap_scale = settings.pitch_control_above_cap_scale;
        let pitch_location_settings = PitchLocationSettings {
            error_floor: pitch_location_error_floor,
            irreducible_error: pitch_location_irreducible_error,
            control_cap,
            control_above_cap_scale,
        };
        let edge_scale = settings.pitch_around_0_2_edge_scale.to_string()
            .parse::<PitchAroundZeroTwoEdgeScale>()
            .map_err(anyhow::Error::msg)?;
        Ok(Self {
            trial,
            settings,
            execution_model,
            pitch_location_settings,
            edge_scale,
            pitch_timing_eye_compression,
            bat_control_correction_retentions,
        })
    }

    pub fn settings(&self) -> &SimulationConfig {
        &self.settings
    }

    pub fn live_swing_speed_ms(&self, roster_speed_ms: f64) -> f64 {
        self.settings
            .swing_speed_adjustment()
            .apply(roster_speed_ms)
            .max(0.0)
    }

    /// Apply the scheduled batting adjustments using the same roster reference as the game.
    pub fn live_batter_abilities(&self, batter: BatterInfo, pregame: &ReplayPregame) -> BatterInfo {
        adjusted_batter(
            batter,
            &self.settings,
            self.settings.swing_speed_adjustment(),
            pregame
                .batting_timing_or_reference
                .and_then(|reference| reference.speed_power_angle_p80),
        )
    }

    /// Read the history before this game and simulate it without saving the result.
    pub fn simulate(
        &self,
        repo: &impl GameScheduleReader,
        schedule: GameSchedule,
        rng: Box<dyn RandomProvider>,
        pitch_budget: Option<u32>,
        record_contact_states: bool,
    ) -> Result<GameResult> {
        self.simulate_controlled(repo, schedule, rng, pitch_budget, record_contact_states, None, None)
    }

    fn simulate_controlled(
        &self,
        repo: &impl GameScheduleReader,
        mut schedule: GameSchedule,
        rng: Box<dyn RandomProvider>,
        pitch_budget: Option<u32>,
        record_contact_states: bool,
        control: Option<&mut dyn CountControl>,
        mut plans: Option<&mut Vec<Registration>>,
    ) -> Result<GameResult> {
        let registration_timer = crate::perf::start("worker_registration");
        // Load each day's registration before applying temporary changes in form.
        let mut registrations = if plans.is_some() && self.trial != Some('A') {
            [
                repo.registration_for_fixture(&schedule.away_team, &schedule)?,
                repo.registration_for_fixture(&schedule.home_team, &schedule)?,
            ]
        } else {
            [None, None]
        };
        drop(registration_timer);
        let history_timer = crate::perf::start("worker_history");
        let mut pregame = ReplayPregame {
            batting_timing_or_reference: if self.settings.uses_roster_batting_correction()
                || (self.settings.batting_timing_or_correction
                    && matches!(schedule.game_type, GameType::Regular))
            {
                crate::perf::measure("history.batting_reference", || {
                    repo.load_batting_timing_or_reference(schedule.season)
                })?
            } else {
                None
            },
            ..bench::history(repo, &schedule)?
        };
        drop(history_timer);
        let prep_timer = crate::perf::start("worker_lineup");
        // Estimate the farm line from permanent ability, before today's form changes.
        let seed = self.settings.scheduled_game_seed;
        for (team, state) in [&schedule.away_team, &schedule.home_team].into_iter().zip(&mut registrations) {
            let Some(state) = state else { continue };
            for player in &team.players {
                let id = player.info.id;
                if !state.active.contains(&id) && let Some(w) = state.windows.get(&id) {
                    state.farm_lines.insert(id, w.line(player, seed));
                }
            }
            pregame.farm_windows.append(&mut state.windows);
        }
        let mut cycles = Vec::new();
        if self.settings.player_form {
            crate::domain::shared::player_form::apply_observed(
                &mut schedule, seed, &pregame.farm_windows,
                |id, base, trained| cycles.push((id, base, trained)),
            );
        }
        let exhibition = matches!(schedule.game_type, GameType::Exhibition);
        drop(prep_timer);
        let injuries = if self.settings.player_injuries && !exhibition {
            let _injury_timer = crate::perf::start("worker_injury_history");
            repo.load_player_injury_history(&schedule)?
        } else {
            Default::default()
        };
        let prep_timer = crate::perf::start("worker_lineup");
        let teams = [&mut schedule.away_team, &mut schedule.home_team];
        for (team, registration) in teams.into_iter().zip(registrations) {
            let Some(mut state) = registration else { continue };
            if !matches!(self.trial, Some('B' | 'C'))
                && !exhibition && control.as_ref().is_none_or(|c| c.team_id() != team.id)
            {
                if !self.settings.pitcher_roles {
                    state.recent_outings.clear();
                }
                state.review(team, schedule.planned_date, &injuries, &pregame);
                for &(id, _, _) in &state.moves {
                    if let Some((_, base, trained)) = cycles.iter().find(|c| c.0 == id) {
                        let entry = state.decisions.entry(id).or_insert_with(|| serde_json::json!({}));
                        entry["cycle"] = serde_json::json!(format!("{trained:?}"));
                        entry["cycle_before_training"] = serde_json::json!(format!("{base:?}"));
                    }
                }
                let opportunities = state.opportunities(team, &injuries, &pregame);
                pregame.opportunities.extend(opportunities);
                if state.title_decided {
                    pregame.bullpen.development_teams.insert(team.id);
                    pregame.opportunities.extend(
                        team.players
                            .iter()
                            .filter(|p| {
                                state.active.contains(&p.info.id)
                                    && p.info
                                        .age_on(schedule.planned_date)
                                        .is_some_and(|a| a <= 25)
                                    && bench::fatigue(p, &pregame) < 0.35
                                    && injuries.get(&p.info.id).is_none_or(|h| h.active.is_empty())
                            })
                            .map(|p| p.info.id)
                            .collect::<Vec<_>>(),
                    );
                }
            }
            team.players.retain(|p| state.active.contains(&p.info.id));
            if (!state.moves.is_empty()
                || (matches!(schedule.game_type, GameType::Regular) && !state.pitcher_reviews.is_empty()))
                && let Some(out) = &mut plans
            {
                out.push(state);
            }
        }
        drop(prep_timer);
        if !self.settings.player_injuries || exhibition {
            return self.simulate_prepared(
                schedule, rng, pitch_budget, record_contact_states, &pregame, control,
            );
        }

        apply_availability(&mut schedule.away_team, &injuries, schedule.planned_date);
        apply_availability(&mut schedule.home_team, &injuries, schedule.planned_date);
        let teams = [schedule.away_team.clone(), schedule.home_team.clone()];
        // The injury draw uses its own stream and does not shift the game RNG.
        let mut injury_rng = rng.fork().map_or_else(RealRng::new, |mut fork| {
            let seed = (fork.random() * (1_u64 << 53) as f64) as u64;
            RealRng::from_seed(seed ^ 0x146B_7133_7234_54B1)
        });
        let mut result = self.simulate_prepared(
            schedule,
            rng,
            pitch_budget,
            record_contact_states,
            &pregame,
            control,
        )?;
        result.injuries = sample_game_injuries(
            &result,
            [&teams[0], &teams[1]],
            &injuries,
            &pregame.pitcher_loads,
            &pregame.position_fatigue,
            &mut injury_rng,
        );
        Ok(result)
    }

    /// Simulate with pregame inputs already read from a fixed snapshot.
    pub fn simulate_with_pregame(
        &self,
        mut schedule: GameSchedule,
        rng: Box<dyn RandomProvider>,
        pitch_budget: Option<u32>,
        record_contact_states: bool,
        pregame: &ReplayPregame,
    ) -> Result<GameResult> {
        if self.settings.player_form {
            apply_with_training(&mut schedule, self.settings.scheduled_game_seed, &pregame.farm_windows);
        }
        self.simulate_prepared(schedule, rng, pitch_budget, record_contact_states, pregame, None)
    }

    fn simulate_prepared(
        &self,
        mut schedule: GameSchedule,
        rng: Box<dyn RandomProvider>,
        pitch_budget: Option<u32>,
        record_contact_states: bool,
        pregame: &ReplayPregame,
        control: Option<&mut dyn CountControl>,
    ) -> Result<GameResult> {
        let _simulation_timer = crate::perf::start("worker_simulation");
        let settings = &self.settings;
        let plans = if matches!(self.trial, Some('A' | 'B')) {
            [None, None]
        } else {
            bench::apply(&mut schedule, pregame, control.as_deref(), settings.pitcher_roles)?
        };
        // Match the comparison stream for seeded games. For unseeded games,
        // sample a copy so the forecast never advances the gameplay RNG.
        let forecast_seed = match settings.scheduled_game_seed {
            Some(seed) => derived_seed(seed, schedule.id),
            None => rng.fork().map_or(u64::from(schedule.id), |mut fork| {
                (fork.random() * (1_u64 << 53) as f64) as u64
            }),
        };
        let _forecast = crate::domain::resolver::second_decision::scheduled(forecast_seed);
        let mut lineup_source = schedule.clone();
        let speed = settings.swing_speed_adjustment();
        let roster = pregame.batting_timing_or_reference;
        let upper_p80 = roster.and_then(|reference| reference.speed_power_angle_p80);
        apply_live_batting_abilities(
            &mut lineup_source,
            settings,
            BattingAttributeAdjustment {
                cap: Some(OPENING_LINEUP_SWING_SPEED_CAP_MS),
                ..speed
            },
            upper_p80,
        );
        apply_live_batting_abilities(&mut schedule, settings, speed, upper_p80);
        let timing_reference = self.timing_reference(
            roster.filter(|_| matches!(schedule.game_type, GameType::Regular)),
        );
        let simulate = || {
            simulate_staffed_game(
                plans,
                schedule,
                rng,
                &pregame.pitcher_loads,
                &pregame.pitching_stats,
                Some(PositionPlayerPregame {
                    opportunities: Some(&pregame.opportunities),
                    fatigue: &pregame.position_fatigue,
                    batting_form: Some(&pregame.batting_form),
                }),
                pitch_budget,
                record_contact_states,
                Some(&lineup_source),
                self.execution_model,
                settings.effective_swing_timing_compression(),
                self.pitch_location_settings,
                settings.pitch_execution_fatigue,
                settings.position_player_execution_fatigue,
                settings.pitch_border_1_2,
                settings.pitch_third_base_risk_weight,
                settings.catcher_blocking,
                settings.observe_pitch_timing,
                self.pitch_timing_eye_compression,
                timing_reference,
                settings.batter_pitch_adaptation,
                self.bat_control_correction_retentions,
                Some(pregame),
                control,
            )
        };
        self.with_scheduled_environment(simulate)
    }

    fn timing_reference(
        &self,
        roster: Option<SeasonBattingReference>,
    ) -> Option<(SeasonBattingReference, [bool; 2])> {
        let settings = &self.settings;
        roster.filter(|_| settings.batting_timing_or_correction).map(|mut reference| {
            // The existing snapshot already includes the original eye offset.
            let mut eye = settings.batting_eye;
            eye.offset += GAME_BATTING_EYE_REDUCTION * eye.multiplier;
            reference.eye = reference.eye.adjusted(eye);
            reference.timing = reference.timing.adjusted(settings.swing_timing);
            (reference, settings.timing_or_axes())
        })
    }

    fn with_scheduled_environment<T>(&self, simulate: impl FnOnce() -> T) -> T {
        with_scheduled_bat_transfer(self.settings.bat_transfer_scale, || {
            crate::domain::resolver::outfield_turn::with_peak(
                self.settings.outfield_turn_max_sec,
                || with_scheduled_outfield_defense(|| self.edge_scale.with(simulate)),
            )
        })
    }

    #[cfg(feature = "gui")]
    pub(crate) fn configure_matchup(
        &self,
        state: &mut GameState,
        roster: Option<SeasonBattingReference>,
    ) {
        state.pitch_location_settings = self.pitch_location_settings;
        state.pitch_border_1_2 = self.settings.pitch_border_1_2;
        state.catcher_blocking = self.settings.catcher_blocking;
        state.observe_pitch_timing = self.settings.observe_pitch_timing;
        state.pitch_timing_eye_compression = self.pitch_timing_eye_compression;
        state.batting_timing_or_reference = self.timing_reference(roster);
        state.batter_pitch_adaptation = self.settings.batter_pitch_adaptation;
    }

    #[cfg(feature = "gui")]
    pub(crate) fn with_matchup_environment<T>(&self, run: impl FnOnce() -> T) -> T {
        self.with_scheduled_environment(|| {
            with_batting_environment(
                self.execution_model,
                self.settings.effective_swing_timing_compression(),
                self.bat_control_correction_retentions,
                run,
            )
        })
    }
}

pub struct GameService<R: GameRoundRepository> {
    pub repo: R,
}

impl<R: GameRoundRepository + Sync> GameService<R> {
    pub fn process_game_round(&mut self) -> Result<()> {
        self.run_game_round(false, None, parallel::workers()?)
    }

    /// Run the same games while collecting detailed contact diagnostics.
    pub fn analyze_game_round(&mut self) -> Result<()> {
        self.run_game_round(true, None, parallel::workers()?)
    }

    #[cfg(feature = "gui")]
    pub(crate) fn process_live_round(&mut self, id: u32, control: &mut dyn CountControl) -> Result<()> {
        self.run_game_round(false, Some((id, control)), 1)
    }

    pub(crate) fn process_with_workers(&mut self, diagnostics: bool, limit: std::num::NonZeroUsize) -> Result<()> {
        self.run_game_round(diagnostics, None, limit.get())
    }

    fn run_game_round(&mut self, record_contact_states: bool, live: Option<(u32, &mut dyn CountControl)>, limit: usize) -> Result<()> {
        let load_timer = crate::perf::start("round_load");
        let simulation = ScheduledGameSimulation::new(self.repo.load_simulation_settings()?)?;
        let settings = simulation.settings();
        let master_seed = settings.scheduled_game_seed;
        info!(
            swing_speed_bonus_ms = settings.swing_speed_bonus_ms,
            swing_speed_cap_ms = settings.swing_speed_cap_ms,
            bat_transfer_scale = settings.bat_transfer_scale,
            execution_model = ?simulation.execution_model,
            observe_pitch_timing = settings.observe_pitch_timing,
            batter_pitch_adaptation = ?settings.batter_pitch_adaptation,
            pitch_border_1_2 = settings.pitch_border_1_2,
            third_base_pitch_risk_weight = settings.pitch_third_base_risk_weight,
            pitch_location_error_floor = settings.pitch_location_error_floor,
            pitch_location_irreducible_error = settings.pitch_location_irreducible_error,
            control_cap = ?settings.pitch_control_cap,
            control_above_cap_scale = settings.pitch_control_above_cap_scale,
            execution_fatigue = settings.pitch_execution_fatigue,
            position_player_execution_fatigue = settings.position_player_execution_fatigue,
            player_injuries = settings.player_injuries,
            player_form = settings.player_form,
            catcher_blocking = settings.catcher_blocking,
            edge_scale = ?simulation.edge_scale,
            ?master_seed,
            "process_game_round() started"
        );

        let mut game_schedules = self
            .repo
            .load_round_candidates()
            .context(t!("error", "function" => "load_game_schedules_to_process"))?;

        let mut complete_round = true;
        if let Some((id, control)) = &live {
            // A round normally spans a three-game series. Never auto-play the
            // manager's next fixture or move the cursor beyond unfinished games.
            let team = control.team_id();
            let managed = |g: &GameSchedule| [g.away_team.id, g.home_team.id].contains(&team);
            let selected = game_schedules.iter().find(|g| managed(g))
                .filter(|g| g.id == *id)
                .context("The selected game is no longer next for this team")?;
            let date = selected.planned_date;
            let total = game_schedules.len();
            game_schedules.retain(|g| g.id == *id || (!managed(g) && g.planned_date <= date));
            complete_round = total == game_schedules.len();
            // Preserve earlier dates, but play the selected game first on its date.
            game_schedules.sort_by_key(|g| (g.planned_date, g.id != *id));
        }

        // Capture the opening roster even if the correction is enabled later in the season.
        let regular_seasons: BTreeSet<_> = game_schedules
            .iter()
            .filter(|game| {
                settings.uses_roster_batting_correction()
                    || matches!(game.game_type, GameType::Regular)
            })
            .map(|game| game.season)
            .collect();
        for season in regular_seasons {
            self.repo.freeze_batting_timing_or_reference(season)?;
        }

        drop(load_timer);
        self.play_fixtures(&simulation, game_schedules, record_contact_states, live, limit)?;

        let _cursor_timer = crate::perf::start("cursor");
        if complete_round && let Err(e) = self.repo.update_current_round_seq() {
            eprintln!("{}:{}", t!("error", "function" => "updated_game_result"), e);
            return Err(e.into());
        }

        Ok(())
    }
}

/// Apply only the scheduled outfield depth, preparation and airborne search
/// to an otherwise unchanged diagnostic simulation.
pub fn with_scheduled_outfield_defense<T>(run: impl FnOnce() -> T) -> T {
    with_scheduled_outfield_setup(|| with_scheduled_outfield_air_direction(run))
}

/// Play a single independent game for seeded diagnostics.
pub fn simulate_game(
    schedule: GameSchedule,
    rng: Box<dyn RandomProvider>,
    settings: BattingStrategySettings,
    pitch_budget: Option<u32>,
    record_contact_states: bool,
) -> Result<GameResult> {
    play_game(
        GameState::new(rng, schedule)?,
        settings,
        pitch_budget,
        record_contact_states,
        None,
        None,
        false,
        None,
    )
}

/// Play with the regular-game staff and position-player policies and supplied pregame history.
pub fn simulate_game_with_pitching(
    schedule: GameSchedule,
    rng: Box<dyn RandomProvider>,
    loads: &BTreeMap<i64, f64>,
    season_stats: &SeasonPitchingStats,
    position_fatigue: Option<&BTreeMap<i64, f64>>,
    pitch_budget: Option<u32>,
    record_contact_states: bool,
) -> Result<GameResult> {
    simulate_game_with_pitching_and_lineup_source(
        schedule,
        rng,
        loads,
        season_stats,
        position_fatigue,
        pitch_budget,
        record_contact_states,
        None,
    )
}

/// Play with a control schedule whose rosters differ only in batting abilities.
/// Use it for opening lineup selection and use trial abilities during play.
pub fn simulate_game_with_pitching_and_lineup_source(
    schedule: GameSchedule,
    rng: Box<dyn RandomProvider>,
    loads: &BTreeMap<i64, f64>,
    season_stats: &SeasonPitchingStats,
    position_fatigue: Option<&BTreeMap<i64, f64>>,
    pitch_budget: Option<u32>,
    record_contact_states: bool,
    lineup_source: Option<&GameSchedule>,
) -> Result<GameResult> {
    simulate_game_with_pregame(
        schedule,
        rng,
        loads,
        season_stats,
        position_fatigue.map(|fatigue| PositionPlayerPregame {
            opportunities: None,
            fatigue,
            batting_form: None,
        }),
        pitch_budget,
        record_contact_states,
        lineup_source,
    )
}

/// Play a regular-policy game with frozen pregame condition and an optional control roster.
pub fn simulate_game_with_pregame(
    schedule: GameSchedule,
    rng: Box<dyn RandomProvider>,
    loads: &BTreeMap<i64, f64>,
    season_stats: &SeasonPitchingStats,
    pregame: Option<PositionPlayerPregame<'_>>,
    pitch_budget: Option<u32>,
    record_contact_states: bool,
    lineup_source: Option<&GameSchedule>,
) -> Result<GameResult> {
    let settings = crate::repositories::simulation_settings::read_configured_replay()?;
    simulate_staffed_game(
        [None, None],
        schedule,
        rng,
        loads,
        season_stats,
        pregame,
        pitch_budget,
        record_contact_states,
        lineup_source,
        settings.swing_execution_model()?,
        settings.effective_swing_timing_compression(),
        PitchLocationSettings::default(),
        false,
        settings.position_player_execution_fatigue,
        false,
        0.0,
        false,
        settings.observe_pitch_timing,
        settings.batting_eye_timing_compression_scale()?
            .map(|scale| PitchTimingEyeCompression { scale, rating_offset: 0.0 }),
        None,
        settings.batter_pitch_adaptation,
        settings.bat_control_correction_retentions()?,
        None,
        None,
    )
}

fn simulate_staffed_game(
    [away_plan, home_plan]: [Option<Plan>; 2],
    schedule: GameSchedule,
    rng: Box<dyn RandomProvider>,
    loads: &BTreeMap<i64, f64>,
    season_stats: &SeasonPitchingStats,
    pregame: Option<PositionPlayerPregame<'_>>,
    pitch_budget: Option<u32>,
    record_contact_states: bool,
    lineup_source: Option<&GameSchedule>,
    execution_model: SwingExecutionModel,
    swing_timing_execution_compression_scale: Option<f64>,
    pitch_location_settings: PitchLocationSettings,
    execution_fatigue: bool,
    position_player_execution_fatigue: bool,
    pitch_border_1_2: bool,
    third_base_pitch_risk_weight: f64,
    catcher_blocking: bool,
    observe_pitch_timing: bool,
    pitch_timing_eye_compression: Option<PitchTimingEyeCompression>,
    batting_timing_or_reference: Option<(SeasonBattingReference, [bool; 2])>,
    batter_pitch_adaptation: PitchAdaptationMode,
    bat_control_correction_retentions: [f64; 2],
    office_history: Option<&ReplayPregame>,
    control: Option<&mut dyn CountControl>,
) -> Result<GameResult> {
    let weights = PitcherAttributeWeights::default();
    let staff = |team| {
        PitchingStaff::new(team, loads, schedule.base_four_seam_speed, weights, season_stats)
    };
    let mut away = staff(&schedule.away_team);
    let mut home = staff(&schedule.home_team);
    let preferred = |team| office_history.and_then(|history| bench::starter(team, history));
    away.configure(away_plan, preferred(&schedule.away_team));
    home.configure(home_plan, preferred(&schedule.home_team));
    let office = |team| office_history.and_then(|history| bench::office(team, history));
    let default_bench = crate::domain::strategy::manager_office::BenchRoles::default();
    let mut state = GameState::with_lineup_policy(
        rng,
        lineup_source.unwrap_or(&schedule),
        [away.starter(), home.starter()],
        pregame,
        [office(&schedule.away_team), office(&schedule.home_team)],
    )?;
    state.game_result.bullpen.extend(away.usage().chain(home.usage()));
    for team in [&schedule.away_team, &schedule.home_team] {
        state.game_result.game_roster.extend(team.players.iter().map(|p| {
            (p.info.id, (team.id, p.defense_skills.position))
        }));
    }
    if position_player_execution_fatigue
        && let Some(history) = pregame
    {
        state.enable_position_player_execution_fatigue(history.fatigue);
    }
    state.pitch_location_settings = pitch_location_settings;
    state.pitch_border_1_2 = pitch_border_1_2;
    state.third_base_pitch_risk_weight = third_base_pitch_risk_weight;
    state.catcher_blocking = catcher_blocking;
    state.observe_pitch_timing = observe_pitch_timing;
    state.pitch_timing_eye_compression = pitch_timing_eye_compression;
    state.batting_timing_or_reference = batting_timing_or_reference;
    state.batter_pitch_adaptation = batter_pitch_adaptation;
    if lineup_source.is_some() {
        ensure!(
            state.game_result.id == schedule.id,
            "lineup source game does not match trial"
        );
        for (lineup, team) in [
            (&mut state.away_lineup, &schedule.away_team),
            (&mut state.home_lineup, &schedule.home_team),
        ] {
            for active in lineup
                .players
                .iter_mut()
                .filter(|player| player.batter.is_some())
            {
                let player = team
                    .players
                    .iter()
                    .find(|player| player.info.id == active.id)
                    .with_context(|| {
                        format!("Opening batter {} is missing from the trial roster", active.id)
                    })?;
                active.batter = Some(player.batter()?);
            }
        }
    }
    with_batting_environment(
        execution_model,
        swing_timing_execution_compression_scale,
        bat_control_correction_retentions,
        || {
            play_game(
                state,
                BattingStrategySettings::player_driven(),
                pitch_budget,
                record_contact_states,
                Some([away, home]),
                pregame.map(|history| {
                    [&schedule.away_team, &schedule.home_team].map(|team| {
                        let plan = office(team);
                        PositionPlayers {
                            team,
                            entering: history.fatigue,
                            opportunities: history.opportunities,
                            bench_roles: plan.map_or(&default_bench, |plan| &plan.bench_roles),
                            policy: FielderPolicy::for_team(team, plan.and_then(|plan| plan.fielder_policy)),
                            pending: None,
                        }
                    })
                }),
                execution_fatigue,
                control.map(|c| (c, &schedule)),
            )
        },
    )
}

fn with_batting_environment<T>(
    execution_model: SwingExecutionModel,
    timing_compression: Option<f64>,
    control_retentions: [f64; 2],
    run: impl FnOnce() -> T,
) -> T {
    with_scheduled_bat_control_correction(control_retentions, || {
        with_swing_timing_execution_compression(timing_compression, || {
            with_calibrated_batting(|| with_swing_execution_model(execution_model, run))
        })
    })
}

fn play_game(
    mut state: GameState,
    settings: BattingStrategySettings,
    pitch_budget: Option<u32>,
    record_contact_states: bool,
    staffs: Option<[PitchingStaff<'_>; 2]>,
    mut position_players: Option<[PositionPlayers<'_>; 2]>,
    execution_fatigue: bool,
    mut live: Option<(&mut dyn CountControl, &GameSchedule)>,
) -> Result<GameResult> {
    state.record_contact_states = record_contact_states;
    state.batting_strategy_settings = settings;
    let mut game_pitcher_loads = BTreeMap::new();
    let mut pitches = 0;
    while let GameProgress::Ongoing = state.progress() {
        info!("new inning started");
        state.advance_half_inning()?;
        let home_defending = state.inning_tb == TB::Top;
        let mut manual_defense = live.as_ref().is_some_and(|(c, schedule)| {
            c.team_id() == if home_defending { schedule.home_team.id } else { schedule.away_team.id }
        });
        if !manual_defense && let Some(players) = &mut position_players {
            let defense = &mut players[usize::from(home_defending)];
            if let Some(pinch_hit) = defense.pending.take() {
                state.resolve_pinch_role(
                    home_defending,
                    pinch_hit.hitter.info.id,
                    pinch_hit.defender,
                    pinch_hit.position,
                )?;
            }
            if state.inning_seq >= defense.policy.defense.first_inning {
                let lineup = if home_defending {
                    &state.home_lineup
                } else {
                    &state.away_lineup
                };
                if let Some((id, replacement, role)) =
                    defense.defensive_change(&state.game_result, lineup)
                {
                    state.change_position_player(home_defending, id, replacement, role)?;
                }
            }
        }
        let mut opening = true;
        let mut prepared = false;
        while let InningProgress::Ongoing = state.inning_state.inning_progress() {
            if let Some(limit) = pitch_budget {
                anyhow::ensure!(pitches < limit, "declared pitch budget exceeded; run must not silently drop this game");
                anyhow::ensure!(state.away_total_point <= 240 && state.home_total_point <= 240, "diagnostic score limit reached");
            }

            if !manual_defense && let Some(staffs) = &staffs
                && state.inning_state.active_batter.is_none()
            {
                let staff = &staffs[usize::from(state.inning_tb == TB::Top)];
                let active_id = state.current_pitcher()?.id;
                let margin = i16::from(state.home_total_point) - i16::from(state.away_total_point);
                let lead = if home_defending { margin } else { -margin };
                // At two outs prepare one likely late-inning option. The score
                // may change before he is needed, leaving only a warm-up cost.
                if !prepared && state.inning_seq >= 6 && state.inning_state.out == 2
                    && (0..=3).contains(&lead) && !state.game_result.bullpen.is_empty()
                {
                    prepared = true;
                    if let Some(next) = staff.reliever_for(active_id, &game_pitcher_loads, state.inning_seq + 1, lead, true)
                        && let Some(usage) = state.game_result.bullpen.get_mut(&next.info.id)
                    {
                        usage.prepare();
                    }
                }
                if let Some(replacement) = staff.reliever_for(
                    active_id, &game_pitcher_loads, state.inning_seq, lead, opening,
                ) {
                    state.change_pitcher(replacement)?;
                }
            }
            opening = false;
            if (live.is_none() || manual_defense) && let Some(players) = &mut position_players
                && state.inning_state.active_batter.is_none()
            {
                manage_pinch_hit(
                    &mut state,
                    &mut players[usize::from(!home_defending)],
                    !home_defending,
                )?;
            }
            if let Some((control, schedule)) = &mut live {
                control.before_count(&mut state, schedule)?;
                if control.delegated() {
                    // Keep the displayed matchup for this count. All subsequent
                    // decisions use the scheduled engine with the same RNG and loads.
                    live = None;
                    manual_defense = false;
                }
            }
            let seq = state.count_seq;
            if !state.game_result.bullpen.is_empty() {
                let id = state.current_pitcher()?.id;
                if let Some(usage) = state.game_result.bullpen.get_mut(&id)
                    && let Some(staffs) = &staffs
                    && staffs[usize::from(home_defending)].starter() != Some(id)
                {
                    usage.enter();
                }
            }
            if execution_fatigue && let Some(staffs) = &staffs {
                let staff = &staffs[usize::from(home_defending)];
                let pitcher_id = state.current_pitcher()?.id;
                let warmup = state.game_result.bullpen.get(&pitcher_id).map_or(0., |u| f64::from(u.warmup));
                let load = game_pitcher_loads.get(&pitcher_id).copied().unwrap_or_default() + warmup;
                state.process_count_with_execution_fatigue(
                    staff.execution_fatigue(pitcher_id, load),
                )?;
            } else {
                state.process_count()?;
            }
            if let Some(pitch) = state.game_result.player_pitchings.last()
                .filter(|pitch| pitch.count_seq == seq)
            {
                pitches += 1;
                if staffs.is_some() {
                    *game_pitcher_loads.entry(pitch.pitcher_id).or_default() += 1.0;
                }
            } else if staffs.is_some()
                && let Some(throw) = state.game_result.player_fieldings.last()
                    .filter(|play| play.count_seq == seq && play.play_type == PlayType::Pickoff)
            {
                *game_pitcher_loads.entry(throw.catch_fielder_id).or_default() += PICKOFF_PITCH_EQUIVALENTS;
            }
            if let GameProgress::WalkOff = state.progress() {
                break;
            }
        }
        state.finish_half_inning();
        if let GameProgress::GameSet = state.progress() {
            break;
        }
    }
    info!("game completed");
    state.finish_game();
    Ok(state.game_result)
}

fn manage_pinch_hit(
    state: &mut GameState,
    offense: &mut PositionPlayers<'_>,
    home: bool,
) -> Result<()> {
    let params = offense.policy.pinch_hit;
    if state.inning_seq < params.first_inning {
        return Ok(());
    }
    let lineup = if home {
        &state.home_lineup
    } else {
        &state.away_lineup
    };
    let Some(active) = lineup.next_position_player() else {
        return Ok(());
    };
    let outgoing = active.id;
    if let Some(pinch_hit) = &offense.pending {
        // If the lineup bats around, resolve the temporary role before its next plate appearance.
        if pinch_hit.hitter.info.id == outgoing {
            let pinch_hit = offense.pending.take().expect("pending pinch hitter");
            state.resolve_pinch_role(home, outgoing, pinch_hit.defender, pinch_hit.position)?;
        }
    } else {
        let margin = state.home_total_point.abs_diff(state.away_total_point);
        let change = if margin <= params.max_margin {
            offense.pinch_hit(
                &state.game_result,
                active,
                state.current_pitcher()?.pitcher.throw_side,
            )
        } else if margin >= params.development_margin {
            offense.development_hit(
                &state.game_result,
                active,
                state.current_pitcher()?.pitcher.throw_side,
            )
        } else {
            None
        };
        let Some(pinch_hit) = change else {
            return Ok(());
        };
        state.change_position_player(home, outgoing, pinch_hit.hitter, Position::PH)?;
        offense.pending = Some(pinch_hit);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::shared::game::{GameResult, GameSchedule, GameType, TB};
    use crate::domain::shared::injury::{InjuryHistory, InjuryRegion, InjurySeverity, PlayerInjury};
    use crate::domain::shared::player::PitcherCharacter;
    use crate::domain::shared::player::{
        ArmSlot, BatterInfo, BatterType, DefenseSkills, FielderInfo, FielderType, PitchSkill,
        PitchType, PitcherInfo, PitcherStyle, Player, PlayerInfo, Position, RL, RunningSkills,
    };
    use crate::domain::shared::stadium::Stadium;
    use crate::domain::shared::stats::SeasonPitchingLine;
    use crate::domain::shared::team::Team;
    use crate::error::AppError;
    use crate::repositories::game_repository::{
        GameResultWriter, GameRoundWriter, GameScheduleReader,
    };
    use anyhow::anyhow;
    use chrono::NaiveDate;

    struct RecordingRepo {
        settings: SimulationConfig,
        schedules: Vec<GameSchedule>,
        injury_history: InjuryHistory,
        review_vacancies: bool,
        load_error: bool,
        save_error_at: Option<usize>,
        update_error: bool,
        save_calls: usize,
        saved_results: Vec<GameResult>,
        update_calls: usize,
    }

    impl RecordingRepo {
        fn new(schedules: Vec<GameSchedule>) -> Self {
            Self {
                settings: SimulationConfig { scheduled_game_seed: Some(42), ..Default::default() },
                schedules,
                injury_history: InjuryHistory::new(),
                review_vacancies: false,
                load_error: false,
                save_error_at: None,
                update_error: false,
                save_calls: 0,
                saved_results: Vec::new(),
                update_calls: 0,
            }
        }
    }

    impl GameResultWriter for RecordingRepo {
        fn update_game_result(&mut self, game: &GameResult) -> std::result::Result<(), AppError> {
            let call_index = self.save_calls;
            self.save_calls += 1;

            if self.save_error_at == Some(call_index) {
                return Err(AppError::Internal(anyhow!("save failed")));
            }

            self.saved_results.push(game.clone());
            Ok(())
        }
    }

    impl GameRoundWriter for RecordingRepo {
        fn record_pregame_weather(&mut self, _id: u32, weather: crate::domain::shared::game::Weather) -> Result<crate::domain::shared::game::Weather> {
            Ok(weather)
        }

        fn load_simulation_settings(&self) -> Result<SimulationConfig> {
            Ok(self.settings.clone())
        }

        fn update_current_round_seq(&mut self) -> std::result::Result<usize, AppError> {
            self.update_calls += 1;

            if self.update_error {
                return Err(AppError::Internal(anyhow!("update failed")));
            }

            Ok(1)
        }
    }

    impl GameScheduleReader for RecordingRepo {
        fn registration_before_game(&self, team: &Team, _: NaiveDate) -> Result<Option<Registration>> {
            Ok(self.review_vacancies.then(|| Registration {
                team: team.id,
                active: team.players.iter().take(10).map(|p| p.info.id).collect(),
                ..Default::default()
            }))
        }

        fn load_game_schedules_to_process(
            &self,
        ) -> std::result::Result<Vec<GameSchedule>, AppError> {
            if self.load_error {
                return Err(AppError::Internal(anyhow!("load failed")));
            }

            Ok(self.schedules.clone())
        }

        fn load_player_injury_history(
            &self,
            _game: &GameSchedule,
        ) -> Result<InjuryHistory, AppError> {
            Ok(self.injury_history.clone())
        }

        fn load_season_roster_swing_powers(&self, season: u16) -> Result<Vec<f64>, AppError> {
            Ok(self.schedules
                .iter()
                .filter(|game| game.season == season)
                .flat_map(|game| game.away_team.players.iter().chain(&game.home_team.players))
                .filter_map(|p| p.offense_skills.batter.map(|b| (p.info.id, b.swing_power)))
                .collect::<BTreeMap<_, _>>()
                .into_values()
                .collect())
        }

        fn load_team_game_schedules(
            &self,
            _team_id: u16,
            _start_date: chrono::NaiveDate,
            _end_date: chrono::NaiveDate,
        ) -> std::result::Result<Vec<crate::domain::shared::game::TeamGameScheduleView>, AppError>
        {
            Ok(Vec::new())
        }
    }

    fn player(id: u32) -> Player {
        let positions = [
            Position::P,
            Position::C,
            Position::FB,
            Position::SB,
            Position::TB,
            Position::SS,
            Position::LF,
            Position::CF,
            Position::RF,
            Position::DH,
        ];
        let mut player = Player::from_player_info(PlayerInfo::new(
            id as i64,
            format!("First{id}"),
            format!("Last{id}"),
            25,
            id as u8,
        ));
        player.offense_skills.running = RunningSkills {
            extra_base_tendency: Default::default(),
            speed: 7.5,
            lead_distance: 2.0,
            start_reaction: 0.3,
        };
        player.offense_skills.batter = Some(BatterInfo {
            batting_side: RL::Right,
            batter_type: BatterType::ClassicAnalyst,
            zone_aptitude: crate::domain::shared::player::ZoneAptitude::Balanced,
            hot_zone_scale: 0.1,
            batting_eye: 1.0,
            swing_speed: 32.0,
            swing_power: 0.5,
            attack_angle: 10.0,
            bat_control: 1.0,
            swing_timing: None,
            consistency: 0.03,
        });

        let position = positions[((id - 1) as usize) % positions.len()];
        player.defense_skills = DefenseSkills::new(position);
        let fielder_info = FielderInfo {
            fielder_type: fielder_type_for_position(position),
            throw_speed: 38.0,
            running_speed: 7.0,
            reaction: 0.5,
            prep_time: 0.6,
            catching: 0.8,
            reach_height: 2.5,
            reach_range: 1.0,
        };
        if position == Position::P {
            player.offense_skills.batter = None;
            player.defense_skills.pitcher = Some(PitcherInfo {
                height: 1.85,
                extension: 1.8,
                throw_side: RL::Right,
                arm_slot: ArmSlot::ThreeQuarter,
                pitcher_style: PitcherStyle::BalancedPitcher,
                pitcher_character: PitcherCharacter::Balanced,
                velocity: 40.8, // Physical m/s, not km/h.
                spin_rate: 2200.0,
                control: 1.0,
                stamina: 90.0,
                injury_proneness: 0.1,
                clutch: 0.6,
                hpp: 0.5,
                platoon_splitting: 0.2,
                delivery_motion_time: 1.4,
                set_position_stability: 0.0,
                consistency: 0.03,
                pitch_skills: vec![PitchSkill {
                    pitch_type: PitchType::FourSeamFastball,
                    velocity: 1.0,
                    control: 1.0,
                    stamina: 90.0,
                    injury_proneness: 0.1,
                    spin_rate: 1.0,
                    spin_angle: 0.0,
                    spin_efficiency: 0.9,
                    usage: 1.0,
                }],
                fielder_info,
            });
        } else if position == Position::C {
            player.defense_skills.catcher =
                Some(crate::domain::shared::player::CatcherInfo::from_fielder_info(fielder_info));
        } else if position.is_corner_infielder() {
            player.defense_skills.corner_infielder = Some(fielder_info);
        } else if position.is_middle_infielder() {
            player.defense_skills.middle_infielder = Some(fielder_info);
        } else if position.is_outfielder() {
            player.defense_skills.outfielder = Some(fielder_info);
        }
        player
    }

    fn fielder_type_for_position(position: Position) -> FielderType {
        if position == Position::P {
            FielderType::Pitcher
        } else if position == Position::C {
            FielderType::Catcher
        } else if position.is_corner_infielder() {
            FielderType::CornerInfielder
        } else if position.is_middle_infielder() {
            FielderType::MiddleInfielder
        } else {
            FielderType::Outfielder
        }
    }

    fn team(id: u16, name: &str, first_player_id: u32) -> Team {
        Team {
            manager:None,
            id,
            name: name.into(),
            players: (first_player_id..first_player_id + 10)
                .map(player)
                .collect(),
        }
    }

    #[test]
    fn fatigue_rotates_the_starter_and_relieves_between_batters() {
        let mut schedule = schedule(1);
        schedule.away_team.players.extend([player(21), player(31), player(41)]);
        for (index, stamina) in [(0, 2.0), (10, 1.0), (11, 0.0), (12, -1.0)] {
            schedule.away_team.players[index].defense_skills.pitcher.as_mut().unwrap().stamina = stamina;
        }
        let loads = BTreeMap::from([(1, 250.0), (21, 240.0), (31, 99.5)]);
        let season_stats = SeasonPitchingStats::default();
        let staff = PitchingStaff::new(
            &schedule.away_team,
            &loads,
            schedule.base_four_seam_speed,
            PitcherAttributeWeights::default(),
            &season_stats,
        );
        assert_eq!(staff.starter(), Some(31));

        let game = simulate_game_with_pitching(
            schedule,
            Box::new(RealRng::from_seed(9)),
            &loads,
            &season_stats,
            None,
            None,
            false,
        )
        .unwrap();
        let entries = game.player_entries.iter()
            .filter(|entry| entry.position == Position::P)
            .map(|entry| (entry.player_id, entry.start_count_seq, entry.end_count_seq.unwrap()))
            .collect::<Vec<_>>();
        let relief = *entries.iter().find(|entry| entry.0 == 41).unwrap();
        let starter = entries.iter().find(|entry| entry.0 == 31).unwrap();
        assert_eq!(starter.1, 1);
        assert_eq!(starter.2 + 1, relief.1);
        assert!(!entries.iter().any(|entry| entry.0 == 1 || entry.0 == 21));
        assert!(game.player_pitchings.iter().any(|pitch| pitch.pitcher_id == 31));
        assert!(game.player_pitchings.iter().any(|pitch| pitch.pitcher_id == 41));
        for (player, start, end) in entries {
            assert!(game.player_pitchings.iter().filter(|pitch| pitch.pitcher_id == player)
                .all(|pitch| (start..=end).contains(&pitch.count_seq)));
        }
        // Within a half-inning the preceding play must have completed a plate appearance.
        if game.innings.iter().any(|half| half.counts.iter().skip(1).any(|c| c.seq == relief.1)) {
            use crate::domain::shared::game::BattingResult;
            let prior = game.player_battings.iter().find(|play| play.count_seq == relief.1 - 1).unwrap();
            assert!(!prior.result.is_balk() && !matches!(prior.result, BattingResult::Take | BattingResult::StrikeSwung | BattingResult::Foul | BattingResult::WildPitch));
        }
    }

    #[test]
    fn attribute_rating_changes_rotation_membership_and_reliever_choice() {
        let mut staff_team = Team::min(1, "Test");
        for (id, stamina, control) in [
            (1, 2.0, -2.0),
            (11, 1.5, 0.0),
            (21, 1.0, 0.0),
            (31, 0.5, 0.0),
            (41, 0.25, 0.0),
            (51, 0.0, 2.0),
            (61, -1.0, 3.0),
        ] {
            let mut p = player(id);
            let pitcher = p.defense_skills.pitcher.as_mut().unwrap();
            pitcher.stamina = stamina;
            pitcher.control = control;
            staff_team.players.push(p);
        }
        let loads = BTreeMap::from([
            (1, 5.0), (11, 20.0), (21, 20.0), (31, 20.0), (41, 20.0), (61, 10.0),
        ]);
        let command_first = PitcherAttributeWeights {
            stuff: 0.0,
            command: 1.0,
            arsenal: 0.0,
        };
        let season_stats = SeasonPitchingStats::default();
        for weights in [command_first, PitcherAttributeWeights::default()] {
            let staff = PitchingStaff::new(&staff_team, &loads, 40.833, weights, &season_stats);
            assert_eq!(staff.starter(), Some(51));
            assert!(staff.reliever(51, &BTreeMap::from([(51, 99.0)])).is_none());
            assert_eq!(
                staff.reliever(51, &BTreeMap::from([(51, 100.0)])).map(|p| p.info.id),
                Some(61),
            );
            assert_eq!(
                staff.reliever(51, &BTreeMap::from([(51, 100.0), (61, 15.0)])).map(|p| p.info.id),
                Some(1),
            );
        }
    }

    #[test]
    fn season_pitching_results_replace_a_struggling_starter_after_several_outings() {
        let mut schedule = schedule(1);
        schedule.away_team.players.extend([player(21), player(31)]);
        for (index, stamina) in [(0, 0.5), (10, 0.5), (11, -0.5)] {
            schedule.away_team.players[index]
                .defense_skills
                .pitcher
                .as_mut()
                .unwrap()
                .stamina = stamina;
        }
        let loads = BTreeMap::from([(21, 10.0)]);
        let starter = |season: &SeasonPitchingStats| {
            PitchingStaff::new(
                &schedule.away_team,
                &loads,
                schedule.base_four_seam_speed,
                PitcherAttributeWeights::default(),
                season,
            )
            .starter()
        };
        let mut season = SeasonPitchingStats::default();
        assert_eq!(starter(&season), Some(1));

        season.season_total = SeasonPitchingLine {
            outs: 1350,
            runs: 300,
        };
        season
            .pitchers
            .insert(1, SeasonPitchingLine { outs: 15, runs: 6 });
        assert_eq!(starter(&season), Some(1));

        // Nearly identical workloads, with rates of 11.25 and 2.48 runs per nine.
        season.pitchers.insert(
            1,
            SeasonPitchingLine {
                outs: 120,
                runs: 50,
            },
        );
        season.pitchers.insert(
            21,
            SeasonPitchingLine {
                outs: 120,
                runs: 11,
            },
        );
        assert_eq!(starter(&season), Some(31));

        let result = simulate_game_with_pitching(
            schedule,
            Box::new(RealRng::from_seed(9)),
            &loads,
            &season,
            None,
            None,
            false,
        )
        .unwrap();
        assert!(result.player_entries.iter().any(|entry| {
            entry.position == Position::P && entry.start_count_seq == 1 && entry.player_id == 31
        }));
    }

    #[test]
    fn live_batting_attributes_apply_multiplier_offset_cap_and_upper_tail() {
        let adjustment = BattingAttributeAdjustment {
            offset: 2.0,
            multiplier: 2.0,
            cap: Some(36.0),
            upper_correction: true,
        };
        let mut batter = player(2).batter().unwrap();
        batter.swing_speed = 18.0;
        batter.batting_eye = 0.25;
        batter.swing_timing = None;
        let raw_control = batter.bat_control;
        let settings = SimulationConfig {
            bat_control: BattingAttributeAdjustment {
                offset: 0.5,
                ..Default::default()
            },
            ..Default::default()
        };
        let adjusted = adjusted_batter(batter, &settings, adjustment, Some([15.0, 0.0, 0.0]));
        assert_eq!(adjusted.swing_speed, 34.0);
        assert_eq!(adjusted.batting_eye, 0.0);
        assert_eq!(adjusted.bat_control, raw_control + 0.5);
        assert_eq!(adjusted.swing_timing(), raw_control);
        assert_eq!(
            adjusted_batter(batter, &settings, adjustment, None).swing_speed,
            36.0
        );
        let uncapped = BattingAttributeAdjustment {
            cap: None,
            ..adjustment
        };
        assert_eq!(
            adjusted_batter(batter, &settings, uncapped, None).swing_speed,
            38.0
        );
    }

    #[test]
    fn control_roster_preserves_opening_lineups_when_power_changes_selection() {
        use crate::domain::shared::team::MAX_LINEUP_PLAYERS;

        let mut control = schedule(1);
        let mut alternate = player(20);
        alternate.offense_skills.batter.as_mut().unwrap().swing_power = 1.0;
        control.away_team.players.push(alternate);
        let mut trial = control.clone();
        trial
            .away_team
            .players
            .last_mut()
            .unwrap()
            .offense_skills
            .batter
            .as_mut()
            .unwrap()
            .swing_power = -1.0;
        let run = |schedule, lineup_source| {
            simulate_game_with_pitching_and_lineup_source(
                schedule,
                Box::new(RealRng::from_seed(9)),
                &BTreeMap::new(),
                &SeasonPitchingStats::default(),
                Some(&BTreeMap::new()),
                Some(5000),
                false,
                lineup_source,
            )
            .unwrap()
            .player_entries
            .iter()
            .take(2 * MAX_LINEUP_PLAYERS)
            .map(|entry| (entry.player_id, entry.position, entry.batting_order))
            .collect::<Vec<_>>()
        };
        let opening_control = run(control.clone(), None);
        assert!(opening_control.iter().any(|entry| entry.0 == 20));
        assert_ne!(run(trial.clone(), None), opening_control);
        assert_eq!(run(trial, Some(&control)), opening_control);
    }

    #[test]
    fn scheduled_balanced_games_reproduce_candidate_a_and_apply_batter_policy() {
        use crate::domain::resolver::second_decision::with_trial;
        use crate::domain::shared::double_audit;
        use crate::domain::strategy::baserunning_strategy::ExtraBaseTendency;
        let game = schedule(1);
        let repo = RecordingRepo::new(vec![game.clone()]);
        let seed = derived_seed(7, game.id);
        let simulation = ScheduledGameSimulation::new(SimulationConfig {
            scheduled_game_seed: Some(7),
            ..Default::default()
        })
        .unwrap();
        let run = |schedule| {
            let result = simulation
                .simulate(
                    &repo,
                    schedule,
                    Box::new(RealRng::from_seed(seed)),
                    Some(5000),
                    false,
                )
                .unwrap();
            serde_json::to_value(result).unwrap()
        };
        let (scheduled, rows) = double_audit::observe(|| run(game.clone()));
        assert!(rows.iter().any(|row| row.forecast_error_sec != 0.));
        assert_eq!(scheduled, with_trial(seed, 0.4, 0.30, || run(game.clone())));
        let mut cautious = game;
        for team in [&mut cautious.away_team, &mut cautious.home_team] {
            for player in &mut team.players {
                player.offense_skills.running.extra_base_tendency = ExtraBaseTendency::Conservative;
            }
        }
        let (_, rows) = double_audit::observe(|| run(cautious));
        assert!(!rows.is_empty());
        assert!(
            rows.iter()
                .all(|r| (r.required_margin_sec - 0.70).abs() < 1e-9)
        );
    }

    #[test]
    fn scheduled_turn_setting_reaches_the_decision_clock_without_audit_side_effects() {
        use crate::domain::shared::double_audit;
        let game = schedule(1);
        let repo = RecordingRepo::new(vec![game.clone()]);
        let run = |peak| {
            let simulation = ScheduledGameSimulation::new(SimulationConfig {
                outfield_turn_max_sec: peak,
                ..Default::default()
            })
            .unwrap();
            let result = simulation
                .simulate(
                    &repo,
                    game.clone(),
                    Box::new(RealRng::from_seed(73)),
                    Some(5000),
                    false,
                )
                .unwrap();
            serde_json::to_value(result).unwrap()
        };
        let (observed, rows) = double_audit::observe(|| run(0.6));
        assert_eq!(observed, run(0.6));
        assert!(rows.iter().any(|r| r.turn_sec > 0.0));
        for r in rows {
            assert!(r.turn_sec <= 0.600001);
            let margin = r.field_sec + r.return_sec - r.runner_second_sec;
            assert!((margin - r.decision_margin_sec).abs() < 1e-9);
            assert_eq!(r.required_margin_sec, 0.4);
            if r.planned_base != 3 {
                assert_eq!(
                    margin + r.forecast_error_sec > r.required_margin_sec,
                    r.planned_base == 2
                );
            }
        }
        let (_, disabled) = double_audit::observe(|| run(0.0));
        assert!(!disabled.is_empty() && disabled.iter().all(|r| r.turn_sec == 0.));
    }

    #[test]
    fn scheduled_games_configure_spatial_and_timing_correction_independently() {
        use crate::domain::resolver::batting_resolver::with_bat_control_correction_axes_trial;

        let mut schedule = schedule(1);
        for team in [&mut schedule.away_team, &mut schedule.home_team] {
            for player in &mut team.players {
                if let Some(batter) = &mut player.offense_skills.batter {
                    batter.bat_control = 1.8;
                }
            }
        }
        let repo = RecordingRepo::new(vec![schedule.clone()]);
        let simulation = ScheduledGameSimulation::new(SimulationConfig::default()).unwrap();
        let run = |simulation: &ScheduledGameSimulation| {
            let result = simulation
                .simulate(
                    &repo,
                    schedule.clone(),
                    Box::new(RealRng::from_seed(73)),
                    Some(5000),
                    false,
                )
                .unwrap();
            serde_json::to_value(result).unwrap()
        };
        let live = run(&simulation);
        let replay = |spatial, timing| {
            with_bat_control_correction_axes_trial(spatial, timing, || run(&simulation))
        };
        assert_eq!(live, replay(0.60, 0.60));
        for (spatial, timing) in [(0.75, 1.0), (1.0, 0.75), (1.0, 1.0)] {
            let custom = ScheduledGameSimulation::new(SimulationConfig {
                bat_control_upper_spatial_retention: spatial,
                bat_control_upper_timing_retention: timing,
                ..SimulationConfig::default()
            })
            .unwrap();
            assert_eq!(run(&custom), replay(spatial, timing));
            assert_ne!(run(&custom), live);
        }
    }

    #[test]
    fn scheduled_pitch_adaptation_arms_share_the_first_pitch_and_use_later_history() {
        let mut game_schedule = schedule(1);
        for player in game_schedule
            .away_team
            .players
            .iter_mut()
            .chain(&mut game_schedule.home_team.players)
        {
            if let Some(pitcher) = &mut player.defense_skills.pitcher {
                pitcher.pitch_skills.push(PitchSkill {
                    pitch_type: PitchType::Curveball,
                    velocity: 0.83,
                    spin_angle: 165.0,
                    usage: 2.0,
                    ..pitcher.pitch_skills[0].clone()
                });
            }
        }
        let repo = RecordingRepo::new(vec![game_schedule.clone()]);
        let run = |batter_pitch_adaptation| {
            let simulation = ScheduledGameSimulation::new(SimulationConfig {
                batter_pitch_adaptation,
                ..SimulationConfig::default()
            })
            .unwrap();
            let game = simulation
                .simulate(
                    &repo,
                    game_schedule.clone(),
                    Box::new(RealRng::from_seed(73)),
                    Some(5000),
                    false,
                )
                .unwrap();
            assert!(game.player_pitchings.iter().any(|p| p.ball.pitch_type == PitchType::Curveball));
            (
                serde_json::to_value(&game.player_pitchings[0]).unwrap(),
                serde_json::to_vec(&game.player_pitchings).unwrap(),
            )
        };
        let baseline = run(PitchAdaptationMode::Off);
        for mode in [
            PitchAdaptationMode::Prediction,
            PitchAdaptationMode::Familiarity,
            PitchAdaptationMode::Both,
        ] {
            let adapted = run(mode);
            assert_eq!(adapted.0, baseline.0, "{mode:?}");
            assert_ne!(adapted.1, baseline.1, "{mode:?}");
        }
    }

    #[test]
    fn swing_speed_replays_preserve_the_live_game() {
        use crate::domain::shared::game_state::with_swing_speed_audit;

        let schedule = schedule(1);
        let speed = schedule.away_team.players[1].batter().unwrap().swing_speed;
        let run = || {
            simulate_game(
                schedule.clone(),
                Box::new(RealRng::from_seed(9)),
                BattingStrategySettings::player_driven(),
                Some(5000),
                false,
            )
            .unwrap()
        };
        let baseline = run();
        let (live, swings) = with_swing_speed_audit(2, &[speed, speed - 1.0], run);
        assert!(!swings.is_empty());
        for (_, plays) in swings {
            assert_eq!(plays[0].outcome, plays[1].outcome);
            assert_eq!(plays[0].flight, plays[1].flight);
        }
        assert_eq!(
            serde_json::to_value(baseline).unwrap(),
            serde_json::to_value(live).unwrap()
        );
    }

    #[test]
    fn paired_batter_ability_replays_leave_the_seeded_game_unchanged() {
        use crate::domain::shared::game_state::with_batter_ability_audit;

        let schedule = schedule(1);
        let first = &schedule.away_team.players[1];
        let second = &schedule.home_team.players[1];
        let ids = [first.info.id, second.info.id];
        let mut donor = first.batter().unwrap();
        donor.swing_speed -= 2.0;
        donor.attack_angle += 6.0;
        donor.bat_control += 0.3;
        let run = || {
            simulate_game(
                schedule.clone(),
                Box::new(RealRng::from_seed(9)),
                BattingStrategySettings::player_driven(),
                Some(5000),
                false,
            )
            .unwrap()
        };
        let baseline = run();
        let (audited, pairs) = with_batter_ability_audit(ids, [donor, donor], run);
        assert!(!pairs.is_empty());
        assert_eq!(
            serde_json::to_value(baseline).unwrap(),
            serde_json::to_value(&audited).unwrap()
        );
        for pair in pairs {
            if let Some(row) = audited.player_battings.iter().find(|row| {
                row.count_seq == pair.count_seq && row.swing_decision.is_some_and(|d| d.swung)
            }) {
                assert_eq!(pair.baseline.result, Some(row.result));
            }
        }
    }

    #[test]
    fn position_player_policy_rests_tired_starters_and_records_pinch_hit_roles() {
        let mut schedule = schedule(1);
        let mut dh = player(20);
        dh.offense_skills.batter.as_mut().unwrap().swing_power = 5.0;
        let mut hitter = player(30);
        hitter.offense_skills.batter.as_mut().unwrap().swing_power = 8.0;
        schedule.away_team.players.extend([player(12), dh, hitter]);
        let tired_starters = BTreeMap::from([(2, 0.8), (30, 0.8)]);
        let rested = GameState::with_lineup_policy(
            Box::new(RealRng::from_seed(9)),
            &schedule,
            [Some(1), Some(101)],
            Some(PositionPlayerPregame {
                opportunities: None,
                fatigue: &tired_starters,
                batting_form: None,
            }),
            [None, None],
        )
        .unwrap();
        assert_eq!(rested.away_lineup.catcher().unwrap().id, 12);
        let mut custom = FielderPolicy::default();
        custom.lineup.fatigue_scale = 0.0;
        let plan = crate::domain::strategy::manager_office::GamePlan {
            team: schedule.away_team.id,
            fielder_policy: Some(custom),
            ..Default::default()
        };
        let rested = GameState::with_lineup_policy(
            Box::new(RealRng::from_seed(9)),
            &schedule,
            [Some(1), Some(101)],
            Some(PositionPlayerPregame {
                opportunities: None,
                fatigue: &tired_starters,
                batting_form: None,
            }),
            [Some(&plan), None],
        )
        .unwrap();
        assert_eq!(rested.away_lineup.catcher().unwrap().id, 2);

        let loads = BTreeMap::from([(30, 0.8)]);
        let mut state = GameState::with_lineup_policy(
            Box::new(RealRng::from_seed(9)),
            &schedule,
            [Some(1), Some(101)],
            Some(PositionPlayerPregame {
                opportunities: None,
                fatigue: &loads,
                batting_form: None,
            }),
            [None, None],
        )
        .unwrap();
        let mut offense = PositionPlayers {
            team: &schedule.away_team,
            entering: &loads,
            opportunities: None,
            bench_roles: &Default::default(),
            policy: FielderPolicy::default(),
            pending: None,
        };
        state
            .game_result
            .position_player_workloads
            .entry(2)
            .or_default()
            .fielding = 0.9;
        offense.policy.defense.min_fatigue = 1.0;
        assert!(offense.defensive_change(&state.game_result, &state.away_lineup).is_none());
        offense.policy = FielderPolicy::default();
        let (outgoing, defender, role) = offense
            .defensive_change(&state.game_result, &state.away_lineup)
            .unwrap();
        assert_eq!((outgoing, defender.info.id, role), (2, 12, Position::C));

        state.inning_seq = 7;
        state.inning_tb = TB::Top;
        state.count_seq = 57;
        let catcher = state
            .away_lineup
            .players
            .iter()
            .find(|p| p.id == 2)
            .unwrap();
        let slot = catcher.batting_order.unwrap();
        state.away_lineup.current_index = usize::from(slot - 1);
        offense.policy.pinch_hit.first_inning = 8;
        manage_pinch_hit(&mut state, &mut offense, false).unwrap();
        assert!(offense.pending.is_none());
        offense.policy = FielderPolicy::default();
        manage_pinch_hit(&mut state, &mut offense, false).unwrap();
        let pinch_hit = offense.pending.take().unwrap();
        assert_eq!(
            (pinch_hit.hitter.info.id, pinch_hit.defender.info.id),
            (30, 12)
        );
        assert_eq!(state.current_batter().unwrap().id, 30);
        assert_eq!(
            state
                .game_result
                .player_entries
                .iter()
                .find(|e| e.player_id == 2)
                .unwrap()
                .end_count_seq,
            Some(56)
        );

        state.inning_tb = TB::Bottom;
        state.count_seq = 65;
        state
            .change_position_player(false, 30, pinch_hit.defender, pinch_hit.position)
            .unwrap();
        assert_eq!(state.current_catcher().unwrap().id, 12);
        let entry = |id| {
            state
                .game_result
                .player_entries
                .iter()
                .find(|e| e.player_id == id)
                .unwrap()
        };
        assert_eq!(
            (
                entry(30).position,
                entry(30).batting_order,
                entry(30).end_count_seq
            ),
            (Position::PH, slot, Some(64))
        );
        assert_eq!(
            (
                entry(12).position,
                entry(12).batting_order,
                entry(12).start_count_seq
            ),
            (Position::C, slot, 65)
        );
        assert!(
            state
                .change_position_player(false, 12, &schedule.away_team.players[1], Position::C)
                .is_err()
        );
    }

    fn schedule(id: u32) -> GameSchedule {
        GameSchedule {
            id,
            season: 2026,
            round_seq: 1,
            seq: id as u16,
            planned_date: NaiveDate::from_ymd_opt(2026, 4, id).unwrap(),
            away_team: team(1, "AAA", 1),
            home_team: team(2, "BBB", 101),
            stadium: Stadium::default(),
            game_type: GameType::Regular,
            max_inning: 9,
            base_four_seam_speed: 40.833,
        }
    }

    fn points_by_inning_type(game: &GameResult, inning_type: TB) -> u8 {
        game.innings
            .iter()
            .filter(|inning| inning.tb == inning_type)
            .flat_map(|inning| inning.counts.iter())
            .map(|count| count.point)
            .sum()
    }

    #[test]
    fn scheduled_games_exclude_injured_pitchers_and_catchers_when_backups_are_available() {
        let mut scheduled = schedule(4);
        scheduled.max_inning = 1;
        scheduled.away_team.players.extend([player(11), player(12)]);
        let mut repo = RecordingRepo::new(vec![scheduled.clone()]);
        for (id, region) in [(1, InjuryRegion::Elbow), (2, InjuryRegion::Knee)] {
            repo.injury_history.entry(id).or_default().record(PlayerInjury {
                player_id: id,
                region,
                severity: InjurySeverity::Moderate,
                injured_on: scheduled.planned_date - chrono::Days::new(2),
                eligible_on: scheduled.planned_date + chrono::Days::new(6),
            }, scheduled.planned_date);
        }
        let run = |enabled| {
            ScheduledGameSimulation::new(SimulationConfig {
                player_injuries: enabled, player_form: false, ..Default::default()
            }).unwrap().simulate(
                &repo, scheduled.clone(), Box::new(RealRng::from_seed(73)), Some(5000), false,
            ).unwrap()
        };
        let active = run(true);
        assert!(!active.player_entries.iter().any(|p| [1, 2].contains(&p.player_id)));
        assert!(active.player_entries.iter().any(|p| p.player_id == 11 && p.position == Position::P));
        assert!(active.player_entries.iter().any(|p| p.player_id == 12 && p.position == Position::C));
        let disabled = run(false);
        assert!(disabled.player_entries.iter().any(|p| p.player_id == 2 && p.position == Position::C));
        assert!(disabled.injuries.is_empty());
    }

    #[test]
    fn delegation_keeps_user_registration_but_batch_handles_both_teams() -> Result<()> {
        struct Delegated;
        impl CountControl for Delegated {
            fn team_id(&self) -> u16 { 1 }
            fn delegated(&self) -> bool { true }
            fn before_count(&mut self, _: &mut GameState, _: &GameSchedule) -> Result<()> {
                Ok(())
            }
        }
        let mut game = schedule(1);
        game.away_team.players.push(player(11));
        game.home_team.players.push(player(111));
        let mut repo = RecordingRepo::new(vec![]);
        repo.review_vacancies = true;
        let simulation = ScheduledGameSimulation::new(repo.settings.clone())?;
        for live in [true, false] {
            let mut control = Delegated;
            let mut plans = Vec::new();
            let result = simulation.simulate_controlled(
                &repo, game.clone(), Box::new(RealRng::from_seed(42)), None, false,
                live.then_some(&mut control as &mut dyn CountControl), Some(&mut plans),
            )?;
            assert_eq!(plans.len(), if live { 1 } else { 2 });
            assert_eq!(result.game_roster.contains_key(&11), !live);
            assert!(result.game_roster.contains_key(&111));
        }
        Ok(())
    }

    #[test]
    fn rain_skips_simulation_and_advances_the_round_only_outdoors() {
        use super::{Weather, scheduled_weather};
        let mut game = schedule(1);
        game.stadium.is_dome = false;
        let seed = (0..10000).find(|&n| scheduled_weather(&game, Some(n)) == Weather::Rain).unwrap();
        for indoor in [false, true] {
            game.stadium.is_dome = indoor;
            let mut repo = RecordingRepo::new(vec![game.clone()]);
            repo.settings.scheduled_game_seed = Some(seed);
            let mut service = GameService { repo };
            service.process_game_round().unwrap();
            assert_eq!(service.repo.save_calls, usize::from(indoor));
            assert_eq!(service.repo.update_calls, 1);
        }
    }

    #[test]
    fn manager_office_applies_starting_order_and_advances_the_rotation() -> Result<()> {
        use crate::domain::{
            strategy::manager_office::{BattingOrder, GamePlan, Rotation},
            test_support::{game_schedule, player},
        };
        let mut game = game_schedule();
        game.home_team.players.extend((201..=214).map(|id| player(id, Position::P, None)));
        game.home_team.players.push(player(301, Position::C, None));
        game.home_team.players.extend((401..=413).map(|id| player(id, Position::DH, None)));
        let mut order = BattingOrder::default();
        order.0[0].player = Some(301);
        order.0.swap(0, 2);
        let mut pregame = ReplayPregame {
            manager_office: Some(GamePlan {
                team: game.home_team.id,
                rotation: Rotation { starters: vec![213, 212, 214], ..Default::default() },
                order: Some(order),
                last_primary: Some(213),
                ..Default::default()
            }),
            ..Default::default()
        };
        pregame.bullpen.today = game.planned_date;
        for roles in [false, true] {
            let settings = SimulationConfig { pitcher_roles: roles, player_form: false, ..Default::default() };
            let simulation = ScheduledGameSimulation::new(settings)?;
            for (in_recovery, expected) in [(false, 212), (true, 214)] {
                let office = pregame.manager_office.as_mut().unwrap();
                office.last_starts.clear();
                if in_recovery {
                    office.last_starts.insert(212, game.planned_date - chrono::Days::new(4));
                }
                let result = simulation.simulate_with_pregame(
                    game.clone(), Box::new(RealRng::from_seed(17)), None, false, &pregame,
                )?;
                let entries = &result.player_entries;
                assert!(entries.iter().any(|e| e.position == Position::P && e.player_id == expected && e.start_count_seq == 1));
                assert!(entries.iter().any(|e| e.position == Position::C && e.player_id == 301 && e.batting_order == 3));
            }
        }
        Ok(())
    }

    #[test]
    fn process_game_round_saves_one_result_for_one_schedule() {
        let mut scheduled = schedule(1);
        scheduled.away_team.players[1].offense_skills.batter.as_mut().unwrap().swing_speed = 38.0;
        let mut service = GameService {
            repo: RecordingRepo::new(vec![scheduled]),
        };

        service.repo.settings.player_form = false;
        let result = service.process_game_round();

        assert!(result.is_ok());
        assert_eq!(service.repo.save_calls, 1);
        assert_eq!(service.repo.saved_results.len(), 1);
        assert_eq!(service.repo.update_calls, 1);

        let saved = &service.repo.saved_results[0];
        assert_eq!(saved.id, 1);
        assert_eq!(
            saved.actual_date,
            NaiveDate::from_ymd_opt(2026, 4, 1).unwrap()
        );
        assert!(!saved.innings.is_empty());
        assert!(saved.player_contact_states.is_empty());
        let recorded_speeds = saved
            .player_battings
            .iter()
            .map(|batting| batting.bat_speed)
            .filter(|&speed| speed > 0.0)
            .collect::<Vec<_>>();
        let normal_speed = 32.0 * 0.97..=32.0;
        let capped_speed = 34.0 * 0.97..=34.0;
        assert!(recorded_speeds.iter().any(|speed| normal_speed.contains(speed)));
        assert!(recorded_speeds.iter().any(|speed| capped_speed.contains(speed)));
        assert!(recorded_speeds.iter().all(|speed| {
            normal_speed.contains(speed) || capped_speed.contains(speed)
        }));
        assert_eq!(
            service.repo.schedules[0].away_team.players[1].batter().unwrap().swing_speed,
            38.0
        );
    }

    #[test]
    fn scheduled_position_player_fatigue_uses_history_and_can_be_disabled() {
        use crate::domain::shared::game_state::with_position_fatigue_audit;

        let mut schedule = schedule(1);
        schedule.max_inning = 1;
        let position_fatigue = [&schedule.away_team, &schedule.home_team]
            .into_iter()
            .flat_map(|team| &team.players)
            .map(|player| (player.info.id, 1.20))
            .collect();
        let pregame = ReplayPregame {
            position_fatigue,
            ..Default::default()
        };

        for (enabled, speed_factor) in [(true, 0.97), (false, 1.0)] {
            let simulation = ScheduledGameSimulation::new(SimulationConfig {
                position_player_execution_fatigue: enabled,
                player_form: false,
                ..Default::default()
            })
            .unwrap();
            let (result, fatigue_samples) =
                with_position_fatigue_audit([2, 102], &pregame.position_fatigue, || {
                    simulation.simulate_with_pregame(
                        schedule.clone(),
                        Box::new(RealRng::from_seed(73)),
                        Some(5000),
                        false,
                        &pregame,
                    )
                });
            let result = result.unwrap();
            assert!(!fatigue_samples.is_empty());
            for sample in &fatigue_samples {
                assert!([2, 102].contains(&sample.batter_id));
                assert!(sample.fatigue >= 1.20);
                assert_eq!(sample.effective_swing_speed_ms, 32.0 * speed_factor);
                assert!(result.player_battings.iter().any(|row| {
                    row.count_seq == sample.count_seq && row.batter_id == sample.batter_id
                }));
            }

            let mut speeds = result
                .player_battings
                .iter()
                .map(|batting| batting.bat_speed)
                .filter(|&speed| speed > 0.0)
                .peekable();
            assert!(speeds.peek().is_some());
            assert!(speeds.all(|speed| speed == 32.0 * speed_factor));
            assert!(!result.position_player_workloads.is_empty());
        }
    }

    #[test]
    fn scheduled_player_form_changes_recorded_abilities_once_and_matches_frozen_replay() {
        let mut scheduled = schedule(1);
        scheduled.max_inning = 2;
        let seed = Some(42);
        let repo = RecordingRepo::new(vec![scheduled.clone()]);
        let simulation = |player_form| ScheduledGameSimulation::new(SimulationConfig {
            player_form, player_injuries: false, position_player_execution_fatigue: false,
            scheduled_game_seed: seed, ..Default::default()
        }).unwrap();
        let run = |player_form| simulation(player_form).simulate(
            &repo, scheduled.clone(), Box::new(RealRng::from_seed(73)), Some(5000), false,
        ).unwrap();
        let without = run(false);
        let active = run(true);
        let replay = simulation(true).simulate_with_pregame(
            scheduled.clone(), Box::new(RealRng::from_seed(73)), Some(5000), false,
            &ReplayPregame::default(),
        ).unwrap();
        assert_eq!(serde_json::to_value(&active).unwrap(), serde_json::to_value(&replay).unwrap());

        let mut adjusted = scheduled.clone();
        crate::domain::shared::player_form::apply_player_form(&mut adjusted, seed);
        let expected: BTreeMap<_, _> = [&adjusted.away_team, &adjusted.home_team]
            .into_iter().flat_map(|team| &team.players)
            .filter(|player| player.defense_skills.position != Position::P)
            .map(|player| (player.info.id, player.batter().unwrap().swing_speed))
            .collect();
        assert!(without.player_battings.iter().filter(|row| row.bat_speed > 0.0)
            .all(|row| row.bat_speed == 32.0));
        let speeds: Vec<_> = active.player_battings.iter().filter(|row| row.bat_speed > 0.0).collect();
        assert!(speeds.iter().all(|row| row.bat_speed == expected[&row.batter_id]));
        assert!(speeds.iter().any(|row| row.bat_speed != 32.0));
    }

    #[test]
    fn recording_modes_reach_saved_game_results() {
        let mut schedule = crate::domain::test_support::game_schedule();
        schedule.max_inning = 1;
        for record in [false, true] {
            let mut service = GameService {
                repo: RecordingRepo::new(vec![schedule.clone()]),
            };
            if record {
                service.analyze_game_round().unwrap();
            } else {
                service.process_game_round().unwrap();
            }
            assert_eq!(service.repo.save_calls, 1);
            assert_eq!(service.repo.update_calls, 1);
            assert_eq!(service.repo.saved_results[0].player_contact_states.is_empty(), !record);
        }
    }

    #[test]
    fn contact_recording_does_not_change_seeded_game_results() {
        let mut schedule = crate::domain::test_support::game_schedule();
        schedule.max_inning = 1;
        for seed in [7, 42] {
            let run = |record| simulate_game(
                schedule.clone(), Box::new(RealRng::from_seed(seed)),
                BattingStrategySettings::player_driven(), Some(10_000), record,
            ).unwrap();
            let ordinary = run(false);
            let analysis = run(true);
            assert!(ordinary.player_contact_states.is_empty());
            assert!(!analysis.player_contact_states.is_empty());
            let mut ordinary = serde_json::to_value(ordinary).unwrap();
            let mut analysis = serde_json::to_value(analysis).unwrap();
            ordinary.as_object_mut().unwrap().remove("player_contact_states");
            analysis.as_object_mut().unwrap().remove("player_contact_states");
            assert_eq!(ordinary, analysis, "recording changed game results for seed {seed}");
        }
    }

    #[test]
    fn full_games_generate_unique_fielding_candidate_keys() {
        use std::collections::HashSet;
        for seed in [7, 42, 20261108] {
            let mut schedule = schedule(1);
            schedule.max_inning = 12;
            // Use physical m/s velocities and contact-capable batting values;
            // older lineup fixtures intentionally use extreme values for order.
            for player in schedule.away_team.players.iter_mut().chain(schedule.home_team.players.iter_mut()) {
                if let Some(batter)=player.offense_skills.batter.as_mut() {
                    batter.swing_speed=32.0; batter.swing_power=0.5; batter.attack_angle=10.0;
                    batter.batting_eye=1.0; batter.bat_control=1.0;
                }
                if let Some(pitcher)=player.defense_skills.pitcher.as_mut() {
                    pitcher.velocity=40.8; pitcher.control=1.0;
                    for pitch in &mut pitcher.pitch_skills {pitch.control=1.0;}
                }
            }
            let game = simulate_game(schedule, Box::new(RealRng::from_seed(seed)),
                BattingStrategySettings::player_driven(), Some(10_000), false).unwrap();
            let mut keys = HashSet::new();
            for candidate in &game.player_fielding_candidates {
                assert!(keys.insert((candidate.count_seq, candidate.diagnostics.fielder_position)),
                    "duplicate generated candidate: seed={seed}, count={}, position={:?}",
                    candidate.count_seq, candidate.diagnostics.fielder_position);
            }
            assert!(!keys.is_empty());
            let counts: HashSet<_> = game.innings.iter().flat_map(|i| &i.counts).map(|c| c.seq).collect();
            assert!(keys.iter().all(|(seq,_)|counts.contains(seq)),"candidate without count: seed={seed}");
        }
    }

    #[cfg(feature = "gui")]
    #[test]
    fn live_game_preserves_later_dates_in_the_same_series() -> Result<()> {
        struct Control(u32);
        impl CountControl for Control {
            fn team_id(&self) -> u16 { 1 }
            fn before_count(&mut self, state: &mut GameState, game: &GameSchedule) -> Result<()> {
                assert_eq!(game.id, 1);
                self.0 += 1;
                assert_eq!(self.0, u32::from(state.count_seq));
                Ok(())
            }
        }
        let mut first = schedule(1);
        first.stadium.is_dome = true;
        let mut other = first.clone();
        other.id = 3;
        other.away_team.id = 3;
        other.home_team.id = 4;
        let mut service = GameService { repo: RecordingRepo::new(vec![first, other, schedule(2)]) };
        let mut control = Control(0);
        assert!(service.process_live_round(2, &mut control).is_err());
        assert_eq!(service.repo.save_calls, 0);
        service.process_live_round(1, &mut control)?;
        assert_eq!(service.repo.update_calls, 0);
        let saved = &service.repo.saved_results;
        assert_eq!(saved.iter().map(|g| g.id).collect::<Vec<_>>(), [1, 3]);
        assert_eq!(control.0 as usize, saved[0].innings.iter().map(|i| i.counts.len()).sum::<usize>());
        Ok(())
    }

    #[cfg(feature = "gui")]
    #[test]
    fn delegation_resumes_scheduled_management_without_restarting_the_game() -> Result<()> {
        struct Handoff(u16);
        impl CountControl for Handoff {
            fn team_id(&self) -> u16 { 2 }
            fn delegated(&self) -> bool { self.0 == 3 }
            fn before_count(&mut self, state: &mut GameState, _: &GameSchedule) -> Result<()> {
                self.0 += 1;
                assert_eq!(state.count_seq, self.0);
                assert!(self.0 <= 3, "live callback after handoff");
                Ok(())
            }
        }
        let mut game = schedule(1);
        game.stadium.is_dome = true;
        game.home_team.players.extend([player(111), player(121), player(131)]);
        for p in &mut game.home_team.players {
            if let Some(pitcher) = &mut p.defense_skills.pitcher {
                pitcher.stamina = -1.0;
            }
        }
        let mut scheduled = GameService { repo: RecordingRepo::new(vec![game.clone()]) };
        scheduled.process_game_round()?;
        let mut service = GameService { repo: RecordingRepo::new(vec![game, schedule(2)]) };
        let mut control = Handoff(0);
        service.process_live_round(1, &mut control)?;
        assert_eq!(control.0, 3);
        assert_eq!(service.repo.save_calls, 1);
        assert_eq!(service.repo.update_calls, 0);
        let result = &service.repo.saved_results[0];
        assert!(result.player_entries.iter()
            .filter(|e| e.position == Position::P && e.player_id >= 101).count() >= 2);
        assert_eq!(serde_json::to_value(result)?, serde_json::to_value(&scheduled.repo.saved_results[0])?);
        Ok(())
    }

    fn simultaneous_games() -> Vec<GameSchedule> {
        (0..3u16)
            .map(|i| {
                let mut game = schedule(1);
                game.id = 20 + u32::from(i);
                game.stadium.is_dome = true;
                game.away_team = team(1 + 2 * i, "Away", 1 + 200 * u32::from(i));
                game.home_team = team(2 + 2 * i, "Home", 101 + 200 * u32::from(i));
                game
            })
            .collect()
    }

    #[test]
    fn simultaneous_games_match_serial_play_including_contact_logs() -> Result<()> {
        let play = |limit| -> Result<Vec<GameResult>> {
            let mut service = GameService {
                repo: RecordingRepo::new(Vec::new()),
            };
            let simulation = ScheduledGameSimulation::new(service.repo.settings.clone())?;
            service.play_fixtures(&simulation, simultaneous_games(), true, None, limit)?;
            Ok(service.repo.saved_results)
        };
        let serial = play(1)?;
        let parallel = play(3)?;
        assert_eq!(
            parallel.iter().map(|g| g.id).collect::<Vec<_>>(),
            [20, 21, 22]
        );
        for (a, b) in serial.iter().zip(&parallel) {
            assert!(!b.player_contact_states.is_empty());
            assert!(
                serde_json::to_vec(a)? == serde_json::to_vec(b)?,
                "game {}",
                a.id
            );
        }
        Ok(())
    }

    #[test]
    fn simultaneous_games_stop_saving_at_the_first_failure() -> Result<()> {
        let mut service = GameService {
            repo: RecordingRepo::new(Vec::new()),
        };
        let simulation = ScheduledGameSimulation::new(service.repo.settings.clone())?;
        service.repo.save_error_at = Some(1);
        let error = service
            .play_fixtures(&simulation, simultaneous_games(), false, None, 3)
            .unwrap_err();
        assert!(error.to_string().contains("21"));
        assert_eq!(service.repo.save_calls, 2);
        assert_eq!(service.repo.saved_results.len(), 1);
        assert_eq!(service.repo.saved_results[0].id, 20);
        assert_eq!(service.repo.update_calls, 0);
        Ok(())
    }

    #[test]
    fn simultaneous_games_respect_limits_dates_and_doubleheaders() {
        let mut games = simultaneous_games();
        assert_eq!(parallel::batch_len(&games, 2), 2);
        assert_eq!(parallel::batch_len(&games, 8), 3);
        games[2].seq += 1;
        assert_eq!(parallel::batch_len(&games, 8), 2);
        games[2].seq -= 1;
        games[2].planned_date += chrono::Duration::days(1);
        assert_eq!(parallel::batch_len(&games, 8), 2);
        games[1].away_team.id = games[0].home_team.id;
        assert_eq!(parallel::batch_len(&games, 8), 1);
    }

    #[test]
    fn process_game_round_saves_all_scheduled_games_and_updates_once() {
        let mut service = GameService {
            repo: RecordingRepo::new(vec![schedule(1), schedule(2)]),
        };

        let result = service.process_game_round();

        assert!(result.is_ok());
        assert_eq!(service.repo.save_calls, 2);
        assert_eq!(service.repo.saved_results.len(), 2);
        assert_eq!(service.repo.saved_results[0].id, 1);
        assert_eq!(service.repo.saved_results[1].id, 2);
        assert_eq!(service.repo.update_calls, 1);
    }

    #[test]
    fn process_game_round_generates_valid_game_result_shape() {
        let mut service = GameService {
            repo: RecordingRepo::new(vec![schedule(1)]),
        };

        service.process_game_round().unwrap();

        let saved = &service.repo.saved_results[0];
        // Consider in case canceled due to rain
        assert!((17..=18).contains(&saved.innings.len()));
        assert_eq!(
            saved.away_total_point,
            points_by_inning_type(saved, TB::Top)
        );
        assert_eq!(
            saved.home_total_point,
            points_by_inning_type(saved, TB::Bottom)
        );

        for inning in &saved.innings {
            assert!(inning.seq >= 1);
            assert!(!inning.counts.is_empty());
            for count in &inning.counts {
                assert!(count.seq >= 1);
                assert!(count.out <= 3);
            }
            assert!(
                inning
                    .counts
                    .windows(2)
                    .all(|counts| counts[0].seq < counts[1].seq)
            );
        }
    }

    #[test]
    fn process_game_round_returns_error_when_load_schedules_fails() {
        let mut repo = RecordingRepo::new(Vec::new());
        repo.load_error = true;
        let mut service = GameService { repo };

        let result = service.process_game_round();

        assert!(result.is_err());
        assert_eq!(service.repo.save_calls, 0);
        assert_eq!(service.repo.update_calls, 0);
    }

    #[test]
    fn process_game_round_returns_error_when_save_game_result_fails() {
        let mut repo = RecordingRepo::new(vec![schedule(1), schedule(2)]);
        repo.save_error_at = Some(1);
        let mut service = GameService { repo };

        let result = service.process_game_round();

        assert!(result.is_err());
        assert_eq!(service.repo.save_calls, 2);
        assert_eq!(service.repo.saved_results.len(), 1);
        assert_eq!(service.repo.saved_results[0].id, 1);
        assert_eq!(service.repo.update_calls, 0);
    }

    #[test]
    fn process_game_round_returns_error_when_update_game_result_fails() {
        let mut repo = RecordingRepo::new(vec![schedule(1)]);
        repo.update_error = true;
        let mut service = GameService { repo };

        let result = service.process_game_round();

        assert!(result.is_err());
        assert_eq!(service.repo.save_calls, 1);
        assert_eq!(service.repo.saved_results.len(), 1);
        assert_eq!(service.repo.update_calls, 1);
    }

    #[test]
    fn process_game_round_with_no_schedules_only_updates_round() {
        let mut service = GameService {
            repo: RecordingRepo::new(Vec::new()),
        };

        let result = service.process_game_round();

        assert!(result.is_ok());
        assert_eq!(service.repo.save_calls, 0);
        assert!(service.repo.saved_results.is_empty());
        assert_eq!(service.repo.update_calls, 1);
    }

    #[test]
    #[should_panic]
    fn process_game_round_panics_when_team_has_empty_lineup() {
        let mut game_schedule = schedule(1);
        game_schedule.away_team.players.clear();
        let mut service = GameService {
            repo: RecordingRepo::new(vec![game_schedule]),
        };

        service.process_game_round().unwrap();
    }
}
