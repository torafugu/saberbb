use crate::domain::shared::player::CatcherInfo;
use rusqlite::Connection;
use std::collections::HashMap;

#[derive(Clone, Copy)]
struct Scale {
    mean: f64,
    sigma: f64,
}

impl Scale {
    fn grade(self, value: f64) -> Option<&'static str> {
        let Self { mean, sigma } = self;
        if !value.is_finite() || !mean.is_finite() || !sigma.is_finite() || sigma <= 0.0 {
            return None;
        }
        // Compare on the stored scale to avoid dividing by very small deviations.
        Some(if value <= mean - 2.0 * sigma {
            "E"
        } else if value < mean - sigma {
            "D"
        } else if value < mean {
            "C"
        } else if value < mean + sigma {
            "B"
        } else if value < mean + 2.0 * sigma {
            "A"
        } else {
            "A+"
        })
    }
}

/// Load the same reference parameters as player generation once per roster.
/// Ratings describe the stored value relative to the configured normal scale,
/// without estimating a new distribution from the selected team's players.
#[derive(Default)]
pub struct AbilityGrades(HashMap<String, HashMap<String, Scale>>);

impl AbilityGrades {
    pub(super) fn load(conn: &Connection) -> rusqlite::Result<Self> {
        let mut grades = Self::default();
        if conn.table_exists(None, "normal_param")? {
            let mut stmt = conn.prepare(
                "SELECT category2, name, mean, std_dev, coefficient, offset FROM normal_param
                 WHERE category1 IN ('player','pitch_type')",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let coefficient = row.get::<_, f64>(4)?;
                let scale = Scale {
                    mean: row.get::<_, f64>(2)? * coefficient + row.get::<_, f64>(5)?,
                    sigma: row.get::<_, f64>(3)? * coefficient.abs(),
                };
                grades
                    .0
                    .entry(row.get(0)?)
                    .or_default()
                    .insert(row.get(1)?, scale);
            }
        }
        // These normal samples are defined in the generator outside normal_param.
        for (group, field, mean, sigma) in [
            ("batter_info", "swing_timing", 0.0, 1.0),
            ("pitcher_info", "set_position_stability", 0.0, 0.60),
            (
                "catcher_info",
                "pitch_blocking",
                CatcherInfo::standard_pitch_blocking(),
                0.25,
            ),
        ] {
            grades
                .0
                .entry(group.into())
                .or_default()
                .insert(field.into(), Scale { mean, sigma });
        }
        Ok(grades)
    }

    pub fn display(&self, group: &str, field: &str, value: f64) -> String {
        self.0
            .get(group)
            .and_then(|fields| fields.get(field))
            .and_then(|scale| scale.grade(value))
            .map_or_else(|| format!("{value:.3}"), str::to_owned)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grade_boundaries_and_invalid_scales() {
        let scale = Scale {
            mean: 10.0,
            sigma: 2.0,
        };
        for (value, expected) in [
            (5.0, "E"),
            (6.0, "E"),
            (6.1, "D"),
            (8.0, "C"),
            (9.9, "C"),
            (10.0, "B"),
            (11.9, "B"),
            (12.0, "A"),
            (13.9, "A"),
            (14.0, "A+"),
            (15.0, "A+"),
        ] {
            assert_eq!(scale.grade(value), Some(expected));
        }
        assert_eq!(
            Scale {
                mean: 1.0,
                sigma: 0.0
            }
            .grade(1.0),
            None
        );
    }

    #[test]
    fn database_scales_are_transformed_and_specific_to_each_pitch() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(include_str!(
            "../../../migrations/ddl/normal_param_table.sql"
        ))
        .unwrap();
        conn.execute_batch(
            "INSERT INTO normal_param VALUES
            ('player','running_skills','lead_distance',0,1,0,0.2,4),
            ('pitch_type','Slider','velocity',0.9,0.05,0,1,0),
            ('pitch_type','FourSeamFastball','velocity',1,0.05,0,1,0);",
        )
        .unwrap();
        let grades = AbilityGrades::load(&conn).unwrap();
        assert_eq!(grades.display("running_skills", "lead_distance", 4.2), "A");
        assert_eq!(grades.display("Slider", "velocity", 1.0), "A+");
        assert_eq!(grades.display("FourSeamFastball", "velocity", 1.0), "B");
        assert_eq!(grades.display("catcher_info", "pitch_blocking", 0.8), "B");
        assert_eq!(
            grades.display("pitcher_info", "set_position_stability", -1.2),
            "E"
        );
        assert_eq!(grades.display("batter_info", "swing_timing", 2.0), "A+");
        assert_eq!(grades.display("unknown", "speed", 3.0), "3.000");
    }
}
