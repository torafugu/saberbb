//! Per-game fielding counts saved with game results. Display never aggregates the
//! fielding/running/entry logs, mirroring the batting and pitching stat caches.
use anyhow::Result;
use rusqlite::Connection;

fn fill_sql(conn: &Connection, game: Option<u32>) -> Result<String> {
    let games = if game.is_some() { "g.id=?1" } else { "?1 IS NULL" };
    // Let SQLite propagate g.id=?1 into each play-log index lookup. Materializing
    // this one-row CTE can cause scans of every previous season for each game.
    let materialization = if game.is_some() { "NOT MATERIALIZED" } else { "MATERIALIZED" };
    let error_credits =
        super::fielding_scoring::error_credits_sql(conn, "f.game_id IN (SELECT id FROM selected_games)")?;
    let error_assists =
        super::fielding_scoring::error_assists_sql(conn, "f.game_id IN (SELECT id FROM selected_games)")?;
    let has_passed_ball = if super::fielding_scoring::has_column(
        conn,
        "player_game_batting",
        "catcher_passed_ball",
    )? {
        "b.catcher_passed_ball = 1"
    } else {
        "0"
    };
    Ok(format!(
        r#"INSERT INTO game_fielding_stat_cache(game_id,player_id,position,putouts,assists,errors,double_plays,passed_balls)
WITH selected_games AS {materialization} (
    SELECT id, home_team_id, away_team_id
    FROM game g
    WHERE ({games}) AND actual_date <> '1900-01-01'
), fielders AS MATERIALIZED (
    SELECT e.game_id, e.player_id, p.team_id, e.position, e.start_count_seq, e.end_count_seq
    FROM selected_games g
    JOIN player_game_entry e ON e.game_id = g.id
    JOIN player_info p ON p.id = e.player_id AND p.team_id IN (g.home_team_id, g.away_team_id)
    WHERE e.position IN ('P','C','FB','SB','TB','SS','LF','CF','RF')
), defensive_halves AS (
    SELECT c.game_id, CASE c.inning_tb WHEN 'Top' THEN g.home_team_id ELSE g.away_team_id END AS team_id,
           MIN(c.seq) AS first_count, MAX(c.seq) AS last_count
    FROM selected_games g
    JOIN count c ON c.game_id = g.id
    GROUP BY c.game_id, c.inning_seq, c.inning_tb
), appearances AS (
    SELECT DISTINCT e.game_id, e.player_id, e.position
    FROM defensive_halves h
    JOIN fielders e ON e.game_id = h.game_id AND e.team_id = h.team_id
    WHERE e.start_count_seq <= h.last_count
      AND (COALESCE(e.end_count_seq, 0) = 0 OR e.end_count_seq >= h.first_count)
), out_legs AS MATERIALIZED (
    SELECT b.game_id, b.count_seq, 'C' AS putout, NULL AS thrower, NULL AS cutoff
    FROM selected_games g
    JOIN player_game_batting b ON b.game_id = g.id AND b.result = 'Strikeout'
    UNION ALL
    SELECT f.game_id, f.count_seq, f.catch_fielder_position, NULL, NULL
    FROM selected_games g
    JOIN player_game_fielding f ON f.game_id = g.id AND f.play_type = 'CatchPlay'
    UNION ALL
    SELECT r.game_id, r.count_seq, f.final_fielder_position,
           CASE WHEN r.event = 'BaseSteal' THEN 'C' ELSE f.catch_fielder_position END,
           f.cutoff_fielder_position
    FROM selected_games g
    JOIN player_game_running r ON r.game_id = g.id AND r.ruling = 'Out'
    LEFT JOIN player_game_fielding f ON f.game_id = r.game_id AND f.count_seq = r.count_seq
        AND f.seq = CASE r.event WHEN 'DoublePlay' THEN 2 WHEN 'BaseSteal' THEN 0 ELSE 1 END
    WHERE r.event IN ('GrounderPlay', 'DoublePlay', 'TagUp', 'BaseSteal', 'Retouch', 'Pickoff')
), out_credits AS MATERIALIZED (
    SELECT game_id, count_seq, putout AS position, 'PO' AS stat
    FROM out_legs WHERE putout IS NOT NULL
    UNION ALL
    SELECT game_id, count_seq, thrower, 'A'
    FROM out_legs WHERE thrower IS NOT NULL AND thrower IS NOT putout
    UNION ALL
    SELECT game_id, count_seq, cutoff, 'A'
    FROM out_legs WHERE cutoff IS NOT NULL AND cutoff IS NOT putout AND cutoff IS NOT thrower
    UNION ALL
    -- A second relay on the same out is an assist, never a second putout.
    SELECT f.game_id, f.count_seq, f.catch_fielder_position, 'A'
    FROM selected_games g
    JOIN player_game_fielding f ON f.game_id = g.id AND f.seq = 3 AND f.play_type = 'CutOffPlay'
    JOIN player_game_running r ON r.game_id = f.game_id AND r.count_seq = f.count_seq
        AND r.event = 'GrounderPlay' AND r.ruling = 'Out'
), double_plays AS (
    SELECT game_id, count_seq FROM out_legs GROUP BY game_id, count_seq HAVING COUNT(*) = 2
), credits AS (
    SELECT game_id, count_seq, position, stat, NULL AS fielder_id FROM out_credits
    UNION ALL
    SELECT DISTINCT c.game_id, c.count_seq, c.position, 'DP', NULL
    FROM double_plays d JOIN out_credits c USING (game_id, count_seq)
    UNION ALL
    SELECT game_id, count_seq, position, 'E', fielder_id FROM ({error_credits})
    UNION ALL
    SELECT a.game_id, a.count_seq, a.position, 'A', a.fielder_id FROM ({error_assists}) a
    WHERE NOT EXISTS (
        SELECT 1 FROM out_credits c WHERE c.game_id = a.game_id AND c.count_seq = a.count_seq
          AND c.position = a.position AND c.stat = 'A'
    )
    UNION ALL
    SELECT b.game_id, b.count_seq, 'C', 'PB', NULL
    FROM selected_games g
    JOIN player_game_batting b ON b.game_id = g.id
    WHERE {has_passed_ball}
), totals AS (
    SELECT e.game_id, e.player_id, e.position,
           SUM(p.stat = 'PO') AS putouts, SUM(p.stat = 'A') AS assists,
           SUM(p.stat = 'E') AS errors, SUM(p.stat = 'DP') AS double_plays,
           SUM(p.stat = 'PB') AS passed_balls
    FROM credits p
    JOIN selected_games g ON g.id = p.game_id
    JOIN count c ON c.game_id = p.game_id AND c.seq = p.count_seq
    JOIN fielders e ON e.game_id = p.game_id AND e.position = p.position
        AND (p.fielder_id IS NULL OR e.player_id = p.fielder_id)
        AND e.team_id = CASE c.inning_tb WHEN 'Top' THEN g.home_team_id ELSE g.away_team_id END
        AND e.start_count_seq <= p.count_seq
        AND (COALESCE(e.end_count_seq, 0) = 0 OR e.end_count_seq >= p.count_seq)
    GROUP BY e.game_id, e.player_id, e.position
)
SELECT a.game_id, a.player_id, a.position,
       COALESCE(s.putouts, 0), COALESCE(s.assists, 0), COALESCE(s.errors, 0),
       COALESCE(s.double_plays, 0), COALESCE(s.passed_balls, 0)
FROM appearances a
LEFT JOIN totals s ON s.game_id = a.game_id AND s.player_id = a.player_id AND s.position = a.position"#,
        games = games,
        error_credits = error_credits,
        error_assists = error_assists,
        has_passed_ball = has_passed_ball,
    ))
}

pub(super) fn fill(conn: &Connection, game: Option<u32>) -> Result<()> {
    // The fielding-credit columns are always present in a real game database.
    // Skip minimal or legacy schemas that predate the full fielding table.
    if !super::fielding_scoring::has_column(conn, "player_game_fielding", "catch_fielder_position")? {
        return Ok(());
    }
    conn.execute(&fill_sql(conn, game)?, [game])?;
    Ok(())
}

fn totals(conn: &Connection, player: Option<i64>) -> Result<()> {
    let filter = if player.is_some() { "player_id=?1" } else { "?1 IS NULL" };
    conn.execute(
        &format!("DELETE FROM fielding_stat_totals WHERE {filter}"),
        [player],
    )?;
    conn.execute(
        &format!(
            "INSERT INTO fielding_stat_totals(player_id,games,positions,putouts,assists,errors,double_plays,passed_balls)
             SELECT player_id,COUNT(DISTINCT game_id),COALESCE(GROUP_CONCAT(DISTINCT position),''),
                    SUM(putouts),SUM(assists),SUM(errors),SUM(double_plays),SUM(passed_balls)
             FROM game_fielding_stat_cache WHERE {filter} GROUP BY player_id"
        ),
        [player],
    )?;
    Ok(())
}

fn affected(conn: &Connection, game: u32) -> Result<Vec<i64>> {
    Ok(conn
        .prepare("SELECT player_id FROM game_fielding_stat_cache WHERE game_id=?1")?
        .query_map([game], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

// One appearance per player even if the player switched positions.
// Only append position codes absent from the existing comma-delimited set.
fn append_totals(conn: &Connection, game: u32) -> Result<()> {
    conn.execute(
        "INSERT INTO fielding_stat_totals
            (player_id,games,positions,putouts,assists,errors,double_plays,passed_balls)
         SELECT c.player_id,1,
                COALESCE(GROUP_CONCAT(CASE WHEN
                    instr(',' || COALESCE(t.positions,'') || ',', ',' || c.position || ',') = 0
                    THEN c.position END),''),
                SUM(c.putouts),SUM(c.assists),SUM(c.errors),SUM(c.double_plays),SUM(c.passed_balls)
         FROM game_fielding_stat_cache c
         LEFT JOIN fielding_stat_totals t ON t.player_id=c.player_id
         WHERE c.game_id=?1 GROUP BY c.player_id
         ON CONFLICT(player_id) DO UPDATE SET
            games=games+1,
            positions=CASE WHEN excluded.positions='' THEN positions
                           WHEN positions='' THEN excluded.positions
                           ELSE positions || ',' || excluded.positions END,
            putouts=putouts+excluded.putouts, assists=assists+excluded.assists,
            errors=errors+excluded.errors, double_plays=double_plays+excluded.double_plays,
            passed_balls=passed_balls+excluded.passed_balls",
        [game],
    )?;
    Ok(())
}

pub(super) fn refresh_game(conn: &Connection, game: u32) -> Result<()> {
    let mut players = affected(conn, game)?;
    if players.is_empty() {
        fill(conn, Some(game))?;
        return append_totals(conn, game);
    }
    conn.execute("DELETE FROM game_fielding_stat_cache WHERE game_id=?1", [game])?;
    fill(conn, Some(game))?;
    players.extend(affected(conn, game)?);
    players.sort_unstable();
    players.dedup();
    for player in players {
        totals(conn, Some(player))?;
    }
    Ok(())
}

pub(super) fn rebuild(conn: &Connection) -> Result<()> {
    clear(conn)?;
    fill(conn, None)?;
    totals(conn, None)
}

pub(super) fn clear(conn: &Connection) -> Result<()> {
    conn.execute_batch("DELETE FROM game_fielding_stat_cache; DELETE FROM fielding_stat_totals;")?;
    Ok(())
}

#[test]
fn incremental_totals_count_one_game_and_keep_distinct_position_codes() -> Result<()> {
    let conn = Connection::open_in_memory()?;
    conn.execute_batch(include_str!("../../migrations/upgrades/add_stat_cache.sql"))?;
    conn.execute_batch(
        "INSERT INTO game_fielding_stat_cache VALUES
         (1,7,'CF',2,1,0,0,0),(2,7,'C',3,0,1,1,1),(2,7,'CF',1,1,0,0,0),
         (3,7,'C',2,1,0,1,0),(3,8,'P',0,0,0,0,0);",
    )?;
    for game in 1..=3 {
        append_totals(&conn, game)?;
    }
    let read = || {
        conn.query_row(
            "SELECT games,positions,putouts,assists,errors,double_plays,passed_balls
             FROM fielding_stat_totals WHERE player_id=7",
            [],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?, r.get::<_, i64>(4)?, r.get::<_, i64>(5)?, r.get::<_, i64>(6)?)),
        )
    };
    let result = read()?;
    assert_eq!(result, (3, "CF,C".into(), 8, 3, 1, 2, 1));
    totals(&conn, None)?;
    assert_eq!(result, read()?);
    Ok(())
}
