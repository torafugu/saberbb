use crate::domain::resolver::batting_resolver::{
    SCHEDULED_BAT_TRANSFER_SCALE, SCHEDULED_SPATIAL_BAT_CONTROL_RETENTION,
    SCHEDULED_TIMING_BAT_CONTROL_RETENTION,
};
use crate::domain::shared::batter_pitch_history::PitchAdaptationMode;
use crate::proj_dirs;
use anyhow::{Context, ensure};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct AppConfig {
    #[serde(default = "default_version")]
    pub version: u8,
    #[serde(default = "default_language")]
    pub language: String,
    #[serde(default = "default_database_path")]
    pub database_path: PathBuf,
    #[serde(
        default,
        rename = "simulation",
        skip_serializing_if = "Option::is_none"
    )]
    legacy_simulation: Option<toml::Value>,
}
impl Default for AppConfig {
    fn default() -> Self {
        Self {
            version: default_version(),
            language: default_language(),
            database_path: default_database_path(),
            legacy_simulation: None,
        }
    }
}

pub fn load_app_config() -> anyhow::Result<AppConfig> {
    let mut app_config = load_saved_app_config()?;
    if let Some(path) = std::env::var_os("SABERBB_DB") {
        anyhow::ensure!(
            !path.to_string_lossy().trim().is_empty(),
            "SABERBB_DB is blank"
        );
        app_config.database_path = PathBuf::from(path);
    }
    Ok(app_config)
}

fn load_saved_app_config() -> anyhow::Result<AppConfig> {
    load_config_path(&proj_dirs().config_dir().join("default-config.toml"))
}

fn load_config_path(path: &std::path::Path) -> anyhow::Result<AppConfig> {
    confy::load_path::<AppConfig>(path).with_context(|| format!("Loading {}", path.display()))
}

/// Read settings from the old file only when initializing an unconfigured database.
pub(crate) fn load_legacy_simulation() -> anyhow::Result<SimulationConfig> {
    load_saved_app_config()?.legacy_simulation()
}

impl AppConfig {
    fn legacy_simulation(&self) -> anyhow::Result<SimulationConfig> {
        let settings = self
            .legacy_simulation
            .clone()
            .map(toml::Value::try_into::<SimulationConfig>)
            .transpose()
            .context("Reading legacy [simulation] settings from default-config.toml")?
            .unwrap_or_default();
        settings.validate()?;
        Ok(settings)
    }
}

fn default_version() -> u8 {
    1
}

fn default_language() -> String {
    String::from("en-US")
}

fn default_database_path() -> PathBuf {
    proj_dirs().config_dir().join("saberbb.db")
}

/// Update only the language preference, retaining the database path and any legacy simulation settings.
pub fn save_language(language: &str) -> anyhow::Result<()> {
    let mut config = load_saved_app_config()?;
    config.language = language.into();
    confy::store_path(
        proj_dirs().config_dir().join("default-config.toml"),
        &config,
    )?;
    Ok(())
}

/// Settings for scheduled game processing and analysis.
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct SimulationConfig {
    pub swing_speed_bonus_ms: f64,
    pub swing_speed_cap_ms: f64,
    // Accept the retired setting in existing TOML files and saved JSON.
    #[doc(hidden)]
    #[serde(
        rename = "collision_power_retained_fraction",
        skip_serializing,
        deserialize_with = "ignore_retired_setting"
    )]
    pub ignored_collision_power_retention: (),
    pub bat_transfer_scale: f64,
    pub swing_execution: String,
    pub swing_timing_execution_compression_scale: Option<f64>,
    pub observe_pitch_timing: bool,
    pub batting_eye_timing_compression_scale: Option<f64>,
    pub batting_timing_or_correction: bool,
    pub batter_pitch_adaptation: PitchAdaptationMode,
    pub bat_control_upper_spatial_retention: f64,
    pub bat_control_upper_timing_retention: f64,
    pub catcher_blocking: bool,
    pub pitch_border_1_2: bool,
    pub pitch_third_base_risk_weight: f64,
    pub pitch_location_error_floor: f64,
    pub pitch_location_irreducible_error: f64,
    pub pitch_control_cap: Option<f64>,
    pub pitch_control_above_cap_scale: f64,
    pub pitch_around_0_2_edge_scale: f64,
    pub pitch_execution_fatigue: bool,
    pub position_player_execution_fatigue: bool,
    pub player_injuries: bool,
    pub player_form: bool,
    pub scheduled_game_seed: Option<u64>,
}

fn ignore_retired_setting<'de, D: serde::Deserializer<'de>>(value: D) -> Result<(), D::Error> {
    serde::de::IgnoredAny::deserialize(value).map(drop)
}

impl Default for SimulationConfig {
    fn default() -> Self {
        Self {
            swing_speed_bonus_ms: 0.0,
            swing_speed_cap_ms: 34.0,
            ignored_collision_power_retention: (),
            bat_transfer_scale: SCHEDULED_BAT_TRANSFER_SCALE,
            swing_execution: "mixture".into(),
            swing_timing_execution_compression_scale: None,
            observe_pitch_timing: true,
            batting_eye_timing_compression_scale: None,
            batting_timing_or_correction: false,
            batter_pitch_adaptation: PitchAdaptationMode::Off,
            bat_control_upper_spatial_retention: SCHEDULED_SPATIAL_BAT_CONTROL_RETENTION,
            bat_control_upper_timing_retention: SCHEDULED_TIMING_BAT_CONTROL_RETENTION,
            catcher_blocking: true,
            pitch_border_1_2: false,
            pitch_third_base_risk_weight: 0.0,
            pitch_location_error_floor: 0.0,
            pitch_location_irreducible_error: 0.20,
            pitch_control_cap: None,
            pitch_control_above_cap_scale: 0.0,
            pitch_around_0_2_edge_scale: 1.0,
            pitch_execution_fatigue: false,
            position_player_execution_fatigue: true,
            player_injuries: true,
            player_form: true,
            scheduled_game_seed: None,
        }
    }
}

impl SimulationConfig {
    pub fn swing_execution_model(
        &self,
    ) -> anyhow::Result<crate::domain::resolver::batting_resolver::SwingExecutionModel> {
        use crate::domain::resolver::batting_resolver::SwingExecutionModel;
        ensure!(
            self.swing_timing_execution_compression_scale
                .is_none_or(|scale| scale.is_finite() && scale > 0.0),
            "simulation.swing_timing_execution_compression_scale must be finite and positive"
        );
        match self.swing_execution.as_str() {
            "legacy" => Ok(SwingExecutionModel::Legacy),
            "gaussian" => Ok(SwingExecutionModel::Gaussian),
            "mixture" => Ok(SwingExecutionModel::Mixture),
            _ => anyhow::bail!("simulation.swing_execution must be legacy, gaussian, or mixture"),
        }
    }

    pub(crate) fn bat_control_correction_retentions(&self) -> anyhow::Result<[f64; 2]> {
        let spatial = self.bat_control_upper_spatial_retention;
        let timing = self.bat_control_upper_timing_retention;
        ensure!(
            (0.0..=1.0).contains(&spatial),
            "simulation.bat_control_upper_spatial_retention must be between 0 and 1"
        );
        ensure!(
            (0.0..=1.0).contains(&timing),
            "simulation.bat_control_upper_timing_retention must be between 0 and 1"
        );
        Ok([spatial, timing])
    }

    pub(crate) fn batting_eye_timing_compression_scale(&self) -> anyhow::Result<Option<f64>> {
        let scale = self.batting_eye_timing_compression_scale;
        ensure!(
            scale.is_none_or(|scale| scale.is_finite() && scale > 0.0),
            "simulation.batting_eye_timing_compression_scale must be finite and positive"
        );
        Ok(scale)
    }

    pub(crate) fn validate_collision_settings(&self) -> anyhow::Result<()> {
        ensure!(
            self.bat_transfer_scale > 0.0 && self.bat_transfer_scale <= 1.0,
            "simulation.bat_transfer_scale must be greater than 0 and at most 1"
        );
        Ok(())
    }

    pub(crate) fn validate(&self) -> anyhow::Result<()> {
        self.swing_execution_model()?;
        self.validate_collision_settings()?;
        self.batting_eye_timing_compression_scale()?;
        self.bat_control_correction_retentions()?;
        ensure!(
            self.swing_speed_bonus_ms.is_finite() && self.swing_speed_bonus_ms >= 0.0,
            "simulation.swing_speed_bonus_ms must be finite and nonnegative"
        );
        ensure!(
            self.swing_speed_cap_ms.is_finite() && self.swing_speed_cap_ms > 0.0,
            "simulation.swing_speed_cap_ms must be finite and positive"
        );
        for (name, value, max) in [
            (
                "pitch_third_base_risk_weight",
                self.pitch_third_base_risk_weight,
                10.0,
            ),
            (
                "pitch_location_error_floor",
                self.pitch_location_error_floor,
                0.5,
            ),
            (
                "pitch_location_irreducible_error",
                self.pitch_location_irreducible_error,
                0.5,
            ),
            (
                "pitch_control_above_cap_scale",
                self.pitch_control_above_cap_scale,
                1.0,
            ),
            (
                "pitch_around_0_2_edge_scale",
                self.pitch_around_0_2_edge_scale,
                1.0,
            ),
        ] {
            ensure!(
                (0.0..=max).contains(&value),
                "simulation.{name} must be between 0 and {max}"
            );
        }
        ensure!(
            self.pitch_control_cap.is_none_or(f64::is_finite),
            "simulation.pitch_control_cap must be finite"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn read(text: &str) -> anyhow::Result<AppConfig> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "saberbb-config-{}-{}.toml",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&path, text)?;
        let result = load_config_path(&path);
        std::fs::remove_file(path)?;
        result
    }

    #[test]
    fn old_config_and_template_preserve_defaults() {
        for text in ["language = 'ja-JP'", include_str!("../default-config.toml")] {
            let config = read(text).unwrap();
            assert_eq!(
                serde_json::to_value(config.legacy_simulation().unwrap()).unwrap(),
                serde_json::to_value(SimulationConfig::default()).unwrap()
            );
        }
    }

    #[test]
    fn old_terminal_preferences_do_not_prevent_loading() {
        let config = read(
            "language = 'ja-JP'\ndatabase_path = 'old.sqlite'\ntick_rate = 1.0\nframe_rate = 1.0\n[simulation]\nbatter_pitch_adaptation = 'both'\n[keybindings.Home]\n'<q>' = 'Quit'",
        ).unwrap();
        assert_eq!(config.language, "ja-JP");
        assert_eq!(config.database_path, PathBuf::from("old.sqlite"));
        assert_eq!(
            config.legacy_simulation().unwrap().batter_pitch_adaptation,
            PitchAdaptationMode::Both,
        );
    }

    #[test]
    fn simulation_overrides_survive_serialization() {
        let config = read("language = 'ja-JP'\n[simulation]\ncatcher_blocking = false\nobserve_pitch_timing = false\nbatting_eye_timing_compression_scale = 0.5\ncollision_power_retained_fraction = 0.375\nbat_transfer_scale = 0.99\nbat_control_upper_spatial_retention = 0.5\nbat_control_upper_timing_retention = 1.0\nswing_execution = 'gaussian'\nswing_timing_execution_compression_scale = 0.5\npitch_control_cap = 1.5\nscheduled_game_seed = 42").unwrap();
        let settings = config.legacy_simulation().unwrap();
        assert!(!settings.catcher_blocking);
        assert!(!settings.observe_pitch_timing);
        assert_eq!(settings.batting_eye_timing_compression_scale, Some(0.5));
        assert!(
            serde_json::to_value(&settings)
                .unwrap()
                .get("collision_power_retained_fraction")
                .is_none()
        );
        assert_eq!(settings.bat_transfer_scale, 0.99);
        assert_eq!(
            settings.bat_control_correction_retentions().unwrap(),
            [0.5, 1.0]
        );
        assert_eq!(settings.scheduled_game_seed, Some(42));
        assert_eq!(settings.swing_timing_execution_compression_scale, Some(0.5));
        assert_eq!(settings.pitch_control_cap, Some(1.5));
        assert_eq!(
            settings.swing_execution_model().unwrap(),
            crate::domain::resolver::batting_resolver::SwingExecutionModel::Gaussian
        );
        let path = std::env::temp_dir().join(format!(
            "saberbb-config-roundtrip-{}.toml",
            std::process::id()
        ));
        confy::store_path(&path, &config).unwrap();
        let saved = load_config_path(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        assert_eq!(
            serde_json::to_value(config).unwrap(),
            serde_json::to_value(saved).unwrap()
        );
    }

    #[test]
    fn invalid_settings_are_not_silently_defaulted() {
        for setting in [
            "swing_execution = 'invalid'",
            "swing_timing_execution_compression_scale = 0.0",
            "swing_timing_execution_compression_scale = -0.5",
            "swing_timing_execution_compression_scale = inf",
            "swing_timing_execution_compression_scale = nan",
            "batting_eye_timing_compression_scale = 0.0",
            "batting_eye_timing_compression_scale = -0.5",
            "batting_eye_timing_compression_scale = inf",
            "batting_eye_timing_compression_scale = nan",
            "catcher_blocking = 1",
            "swing_speed_bonus_ms = -1.0",
            "swing_speed_bonus_ms = inf",
            "swing_speed_cap_ms = 0.0",
            "swing_speed_cap_ms = nan",
            "bat_transfer_scale = 0.0",
            "bat_transfer_scale = 1.01",
            "bat_transfer_scale = nan",
            "bat_control_upper_spatial_retention = -0.01",
            "bat_control_upper_spatial_retention = nan",
            "bat_control_upper_timing_retention = 1.01",
            "bat_control_upper_timing_retention = inf",
            "pitch_third_base_risk_weight = 11.0",
            "pitch_location_error_floor = -0.1",
            "pitch_location_irreducible_error = 0.6",
            "pitch_control_cap = inf",
            "pitch_control_above_cap_scale = 1.1",
            "pitch_around_0_2_edge_scale = -0.1",
            "scheduled_game_seed = -1",
            "catcher_bloking = true",
        ] {
            assert!(
                read(&format!("[simulation]\n{setting}"))
                    .and_then(|config| config.legacy_simulation())
                    .is_err(),
                "{setting}"
            );
        }
        assert!(read("invalid toml [").is_err());
    }
}
