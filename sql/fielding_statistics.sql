WITH selected_games AS MATERIALIZED (
    SELECT id, home_team_id, away_team_id
    FROM game
    WHERE actual_date <> '1900-01-01'
      AND (:season = 0 OR season = :season)
), fielders AS MATERIALIZED (
    SELECT e.game_id, e.player_id, p.team_id, e.position, e.start_count_seq, e.end_count_seq
    FROM selected_games g
    JOIN player_game_entry e ON e.game_id = g.id
    JOIN player_info p ON p.id = e.player_id AND p.team_id IN (g.home_team_id, g.away_team_id)
    JOIN team t ON t.id = p.team_id
    WHERE e.position IN ('P','C','FB','SB','TB','SS','LF','CF','RF')
      AND (:league = 0 OR t.league_id = :league)
      AND (:team = 0 OR p.team_id = :team)
      AND (:position IS NULL OR e.position = :position)
), defensive_halves AS (
    SELECT c.game_id, CASE c.inning_tb WHEN 'Top' THEN g.home_team_id ELSE g.away_team_id END AS team_id,
           MIN(c.seq) AS first_count, MAX(c.seq) AS last_count
    FROM selected_games g
    JOIN count c ON c.game_id = g.id
    GROUP BY c.game_id, c.inning_seq, c.inning_tb
), appearances AS (
    SELECT e.player_id, e.team_id, COUNT(DISTINCT e.game_id) AS games,
           GROUP_CONCAT(DISTINCT e.position) AS positions
    FROM defensive_halves h
    JOIN fielders e ON e.game_id = h.game_id AND e.team_id = h.team_id
    WHERE e.start_count_seq <= h.last_count
      AND (COALESCE(e.end_count_seq, 0) = 0 OR e.end_count_seq >= h.first_count)
    GROUP BY e.player_id, e.team_id
), out_legs AS MATERIALIZED (
    SELECT b.game_id, b.count_seq, 'C' AS putout, NULL AS thrower, NULL AS cutoff
    FROM selected_games g
    JOIN player_game_batting b ON b.game_id = g.id AND b.result = 'Strikeout'
    UNION ALL
    SELECT f.game_id, f.count_seq, f.catch_fielder_position, NULL, NULL
    FROM selected_games g
    JOIN player_game_fielding f ON f.game_id = g.id AND f.play_type = 'CatchPlay'
    UNION ALL
    -- The running sequence can start with a steal. Match the event type to its fielding leg.
    SELECT r.game_id, r.count_seq, f.final_fielder_position,
           CASE WHEN r.event = 'BaseSteal' THEN 'C' ELSE f.catch_fielder_position END,
           f.cutoff_fielder_position
    FROM selected_games g
    JOIN player_game_running r ON r.game_id = g.id AND r.ruling = 'Out'
    LEFT JOIN player_game_fielding f ON f.game_id = r.game_id AND f.count_seq = r.count_seq
        AND f.seq = CASE r.event WHEN 'DoublePlay' THEN 2 WHEN 'BaseSteal' THEN 0 ELSE 1 END
    WHERE r.event IN ('GrounderPlay', 'DoublePlay', 'TagUp', 'BaseSteal')
), out_credits AS MATERIALIZED (
    SELECT game_id, count_seq, putout AS position, 'PO' AS stat
    FROM out_legs WHERE putout IS NOT NULL
    UNION ALL
    SELECT game_id, count_seq, thrower, 'A'
    FROM out_legs WHERE thrower IS NOT NULL AND thrower IS NOT putout
    UNION ALL
    SELECT game_id, count_seq, cutoff, 'A'
    FROM out_legs WHERE cutoff IS NOT NULL AND cutoff IS NOT putout AND cutoff IS NOT thrower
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
    SELECT a.game_id, a.count_seq, a.position, 'A', a.fielder_id FROM ({receiving_assists}) a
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
    SELECT e.player_id, e.team_id,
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
    GROUP BY e.player_id, e.team_id
)
SELECT a.player_id, p.first_name, p.last_name, t.name, a.games,
       COALESCE(s.putouts, 0), COALESCE(s.assists, 0), COALESCE(s.errors, 0),
       COALESCE(s.double_plays, 0), COALESCE(s.passed_balls, 0), a.positions
FROM appearances a
JOIN player_info p ON p.id = a.player_id
JOIN team t ON t.id = a.team_id
LEFT JOIN totals s ON s.player_id = a.player_id AND s.team_id = a.team_id
ORDER BY a.player_id, a.team_id
