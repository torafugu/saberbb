use rusqlite::Connection;

pub(super) fn has_column(conn: &Connection, table: &str, column: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name=?2)",
        [table, column],
        |row| row.get(0),
    )
}

pub(super) fn ensure_schema(conn: &Connection) -> rusqlite::Result<()> {
    if !has_column(conn, "player_game_batting", "fielding_misplays")? {
        conn.execute_batch(include_str!(
            "../../migrations/upgrades/add_batted_ball_error_scoring.sql"
        ))?;
    }
    Ok(())
}

/// The predicate scopes both sources by game using the local alias `f`.
pub(super) fn error_credits_sql(conn: &Connection, games: &str) -> rusqlite::Result<String> {
    let has_misplays = has_column(conn, "player_game_batting", "fielding_misplays")?;
    let legacy_position = match (
        has_column(
            conn,
            "player_game_fielding",
            "interception_fielder_position",
        )?,
        has_column(conn, "player_game_fielding", "catch_fielder_position")?,
    ) {
        (true, true) => "COALESCE(f.interception_fielder_position, f.catch_fielder_position)",
        (true, false) => "f.interception_fielder_position",
        (false, true) => "f.catch_fielder_position",
        (false, false) => "NULL",
    };
    let mut sources = Vec::new();
    if has_column(conn, "player_game_fielding", "error_type")? {
        let legacy_only = if has_misplays {
            "AND NOT EXISTS (
                SELECT 1 FROM player_game_batting b WHERE b.game_id=f.game_id
                    AND b.count_seq=f.count_seq AND b.fielding_misplays IS NOT NULL
            )"
        } else {
            ""
        };
        sources.push(format!(
            "SELECT f.game_id, f.count_seq, NULL AS fielder_id, {legacy_position} AS position,
                    0 AS runs_scored_on_error
             FROM player_game_fielding f
             WHERE ({games}) AND f.error_type NOT IN ('','None') {legacy_only}"
        ));
    }
    if has_misplays {
        sources.push(format!(
            "SELECT f.game_id, f.count_seq, json_extract(m.value, '$.fielder_id') AS fielder_id,
                    json_extract(m.value, '$.position') AS position,
                    COALESCE(json_extract(m.value, '$.error.runs_scored_on_error'), 0) AS runs_scored_on_error
             FROM player_game_batting f JOIN json_each(f.fielding_misplays) m
             WHERE ({games}) AND json_type(m.value, '$.error') = 'object'"
        ));
    }
    if has_column(conn, "player_game_fielding", "play_type")?
        && has_column(conn, "player_game_fielding", "catch_fielder_id")?
        && has_column(conn, "player_game_running", "runs_scored")?
    {
        sources.push(format!(
            "SELECT f.game_id,f.count_seq,f.catch_fielder_id AS fielder_id,'P' AS position,
                    r.runs_scored AS runs_scored_on_error
             FROM player_game_fielding f JOIN player_game_running r
               ON r.game_id=f.game_id AND r.count_seq=f.count_seq AND r.seq=f.seq
             WHERE ({games}) AND f.play_type='Pickoff' AND r.event='PickoffError'"
        ));
    }
    if sources.is_empty() {
        return Ok(
            "SELECT NULL AS game_id, NULL AS count_seq, NULL AS fielder_id,
                          NULL AS position, 0 AS runs_scored_on_error WHERE 0"
                .to_owned(),
        );
    }
    Ok(sources.join(" UNION ALL "))
}

pub(super) fn error_assists_sql(conn: &Connection, games: &str) -> rusqlite::Result<String> {
    if !has_column(conn, "player_game_batting", "fielding_misplays")? {
        return Ok(
            "SELECT NULL AS game_id, NULL AS count_seq, NULL AS position,
                          NULL AS fielder_id WHERE 0"
                .to_owned(),
        );
    }
    Ok(format!(
        "SELECT f.game_id, f.count_seq, json_extract(a.value, '$.position') AS position,
                json_extract(a.value, '$.fielder_id') AS fielder_id
         FROM player_game_batting f JOIN json_each(f.fielding_misplays) m
         JOIN json_each(m.value, '$.error.assists') a
         WHERE ({games})"
    ))
}
