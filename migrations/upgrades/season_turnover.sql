CREATE TABLE IF NOT EXISTS season_turnover (
    season INTEGER NOT NULL,
    team_id INTEGER NOT NULL,
    outgoing INTEGER PRIMARY KEY REFERENCES player_info(id) ON DELETE CASCADE,
    incoming INTEGER NOT NULL UNIQUE REFERENCES player_info(id) ON DELETE CASCADE,
    reason TEXT NOT NULL CHECK(reason IN ('retirement','voluntary','release')),
    age INTEGER NOT NULL,
    usage REAL NOT NULL,
    ability REAL NOT NULL,
    decline REAL NOT NULL,
    permanent REAL NOT NULL,
    injury_days REAL NOT NULL
);
CREATE INDEX IF NOT EXISTS turnover_season ON season_turnover(season, team_id);
-- A completed offseason with zero changes is different from one not yet processed.
CREATE TABLE IF NOT EXISTS season_turnover_review (
    season INTEGER PRIMARY KEY
);
