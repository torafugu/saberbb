use rusqlite::Connection;
use std::collections::{HashMap, HashSet};

fn grade(value: f64) -> &'static str {
    if value <= -2.0 {
        "E"
    } else if value < -1.0 {
        "D"
    } else if value < 0.0 {
        "C"
    } else if value < 1.0 {
        "B"
    } else if value < 2.0 {
        "A"
    } else {
        "A+"
    }
}

/// Identify standard scores once per roster. Use the configured normal
/// parameters after scaling, not the distribution of a team's current roster.
#[derive(Default)]
pub struct AbilityGrades(HashMap<String, HashSet<String>>);

impl AbilityGrades {
    pub(super) fn load(conn: &Connection) -> rusqlite::Result<Self> {
        let mut grades = Self::default();
        if conn.table_exists(None, "normal_param")? {
            let mut stmt = conn.prepare(
                "SELECT category2, name FROM normal_param
                 WHERE category1 IN ('player','pitch_type')
                   AND mean * coefficient + offset = 0
                   AND std_dev * abs(coefficient) = 1",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                grades.0.entry(row.get(0)?).or_default().insert(row.get(1)?);
            }
        }
        // Swing timing uses a unit normal sample directly in BatterInfo.
        grades
            .0
            .entry("batter_info".into())
            .or_default()
            .insert("swing_timing".into());
        Ok(grades)
    }

    pub fn display(&self, group: &str, field: &str, value: f64) -> String {
        if !value.is_finite() {
            return "—".into();
        }
        // Physical measurements and proportions retain their units even if a
        // custom database happens to use a unit scale for one of them.
        match (group, field) {
            ("pitcher_info", "velocity") => format!("{:.1} km/h", value * 3.6),
            ("pitcher_info", "spin_rate") => format!("{value:.0} rpm"),
            ("pitcher_info", "height") => format!("{:.1} cm", value * 100.0),
            (_, "extension" | "reach_height" | "lead_distance") => format!("{value:.2} m"),
            (_, "swing_speed" | "running_speed" | "throw_speed") => format!("{value:.1} m/s"),
            (_, "attack_angle" | "spin_angle") => format!("{value:.1}°"),
            (_, "reaction" | "prep_time" | "start_reaction") => format!("{value:.3} s"),
            (_, "spin_efficiency" | "consistency") => format!("{:.1}%", value * 100.0),
            (_, "catching") => format!("{:.2}%", value * 100.0),
            (_, "hot_zone_scale") => format!("{:+.1}%", value * 100.0),
            // Pitch-specific velocity and spin rate multiply the base values.
            (_, "velocity" | "spin_rate") => format!("×{value:.3}"),
            _ if self
                .0
                .get(group)
                .is_some_and(|fields| fields.contains(field)) =>
            {
                grade(value).into()
            }
            _ => format!("{value:.3}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_score_boundaries() {
        for (value, expected) in [
            (-3.0, "E"),
            (-2.0, "E"),
            (-1.99, "D"),
            (-1.0, "C"),
            (-0.1, "C"),
            (0.0, "B"),
            (0.99, "B"),
            (1.0, "A"),
            (1.99, "A"),
            (2.0, "A+"),
            (3.0, "A+"),
        ] {
            assert_eq!(grade(value), expected);
        }
    }

    #[test]
    fn seeded_scales_separate_scores_measurements_and_proportions() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(include_str!(
            "../../../migrations/ddl/normal_param_table.sql"
        ))
        .unwrap();
        conn.execute_batch(include_str!(
            "../../../migrations/dml/normal_param_sample.sql"
        ))
        .unwrap();
        let grades = AbilityGrades::load(&conn).unwrap();
        for (group, field, value, expected) in [
            ("pitcher_info", "velocity", 41.25, "148.5 km/h"),
            ("pitcher_info", "spin_rate", 2350.0, "2350 rpm"),
            ("pitcher_info", "extension", 1.85, "1.85 m"),
            ("pitcher_info", "control", 1.5, "A"),
            ("pitcher_info", "set_position_stability", -1.2, "-1.200"),
            ("catcher_info", "pitch_blocking", 0.8, "0.800"),
            ("batter_info", "swing_speed", 33.2, "33.2 m/s"),
            ("batter_info", "swing_timing", 2.0, "A+"),
            ("batter_info", "batting_eye", -0.5, "C"),
            ("batter_info", "attack_angle", 12.5, "12.5°"),
            ("running_skills", "lead_distance", 4.2, "4.20 m"),
            ("fielder_info", "reaction", 0.45, "0.450 s"),
            ("fielder_info", "catching", 0.995, "99.50%"),
            ("Slider", "velocity", 0.9, "×0.900"),
            ("Slider", "spin_rate", 1.1, "×1.100"),
            ("Slider", "spin_efficiency", 0.85, "85.0%"),
            ("Slider", "control", 0.9, "0.900"),
            ("FourSeamFastball", "control", 0.9, "B"),
            ("unknown", "score", 3.0, "3.000"),
        ] {
            assert_eq!(
                grades.display(group, field, value),
                expected,
                "{group}.{field}"
            );
        }
    }

    #[test]
    fn nonstandard_offsets_and_spreads_disable_grades() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(include_str!(
            "../../../migrations/ddl/normal_param_table.sql"
        ))
        .unwrap();
        conn.execute_batch(
            "INSERT INTO normal_param VALUES
            ('player','pitcher_info','control',0,1,0,1,0.2),
            ('player','pitcher_info','stamina',0,1,0,0.5,0),
            ('player','pitcher_info','clutch',0,0,0,1,0);",
        )
        .unwrap();
        let grades = AbilityGrades::load(&conn).unwrap();
        for key in ["control", "stamina", "clutch"] {
            assert_eq!(grades.display("pitcher_info", key, 1.5), "1.500");
        }
    }
}
