use super::*;
use crate::domain::{
    development::turnover::{Exit, Review, departures},
    shared::player::Position,
};
use std::collections::BTreeMap;

pub(crate) const LEDGER: &str = include_str!("../../../migrations/upgrades/season_turnover.sql");

/// Take the decision snapshot at season close, before another year of development.
pub(crate) fn review(c: &rusqlite::Transaction<'_>, year: u16) -> Result<Vec<(Review, Exit)>> {
    if !c.table_exists(None, "defense_skills")? || !c.table_exists(None, "running_skills")? {
        return Ok(vec![]);
    }
    let games:i64=c.query_row("SELECT COUNT(*) FROM game WHERE season=? AND game_type='Regular' AND actual_date>'1900-01-01'",[year],|r|r.get(0))?;
    if games == 0 {
        return Ok(vec![]);
    }
    c.execute_batch(SCHEMA)?;
    c.execute_batch(LEDGER)?;
    if c.execute(
        "INSERT OR IGNORE INTO season_turnover_review(season) VALUES(?)",
        [year],
    )? == 0
    {
        return Ok(vec![]);
    }
    // Avoid treating missing game lines as a full season on the bench.
    let incomplete: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM game g WHERE g.season=? AND g.game_type='Regular'
         AND g.actual_date>'1900-01-01' AND (
          NOT EXISTS(SELECT 1 FROM game_batting_stat_cache WHERE game_id=g.id) OR
          NOT EXISTS(SELECT 1 FROM game_pitching_stat_cache WHERE game_id=g.id)))",
        [year],
        |r| r.get(0),
    )?;
    ensure!(
        !incomplete,
        "Incomplete season statistics for {year}. Open statistics to rebuild the cache before rollover."
    );
    let injuries = if c.table_exists(None, "game_player_injury")? {
        "SELECT player_id,MAX(eligible_on='9999-12-31') ended,
         SUM(CASE WHEN g.season>=?1-2 THEN MIN(365,julianday(eligible_on)-julianday(injured_on)) ELSE 0 END) days,
         SUM(CASE WHEN g.season=?1 THEN MIN(365,julianday(eligible_on)-julianday(injured_on)) ELSE 0 END) recent_days
         FROM game_player_injury JOIN game g ON g.id=game_id WHERE g.season<=?1 GROUP BY player_id"
    } else {
        "SELECT NULL player_id,0 ended,0 days,0 recent_days"
    };
    let mut stmt=c.prepare(&format!("
        WITH played AS (SELECT id,home_team_id,away_team_id FROM game WHERE season=?1 AND game_type='Regular' AND actual_date>'1900-01-01'),
        schedule AS (SELECT team,COUNT(*) games FROM (SELECT home_team_id team FROM played UNION ALL SELECT away_team_id FROM played) GROUP BY team),
        bats AS (SELECT player_id,SUM(pa) pa FROM played g JOIN game_batting_stat_cache ON game_id=g.id GROUP BY player_id),
        arms AS (SELECT player_id,SUM(games) appearances,SUM(outs) outs FROM played g JOIN game_pitching_stat_cache ON game_id=g.id GROUP BY player_id),
        health AS ({injuries}),
        history AS (SELECT player_id,MIN(season) first_year,
          MAX(CASE WHEN season>=?1-3 AND attribute='pitcher_info.velocity' THEN value END) fast,
          MAX(CASE WHEN season>=?1-3 AND attribute='batter_info.swing_speed' THEN value END) swing
          FROM player_ability_history GROUP BY player_id)
        SELECT p.id,p.team_id,p.uniform_number,d.position,
          ?1-CAST(substr(p.birth_date,1,4) AS INTEGER)-(substr(p.birth_date,6)>'04-01'),
          ?1-COALESCE(h.first_year,?1)+1,
          COALESCE(pa,0)*0.5/s.games,MAX(COALESCE(outs,0)/3.0,COALESCE(appearances,0)*4.0)/s.games,
          a.velocity-40.5+a.control+0.5*a.stamina,
          b.batting_eye+b.bat_control+0.5*b.swing_speed+r.speed,
          h.fast-a.velocity,h.swing-b.swing_speed,
          COALESCE(json_extract(dev.profile,'$.permanent'),0),COALESCE(days,0),COALESCE(ended,0),
          COALESCE(recent_days,0),COALESCE(json_extract(dev.profile,'$.wear'),0)
        FROM player_info p JOIN schedule s ON s.team=p.team_id
        JOIN defense_skills d ON d.player_id=p.id JOIN running_skills r ON r.player_id=p.id
        LEFT JOIN player_development dev ON dev.player_id=p.id
        LEFT JOIN pitcher_info a ON a.player_id=p.id LEFT JOIN batter_info b ON b.player_id=p.id
        LEFT JOIN bats ON bats.player_id=p.id LEFT JOIN arms ON arms.player_id=p.id
        LEFT JOIN history h ON h.player_id=p.id LEFT JOIN health ON health.player_id=p.id
        WHERE COALESCE(dev.season,?1)<=?1 ORDER BY p.team_id,p.id"))?;
    let mut all = stmt
        .query_map([year], |r| {
            let position: Position = r.get(3)?;
            let arm = position == Position::P;
            Ok(Review {
                id: r.get(0)?,
                team: r.get(1)?,
                number: r.get(2)?,
                position,
                age: r.get(4)?,
                seasons: r.get(5)?,
                usage: r.get::<_, f64>(if arm { 7 } else { 6 })?.min(1.),
                ability: r.get(if arm { 8 } else { 9 })?,
                decline: r
                    .get::<_, Option<f64>>(if arm { 10 } else { 11 })?
                    .unwrap_or_default()
                    .clamp(0., 3.),
                permanent: r.get(12)?,
                injury_days: r.get(13)?,
                career_ending: r.get(14)?,
                recent_days: r.get(15)?,
                wear: r.get(16)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for arm in [true, false] {
        let subset: Vec<_> = all
            .iter_mut()
            .filter(|p| (p.position == Position::P) == arm)
            .collect();
        if subset.is_empty() {
            continue;
        }
        let n = subset.len() as f64;
        let avg = subset.iter().map(|p| p.ability).sum::<f64>() / n;
        let sd = (subset
            .iter()
            .map(|p| (p.ability - avg).powi(2))
            .sum::<f64>()
            / n)
            .sqrt()
            .max(0.01);
        for p in subset {
            p.ability = ((p.ability - avg) / sd).clamp(-3., 3.);
        }
    }
    let mut teams = BTreeMap::<_, Vec<_>>::new();
    for p in all {
        teams.entry(p.team).or_default().push(p);
    }
    Ok(teams.values().flat_map(|club| departures(club)).collect())
}

pub(crate) fn replace(c: &Connection, year: u16, p: Review, exit: Exit, new_id: i64) -> Result<()> {
    // Advancement runs before replacements. Departing players do not enter
    // next year's training program.
    c.execute(
        "DELETE FROM player_development_event WHERE player_id=? AND season=?",
        params![p.id, year + 1],
    )?;
    let reason = match exit {
        Exit::Injury => "retirement",
        Exit::Retirement => "voluntary",
        Exit::Release => "release",
    };
    ensure!(
        c.execute(
            "UPDATE player_info SET team_id=NULL WHERE id=? AND team_id=?",
            (p.id, p.team)
        )? == 1,
        "Stale roster"
    );
    if c.table_exists(None, "team_registration")? {
        c.execute("UPDATE team_registration SET player_id=?,eligible_on=NULL WHERE team_id=? AND player_id=?",(new_id,p.team,p.id))?;
    }
    if c.table_exists(None, "pitcher_roles")? {
        c.execute(
            "DELETE FROM pitcher_roles WHERE team_id=? AND player_id=?",
            (p.team, p.id),
        )?;
    }
    c.execute("INSERT INTO season_turnover(season,team_id,outgoing,incoming,reason,age,usage,ability,decline,permanent,injury_days)
        VALUES(?,?,?,?,?,?,?,?,?,?,?)",params![year,p.team,p.id,new_id,reason,p.age,p.usage,p.ability,p.decline,p.permanent,p.injury_days])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repositories::registration::notices;

    #[test]
    fn exits_are_atomic_and_preserve_history() -> Result<()> {
        let mut db = Connection::open_in_memory()?;
        db.execute_batch("CREATE TABLE player_info(id INTEGER PRIMARY KEY,team_id INTEGER,first_name TEXT,last_name TEXT,birth_date TEXT,uniform_number INTEGER);
          CREATE TABLE team(id INTEGER,name TEXT);
          CREATE TABLE defense_skills(player_id INTEGER,position TEXT);
          CREATE TABLE running_skills(player_id INTEGER,speed REAL);
          CREATE TABLE batter_info(player_id INTEGER,batting_eye REAL,bat_control REAL,swing_speed REAL);
          CREATE TABLE pitcher_info(player_id INTEGER,velocity REAL,control REAL,stamina REAL);
          CREATE TABLE game(id INTEGER,season INTEGER,home_team_id INTEGER,away_team_id INTEGER,actual_date TEXT,game_type TEXT);
          INSERT INTO game VALUES(1,2026,1,2,'2026-04-01','Regular');
          INSERT INTO team VALUES(1,'A');
          INSERT INTO player_info VALUES(1,1,'Old','Arm','1960-01-01',13);
          INSERT INTO defense_skills VALUES(1,'P');
          INSERT INTO running_skills VALUES(1,7.0);
          INSERT INTO pitcher_info VALUES(1,40.5,0.,1.);")?;
        db.execute_batch(include_str!("../../../migrations/ddl/stat_cache_table.sql"))?;
        db.execute_batch(include_str!(
            "../../../migrations/ddl/team_registration_table.sql"
        ))?;
        db.execute_batch("INSERT INTO team_registration VALUES(1,1,1,NULL);
        INSERT INTO game_batting_stat_cache(game_id,player_id,ab,single,double,triple,homerun,rbi) VALUES(1,1,0,0,0,0,0,0);
        INSERT INTO game_pitching_stat_cache VALUES(1,1,1,27,0,1,0,0,0,6,0,1,1,1,1,0,0,3,0,0,0,0,0,0,30,30,1,1);")?;
        db.execute_batch(include_str!(
            "../../../migrations/ddl/game_player_injury_table.sql"
        ))?;
        db.execute_batch(
            "INSERT INTO game_player_injury VALUES(1,1,'elbow','severe','2026-04-01','2026-04-29')",
        )?;
        for commit in [false, true] {
            let tx = db.transaction()?;
            let exits = review(&tx, 2026)?;
            assert_eq!(exits.len(), 1);
            let (old, reason) = exits[0];
            assert_eq!(reason, Exit::Retirement);
            assert_eq!(old.usage, 1.);
            assert_eq!(old.recent_days, 28.);
            tx.execute_batch(
                "INSERT INTO player_info VALUES(2,1,'New','Arm','2009-01-01',13);
              INSERT INTO defense_skills VALUES(2,'P');",
            )?;
            replace(&tx, 2026, old, reason, 2)?;
            assert!(review(&tx, 2026)?.is_empty());
            assert_eq!(notices::list(&tx)?.len(), 2);
            if commit {
                tx.commit()?;
            }
        }
        assert_eq!(
            db.query_row(
                "SELECT player_id FROM team_registration WHERE active=1",
                [],
                |r| r.get::<_, i64>(0)
            )?,
            2
        );
        assert_eq!(db.query_row("SELECT so FROM game_pitching_stat_cache JOIN player_info ON player_id=id WHERE team_id IS NULL",[],|r|r.get::<_,i64>(0))?,6);
        Ok(())
    }
}
