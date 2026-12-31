//! Incremental workload history for one automatic processing job. Readers only
//! advance through committed games, never through speculative simulation results.
use super::pitcher_workload::pitch_equivalents;
use crate::domain::{
    shared::{game::GameSchedule, pitcher_fatigue::PitcherFatigue, player::Player, team::Team},
    strategy::{
        bullpen::extra_ratio,
        position_player_usage::{PositionPlayerRecovery, PositionPlayerWorkload},
    },
};
use chrono::{Days, NaiveDate};
use rusqlite::{Connection, OptionalExtension, Result, params};
use std::{collections::BTreeMap, sync::Mutex};

type Slot = (NaiveDate, u16, u32);
type Loads = BTreeMap<i64, f64>;

#[derive(Default, Debug)]
pub(super) struct Cache {
    histories: Mutex<BTreeMap<u16, History>>,
    pub(super) race: super::development::race::Daily,
}

#[derive(Default, Debug)]
struct History {
    // Games strictly before this key have already been consumed.
    until: Option<Slot>,
    roster: Vec<(i64, Option<NaiveDate>, f64)>,
    fielders: BTreeMap<i64, (NaiveDate, PositionPlayerRecovery)>,
    pitches: Vec<Appearance>,
    bullpen: BTreeMap<i64, Preparation>,
}

#[derive(Debug)]
struct Appearance {
    player: i64,
    date: NaiveDate,
    pitches: f64,
    reference: f64,
    current: f64,
}

#[derive(Debug)]
struct Preparation {
    load: Appearance,
    warmup: f64,
    share: f64,
}

impl Cache {
    fn supported(conn: &Connection) -> Result<bool> {
        Ok(conn.table_exists(None, "game_bullpen")?
            && super::fielding_scoring::has_column(conn, "game_pitcher_workload", "pickoffs")?
            && conn.table_exists(None, "game_position_player_workload")?)
    }

    pub(super) fn pitchers(&self, conn: &Connection, game: &GameSchedule) -> Result<Loads> {
        if !Self::supported(conn)? {
            let _fallback = crate::perf::start("workload.legacy");
            return super::pitcher_workload::load_before_game(conn, game);
        }
        self.load(conn, game, true)
    }

    pub(super) fn fielders(&self, conn: &Connection, game: &GameSchedule) -> Result<Loads> {
        if !Self::supported(conn)? {
            return super::position_player_workload::load_before_game(conn, game);
        }
        self.load(conn, game, false)
    }

    fn load(&self, conn: &Connection, game: &GameSchedule, pitchers: bool) -> Result<Loads> {
        let mut loads = Loads::new();
        for team in [&game.away_team, &game.home_team] {
            // Disjoint clubs can read concurrently. Keep SQL and decay calculations
            // outside the map lock; on read failure the next attempt starts cold.
            let mut history = self
                .histories
                .lock()
                .unwrap()
                .remove(&team.id)
                .unwrap_or_default();
            history.advance(conn, team, (game.planned_date, game.seq, game.id))?;
            if pitchers {
                let _decay = crate::perf::start("workload.pitching");
                history.pitching(game.planned_date, &mut loads);
            } else {
                for player in &team.players {
                    if let Some(&(date, mut state)) = history.fielders.get(&player.info.id) {
                        // Rest days without an appearance must not change the
                        // checkpoint used for the next actual workload.
                        state.recover(
                            (game.planned_date - date).num_days(),
                            game.planned_date,
                            &player.info,
                        );
                        loads.insert(player.info.id, state.fatigue());
                    }
                }
            }
            self.histories.lock().unwrap().insert(team.id, history);
        }
        Ok(loads)
    }
}

// When a team has no checkpoint, starting with all past games would visit
// the entire league's workload once per team. Start with current membership
// and follow the player indexes, including appearances before a transfer.
// After initialization the small date window is the cheaper starting point.
fn workload_queries(initial: bool) -> &'static [String; 3] {
    use std::sync::LazyLock;
    static INITIAL: LazyLock<[String; 3]> = LazyLock::new(|| build_queries(true, true, true));
    static INCREMENTAL: LazyLock<[String; 3]> = LazyLock::new(|| build_queries(false, true, true));
    if initial { &INITIAL } else { &INCREMENTAL }
}

fn build_queries(initial: bool, has_pitches: bool, has_pickoffs: bool) -> [String; 3] {
    let mode = if initial {
        "NOT MATERIALIZED"
    } else {
        "MATERIALIZED"
    };
    let games = format!(
        "WITH recent AS {mode} (
        SELECT id,actual_date,COALESCE(seq,0) AS slot FROM game
        WHERE actual_date!='1900-01-01'
        AND (actual_date,COALESCE(seq,0),id)>=(?2,?3,?4)
        AND (actual_date,COALESCE(seq,0),id)<(?5,?6,?7))"
    );
    // CROSS JOIN fixes SQLite's outer loop. Only internal table names enter SQL.
    let source = |table: &str, alias: &str| {
        if initial {
            format!(
                "FROM player_info p
                CROSS JOIN {table} {alias} ON {alias}.player_id=p.id
                CROSS JOIN recent g ON g.id={alias}.game_id"
            )
        } else {
            format!(
                "FROM recent g
                CROSS JOIN {table} {alias} ON {alias}.game_id=g.id
                JOIN player_info p ON p.id={alias}.player_id"
            )
        }
    };
    let (bullpen_join, actual_pitches) = if has_pitches {
        (
            "LEFT JOIN game_pitcher_workload w ON w.game_id=b.game_id AND w.player_id=b.player_id",
            "COALESCE(w.pitches,0)",
        )
    } else {
        ("", "0")
    };
    let pickoffs = if has_pickoffs { "w.pickoffs" } else { "0" };
    [
        format!("{games}
            SELECT w.player_id,g.actual_date,w.fielding,w.running,w.batting
            {} WHERE p.team_id=?1 ORDER BY g.actual_date,g.slot,g.id",
            source("game_position_player_workload", "w")),
        format!("{games}
            SELECT w.player_id,g.actual_date,w.pitches,{pickoffs},w.reference_pitches,COALESCE(s.stamina,0.)
            {} LEFT JOIN pitcher_info s ON s.player_id=p.id
            WHERE p.team_id=?1 ORDER BY g.actual_date,g.slot,g.id",
            source("game_pitcher_workload", "w")),
        format!("{games}
            SELECT b.player_id,g.actual_date,{actual_pitches},COALESCE({pickoffs},0),
                   b.reference_pitches,COALESCE(s.stamina,0.),b.warmup,b.slow_share,b.rowid
            {} LEFT JOIN pitcher_info s ON s.player_id=p.id
            {bullpen_join}
            WHERE p.team_id=?1 AND (b.warmup>0 OR b.slow_share>0)",
            source("game_bullpen", "b")),
    ]
}

impl History {
    fn advance(&mut self, conn: &Connection, team: &Team, until: Slot) -> Result<()> {
        let roster = team
            .players
            .iter()
            .map(|p| {
                (
                    p.info.id,
                    p.info.bio.as_ref().map(|b| b.birth_date),
                    p.info.base_recovery,
                )
            })
            .collect::<Vec<_>>();
        if self.until.is_some_and(|key| key > until) || self.roster != roster {
            *self = Self {
                roster,
                ..Default::default()
            };
        }
        if self.until == Some(until) {
            return Ok(());
        }
        // Both pitcher and fielder reads share this per-team checkpoint.
        let _advance = crate::perf::start(if self.until.is_none() {
            "workload.initial"
        } else {
            "workload.incremental"
        });
        self.read(
            conn,
            team.id,
            &team.players,
            until,
            workload_queries(self.until.is_none())
                .each_ref()
                .map(|sql| Some(sql.as_str())),
        )?;
        self.until = Some(until);
        Ok(())
    }

    fn read(
        &mut self,
        conn: &Connection,
        team: u16,
        players: &[Player],
        until: Slot,
        [positions, pitches, bullpen]: [Option<&str>; 3],
    ) -> Result<()> {
        let from = self.until.unwrap_or((NaiveDate::MIN, 0, 0));
        let args = params![team, from.0, from.1, from.2, until.0, until.1, until.2];
        if let Some(sql) = positions {
            let mut statement = conn.prepare_cached(sql)?;
            let mut rows = statement.query(args)?;
            while let Some(row) = rows.next()? {
                let id: i64 = row.get(0)?;
                let Some(player) = players.iter().find(|p| p.info.id == id) else {
                    continue;
                };
                let day: NaiveDate = row.get(1)?;
                let (last, state) = self
                    .fielders
                    .entry(id)
                    .or_insert_with(|| (day, Default::default()));
                state.recover((day - *last).num_days(), day, &player.info);
                state.add_workload(PositionPlayerWorkload {
                    fielding: row.get(2)?,
                    running: row.get(3)?,
                    batting: row.get(4)?,
                });
                *last = day;
            }
        }
        if let Some(sql) = pitches {
            let mut statement = conn.prepare_cached(sql)?;
            for row in statement.query_map(args, Appearance::read)? {
                self.pitches.push(row?);
            }
        }
        if let Some(sql) = bullpen {
            let mut statement = conn.prepare_cached(sql)?;
            let mut rows = statement.query(args)?;
            while let Some(row) = rows.next()? {
                // Overlapping calendars can interleave old and new rows.
                self.bullpen.insert(
                    row.get(8)?,
                    Preparation {
                        load: Appearance::read(row)?,
                        warmup: row.get(6)?,
                        share: row.get(7)?,
                    },
                );
            }
        }
        Ok(())
    }

    fn pitching(&self, today: NaiveDate, loads: &mut Loads) {
        // Each outing has its own recovery rate. Keep the original summation
        // order and evaluate at today's date without rounding tiny residuals.
        for a in &self.pitches {
            *loads.entry(a.player).or_default() += PitcherFatigue::remaining_load(
                a.pitches,
                (today - a.date).num_days(),
                a.reference,
                a.current,
            );
        }
        for b in self.bullpen.values() {
            let a = &b.load;
            *loads.entry(a.player).or_default() += extra_ratio(
                (today - a.date).num_days(),
                a.reference,
                a.pitches,
                b.warmup,
                b.share,
            ) * a.current;
        }
    }
}

impl Appearance {
    fn read(row: &rusqlite::Row) -> Result<Self> {
        Ok(Self {
            player: row.get(0)?,
            date: row.get(1)?,
            pitches: pitch_equivalents(row.get(2)?, row.get(3)?),
            reference: row.get(4)?,
            current: PitcherFatigue::reference_pitches(row.get(5)?),
        })
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct RosterFatigue {
    pub ratio: f64,
    pub recovery_days: u64,
}

// Recovery is exponential. Treat less than one percent of the reference load as rested.
const RESTED_RATIO: f64 = 0.01;

pub(crate) fn roster_fatigue(
    conn: &Connection,
    team: u16,
    players: &[Player],
) -> Result<BTreeMap<i64, RosterFatigue>> {
    let today: Option<NaiveDate> = conn
        .query_row(
            "SELECT COALESCE(
                (SELECT MAX(actual_date) FROM game WHERE season=s.current_season AND actual_date!='1900-01-01'),
                (SELECT MIN(planned_date) FROM game WHERE season=s.current_season AND actual_date IS NULL)
             ) FROM game_season s LIMIT 1",
            [],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    let Some(today) = today else {
        return Ok(BTreeMap::new());
    };

    let has_positions = conn.table_exists(None, "game_position_player_workload")?;
    let has_pitches = conn.table_exists(None, "game_pitcher_workload")?;
    let has_pickoffs = has_pitches
        && super::fielding_scoring::has_column(conn, "game_pitcher_workload", "pickoffs")?;
    let has_bullpen = conn.table_exists(None, "game_bullpen")?;
    let [positions, pitches, bullpen] = build_queries(true, has_pitches, has_pickoffs);
    let mut history = History::default();
    // Include all committed workloads on the current date, including doubleheaders.
    history.read(
        conn,
        team,
        players,
        (today, u16::MAX, u32::MAX),
        [
            has_positions.then_some(&positions),
            has_pitches.then_some(&pitches),
            has_bullpen.then_some(&bullpen),
        ],
    )?;

    let mut loads = Loads::new();
    history.pitching(today, &mut loads);
    let mut recovering_pitchers = Vec::new();
    let mut result = BTreeMap::new();
    for player in players {
        let id = player.info.id;
        let fatigue = if let Some(pitcher) = &player.defense_skills.pitcher {
            let reference = PitcherFatigue::reference_pitches(pitcher.stamina);
            let ratio = loads.get(&id).copied().unwrap_or_default() / reference;
            if ratio >= RESTED_RATIO {
                recovering_pitchers.push((id, reference));
            }
            RosterFatigue {
                ratio,
                recovery_days: 0,
            }
        } else if let Some(&(last_game, state)) = history.fielders.get(&id) {
            let estimate = |days| {
                let date = today + Days::new(days);
                let mut recovery = state;
                recovery.recover((date - last_game).num_days(), date, &player.info);
                recovery.fatigue()
            };
            let ratio = estimate(0);
            let mut recovery_days = 0;
            let mut remaining = ratio;
            while remaining >= RESTED_RATIO {
                recovery_days += 1;
                remaining = estimate(recovery_days);
            }
            RosterFatigue {
                ratio,
                recovery_days,
            }
        } else {
            RosterFatigue::default()
        };
        result.insert(id, fatigue);
    }

    for days in 1.. {
        if recovering_pitchers.is_empty() {
            break;
        }
        loads.clear();
        history.pitching(today + Days::new(days), &mut loads);
        recovering_pitchers.retain(|&(id, reference)| {
            if loads[&id] / reference >= RESTED_RATIO {
                return true;
            }
            result.get_mut(&id).unwrap().recovery_days = days;
            false
        });
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::shared::{
        game::GameType,
        player::{Player, PlayerInfo},
        stadium::Stadium,
    };
    use crate::repositories::{pitcher_workload, position_player_workload};

    fn fixture() -> Result<Connection> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(
            "CREATE TABLE game(id INTEGER PRIMARY KEY,actual_date TEXT,seq INTEGER);
            CREATE TABLE player_info(id INTEGER PRIMARY KEY, team_id INTEGER);
            CREATE TABLE pitcher_info(player_id INTEGER PRIMARY KEY, stamina REAL);
            INSERT INTO player_info VALUES(7,1),(8,2);
            INSERT INTO pitcher_info VALUES(7,0.7),(8,-0.5);
            INSERT INTO game VALUES(1,'2026-04-01',1),(2,'2026-04-01',2),(3,'2026-04-05',1);",
        )?;
        conn.execute_batch(include_str!(
            "../../migrations/ddl/game_pitcher_workload_table.sql"
        ))?;
        conn.execute_batch(include_str!(
            "../../migrations/ddl/game_position_player_workload_table.sql"
        ))?;
        conn.execute_batch(include_str!("../../migrations/ddl/game_bullpen.sql"))?;
        conn.execute_batch("INSERT INTO game_pitcher_workload VALUES(1,7,24,1,100),(3,7,76,2,105);
            INSERT INTO game_position_player_workload VALUES(1,7,3,2,1),(2,7,4,2,2),(3,7,6,0,2);
            INSERT INTO game_bullpen VALUES(2,2,1,8,'Setup',10,0.2,95,0,0),(1,1,2,7,'Setup',6,0.3,100,0,0);")?;
        Ok(conn)
    }

    #[test]
    fn roster_fatigue_includes_same_day_work_and_projects_rest() -> Result<()> {
        use crate::domain::{shared::player::Position, test_support::player};

        let conn = fixture()?;
        conn.execute_batch(
            "ALTER TABLE game ADD COLUMN season INTEGER DEFAULT 2026;
             ALTER TABLE game ADD COLUMN planned_date TEXT DEFAULT '2026-04-01';
             CREATE TABLE game_season(current_season INTEGER);
             INSERT INTO game_season VALUES(2026);
             INSERT INTO player_info VALUES(9,1),(10,1),(11,1);
             INSERT INTO game(id,actual_date,seq) VALUES
                (4,'2026-04-05',2),(5,NULL,1),(6,'1900-01-01',1);
             INSERT INTO game_pitcher_workload VALUES(4,7,20,4,100),(5,7,400,0,100);
             INSERT INTO game_position_player_workload VALUES(3,9,0.5,0.2,0.1),(5,9,9,0,0),(6,9,9,0,0);
             INSERT INTO game_bullpen VALUES(4,1,1,10,'Setup',6,0.5,100,0,1);",
        )?;
        let mut pitcher = player(7, Position::P, None);
        pitcher.defense_skills.pitcher.as_mut().unwrap().stamina = 0.7;
        let mut fielder = player(9, Position::C, None);
        fielder.info.base_recovery = 1.0;
        let mut reliever = player(10, Position::P, None);
        reliever.defense_skills.pitcher.as_mut().unwrap().stamina = 0.0;
        let players = [pitcher, fielder, reliever, player(11, Position::SS, None)];
        let report = roster_fatigue(&conn, 1, &players)?;
        let ratio = 24.25 / 100.0 / 16.0
            + extra_ratio(4, 100.0, 24.25, 6.0, 0.3)
            + 76.5 / 105.0
            + 21.0 / 100.0;
        assert!((report[&7].ratio - ratio).abs() < 1e-12);
        assert_eq!(report[&7].recovery_days, 8);
        assert!((report[&9].ratio - 0.8).abs() < 1e-12);
        assert_eq!(report[&9].recovery_days, 6);
        assert!((report[&10].ratio - 0.06).abs() < 1e-12);
        assert_eq!(report[&10].recovery_days, 5);
        assert_eq!((report[&11].ratio, report[&11].recovery_days), (0.0, 0));

        // A new active season with no completed games already reflects the offseason rest.
        conn.execute_batch(
            "UPDATE game_season SET current_season=2027;
             INSERT INTO game VALUES(7,NULL,1,2027,'2027-04-01');",
        )?;
        let report = roster_fatigue(&conn, 1, &players)?;
        assert!(
            report
                .values()
                .all(|value| value.ratio < RESTED_RATIO && value.recovery_days == 0)
        );
        Ok(())
    }

    #[test]
    fn roster_fatigue_reads_legacy_workloads_without_requiring_schema_changes() -> Result<()> {
        use crate::domain::{shared::player::Position, test_support::player};

        let conn = Connection::open_in_memory()?;
        conn.execute_batch(
            "CREATE TABLE game_season(current_season INTEGER);
             INSERT INTO game_season VALUES(2026);
             CREATE TABLE game(id INTEGER PRIMARY KEY,actual_date TEXT,seq INTEGER,season INTEGER,planned_date TEXT);
             INSERT INTO game VALUES(1,'2026-04-01',1,2026,'2026-04-01');
             CREATE TABLE player_info(id INTEGER PRIMARY KEY,team_id INTEGER);
             INSERT INTO player_info VALUES(7,1),(8,1);
             CREATE TABLE pitcher_info(player_id INTEGER PRIMARY KEY,stamina REAL);
             CREATE TABLE game_pitcher_workload(game_id,player_id,pitches,reference_pitches);
             INSERT INTO game_pitcher_workload VALUES(1,7,50,100.0);",
        )?;
        let mut pitcher = player(7, Position::P, None);
        pitcher.defense_skills.pitcher.as_mut().unwrap().stamina = 0.0;
        let players = [pitcher, player(8, Position::C, None)];
        let report = roster_fatigue(&conn, 1, &players)?;
        assert_eq!(report[&7].ratio, 0.5);
        assert_eq!(report[&7].recovery_days, 6);
        assert_eq!(report[&8].ratio, 0.0);
        Ok(())
    }

    #[test]
    fn initial_reads_skip_unrelated_seasons_of_workload() -> Result<()> {
        let conn = fixture()?;
        conn.execute_batch(
            "WITH RECURSIVE ids(n) AS (VALUES(100) UNION ALL SELECT n+1 FROM ids WHERE n<1099)
             INSERT INTO game SELECT n,'2025-04-01',1 FROM ids;
             INSERT INTO game_position_player_workload SELECT id,8,1,1,1 FROM game WHERE id>=100;
             INSERT INTO game_pitcher_workload SELECT id,8,24,1,100 FROM game WHERE id>=100;
             INSERT INTO game_bullpen SELECT id,2,1,8,'Setup',10,0.2,95,0,0 FROM game WHERE id>=100;",
        )?;
        // VM steps check work done without depending on elapsed time or EXPLAIN text.
        let run = |sql: &str| -> Result<_> {
            let mut query = conn.prepare(sql)?;
            let players = query
                .query_map(
                    params![1, NaiveDate::MIN, 0, 0, "2026-04-06", 1, 4],
                    |row| row.get::<_, i64>(0),
                )?
                .collect::<Result<Vec<_>>>()?;
            Ok((players, query.get_status(rusqlite::StatementStatus::VmStep)))
        };
        for (initial, by_game) in workload_queries(true).iter().zip(workload_queries(false)) {
            let (players, steps) = run(initial)?;
            let (expected, previous_steps) = run(by_game)?;
            assert!(!expected.is_empty());
            assert_eq!(players, expected);
            assert!(
                steps < previous_steps / 10,
                "{steps} vs {previous_steps} steps"
            );
        }
        Ok(())
    }

    #[test]
    fn incremental_reads_match_full_history_across_rest_doubleheaders_and_rewinds() -> Result<()> {
        let conn = fixture()?;
        let cache = Cache::default();
        let mut game = GameSchedule {
            id: 4,
            season: 2026,
            round_seq: 1,
            seq: 1,
            planned_date: "2026-04-01".parse().unwrap(),
            away_team: Team::min(1, "Away"),
            home_team: Team::min(2, "Home"),
            stadium: Stadium::default(),
            game_type: GameType::Regular,
            max_inning: 12,
            base_four_seam_speed: 40.833,
        };
        game.away_team
            .players
            .push(Player::from_player_info(PlayerInfo::new_min(
                7,
                "A".into(),
                "B".into(),
            )));
        // Prior-year workload, a pickoff-only outing and an unassigned player's
        // history exercise both plans, including empty cold starts.
        conn.execute_batch(
            "INSERT INTO player_info VALUES(9,NULL);
             INSERT INTO game VALUES(5,'2025-12-31',NULL),(6,'1900-01-01',1),(7,NULL,1);
             INSERT INTO game_pitcher_workload VALUES(5,7,0,1,95),(5,9,35,0,95);
             INSERT INTO game_position_player_workload VALUES(5,7,1,0,1),(5,9,3,1,1);
             INSERT INTO game_bullpen VALUES(5,2,2,7,'Setup',2,0.2,95,0,0);",
        )?;
        for (day, seq) in [(1, 1), (1, 2), (2, 1), (4, 1), (6, 1), (6, 1), (1, 2)] {
            game.planned_date = NaiveDate::from_ymd_opt(2026, 4, day).unwrap();
            game.seq = seq;
            assert_eq!(
                cache.pitchers(&conn, &game)?,
                pitcher_workload::load_before_game(&conn, &game)?
            );
            assert_eq!(
                cache.fielders(&conn, &game)?,
                position_player_workload::load_before_game(&conn, &game)?
            );
            // Starting a new job at each date must give the same values, even
            // when the incremental cache already contains earlier appearances.
            let fresh = Cache::default();
            assert_eq!(fresh.pitchers(&conn, &game)?, cache.pitchers(&conn, &game)?);
            assert_eq!(fresh.fielders(&conn, &game)?, cache.fielders(&conn, &game)?);
        }
        // A player switching teams brings prior pitching and warmup history.
        conn.execute("UPDATE player_info SET team_id=2 WHERE id=7", [])?;
        game.home_team.players.append(&mut game.away_team.players);
        game.planned_date = NaiveDate::from_ymd_opt(2026, 4, 6).unwrap();
        assert_eq!(
            cache.pitchers(&conn, &game)?,
            pitcher_workload::load_before_game(&conn, &game)?
        );
        assert_eq!(
            cache.fielders(&conn, &game)?,
            position_player_workload::load_before_game(&conn, &game)?
        );
        Ok(())
    }
}
