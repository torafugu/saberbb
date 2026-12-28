//! Incremental workload history for one automatic processing job. Readers only
//! advance through committed games, never through speculative simulation results.
use super::pitcher_workload::pitch_equivalents;
use crate::domain::{
    shared::{game::GameSchedule, pitcher_fatigue::PitcherFatigue, team::Team},
    strategy::{
        bullpen::extra_ratio,
        position_player_usage::{PositionPlayerRecovery, PositionPlayerWorkload},
    },
};
use chrono::NaiveDate;
use rusqlite::{Connection, Result, params};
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
            let mut history = self.histories.lock().unwrap().remove(&team.id).unwrap_or_default();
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
        let from = self.until.unwrap_or((NaiveDate::MIN, 0, 0));
        let args = params![team.id, from.0, from.1, from.2, until.0, until.1, until.2];
        // Drive the workload joins from the small set of newly completed games.
        const GAMES: &str = "WITH recent AS MATERIALIZED (
              SELECT id,actual_date,COALESCE(seq,0) AS slot FROM game
              WHERE actual_date!='1900-01-01'
              AND (actual_date,COALESCE(seq,0),id)>=(?2,?3,?4)
              AND (actual_date,COALESCE(seq,0),id)<(?5,?6,?7))";
        let mut positions = conn.prepare_cached(&format!(
            "{GAMES}
            SELECT w.player_id,g.actual_date,w.fielding,w.running,w.batting
            FROM recent g CROSS JOIN game_position_player_workload w ON w.game_id=g.id
            JOIN player_info p ON p.id=w.player_id WHERE p.team_id=?1
            ORDER BY g.actual_date,g.slot,g.id"
        ))?;
        let mut rows = positions.query(args)?;
        while let Some(row) = rows.next()? {
            let id: i64 = row.get(0)?;
            let Some(player) = team.players.iter().find(|p| p.info.id == id) else {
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
        let mut pitches = conn.prepare_cached(&format!("{GAMES}
            SELECT w.player_id,g.actual_date,w.pitches,w.pickoffs,w.reference_pitches,COALESCE(s.stamina,0.)
            FROM recent g CROSS JOIN game_pitcher_workload w ON w.game_id=g.id
            JOIN player_info p ON p.id=w.player_id LEFT JOIN pitcher_info s ON s.player_id=p.id
            WHERE p.team_id=?1 ORDER BY g.actual_date,g.slot,g.id"))?;
        for row in pitches.query_map(args, Appearance::read)? {
            self.pitches.push(row?);
        }
        let mut bullpen = conn.prepare_cached(&format!(
            "{GAMES}
            SELECT b.player_id,g.actual_date,COALESCE(w.pitches,0),COALESCE(w.pickoffs,0),
                   b.reference_pitches,COALESCE(s.stamina,0.),b.warmup,b.slow_share,b.rowid
            FROM recent g CROSS JOIN game_bullpen b ON b.game_id=g.id
            JOIN player_info p ON p.id=b.player_id LEFT JOIN pitcher_info s ON s.player_id=p.id
            LEFT JOIN game_pitcher_workload w ON w.game_id=b.game_id AND w.player_id=b.player_id
            WHERE p.team_id=?1 AND (b.warmup>0 OR b.slow_share>0)"
        ))?;
        let mut rows = bullpen.query(args)?;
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
        self.until = Some(until);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::shared::{
        game::GameType,
        player::{Player, PlayerInfo},
        stadium::Stadium,
    };
    use crate::repositories::{pitcher_workload, position_player_workload};

    #[test]
    fn incremental_reads_match_full_history_across_rest_doubleheaders_and_rewinds() -> Result<()> {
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
        }
        Ok(())
    }
}
