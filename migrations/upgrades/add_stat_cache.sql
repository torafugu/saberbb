-- Additive, derived data only. First use backfills existing pitch logs once.
CREATE TABLE IF NOT EXISTS stat_cache_state (
    id INTEGER PRIMARY KEY CHECK(id=1), version INTEGER NOT NULL, ready INTEGER NOT NULL
);
INSERT OR IGNORE INTO stat_cache_state VALUES(1,6,0);
CREATE TABLE IF NOT EXISTS game_batting_stat_cache (
    game_id INTEGER NOT NULL, player_id INTEGER NOT NULL,
    ab INTEGER NOT NULL, single INTEGER NOT NULL, double INTEGER NOT NULL,
    triple INTEGER NOT NULL, homerun INTEGER NOT NULL, rbi INTEGER NOT NULL,
    games INTEGER NOT NULL DEFAULT 0, pa INTEGER NOT NULL DEFAULT 0, runs INTEGER NOT NULL DEFAULT 0,
    so INTEGER NOT NULL DEFAULT 0, bb INTEGER NOT NULL DEFAULT 0, hbp INTEGER NOT NULL DEFAULT 0,
    sf INTEGER NOT NULL DEFAULT 0, sb INTEGER NOT NULL DEFAULT 0, cs INTEGER NOT NULL DEFAULT 0,
    sh INTEGER NOT NULL DEFAULT 0, gidp INTEGER NOT NULL DEFAULT 0, risp_hits INTEGER NOT NULL DEFAULT 0, risp_ab INTEGER NOT NULL DEFAULT 0,
    errors INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(game_id,player_id)
);
CREATE INDEX IF NOT EXISTS batting_stat_cache_player ON game_batting_stat_cache(player_id);
CREATE TABLE IF NOT EXISTS game_pitching_stat_cache (
    game_id INTEGER NOT NULL, player_id INTEGER NOT NULL,
    games INTEGER NOT NULL, outs INTEGER NOT NULL, runs INTEGER NOT NULL,
    wins INTEGER NOT NULL, losses INTEGER NOT NULL, saves INTEGER NOT NULL, holds INTEGER NOT NULL,
    so INTEGER NOT NULL, bb INTEGER NOT NULL,
    starts INTEGER NOT NULL, complete_games INTEGER NOT NULL, shutouts INTEGER NOT NULL,
    quality_starts INTEGER NOT NULL, uncertain_starts INTEGER NOT NULL, relief_wins INTEGER NOT NULL,
    hits INTEGER NOT NULL, home_runs INTEGER NOT NULL, hbp INTEGER NOT NULL, wild_pitches INTEGER NOT NULL,
    balks INTEGER NOT NULL DEFAULT 0,
    earned_runs INTEGER NOT NULL, unclassified_runs INTEGER NOT NULL, at_bats INTEGER NOT NULL,
    faced INTEGER NOT NULL DEFAULT 0, finishes INTEGER NOT NULL DEFAULT 0,
    no_walks INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(game_id,player_id)
);
CREATE INDEX IF NOT EXISTS pitching_stat_cache_player ON game_pitching_stat_cache(player_id);

CREATE TABLE IF NOT EXISTS batting_stat_totals (
    player_id INTEGER PRIMARY KEY, ab INTEGER NOT NULL, single INTEGER NOT NULL,
    double INTEGER NOT NULL, triple INTEGER NOT NULL, homerun INTEGER NOT NULL, rbi INTEGER NOT NULL,
    games INTEGER NOT NULL DEFAULT 0, pa INTEGER NOT NULL DEFAULT 0, runs INTEGER NOT NULL DEFAULT 0,
    so INTEGER NOT NULL DEFAULT 0, bb INTEGER NOT NULL DEFAULT 0, hbp INTEGER NOT NULL DEFAULT 0,
    sf INTEGER NOT NULL DEFAULT 0, sb INTEGER NOT NULL DEFAULT 0, cs INTEGER NOT NULL DEFAULT 0,
    sh INTEGER NOT NULL DEFAULT 0, gidp INTEGER NOT NULL DEFAULT 0, risp_hits INTEGER NOT NULL DEFAULT 0, risp_ab INTEGER NOT NULL DEFAULT 0,
    errors INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS pitching_stat_totals (
    player_id INTEGER PRIMARY KEY, games INTEGER NOT NULL, outs INTEGER NOT NULL, runs INTEGER NOT NULL,
    wins INTEGER NOT NULL, losses INTEGER NOT NULL, saves INTEGER NOT NULL, holds INTEGER NOT NULL,
    so INTEGER NOT NULL, bb INTEGER NOT NULL,
    starts INTEGER NOT NULL, complete_games INTEGER NOT NULL, shutouts INTEGER NOT NULL,
    quality_starts INTEGER NOT NULL, uncertain_starts INTEGER NOT NULL, relief_wins INTEGER NOT NULL,
    hits INTEGER NOT NULL, home_runs INTEGER NOT NULL, hbp INTEGER NOT NULL, wild_pitches INTEGER NOT NULL,
    balks INTEGER NOT NULL DEFAULT 0,
    earned_runs INTEGER NOT NULL, unclassified_runs INTEGER NOT NULL, at_bats INTEGER NOT NULL
);

-- Fielding counts are keyed by position so the position filter can scope a single
-- position; games and the position list are re-derived per player on read.
CREATE TABLE IF NOT EXISTS game_fielding_stat_cache (
    game_id INTEGER NOT NULL, player_id INTEGER NOT NULL, position TEXT NOT NULL,
    putouts INTEGER NOT NULL DEFAULT 0, assists INTEGER NOT NULL DEFAULT 0,
    errors INTEGER NOT NULL DEFAULT 0, double_plays INTEGER NOT NULL DEFAULT 0,
    passed_balls INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(game_id, player_id, position)
);
CREATE INDEX IF NOT EXISTS fielding_stat_cache_player ON game_fielding_stat_cache(player_id);
CREATE INDEX IF NOT EXISTS fielding_stat_cache_game ON game_fielding_stat_cache(game_id);
CREATE TABLE IF NOT EXISTS fielding_stat_totals (
    player_id INTEGER PRIMARY KEY,
    games INTEGER NOT NULL DEFAULT 0,
    positions TEXT NOT NULL DEFAULT '',
    putouts INTEGER NOT NULL DEFAULT 0, assists INTEGER NOT NULL DEFAULT 0,
    errors INTEGER NOT NULL DEFAULT 0, double_plays INTEGER NOT NULL DEFAULT 0,
    passed_balls INTEGER NOT NULL DEFAULT 0
);
