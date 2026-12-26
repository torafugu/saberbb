DROP TABLE IF EXISTS game;

CREATE TABLE game (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    season INTEGER,
    round_seq INTEGER,
    seq INTEGER,
    planned_date TEXT NOT NULL,
    actual_date TEXT,
    weather TEXT CHECK (weather IN ('Sunny','Cloudy','Rain','Indoor')),
    makeup_for INTEGER,
    away_team_id INTEGER NOT NULL,
    home_team_id INTEGER NOT NULL,
    stadium_id INTEGER NOT NULL DEFAULT 1,
    game_type TEXT NOT NULL,
    away_points INTEGER,
    home_points INTEGER,
    slot_pitching_baseline INTEGER NOT NULL DEFAULT 0
);
CREATE UNIQUE INDEX game_makeup_for ON game(makeup_for) WHERE makeup_for IS NOT NULL;
CREATE INDEX IF NOT EXISTS game_season_date ON game(season, actual_date);
CREATE INDEX IF NOT EXISTS game_pending_round ON game(season, round_seq)
    WHERE actual_date IS NULL AND weather IS NOT 'Rain';
CREATE INDEX IF NOT EXISTS game_actual_date_seq ON game(actual_date, seq);
