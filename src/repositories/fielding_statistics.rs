use super::statistics_repository::{
    COMPLETED_REGULAR_GAME, QUALIFIED_PITCHING_RULE, TEAM_GAMES_CTE, historical_players,
};
use crate::domain::shared::player::{FieldingPosition, Position};
use rusqlite::{Connection, named_params};

#[derive(Debug)]
pub(crate) struct FieldingStats {
    pub first_name: String,
    pub last_name: String,
    pub positions: Vec<Position>,
    pub team: String,
    pub games: u32,
    pub putouts: u32,
    pub assists: u32,
    pub errors: u32,
    pub double_plays: u32,
    pub passed_balls: u32,
}

pub(super) fn load(
    conn: &Connection,
    season: u16,
    league: u16,
    team: u16,
    position: Option<FieldingPosition>,
    qualified_only: bool,
) -> rusqlite::Result<Vec<FieldingStats>> {
    if qualified_only && season == 0 {
        return Ok(Vec::new());
    }
    // Career totals read the saved per-player cache; a season or position scope
    // sums the per-game cache instead of the fielding/running/entry logs.
    if season == 0 && position.is_none() {
        return load_totals(conn, league, team);
    }
    load_per_game(conn, season, league, team, position, qualified_only)
}

fn map_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<FieldingStats> {
    let position_codes: String = row.get("positions")?;
    let positions = Position::ALL
        .into_iter()
        .filter(|position| {
            position_codes
                .split(',')
                .any(|code| code == position.as_ref())
        })
        .collect();
    Ok(FieldingStats {
        first_name: row.get(1)?,
        last_name: row.get(2)?,
        positions,
        team: row.get(3)?,
        games: row.get(4)?,
        putouts: row.get(5)?,
        assists: row.get(6)?,
        errors: row.get(7)?,
        double_plays: row.get(8)?,
        passed_balls: row.get(9)?,
    })
}

fn load_totals(conn: &Connection, league: u16, team: u16) -> rusqlite::Result<Vec<FieldingStats>> {
    let players = historical_players(conn)?;
    conn.prepare(&format!(
        "SELECT s.player_id, pi.first_name, pi.last_name, t.name,
                s.games, s.putouts, s.assists, s.errors, s.double_plays, s.passed_balls,
                s.positions
         FROM fielding_stat_totals s
         JOIN {players} pi ON pi.id = s.player_id
         JOIN team t ON t.id = pi.team_id
         WHERE (:league = 0 OR t.league_id = :league)
           AND (:team = 0 OR pi.team_id = :team)
         ORDER BY s.player_id",
    ))?
    .query_map(named_params! { ":league": league, ":team": team }, map_row)?
    .collect()
}

fn load_per_game(
    conn: &Connection,
    season: u16,
    league: u16,
    team: u16,
    position: Option<FieldingPosition>,
    qualified_only: bool,
) -> rusqlite::Result<Vec<FieldingStats>> {
    let (position, outfield) = match position {
        Some(FieldingPosition::Outfielder) => (None, true),
        Some(FieldingPosition::Position(position)) => (Some(position), false),
        None => (None, false),
    };
    let players = historical_players(conn)?;
    let game_filter = if season == 0 {
        "1"
    } else {
        "game_id IN (SELECT id FROM completed)"
    };
    let (regular_games, qualification_ctes, qualification_filter) = if qualified_only {
        (
            format!(" AND {COMPLETED_REGULAR_GAME}"),
            // Each position qualifies on its own. Outfield appearances are grouped
            // by game, even if a player switched outfield positions mid-game.
            // The game thresholds use integer division rounded to the nearest game.
            format!(
                ", {TEAM_GAMES_CTE}, fielding_games AS (
                    SELECT player_id,
                           CASE WHEN position IN ('LF', 'CF', 'RF') THEN 'OF' ELSE position END AS position_group,
                           COUNT(DISTINCT game_id) AS games
                    FROM cache GROUP BY player_id, position_group
                 ), pitching_outs AS (
                    SELECT p.player_id, SUM(p.outs) AS outs FROM game_pitching_stat_cache p
                    JOIN completed g ON g.id = p.game_id GROUP BY p.player_id
                 ), qualified_players AS (
                    SELECT f.player_id FROM fielding_games f
                    JOIN {players} player ON player.id = f.player_id
                    JOIN team_games t ON t.team_id = player.team_id
                    LEFT JOIN pitching_outs s ON s.player_id = f.player_id
                    WHERE CASE f.position_group
                        WHEN 'P' THEN {QUALIFIED_PITCHING_RULE}
                        WHEN 'C' THEN f.games >= (t.games + 1) / 2
                        ELSE f.games >= (2 * t.games + 1) / 3
                    END
                 )"
            ),
            "AND pi.id IN (SELECT player_id FROM qualified_players)",
        )
    } else {
        (String::new(), String::new(), "")
    };
    conn.prepare(&format!(
        "WITH completed AS (
            SELECT id, away_team_id, home_team_id FROM game WHERE season = :season{regular_games}
         ), cache AS MATERIALIZED (
            SELECT game_id, player_id, position, putouts, assists, errors, double_plays, passed_balls
            FROM game_fielding_stat_cache
            WHERE {game_filter}
              AND (:outfield = 0 OR position IN ('LF', 'CF', 'RF'))
              AND (:position IS NULL OR position = :position)
         ){qualification_ctes}
         SELECT pi.id, pi.first_name, pi.last_name, t.name,
                COUNT(DISTINCT c.game_id) AS games,
                COALESCE(SUM(c.putouts), 0), COALESCE(SUM(c.assists), 0),
                COALESCE(SUM(c.errors), 0), COALESCE(SUM(c.double_plays), 0),
                COALESCE(SUM(c.passed_balls), 0),
                COALESCE(GROUP_CONCAT(DISTINCT c.position), '') AS positions
         FROM cache c
         JOIN {players} pi ON pi.id = c.player_id
         JOIN team t ON t.id = pi.team_id
         WHERE (:league = 0 OR t.league_id = :league)
           AND (:team = 0 OR pi.team_id = :team)
           {qualification_filter}
         GROUP BY pi.id
         ORDER BY pi.id",
    ))?
    .query_map(
        named_params! {
            ":season": season,
            ":league": league,
            ":team": team,
            ":position": position,
            ":outfield": outfield,
        },
        map_row,
    )?
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qualifications_use_regular_season_games_per_team_and_position() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE team (id INTEGER PRIMARY KEY, league_id INTEGER, name TEXT);
             CREATE TABLE player_info (id INTEGER PRIMARY KEY, team_id INTEGER, first_name TEXT, last_name TEXT);
             CREATE TABLE season_turnover (outgoing INTEGER PRIMARY KEY, team_id INTEGER);
             CREATE TABLE game (id INTEGER PRIMARY KEY, season INTEGER, away_team_id INTEGER,
                                home_team_id INTEGER, game_type TEXT, actual_date TEXT);
             INSERT INTO team VALUES (1,1,'Aces'),(2,2,'Bees'),(3,1,'Cats');
             INSERT INTO player_info VALUES
                 (1,1,'Qualified catcher',''),(2,1,'Two-game catcher',''),
                 (3,1,'Qualified shortstop',''),(4,1,'Utility infielder',''),
                 (5,NULL,'Qualified outfielder',''),(6,1,'Two-game outfielder',''),
                 (7,1,'Qualified pitcher',''),(8,1,'Short of innings',''),
                 (9,2,'Four-game team catcher','');
             INSERT INTO season_turnover VALUES (5,1);
             INSERT INTO game VALUES
                 (1,2026,1,2,'Regular','2026-04-01'),(2,2026,2,1,'Regular','2026-04-02'),
                 (3,2026,1,2,'Regular','2026-04-03'),(4,2026,1,2,'Regular','2026-04-04'),
                 (5,2026,3,1,'Regular','2026-04-05'),
                 (6,2026,1,2,'Exhibition','2026-03-01'),(7,2026,1,2,'Regular',NULL),
                 (8,2026,1,2,'Regular','1900-01-01'),(9,2027,1,2,'Regular','2027-04-01');
             CREATE TABLE game_pitching_stat_cache (game_id INTEGER, player_id INTEGER, outs INTEGER);
             INSERT INTO game_pitching_stat_cache VALUES (1,7,9),(2,7,6),(1,8,14),(6,8,3),(9,8,3);",
        )
        .unwrap();
        conn.execute_batch(
            "CREATE TABLE game_fielding_stat_cache (
                game_id INTEGER, player_id INTEGER, position TEXT,
                putouts INTEGER DEFAULT 0, assists INTEGER DEFAULT 0, errors INTEGER DEFAULT 0,
                double_plays INTEGER DEFAULT 0, passed_balls INTEGER DEFAULT 0
             );
             INSERT INTO game_fielding_stat_cache (game_id,player_id,position) VALUES
                 (1,1,'C'),(2,1,'C'),(3,1,'C'),
                 (1,2,'C'),(2,2,'C'),(6,2,'C'),(7,2,'C'),(8,2,'C'),(9,2,'C'),
                 (1,3,'SS'),(2,3,'SS'),(3,3,'SS'),
                 (1,4,'SS'),(2,4,'SS'),(3,4,'SB'),
                 (1,5,'LF'),(1,5,'CF'),(2,5,'CF'),(3,5,'RF'),
                 (1,6,'LF'),(1,6,'CF'),(2,6,'RF'),
                 (1,7,'P'),(2,7,'P'),(1,8,'P'),
                 (1,9,'C'),(2,9,'C');",
        )
        .unwrap();

        let qualified = |league, team, position| {
            load(&conn, 2026, league, team, position, true)
                .unwrap()
                .into_iter()
                .map(|stats| (stats.first_name, stats.games))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            qualified(0, 1, None),
            [
                ("Qualified catcher".into(), 3),
                ("Qualified shortstop".into(), 3),
                ("Qualified outfielder".into(), 3),
                ("Qualified pitcher".into(), 2),
            ],
        );
        for (position, name, games) in [
            (
                FieldingPosition::Position(Position::C),
                "Qualified catcher",
                3,
            ),
            (
                FieldingPosition::Position(Position::SS),
                "Qualified shortstop",
                3,
            ),
            (FieldingPosition::Outfielder, "Qualified outfielder", 3),
            (
                FieldingPosition::Position(Position::P),
                "Qualified pitcher",
                2,
            ),
        ] {
            assert_eq!(qualified(1, 0, Some(position)), [(name.into(), games)]);
        }
        assert_eq!(
            qualified(2, 0, None),
            [("Four-game team catcher".into(), 2)]
        );
    }

    #[test]
    fn fielding_credits_follow_the_play_and_the_active_defense() {
        let conn = Connection::open_in_memory().unwrap();
        for ddl in [
            include_str!("../../migrations/ddl/team_table.sql"),
            include_str!("../../migrations/ddl/game_table.sql"),
            include_str!("../../migrations/ddl/count_table.sql"),
            include_str!("../../migrations/ddl/player_info_table.sql"),
            include_str!("../../migrations/ddl/player_game_entry_table.sql"),
            include_str!("../../migrations/ddl/player_game_fielding_table.sql"),
            include_str!("../../migrations/ddl/player_game_running_table.sql"),
        ] {
            conn.execute_batch(ddl).unwrap();
        }
        conn.execute_batch(
            "CREATE TABLE player_game_batting (game_id, count_seq, result, catcher_passed_ball);
             INSERT INTO team (id,league_id,name) VALUES (1,1,'Away'),(2,2,'Home');
             INSERT INTO game (id,season,planned_date,actual_date,away_team_id,home_team_id,game_type)
             VALUES (1,2026,'2026-04-01','2026-04-01',1,2,'Regular'),
                    (2,2027,'2027-04-01','2027-04-01',1,2,'Regular'),
                    (3,2026,'2026-04-02','1900-01-01',1,2,'Regular');
             INSERT INTO player_info (id,team_id,first_name,last_name,birth_date,height_cm,weight_kg,birthplace,uniform_number) VALUES
                 (1,1,'Away','Catcher','2000-01-01',181,87,'東京都',1), (10,2,'Starting','Catcher','2000-01-01',181,87,'東京都',10),
                 (11,2,'Relief','Catcher','2000-01-01',181,87,'東京都',11), (12,2,'Short','Stop','2000-01-01',181,87,'東京都',12),
                 (13,2,'Second','Base','2000-01-01',181,87,'東京都',13), (14,2,'First','Base','2000-01-01',181,87,'東京都',14),
                 (15,2,'Center','Field','2000-01-01',181,87,'東京都',15), (16,2,'Unused','Defender','2000-01-01',181,87,'東京都',16),
                 (17,2,'Designated','Hitter','2000-01-01',181,87,'東京都',17);
             INSERT INTO player_game_entry VALUES
                 (1,1,0,'C',1,1), (1,1,3,'C',1,10), (1,4,0,'C',1,11),
                 (1,1,8,'SS',2,12), (1,9,0,'LF',2,12), (1,1,0,'SB',3,13),
                 (1,1,0,'FB',4,14), (1,1,0,'CF',5,15), (1,11,0,'RF',6,16),
                 (1,1,0,'DH',7,17), (2,1,0,'SS',2,12), (3,1,0,'SS',2,12);
             WITH RECURSIVE seq(n) AS (VALUES (1) UNION ALL SELECT n+1 FROM seq WHERE n<10)
             INSERT INTO count (game_id,inning_seq,inning_tb,seq,point,ball,strike,out) SELECT 1,1,'Top',n,0,0,0,0 FROM seq;
             INSERT INTO count (game_id,inning_seq,inning_tb,seq,point,ball,strike,out) VALUES (1,1,'Bottom',11,0,0,0,0),
                                      (2,1,'Top',1,0,0,0,0),(3,1,'Top',1,0,0,0,0);
             INSERT INTO player_game_batting VALUES
                 (1,1,'Strikeout',NULL),(1,3,'WildPitch',1),
                 (1,4,'Strikeout',NULL),(1,8,'Walk',1),(1,11,'Strikeout',NULL),
                 (1,6,'DoublePlay',NULL);
             INSERT INTO player_game_fielding
                (game_id,count_seq,seq,catch_fielder_id,catch_fielder_position,final_fielder_id,
                 final_fielder_position,time_to_field,play_type,interception_fielder_position,error_type)
             VALUES (1,2,0,10,'C',12,'SS',0,'TouchPlay',NULL,NULL),
                    (1,5,1,14,'SS',14,'FB',1,'ForcePlay','SS','Fumble'),
                    (1,6,1,13,'SS',13,'SB',1,'ForcePlay','SS',NULL),
                    (1,6,2,13,'SB',14,'FB',0,'ForcePlay',NULL,NULL),
                    (1,7,1,15,'CF',11,'C',1,'CatchPlay','CF',NULL),
                    (1,9,1,12,'LF',NULL,NULL,1,'CatchPlay','LF',NULL);
             INSERT INTO player_game_running
                (game_id,count_seq,seq,defense_time,runner_time,throw_target_base,event,play_type,ruling,runs_scored)
             VALUES (1,2,1,1,2,'Second','BaseSteal','TouchPlay','Out',0),
                    (1,5,1,2,1,'First','GrounderPlay','ForcePlay','Safe',0),
                    (1,6,1,2,1,'Second','BaseSteal','TouchPlay','Safe',0),
                    (1,6,2,1,2,'Second','GrounderPlay','ForcePlay','Out',0),
                    (1,6,3,1,2,'First','DoublePlay','TouchPlay','Out',0),
                    (1,7,1,1,2,'Home','TagUp','TouchPlay','Out',0),
                    (1,10,1,1,2,'Second','BaseSteal','TouchPlay','Out',0);",
        )
        .unwrap();

        crate::repositories::stat_cache::ensure_schema(&conn).unwrap();
        crate::repositories::fielding_stat_cache::rebuild(&conn).unwrap();

        let rows = |season, league, team, position| {
            load(&conn, season, league, team, position, false)
                .unwrap()
                .into_iter()
                .map(|s| {
                    (
                        s.first_name,
                        [
                            s.games,
                            s.putouts,
                            s.assists,
                            s.errors,
                            s.double_plays,
                            s.passed_balls,
                        ],
                    )
                })
                .collect::<Vec<_>>()
        };
        let row = |name: &str, stats| (name.to_owned(), stats);
        assert_eq!(
            rows(2026, 2, 2, None),
            [
                row("Starting", [1, 1, 1, 0, 0, 1]),
                row("Relief", [1, 2, 1, 0, 1, 1]),
                row("Short", [1, 2, 1, 1, 1, 0]),
                row("Second", [1, 1, 1, 0, 1, 0]),
                row("First", [1, 1, 0, 0, 1, 0]),
                row("Center", [1, 1, 1, 0, 1, 0]),
            ],
        );
        assert_eq!(
            rows(0, 2, 2, Some(FieldingPosition::Position(Position::SS))),
            [row("Short", [2, 1, 1, 1, 1, 0])]
        );
        assert_eq!(rows(2027, 0, 0, None), [row("Short", [1, 0, 0, 0, 0, 0])]);
        assert_eq!(
            rows(2026, 1, 0, Some(FieldingPosition::Position(Position::C))),
            [row("Away", [1, 1, 0, 0, 0, 0])]
        );
        assert!(rows(2026, 2, 1, None).is_empty());
        assert_eq!(
            rows(2026, 2, 2, Some(FieldingPosition::Outfielder)),
            [
                row("Short", [1, 1, 0, 0, 0, 0]),
                row("Center", [1, 1, 1, 0, 1, 0]),
            ]
        );

        for (season, filter, expected) in [
            (0, None, vec![Position::SS, Position::LF]),
            (2027, None, vec![Position::SS]),
            (
                2026,
                Some(FieldingPosition::Position(Position::LF)),
                vec![Position::LF],
            ),
            (2026, Some(FieldingPosition::Outfielder), vec![Position::LF]),
        ] {
            let shortstop = load(&conn, season, 2, 2, filter, false)
                .unwrap()
                .into_iter()
                .find(|stats| stats.first_name == "Short")
                .unwrap();
            assert_eq!(shortstop.positions, expected);
        }

        conn.execute_batch(
            r#"ALTER TABLE player_game_batting ADD COLUMN fielding_misplays TEXT;
               UPDATE player_game_batting SET result='FieldersChoice',
                   fielding_misplays='[{"fielder_id":14,"position":"FB","kind":"Receiving",
                       "error":{"assists":[{"fielder_id":13,"position":"SB"}]}}]'
               WHERE game_id=1 AND count_seq=6;
               UPDATE player_game_running SET ruling='Safe'
               WHERE game_id=1 AND count_seq=6 AND event='DoublePlay';"#,
        )
        .unwrap();
        crate::repositories::fielding_stat_cache::rebuild(&conn).unwrap();
        assert_eq!(
            rows(2026, 2, 2, Some(FieldingPosition::Position(Position::SB))),
            [row("Second", [1, 1, 1, 0, 0, 0])]
        );
        assert_eq!(
            rows(2026, 2, 2, Some(FieldingPosition::Position(Position::FB))),
            [row("First", [1, 0, 0, 1, 0, 0])]
        );
        assert_eq!(
            rows(2026, 2, 2, Some(FieldingPosition::Position(Position::SS))),
            [row("Short", [1, 1, 1, 1, 0, 0])]
        );

        // A late retry at the base loses the same out and retains the assist.
        conn.execute(
            "UPDATE player_game_batting SET fielding_misplays =
                REPLACE(fielding_misplays, 'Receiving', 'MissedBaseTouch') WHERE count_seq = 6",
            [],
        )
        .unwrap();
        crate::repositories::fielding_stat_cache::rebuild(&conn).unwrap();
        assert_eq!(
            rows(2026, 2, 2, Some(FieldingPosition::Position(Position::SB))),
            [row("Second", [1, 1, 1, 0, 0, 0])]
        );
        assert_eq!(
            rows(2026, 2, 2, Some(FieldingPosition::Position(Position::FB))),
            [row("First", [1, 0, 0, 1, 0, 0])]
        );

        conn.execute_batch(
            "ALTER TABLE player_game_batting DROP COLUMN catcher_passed_ball;
             ALTER TABLE player_game_fielding DROP COLUMN interception_fielder_position;
             ALTER TABLE player_game_fielding DROP COLUMN error_type;",
        )
        .unwrap();
        crate::repositories::fielding_stat_cache::rebuild(&conn).unwrap();
        assert_eq!(
            rows(2026, 0, 2, Some(FieldingPosition::Position(Position::C))),
            [
                row("Starting", [1, 1, 1, 0, 0, 0]),
                row("Relief", [1, 2, 1, 0, 1, 0])
            ],
        );

        conn.execute_batch(
            "UPDATE player_game_batting SET result='Out' WHERE game_id=1 AND count_seq IN (3,8);
             INSERT INTO player_game_fielding
                (game_id,count_seq,seq,catch_fielder_id,catch_fielder_position,final_fielder_id,
                 final_fielder_position,time_to_field,play_type)
             VALUES (1,3,1,14,'FB',14,'FB',0.5,'CatchPlay'),
                    (1,8,1,12,'SS',14,'FB',0.5,'CatchPlay');
             INSERT INTO player_game_running
                (game_id,count_seq,seq,defense_time,runner_time,throw_target_base,event,play_type,ruling,runs_scored)
             VALUES (1,3,1,0.8,1.2,'First','Retouch','RetouchPlay','Out',0),
                    (1,8,1,1.8,2.0,'First','Retouch','RetouchPlay','Out',0);",
        )
        .unwrap();
        crate::repositories::fielding_stat_cache::rebuild(&conn).unwrap();
        assert_eq!(
            rows(2026, 2, 2, Some(FieldingPosition::Position(Position::FB))),
            [row("First", [1, 3, 0, 1, 2, 0])]
        );
        assert_eq!(
            rows(2026, 2, 2, Some(FieldingPosition::Position(Position::SS))),
            [row("Short", [1, 2, 2, 0, 1, 0])]
        );

        // CF -> SS -> SB -> third. Only the out, not the safe play, earns assists.
        conn.execute_batch(
            "UPDATE player_game_batting SET result='Double' WHERE game_id=1 AND count_seq=4;
             DELETE FROM player_game_fielding WHERE game_id=1 AND count_seq=5;
             UPDATE player_game_running SET throw_target_base='Third',play_type='TouchPlay'
                WHERE game_id=1 AND count_seq=5;
             INSERT INTO player_game_fielding
                (game_id,count_seq,seq,catch_fielder_id,catch_fielder_position,
                 cutoff_fielder_position,final_fielder_position,time_to_field,play_type)
             VALUES (1,4,1,15,'CF','SB','TB',5,'TouchPlay'),
                    (1,4,3,12,'SS',NULL,'SB',5,'CutOffPlay'),
                    (1,5,1,15,'CF','SB','TB',5,'TouchPlay'),
                    (1,5,3,12,'SS',NULL,'SB',5,'CutOffPlay');
             INSERT INTO player_game_running
                (game_id,count_seq,seq,defense_time,runner_time,throw_target_base,event,play_type,ruling,runs_scored)
             VALUES (1,4,1,10,11,'Third','GrounderPlay','TouchPlay','Out',0);",
        ).unwrap();
        crate::repositories::fielding_stat_cache::rebuild(&conn).unwrap();
        assert_eq!(
            rows(2026, 2, 2, Some(FieldingPosition::Position(Position::SS))),
            [row("Short", [1, 2, 3, 0, 1, 0])]
        );
    }
}
