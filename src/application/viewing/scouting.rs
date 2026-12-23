//! Only derived grades cross the staff assessment boundary. Reopening the
//! same player cannot reroll a scout's systematic error.
use crate::domain::development::aptitude::Traits;
use anyhow::Result;
use rand::{RngExt, SeedableRng, rngs::StdRng};
use rusqlite::{Connection, OptionalExtension};
use std::collections::HashMap;

pub(crate) struct Staff {
    manager: i64,
    team: u16,
    judgement: f64,
    coaches: [f64; 3],
    scales: HashMap<(String, String), (f64, f64)>,
    traits: HashMap<i64, Traits>,
}
fn sample(seed: u64) -> f64 {
    StdRng::seed_from_u64(seed).random()
}

impl Staff {
    pub fn load(c: &Connection, roster: u16) -> Result<Option<Self>> {
        let Some(team) = crate::repositories::game_mode::read(c)? else {
            return Ok(None);
        };
        let manager = if c.table_exists(None, "team_manager")? {
            c.query_row(
                "SELECT manager_id FROM team_manager WHERE team_id=?",
                [team],
                |r| r.get::<_, i64>(0),
            )
            .optional()?
            .unwrap_or(0)
        } else {
            0
        };
        // Until individual coaches have contracts each club has three stable departments.
        let mut staff = Self {
            manager,
            team,
            judgement: if manager == 0 {
                0.
            } else {
                sample(manager as u64 ^ 0x1abc99)
            },
            coaches: std::array::from_fn(|i| sample(0x71aa0000 + 4 * team as u64 + i as u64)),
            scales: HashMap::new(),
            traits: HashMap::new(),
        };
        if c.table_exists(None, "normal_param")? {
            let mut st=c.prepare("SELECT category2,name,mean*coefficient+offset,std_dev*abs(coefficient) FROM normal_param WHERE category1 IN ('player','pitch_type')")?;
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                staff
                    .scales
                    .insert((r.get(0)?, r.get(1)?), (r.get(2)?, r.get(3)?));
            }
        }
        staff.traits = Self::load_traits(c, roster)?;
        Ok(Some(staff))
    }
    pub(super) fn load_traits(c: &Connection, roster: u16) -> Result<HashMap<i64, Traits>> {
        let mut map = HashMap::new();
        let has_traits:bool=c.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('player_info') WHERE name='natural_traits')",
            [],|r|r.get(0))?;
        if c.table_exists(None, "player_info")? {
            let sql = if has_traits {
                "SELECT id,natural_traits FROM player_info WHERE team_id=?"
            } else {
                "SELECT id,NULL FROM player_info WHERE team_id=?"
            };
            let mut st = c.prepare(sql)?;
            let mut rows = st.query([roster])?;
            while let Some(r) = rows.next()? {
                let id: i64 = r.get(0)?;
                let traits = match r.get::<_, Option<String>>(1)? {
                    Some(json) => serde_json::from_str(&json)?,
                    None => Traits::new(id as u64),
                };
                map.insert(id, traits);
            }
        }
        Ok(map)
    }
    fn bias(&self, id: i64, dept: usize, key: &str) -> f64 {
        let accuracy = 0.45 * self.judgement + 0.55 * self.coaches[dept];
        let seed =
            (id as u64).rotate_left(21) ^ (self.manager as u64).rotate_left(43) ^ self.team as u64;
        let seed = key
            .bytes()
            .fold(seed, |a, b| a.wrapping_mul(31).wrapping_add(b as u64));
        (sample(seed) * 2. - 1.) * (0.15 + 1.6 * (1. - accuracy))
    }
    fn estimate(&self, id: i64, dept: usize, key: &str, value: f64) -> String {
        let error = self.bias(id, dept, key);
        super::grades::grade(value + error).into()
    }
    fn score(&self, id: i64, group: &str, key: &str, value: f64) -> Option<f64> {
        let dept = match group {
            "batter_info" => 1,
            "fielder_info" | "running_skills" | "catcher_info" => 2,
            _ => 0,
        };
        let (mean, sd) = match self.scales.get(&(group.into(), key.into())) {
            Some(&(m, s)) if s > 0. => (m, s),
            _ if key == "swing_timing" => (0., 1.),
            _ if key == "pitch_blocking" => (0.8, 0.25),
            _ if key == "set_position_stability" => (0., 0.60),
            _ => return None,
        };
        let sign = if matches!(
            key,
            "injury_proneness"
                | "reaction"
                | "prep_time"
                | "start_reaction"
                | "delivery_motion_time"
        ) {
            -1.
        } else {
            1.
        };
        let bias = self.bias(id, dept, &format!("{group}.{key}"));
        // A fixed offset alone cancels when subtracting two seasons. Give
        // each observer a small, stable tendency to over/understate changes.
        let scale = 1. + 0.15 * self.bias(id, dept, &format!("gain.{group}.{key}"));
        Some(sign * (value - mean) / sd * scale + bias)
    }
    pub fn rating(&self, id: i64, group: &str, key: &str, value: f64) -> String {
        self.score(id, group, key, value)
            .map(super::grades::grade)
            .unwrap_or("—")
            .into()
    }
    // Resolve only to tenths of a standard deviation. Differences are computed
    // from these integers so they cannot disclose an exact annual change.
    pub(super) fn tenths(&self, id: i64, group: &str, key: &str, value: f64) -> Option<i64> {
        self.score(id, group, key, value)
            .map(|z| (10. * z).round() as i64)
    }
    pub fn potential(&self, id: i64, pitcher: bool) -> Vec<(&'static str, &'static str, String)> {
        let Some(t) = self.traits.get(&id) else {
            return vec![];
        };
        Self::traits_table(Some(self), id, pitcher, t)
    }
    pub(super) fn traits_table(
        observer: Option<&Self>,
        id: i64,
        pitcher: bool,
        t: &Traits,
    ) -> Vec<(&'static str, &'static str, String)> {
        let specialist = if pitcher { 0 } else { 1 };
        [
            ("瞬発力", "Explosiveness", t.explosiveness, specialist),
            ("筋持久力", "Endurance", t.endurance, specialist),
            ("身体協調性", "Coordination", t.coordination, specialist),
            ("視覚認知", "Visual recognition", t.vision, specialist),
            ("空間認識", "Spatial awareness", t.spatial, 2),
            ("学習適性", "Learning", t.learning, specialist),
            ("耐久性", "Durability", t.resilience, 2),
            ("柔軟性", "Flexibility", t.flexibility, 2),
        ]
        .into_iter()
        .map(|(ja, en, x, d)| {
            (
                ja,
                en,
                observer.map_or_else(
                    || format!("{x:.5}"),
                    |s| s.estimate(id, d, en, (x - 0.5) * 4.),
                ),
            )
        })
        .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn observer_changes_estimates_without_rerolling_or_exposing_values() -> Result<()> {
        let db = Connection::open_in_memory()?;
        assert!(Staff::load(&db, 2)?.is_none());
        db.execute_batch(
            "CREATE TABLE team(id,league_id);INSERT INTO team VALUES(1,1);
 CREATE TABLE league(id);INSERT INTO league VALUES(1);
 CREATE TABLE user_game_mode(id,team_id); INSERT INTO user_game_mode VALUES(1,1);
 CREATE TABLE player_info(id,team_id,natural_traits);",
        )?;
        db.execute(
            "INSERT INTO player_info VALUES(2,2,?)",
            [serde_json::to_string(&Traits::new(5))?],
        )?;
        let mut s = Staff::load(&db, 2)?.unwrap();
        assert_eq!(s.potential(2, true).len(), 8);
        let misses = |s: &Staff| {
            (0..100)
                .filter(|&id| s.estimate(id, 0, "control", 0.5) != "B")
                .count()
        };
        s.judgement = 0.;
        s.coaches = [0.; 3];
        assert!(misses(&s) > 0);
        assert_eq!(s.potential(2, true), s.potential(2, true));
        s.judgement = 1.;
        s.coaches = [1.; 3];
        assert_eq!(misses(&s), 0);
        Ok(())
    }
}
