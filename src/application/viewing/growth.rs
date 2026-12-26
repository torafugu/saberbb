//! First recorded values and annual changes share the same observer.
use super::{Player, RosterStatus, scouting::Staff};
use crate::domain::{development::aptitude::Traits, shared::player::Position};
use rusqlite::Connection;
use std::collections::{BTreeMap, HashMap};

type Series = BTreeMap<u16, f64>;
#[derive(Default)]
pub(crate) struct History {
    pub(crate) events: HashMap<(i64, u16), Vec<String>>,
    traits: HashMap<i64, Traits>,
    values: HashMap<(i64, String), Series>,
    season: Option<u16>,
}

impl History {
    pub(crate) fn load(c: &Connection, team: u16, admin: bool) -> anyhow::Result<Self> {
        let mut data = Self::default();
        if admin {
            data.traits = Staff::load_traits(c, team)?;
        }
        if c.table_exists(None, "game_season")? {
            data.season = c.query_row("SELECT max(current_season) FROM game_season", [], |r| {
                r.get(0)
            })?;
        }
        if c.table_exists(None, "player_development_event")? {
            let mut stmt = c.prepare(
                "SELECT e.player_id,e.season,e.event FROM player_development_event e
                JOIN player_info p ON p.id=e.player_id WHERE p.team_id=? ORDER BY e.event",
            )?;
            let mut rows = stmt.query([team])?;
            while let Some(r) = rows.next()? {
                data.events
                    .entry((r.get(0)?, r.get(1)?))
                    .or_default()
                    .push(r.get(2)?);
            }
        }
        if c.table_exists(None, "player_ability_history")? {
            let mut stmt=c.prepare("SELECT h.player_id,h.attribute,h.season,h.value FROM player_info p JOIN player_ability_history h ON h.player_id=p.id WHERE p.team_id=?")?;
            let mut rows = stmt.query([team])?;
            while let Some(r) = rows.next()? {
                data.values
                    .entry((r.get(0)?, r.get(1)?))
                    .or_default()
                    .insert(r.get(2)?, r.get(3)?);
            }
        }
        Ok(data)
    }
}

pub(crate) struct Line {
    pub key: &'static str,
    pub role: String,
    pub years: BTreeMap<u16, (String, String)>,
}

fn project(
    values: &Series,
    staff: Option<&Staff>,
    id: i64,
    group: &str,
    key: &str,
) -> BTreeMap<u16, (String, String)> {
    let factor = match key {
        "velocity" => 3.6,
        "reaction" => 1000.,
        _ => 1.,
    };
    let mut last = None;
    let mut years = BTreeMap::new();
    for (&year, &raw) in values {
        let (display, score) = if let Some(s) = staff {
            let Some(n) = s.tenths(id, group, key, raw) else {
                years.insert(year, ("—".into(), "—".into()));
                last = None;
                continue;
            };
            (format!("≈{:+.1}", n as f64 / 10.), n)
        } else {
            let x = raw * factor;
            (
                format!("{x:.5}"),
                (x * 100000.).round() as i64 * if key == "reaction" { -1 } else { 1 },
            )
        };
        let delta = match last {
            Some((y, v)) if y + 1 == year => {
                let change: i64 = score - v;
                let arrow = if change > 0 {
                    "↑"
                } else if change < 0 {
                    "↓"
                } else {
                    "→"
                };
                if staff.is_some() {
                    format!("{arrow} ≈{:+.1}", change as f64 / 10.)
                } else {
                    format!("{arrow} {:+.5}", change as f64 / 100000.)
                }
            }
            _ => "—".into(),
        };
        years.insert(year, (display, delta));
        last = Some((year, score));
    }
    years
}

impl RosterStatus {
    pub(crate) fn natural(&self, p: &Player) -> Vec<(&'static str, &'static str, String)> {
        let id = p.info.id;
        let pitcher = p.defense_skills.position == Position::P;
        if let Some(s) = &self.staff {
            return s.potential(id, pitcher);
        }
        self.growth
            .traits
            .get(&id)
            .map(|t| Staff::traits_table(None, id, pitcher, t))
            .unwrap_or_default()
    }
    pub(crate) fn progression(&self, p: &Player) -> Vec<Line> {
        let mut result = Vec::new();
        let id = p.info.id;
        let mut add = |group: &str, key: &'static str, suffix: &str, role: String, current: f64| {
            let attr = if group == "running_skills" {
                "running_skills.speed".into()
            } else {
                format!("{group}.{key}{suffix}")
            };
            let fallback;
            let values = match self.growth.values.get(&(id, attr)) {
                Some(series) => series,
                None => {
                    fallback =
                        BTreeMap::from([(self.growth.season.unwrap_or(self.season), current)]);
                    &fallback
                }
            };
            result.push(Line {
                key,
                role,
                years: project(values, self.staff.as_ref(), id, group, key),
            });
        };
        if let Some(a) = &p.defense_skills.pitcher {
            for (key, v) in [
                ("velocity", a.velocity),
                ("control", a.control),
                ("stamina", a.stamina),
            ] {
                add("pitcher_info", key, "", String::new(), v);
            }
        }
        if let Some(b) = &p.offense_skills.batter {
            for (key, v) in [
                ("swing_speed", b.swing_speed),
                ("bat_control", b.bat_control),
                ("swing_timing", b.swing_timing()),
                ("batting_eye", b.batting_eye),
            ] {
                add("batter_info", key, "", String::new(), v);
            }
        }
        add(
            "running_skills",
            "running_speed",
            "",
            String::new(),
            p.offense_skills.running.speed,
        );
        for pos in [
            Position::P,
            Position::C,
            Position::FB,
            Position::SB,
            Position::LF,
        ] {
            if let Ok(f) = p.fielder_at(pos) {
                for (key, v) in [
                    ("throw_speed", f.throw_speed),
                    ("running_speed", f.running_speed),
                    ("reaction", f.reaction),
                ] {
                    add(
                        "fielder_info",
                        key,
                        f.fielder_type.as_ref(),
                        f.fielder_type.to_string(),
                        v,
                    );
                }
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn growth_uses_displayed_estimates_and_skips_gaps() -> anyhow::Result<()> {
        let c = Connection::open_in_memory()?;
        c.execute_batch(
            "CREATE TABLE team(id,league_id);INSERT INTO team VALUES(1,1);
        CREATE TABLE league(id); INSERT INTO league VALUES(1);
        CREATE TABLE user_game_mode(id,team_id); INSERT INTO user_game_mode VALUES(1,1);
        CREATE TABLE normal_param(category1, category2,name,mean,coefficient,offset,std_dev);
        INSERT INTO normal_param VALUES('player','fielder_info','reaction',0.5,1,0,0.05);
        CREATE TABLE player_info(id,team_id);INSERT INTO player_info VALUES(3,1);
        CREATE TABLE player_ability_history(player_id,attribute,season,value);
        INSERT INTO player_ability_history VALUES(3,'fielder_info.reactionCatcher',2026,0.54321),
          (3,'fielder_info.reactionCatcher',2027,0.52123),
          (3,'fielder_info.reactionCatcher',2029,0.56234);",
        )?;
        let h = History::load(&c, 1, false)?;
        assert!(h.traits.is_empty());
        let series = &h.values[&(3, "fielder_info.reactionCatcher".into())];
        let view = |s| project(series, s, 3, "fielder_info", "reaction");
        let admin = view(None);
        assert_eq!(admin[&2027].1, "↑ +21.98000");
        assert_eq!(admin[&2029].1, "—");
        let staff = Staff::load(&c, 1)?.unwrap();
        let a = view(Some(&staff));
        assert_eq!(a, view(Some(&staff)));
        assert!(a[&2027].0.starts_with('≈') && a[&2027].1.starts_with("↑ ≈"));
        assert!(!format!("{a:?}").contains("52123"));
        assert_eq!(a[&2026].1, "—");
        assert_eq!(a[&2029].1, "—");
        assert_eq!(
            project(series, Some(&staff), 3, "unknown", "missing")[&2026].0,
            "—"
        );
        Ok(())
    }
}
