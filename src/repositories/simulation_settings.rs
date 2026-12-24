use crate::config::{SimulationConfig, load_app_config, load_legacy_simulation};
use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags, OptionalExtension};

const SCHEMA: &str = include_str!("../../migrations/ddl/simulation_settings.sql");

fn stored(conn: &Connection) -> Result<Option<SimulationConfig>> {
    let exists: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_schema WHERE type='table' AND name='simulation_settings')",
        [],
        |row| row.get(0),
    )?;
    if !exists {
        return Ok(None);
    }
    let json: Option<String> = conn
        .query_row(
            "SELECT settings_json FROM simulation_settings WHERE id=1",
            [],
            |row| row.get(0),
        )
        .optional()?;
    json.map(|json| {
        let value: serde_json::Value =
            serde_json::from_str(&json).context("Reading simulation settings from the database")?;
        let mut settings: SimulationConfig = serde_json::from_value(value.clone())
            .context("Reading simulation settings from the database")?;
        settings.preserve_legacy_defaults(|key| value.get(key).is_some());
        settings.validate()?;
        Ok(settings)
    })
    .transpose()
}

pub(super) fn career_wear(
    conn: &Connection,
) -> Result<crate::domain::development::wear::WearPolicy> {
    Ok(stored(conn)?.unwrap_or_default().career_wear)
}

pub(super) fn load_or_import(conn: &Connection) -> Result<SimulationConfig> {
    if let Some(settings) = stored(conn)? {
        return Ok(settings);
    }
    let legacy = load_legacy_simulation()?;
    conn.execute_batch(SCHEMA)?;
    conn.execute(
        "INSERT INTO simulation_settings (id, settings_json) VALUES (1, ?1)
         ON CONFLICT (id) DO NOTHING",
        [serde_json::to_string(&legacy)?],
    )?;
    stored(conn)?.context("Simulation settings could not be initialized")
}

pub(crate) fn save(conn: &Connection, settings: &SimulationConfig) -> Result<()> {
    settings.validate()?;
    let json = serde_json::to_string(settings)?;
    conn.execute_batch(SCHEMA)?;
    conn.execute(
        "INSERT INTO simulation_settings (id, settings_json) VALUES (1, ?1)
         ON CONFLICT (id) DO UPDATE SET settings_json = excluded.settings_json",
        [json],
    )?;
    Ok(())
}

/// Diagnostic replays never write to the source database.
pub fn read_for_replay(conn: &Connection) -> Result<SimulationConfig> {
    match stored(conn)? {
        Some(settings) => Ok(settings),
        None => load_legacy_simulation(),
    }
}

/// Standalone replay helpers can be run without a database.
pub(crate) fn read_configured_replay() -> Result<SimulationConfig> {
    let path = load_app_config()?.database_path;
    if !path.try_exists()? {
        return load_legacy_simulation();
    }
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.busy_timeout(std::time::Duration::from_secs(30))?;
    read_for_replay(&conn)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::shared::batter_pitch_history::PitchAdaptationMode;

    #[test]
    fn older_partial_settings_preserve_the_old_defaults_and_explicit_values() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        conn.execute(
            "INSERT INTO simulation_settings VALUES (1, ?1)",
            [r#"{"catcher_blocking":false,"swing_speed_cap_ms":33.0,"batting_timing_or_correction":true}"#],
        ).unwrap();
        let settings = stored(&conn).unwrap().unwrap();
        assert_eq!(settings.swing_speed_cap_ms, Some(33.0));
        assert_eq!(settings.swing_timing_execution_compression_scale, None);
        assert_eq!(settings.batting_eye_timing_compression_scale, None);
        assert_eq!(settings.bat_transfer_scale, 0.98);
        assert_eq!(settings.outfield_turn_max_sec, 0.6);
        let mut settings = settings;
        settings.outfield_turn_max_sec = 0.0;
        assert!(!settings.catcher_blocking);
        assert!(settings.batting_timing_or_correction);
        save(&conn, &settings).unwrap();
        assert_eq!(stored(&conn).unwrap(), Some(settings));
    }

    #[test]
    fn new_transfer_default_preserves_saved_profiles_and_raw_speed() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        let fresh = SimulationConfig::default();
        assert_eq!(fresh.bat_transfer_scale, 0.98);
        assert_eq!(fresh.swing_speed_adjustment().apply(33.0), 33.0);
        assert_eq!(fresh.swing_speed_adjustment().apply(36.0), 34.0);
        for (profile, expected) in [
            (r#"{"swing_speed_multiplier":1.0}"#, 1.0),
            (r#"{"bat_transfer_scale":0.97}"#, 0.97),
            (r#"{"bat_transfer_scale":1.0}"#, 1.0),
        ] {
            conn.execute("INSERT OR REPLACE INTO simulation_settings VALUES(1,?1)", [profile]).unwrap();
            assert_eq!(load_or_import(&conn).unwrap().bat_transfer_scale, expected);
        }
        save(&conn, &fresh).unwrap();
        assert_eq!(stored(&conn).unwrap(), Some(fresh));
    }

    #[test]
    fn saved_settings_are_local_to_one_database_and_validation_preserves_them() {
        let one = Connection::open_in_memory().unwrap();
        let two = Connection::open_in_memory().unwrap();
        let mut settings = SimulationConfig {
            batter_pitch_adaptation: PitchAdaptationMode::Both,
            scheduled_game_seed: Some(u64::MAX),
            pitch_control_cap: Some(-0.5),
            ..Default::default()
        };
        save(&one, &settings).unwrap();
        settings.swing_speed_cap_ms = Some(0.0);
        assert!(save(&one, &settings).is_err());
        let saved = load_or_import(&one).unwrap();
        assert_eq!(saved.batter_pitch_adaptation, PitchAdaptationMode::Both);
        assert_eq!(saved.scheduled_game_seed, Some(u64::MAX));
        assert_eq!(saved.pitch_control_cap, Some(-0.5));
        assert!(stored(&two).unwrap().is_none());
    }
}
