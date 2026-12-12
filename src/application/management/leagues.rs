use super::{clear_personnel, reset_game_data};
use crate::repositories::db::DbClient;
use anyhow::{Result, ensure};
use chrono::Datelike;
use rand::seq::{IndexedRandom, SliceRandom};
use rusqlite::{Connection, params};

const LEAGUES: &[&str] = &[
    "東雲リーグ",
    "銀河リーグ",
    "青空リーグ",
    "大地リーグ",
    "暁リーグ",
    "大洋リーグ",
];
const NAMES: &[&str] = &[
    "ファルコンズ",
    "ライナーズ",
    "オルカズ",
    "ブレイカーズ",
    "コメッツ",
    "オウルズ",
    "スピカズ",
    "ヴォルツ",
    "リンクス",
    "マリナーズ",
    "ランナーズ",
    "ウルブズ",
    "ストームズ",
    "アローズ",
    "ナイツ",
    "パイオニアーズ",
    "フレアーズ",
    "レイヴンズ",
];

// Approximate population in 10,000s, 2025 census (Tokyo's special wards and 20 designated cities).
// https://www.stat.go.jp/data/kokusei/2025/kekka/pdf/outline.pdf
const CITIES: &[(&str, u32)] = &[
    ("東京23区", 995),
    ("横浜市", 375),
    ("大阪市", 281),
    ("名古屋市", 235),
    ("札幌市", 196),
    ("福岡市", 166),
    ("川崎市", 156),
    ("神戸市", 150),
    ("京都市", 143),
    ("さいたま市", 135),
    ("広島市", 117),
    ("仙台市", 110),
    ("千葉市", 99),
    ("北九州市", 90),
    ("堺市", 80),
    ("浜松市", 77),
    ("新潟市", 76),
    ("熊本市", 74),
    ("相模原市", 73),
    ("岡山市", 72),
    ("静岡市", 66),
];

pub fn team_limit(leagues: usize) -> u8 {
    match leagues {
        1 => 10,
        2 => 6,
        _ => 0,
    }
}

fn has_home_city(conn: &Connection) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('team') WHERE name='home_city')",
        [],
        |r| r.get(0),
    )?)
}

pub struct LeagueTeam {
    pub league: String,
    pub name: String,
    pub city: Option<String>,
    pub stadium: crate::domain::shared::stadium::Stadium,
}

pub fn league_teams() -> Result<Vec<LeagueTeam>> {
    use crate::repositories::db::FromRow;
    let db = DbClient::new()?;
    let conn = db.get_conn()?;
    let city = if has_home_city(&conn)? {
        "t.home_city"
    } else {
        "NULL"
    };
    let mut stmt = conn.prepare(&format!(
        "SELECT l.name AS league_name,t.name AS team_name,{city} AS city,s.*
         FROM team t JOIN league l ON l.id=t.league_id
         JOIN stadium s ON s.home_team_id=t.id ORDER BY l.id,t.id"
    ))?;
    let mut rows = stmt.query([])?;
    let mut teams = Vec::new();
    while let Some(row) = rows.next()? {
        teams.push(LeagueTeam {
            league: row.get("league_name")?,
            name: row.get("team_name")?,
            city: row.get("city")?,
            stadium: crate::domain::shared::stadium::Stadium::from_row(row)?,
        });
    }
    Ok(teams)
}

pub fn create_leagues(counts: &[u8]) -> Result<()> {
    let db = DbClient::new()?;
    let mut conn = db.get_conn()?;
    replace(&mut conn, counts, &mut rand::rng())
}

fn replace(conn: &mut Connection, counts: &[u8], rng: &mut impl rand::Rng) -> Result<()> {
    let max = team_limit(counts.len());
    ensure!(
        max > 0 && counts.iter().all(|n| (4..=max).contains(n)),
        "Invalid league or team count"
    );
    let mut leagues = LEAGUES.to_vec();
    let mut names = NAMES.to_vec();
    leagues.shuffle(rng);
    names.shuffle(rng);
    let mut cities = CITIES.to_vec();
    let mut used = std::collections::HashSet::new();

    let tx = conn.transaction()?;
    if !has_home_city(&tx)? {
        tx.execute("ALTER TABLE team ADD COLUMN home_city TEXT", [])?;
    }
    reset_game_data(&tx, chrono::Local::now().year())?;
    crate::repositories::player_injuries::clear(&tx)?;
    clear_personnel(&tx)?;
    tx.execute("DELETE FROM stadium WHERE home_team_id IS NOT NULL", [])?;
    tx.execute("DELETE FROM team", [])?;
    tx.execute("DELETE FROM league", [])?;
    let mut team_id = 0;
    for (i, &count) in counts.iter().enumerate() {
        let id = i as u16 + 1;
        tx.execute(
            "INSERT INTO league(id,name) VALUES(?1,?2)",
            params![id, leagues[i]],
        )?;
        for _ in 0..count {
            let &(city, _) = cities.choose_weighted(rng, |c| c.1)?;
            // A second slot does not double the city's weight in the first draw.
            if !matches!(city, "東京23区" | "大阪市") || !used.insert(city) {
                cities.retain(|c| c.0 != city);
            }
            let prefix = city.strip_suffix('市').unwrap_or("東京");
            let name = format!(
                "{prefix}{}",
                names
                    .pop()
                    .ok_or_else(|| anyhow::anyhow!("No team names left"))?
            );
            team_id += 1;
            tx.execute(
                "INSERT INTO team(id,league_id,name,home_city) VALUES(?1,?2,?3,?4)",
                params![team_id, id, name, city],
            )?;
        }
    }
    crate::repositories::home_stadiums::assign(&tx)?;
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::{SeedableRng, rngs::StdRng};

    fn fixture() -> Connection {
        let conn = super::super::tests::populated_game_database();
        conn.execute_batch(include_str!("../../../migrations/ddl/stadium_table.sql"))
            .unwrap();
        for table in super::super::PERSONNEL_DATA_TABLES {
            if table != "player_info" {
                conn.execute_batch(&format!(
                    "CREATE TABLE {table}(id INTEGER); INSERT INTO {table} VALUES(1);"
                ))
                .unwrap();
            }
        }
        conn.execute_batch(
            "CREATE TABLE league(id INTEGER PRIMARY KEY,name TEXT);
            INSERT INTO league VALUES(1,'Old League');
            CREATE TABLE team(id INTEGER PRIMARY KEY,league_id INTEGER,name TEXT);
            INSERT INTO team VALUES(1,1,'Old Team');
            CREATE TABLE game_player_injury(id INTEGER);
            INSERT INTO game_player_injury VALUES(1);",
        )
        .unwrap();
        conn
    }

    #[test]
    fn invalid_sizes_and_failed_insert_preserve_original_database() {
        let mut conn = fixture();
        let mut rng = StdRng::seed_from_u64(1);
        for counts in [&[][..], &[3], &[11], &[4, 7], &[3, 6], &[4, 4, 4]] {
            assert!(replace(&mut conn, counts, &mut rng).is_err());
        }
        conn.execute_batch(
            "CREATE TRIGGER reject_second BEFORE INSERT ON team WHEN NEW.id=2
            BEGIN SELECT RAISE(ABORT, 'injected failure'); END;",
        )
        .unwrap();
        assert!(replace(&mut conn, &[4], &mut rng).is_err());
        assert!(!has_home_city(&conn).unwrap());
        assert_eq!(
            conn.query_row("SELECT name FROM team", [], |r| r.get::<_, String>(0))
                .unwrap(),
            "Old Team"
        );
        for table in ["game", "game_player_injury", "player_info", "manager"] {
            assert_eq!(
                conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r
                    .get::<_, i64>(0))
                    .unwrap(),
                1
            );
        }
    }

    #[test]
    fn draws_obey_city_limits_across_leagues_and_migrate_old_teams() {
        let mut conn = fixture();
        let mut rng = StdRng::seed_from_u64(17);
        let mut doubles = std::collections::HashSet::new();
        for counts in [&[4][..], &[10], &[4, 5]]
            .into_iter()
            .chain(std::iter::repeat_n(&[6, 6][..], 32))
        {
            replace(&mut conn, counts, &mut rng).unwrap();
            let sizes = conn
                .prepare("SELECT COUNT(*) FROM team GROUP BY league_id ORDER BY league_id")
                .unwrap()
                .query_map([], |r| r.get::<_, u8>(0))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap();
            assert_eq!(sizes, counts);
            let mut stmt = conn
                .prepare("SELECT home_city,COUNT(*) FROM team GROUP BY home_city")
                .unwrap();
            for row in stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, u8>(1)?)))
                .unwrap()
            {
                let (city, n) = row.unwrap();
                assert!(CITIES.iter().any(|c| c.0 == city));
                if n > 1 {
                    assert_eq!(n, 2);
                    doubles.insert(city);
                }
            }
            let n: i64 = conn
                .query_row(
                    "SELECT COUNT(DISTINCT name) FROM league WHERE name LIKE '%リーグ'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(n, counts.len() as i64);
        }
        assert_eq!(
            doubles,
            ["東京23区".to_string(), "大阪市".to_string()].into()
        );
        for table in ["game", "game_player_injury", "player_info", "manager"] {
            assert_eq!(
                conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r
                    .get::<_, i64>(0))
                    .unwrap(),
                0
            );
        }
    }
}
