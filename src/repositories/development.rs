pub(crate) mod pitches;
pub(crate) mod race;
pub(crate) mod turnover;
use crate::domain::development::{
    Career, Load, Origin,
    Skill::{self, *},
    aptitude::Traits,
};
use anyhow::{Result, ensure};
use rusqlite::{Connection, params};
use std::collections::HashMap;
pub(crate) const SCHEMA: &str = include_str!("../../migrations/upgrades/player_development.sql");
pub(crate) fn save(
    c: &Connection,
    id: i64,
    year: u16,
    p: Career,
    pick: Option<usize>,
) -> Result<()> {
    c.execute("INSERT INTO player_development VALUES(?1,?2,?3,?4,?5) ON CONFLICT(player_id) DO UPDATE SET season=excluded.season,profile=excluded.profile",params![id,year,serde_json::to_string(&p)?,format!("{:?}",p.origin),pick.map(|v|v as i64)])?;
    Ok(())
}
pub(crate) fn clear(c: &Connection) -> Result<()> {
    for t in [
        "season_turnover",
        "season_turnover_review",
        "pitch_development_history",
        "pitch_development",
        "player_ability_history",
        "player_learning_history",
        "player_development_event",
        "player_development",
        "founding_ability_sample",
    ] {
        if c.table_exists(None, t)? {
            c.execute(&format!("DELETE FROM {t}"), [])?;
        }
    }
    Ok(())
}
fn workloads(c: &Connection, year: u16) -> Result<HashMap<i64, Load>> {
    let mut result = HashMap::<i64, Load>::new();
    for (table, fields) in [
        ("game_pitcher_workload", "SUM(w.pitches),0,0,0"),
        (
            "game_position_player_workload",
            "0,SUM(w.batting),SUM(w.fielding),SUM(w.running)",
        ),
    ] {
        if !c.table_exists(None, table)? {
            continue;
        }
        let mut st=c.prepare(&format!("SELECT w.player_id,count(*),{fields} FROM game g JOIN {table} w ON g.id=w.game_id WHERE g.season=? AND g.actual_date IS NOT NULL GROUP BY w.player_id"))?;
        let mut rows = st.query([year])?;
        while let Some(r) = rows.next()? {
            let l = result.entry(r.get(0)?).or_default();
            l.games = l.games.max(r.get::<_, i64>(1)? as f64);
            l.pitches += r.get::<_, f64>(2)?;
            l.batting += r.get::<_, f64>(3)?;
            l.fielding += r.get::<_, f64>(4)?;
            l.running += r.get::<_, f64>(5)?;
        }
    }
    Ok(result)
}
const ATTRS: &[(&str, &str, Skill, f64)] = &[
    ("running_skills", "speed", Speed, 1.),
    ("batter_info", "batting_eye", Eye, 1.),
    ("batter_info", "bat_control", BatControl, 1.),
    ("batter_info", "swing_timing", Timing, 1.),
    ("batter_info", "swing_speed", Power, 1.),
    ("pitcher_info", "velocity", Velocity, 1.),
    ("pitcher_info", "control", Command, 1.),
    ("pitcher_info", "stamina", Stamina, 1.),
    ("fielder_info", "throw_speed", Throw, 1.),
    ("fielder_info", "running_speed", Speed, 1.),
    ("fielder_info", "reaction", Reaction, -1.),
];

/// Caller owns the cursor transaction. Store each defensive role separately.
pub(crate) fn advance(c: &Connection, year: u16) -> Result<()> {
    if !c.table_exists(None, "running_skills")?
        || !c.query_row(
            "SELECT EXISTS(SELECT 1 FROM game WHERE season=? AND actual_date IS NOT NULL)",
            [year],
            |r| r.get::<_, bool>(0),
        )?
    {
        return Ok(());
    }
    c.execute_batch(SCHEMA)?;

    ensure_traits(c)?;
    let policy = super::simulation_settings::career_wear(c)?;
    let loads = workloads(c, year)?;
    let mut profiles = HashMap::new();
    let active = if super::fielding_scoring::has_column(c, "player_info", "team_id")? {
        "WHERE p.team_id IS NOT NULL"
    } else {
        ""
    };
    let mut st=c.prepare(&format!("SELECT p.id,p.birth_date,d.season,d.profile,EXISTS(SELECT 1 FROM pitcher_info pi WHERE pi.player_id=p.id),p.natural_traits FROM player_info p JOIN running_skills s ON s.player_id=p.id LEFT JOIN player_development d ON d.player_id=p.id {active}"))?;
    let mut rows = st.query([])?;
    while let Some(r) = rows.next()? {
        let id: i64 = r.get(0)?;
        if r.get::<_, Option<u16>>(2)?.is_some_and(|s| s > year) {
            continue;
        }
        let saved = r.get::<_, Option<String>>(3)?;
        let mut before = if let Some(json) = &saved {
            serde_json::from_str(json)?
        } else {
            let birth: chrono::NaiveDate = r.get(1)?;
            let date = chrono::NaiveDate::from_ymd_opt(year.into(), 4, 1).unwrap();
            let mut seed = id as u64;
            Career::new(
                Origin::Existing,
                (date - birth).num_days() as f64 / 365.2425,
                || {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                    (seed >> 11) as f64 / (1_u64 << 53) as f64
                },
            )
        };
        let traits = match r.get::<_, Option<String>>(5)? {
            Some(json) => serde_json::from_str(&json)?,
            None => {
                let traits = Traits::new(id as u64);
                save_traits(c, id, traits)?;
                traits
            }
        };
        before.individualize(traits, saved.is_some());
        let mut after = before;
        after.advance_with_policy(
            loads.get(&id).copied().unwrap_or_default(),
            r.get(4)?,
            policy,
        );
        profiles.insert(id, (before, after));
    }
    drop(rows);
    let mut record = c.prepare(
        "INSERT OR IGNORE INTO player_development_event(player_id,season,event) VALUES(?,?,?)",
    )?;
    for id in pitches::advance(c, year, &profiles)? {
        if let Some((_, after)) = profiles.get_mut(&id) {
            after.promote_pitch(id, year);
            if after.setbacks.pitch_adjustment > 0. {
                record.execute(params![id, year + 1, "pitch_adjustment"])?;
            }
        }
    }
    if c.table_exists(None, "game_player_injury")? {
        let mut st = c.prepare("SELECT i.player_id,i.region,i.severity FROM game_player_injury i
            JOIN game g ON g.id=i.game_id WHERE g.season=? AND i.severity IN ('severe','long_term')")?;
        let mut injuries = st.query([year])?;
        while let Some(r) = injuries.next()? {
            if let Some((_, after)) = profiles.get_mut(&r.get::<_, i64>(0)?) {
                record.execute(params![r.get::<_, i64>(0)?, year + 1, "injury_damage"])?;
                after.setbacks.damage(
                    r.get::<_, String>(1)?.parse()?,
                    r.get::<_, String>(2)?.parse()?,
                );
            }
        }
    }
    if c.table_exists(None, "game_batting_stat_cache")? {
        let mut st = c.prepare(
            "SELECT b.player_id,SUM(b.pa),SUM(b.so) FROM game_batting_stat_cache b
            JOIN game g ON g.id=b.game_id WHERE g.season=? AND g.game_type='Regular'
            AND g.actual_date>'1900-01-01' GROUP BY b.player_id HAVING SUM(b.pa)>=100",
        )?;
        let mut bats = st.query([year])?;
        while let Some(r) = bats.next()? {
            let id = r.get(0)?;
            if let Some((before, after)) = profiles.get_mut(&id) {
                if before.setbacks.rebuild == 0.
                    && after.consider_rebuild(id, year, r.get(1)?, r.get(2)?)
                {
                    let event = if after.setbacks.rebuild > 0. {
                        "rebuild_setback"
                    } else {
                        "rebuild_success"
                    };
                    record.execute(params![id, year + 1, event])?;
                }
            }
        }
    }
    if !super::fielding_scoring::has_column(c, "batter_info", "swing_timing")? {
        c.execute_batch("ALTER TABLE batter_info ADD COLUMN swing_timing REAL")?;
    }
    let mut history=c.prepare("INSERT INTO player_ability_history VALUES(?,?,?,?,?) ON CONFLICT(player_id,season,attribute) DO UPDATE SET value=excluded.value,potential=excluded.potential")?;
    for &(table, col, skill, sign) in ATTRS {
        let role = if table == "fielder_info" {
            "fielder_type"
        } else {
            "''"
        };
        let mut read = c.prepare(&format!("SELECT rowid,player_id,{col},{role} FROM {table}"))?;
        let values = read
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    if matches!(skill, Timing) {
                        let id = r.get(1)?;
                        r.get::<_, Option<f64>>(2)?.unwrap_or_else(|| {
                            crate::domain::shared::player::BatterInfo::initial_swing_timing(id)
                        })
                    } else {
                        r.get::<_, f64>(2)?
                    },
                    r.get::<_, String>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut update = c.prepare(&format!("UPDATE {table} SET {col}=? WHERE rowid=?"))?;
        for (row, id, v, role) in values {
            let Some((before, after)) = profiles.get(&id) else {
                continue;
            };
            let name = format!("{table}.{col}{role}");
            let cap = v + sign * before.deficit(skill);
            let next = cap - sign * after.deficit(skill);
            ensure!(next.is_finite(), "invalid ability for player {id}");
            history.execute(params![id, year, name, v, cap])?;
            history.execute(params![id, year + 1, name, next, cap])?;
            update.execute(params![next, row])?;
        }
    }

    let mut learning = c.prepare(
        "INSERT OR REPLACE INTO player_learning_history(player_id,season,gaps) VALUES(?,?,?)",
    )?;
    for (id, (before, after)) in profiles {
        for (season, profile) in [(year, before), (year + 1, after)] {
            if let Some(curves) = profile.curves {
                let gaps: Vec<_> = curves
                    .into_iter()
                    .chain(profile.timing_curve)
                    .map(|c| c.span * (1. - c.mastery))
                    .collect();
                learning.execute(params![id, season, serde_json::to_string(&gaps)?])?;
            }
        }
        save(c, id, year + 1, after, None)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn annual_updates_preserve_caps_and_are_idempotent() -> Result<()> {
        let c = Connection::open_in_memory()?;
        c.execute_batch("CREATE TABLE game(id INTEGER, season INTEGER, actual_date TEXT);
 INSERT INTO game VALUES(1,2026,'2026-04-02'),(2,2027,'2027-04-02');
 CREATE TABLE player_info(id INTEGER PRIMARY KEY,birth_date TEXT);
 INSERT INTO player_info VALUES(1,'2008-01-01');
 CREATE TABLE running_skills(player_id INTEGER,speed REAL);
 INSERT INTO running_skills VALUES(1,7.4);
 CREATE TABLE pitcher_info(player_id INTEGER,velocity REAL,control REAL,stamina REAL);
 CREATE TABLE batter_info(player_id INTEGER,batting_eye REAL,bat_control REAL,swing_speed REAL);
 INSERT INTO batter_info VALUES(1,-0.5,0.1,30.);
 CREATE TABLE fielder_info(player_id INTEGER,fielder_type TEXT,throw_speed REAL,running_speed REAL,reaction REAL);
 INSERT INTO fielder_info VALUES(1,'Outfielder',38.,7.3,0.4),(1,'CornerInfielder',37.,7.,0.5);
 CREATE TABLE game_position_player_workload(game_id INTEGER,player_id INTEGER,fielding REAL,running REAL,batting REAL);
 CREATE TABLE game_player_injury(game_id,player_id,region,severity);
 INSERT INTO game_player_injury VALUES(1,1,'knee','long_term'),(2,1,'back','mild');
 INSERT INTO game_position_player_workload VALUES(1,1,1.,1.,4.);")?;
        let eye = || {
            c.query_row("SELECT batting_eye FROM batter_info", [], |r| {
                r.get::<_, f64>(0)
            })
        };
        let mut settings = crate::config::SimulationConfig::default();
        settings.career_wear.normal = 0.;
        settings.career_wear.overload = 0.;
        crate::repositories::simulation_settings::save(&c, &settings)?;
        advance(&c, 2026)?;
        let profile: String = c.query_row(
            "SELECT profile FROM player_development WHERE player_id=1",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(serde_json::from_str::<Career>(&profile)?.wear_state().0, 0.);
        let traits = || {
            c.query_row("SELECT natural_traits FROM player_info", [], |row| {
                row.get::<_, String>(0)
            })
        };
        let original = traits()?;
        let y = eye()?;
        assert!(y > -0.5);
        advance(&c, 2026)?;
        assert_eq!(eye()?, y);
        advance(&c, 2027)?;
        assert_eq!(traits()?, original);
        assert_eq!(c.query_row("SELECT count(*) FROM player_development_event WHERE season=2027 AND event='injury_damage'",[],|r| r.get::<_,i64>(0))?,1);
        assert!(c.query_row("SELECT value<7.3 FROM player_ability_history WHERE season=2027 AND attribute='running_skills.speed'",[],|r|r.get::<_,bool>(0))?);
        assert_eq!(
            c.query_row("SELECT count(*) FROM player_ability_history", [], |r| r
                .get::<_, i64>(0))?,
            33
        );
        let initial = crate::domain::shared::player::BatterInfo::initial_swing_timing(1);
        let (first, last, spread): (f64, f64, f64) = c.query_row(
            "SELECT max(CASE WHEN season=2026 THEN value END),max(CASE WHEN season=2028 THEN value END),
             max(potential)-min(potential) FROM player_ability_history WHERE attribute='batter_info.swing_timing'",
            [], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
        assert_eq!(first, initial);
        assert!(last > first && spread < 1e-10);
        assert!(c.query_row("SELECT max(potential)-min(potential) FROM player_ability_history WHERE attribute='batter_info.batting_eye'",[],|r|r.get::<_,f64>(0))?<1e-10);
        Ok(())
    }
}

/// Keep the personnel and draft record when only the schedule is reset.
pub(crate) fn reset_games(c: &Connection, year: i32) -> Result<()> {
    if c.table_exists(None, "season_turnover_review")? {
        c.execute("DELETE FROM season_turnover_review", [])?;
    }
    if c.table_exists(None, "season_turnover")? {
        c.execute("DELETE FROM season_turnover", [])?;
    }
    if c.table_exists(None, "pitch_development_history")? {
        c.execute("DELETE FROM pitch_development_history", [])?;
    }
    if c.table_exists(None, "player_development_event")? {
        c.execute("DELETE FROM player_development_event", [])?;
    }
    if c.table_exists(None, "player_learning_history")? {
        c.execute("DELETE FROM player_learning_history", [])?;
    }
    if c.table_exists(None, "player_ability_history")? {
        c.execute("DELETE FROM player_ability_history", [])?;
    }
    if c.table_exists(None, "player_development")? {
        c.execute("UPDATE player_development SET season=?1,profile=json_set(profile,'$.age',
 (julianday(printf('%04d-04-01',?1))-julianday((SELECT birth_date FROM player_info WHERE id=player_development.player_id)))/365.2425)",[year])?;
    }
    Ok(())
}

pub(crate) fn draft_record(id: i64) -> Result<Option<(String, u16, Option<u16>)>> {
    use rusqlite::OptionalExtension;
    let c = super::db::DbClient::new()?.get_conn()?;
    if !c.table_exists(None, "player_development")? {
        return Ok(None);
    }
    let year = if c.table_exists(None, "season_turnover")? {
        c.query_row(
            "SELECT season FROM season_turnover WHERE incoming=?",
            [id],
            |r| r.get::<_, u16>(0),
        )
        .optional()?
    } else {
        None
    };
    Ok(c.query_row("SELECT origin,draft_pick FROM player_development WHERE player_id=? AND draft_pick IS NOT NULL",[id],|r|Ok((r.get(0)?,r.get(1)?,year))).optional()?)
}

/// Avoid a full name-table scan for every draft candidate.
pub(crate) fn names(c: &Connection, language: &str) -> Result<(Vec<String>, Vec<String>)> {
    let read = |sql: &str| -> Result<Vec<String>> {
        let names = c
            .prepare(sql)?
            .query_map([language], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        ensure!(!names.is_empty(), "No names for {language}");
        Ok(names)
    };
    Ok((
        read("SELECT name FROM first_names WHERE country=? AND gender='M'")?,
        read("SELECT name FROM last_names WHERE country=?")?,
    ))
}

pub(crate) fn ensure_traits(c: &Connection) -> rusqlite::Result<()> {
    if !c.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('player_info') WHERE name='natural_traits')",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        c.execute_batch(include_str!("../../migrations/upgrades/natural_traits.sql"))?;
    }
    Ok(())
}
pub(crate) fn save_traits(c: &Connection, id: i64, t: Traits) -> rusqlite::Result<()> {
    let json = serde_json::to_string(&t)
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    c.execute(
        "UPDATE player_info SET natural_traits=? WHERE id=?",
        params![json, id],
    )?;
    Ok(())
}

/// Anonymous candidate ratings for comparing the entire pool with selected players.
pub(crate) fn save_draft_sample(
    c: &Connection,
    year: u16,
    samples: &[(bool, String)],
) -> Result<()> {
    c.execute_batch("DELETE FROM founding_ability_sample")?;
    let mut insert =
        c.prepare("INSERT INTO founding_ability_sample(season,selected,ratings) VALUES(?,?,?)")?;
    for (selected, values) in samples {
        insert.execute(params![year, selected, values])?;
    }
    Ok(())
}
