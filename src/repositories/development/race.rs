//! Bounds on final winning percentage. Draws do not count as decisions.
use rusqlite::Connection;
use std::collections::BTreeMap;

#[derive(Default, Clone, Copy)]
struct Record {
    w: u32,
    l: u32,
    left: u32,
}
impl Record {
    fn pct(self) -> f64 {
        if self.w + self.l == 0 {
            0.5
        } else {
            self.w as f64 / (self.w + self.l) as f64
        }
    }
    fn low(self) -> f64 {
        self.w as f64 / (self.w + self.l + self.left).max(1) as f64
    }
    fn high(self) -> f64 {
        if self.w + self.l + self.left == 0 {
            1.
        } else {
            (self.w + self.left) as f64 / (self.w + self.l + self.left) as f64
        }
    }
}

fn records(
    c: &Connection,
    year: u16,
    before: Option<chrono::NaiveDate>,
) -> rusqlite::Result<BTreeMap<u16, Record>> {
    let mut result = BTreeMap::<u16, Record>::new();
    let mut stmt = c.prepare(
        "SELECT home_team_id,away_team_id,
 CASE WHEN actual_date>'1900-01-01' AND (?2 IS NULL OR actual_date<?2)
 THEN (home_points>away_points)-(home_points<away_points) END
 FROM game WHERE season=?1 AND game_type='Regular' AND weather IS NOT 'Rain'",
    )?;
    let mut rows = stmt.query((year, before))?;
    while let Some(row) = rows.next()? {
        let diff: Option<i32> = row.get(2)?;
        for (col, side) in [(0, 1), (1, -1)] {
            let r = result.entry(row.get(col)?).or_default();
            match diff {
                None => r.left += 1,
                Some(0) => (),
                Some(d) if d == side => r.w += 1,
                _ => r.l += 1,
            }
        }
    }
    Ok(result)
}

pub(crate) fn order(c: &Connection, year: u16) -> rusqlite::Result<Vec<u16>> {
    let standings = records(c, year, None)?;
    let mut teams: Vec<_> = standings.keys().copied().collect();
    teams.sort_by(|a, b| {
        standings[a]
            .pct()
            .total_cmp(&standings[b].pct())
            .then(standings[a].w.cmp(&standings[b].w))
            .then(a.cmp(b))
    });
    Ok(teams)
}

// This cache belongs to one automatic simulation job. Same-day results are
// excluded by records(), so all fixtures in the league see the same bounds.
#[derive(Debug, Default)]
pub(crate) struct Daily(std::sync::Mutex<BTreeMap<(u16, chrono::NaiveDate, u16), bool>>);

impl Daily {
    pub(crate) fn decided(
        &self,
        c: &Connection,
        year: u16,
        date: chrono::NaiveDate,
        team: u16,
    ) -> rusqlite::Result<bool> {
        let mut cache = self.0.lock().unwrap();
        if let Some(&result) = cache.get(&(year, date, team)) {
            return Ok(result);
        }
        let ids = league_teams(c, team)?;
        let result = clinched(c, year, date, &ids)?;
        cache.retain(|&(y, d, _), _| (y, d) == (year, date));
        for id in ids {
            cache.insert((year, date, id), result);
        }
        Ok(result)
    }
}

pub(crate) fn decided(
    c: &Connection,
    year: u16,
    date: chrono::NaiveDate,
    team: u16,
) -> rusqlite::Result<bool> {
    clinched(c, year, date, &league_teams(c, team)?)
}

fn league_teams(c: &Connection, team: u16) -> rusqlite::Result<Vec<u16>> {
    c.prepare("SELECT id FROM team WHERE league_id=(SELECT league_id FROM team WHERE id=?)")?
        .query_map([team], |r| r.get::<_, u16>(0))?
        .collect()
}

fn clinched(
    c: &Connection,
    year: u16,
    date: chrono::NaiveDate,
    ids: &[u16],
) -> rusqlite::Result<bool> {
    if ids.len() < 2 {
        return Ok(false);
    }
    let table = records(c, year, Some(date))?;
    Ok(ids.iter().any(|id| {
        ids.iter().filter(|other| *other != id).all(|other| {
            table.get(id).copied().unwrap_or_default().low()
                > table.get(other).copied().unwrap_or_default().high()
        })
    }))
}

#[test]
fn future_scores_do_not_decide_the_race() -> rusqlite::Result<()> {
    let c = Connection::open_in_memory()?;
    c.execute_batch("CREATE TABLE team(id INTEGER,league_id INTEGER);INSERT INTO team VALUES(1,1),(2,1),(3,2);
 CREATE TABLE game(season INTEGER,game_type TEXT,home_team_id INTEGER,away_team_id INTEGER,actual_date TEXT,home_points INTEGER,away_points INTEGER,weather TEXT);
 INSERT INTO game VALUES (2026,'Regular',1,2,'2026-04-01',1,0,NULL),(2026,'Regular',1,2,'2026-04-02',1,0,NULL),(2026,'Regular',1,2,NULL,NULL,NULL,NULL);")?;
    assert!(!decided(&c, 2026, "2026-04-02".parse().unwrap(), 1)?);
    assert!(decided(&c, 2026, "2026-04-03".parse().unwrap(), 2)?);
    let cache = Daily::default();
    assert!(!cache.decided(&c, 2026, "2026-04-02".parse().unwrap(), 1)?);
    assert!(cache.decided(&c, 2026, "2026-04-03".parse().unwrap(), 2)?);
    assert!(cache.decided(&c, 2026, "2026-04-03".parse().unwrap(), 1)?);
    assert!(!cache.decided(&c, 2026, "2026-04-03".parse().unwrap(), 3)?);
    assert_eq!(order(&c, 2026)?, [2, 1]);
    Ok(())
}
