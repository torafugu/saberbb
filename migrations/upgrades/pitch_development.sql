-- Only pitches cleared for games appear in pitch_skill.
CREATE TABLE IF NOT EXISTS pitch_development (
    player_id INTEGER NOT NULL,
    pitch_type TEXT NOT NULL,
    mastery REAL NOT NULL CHECK (mastery BETWEEN 0 AND potential),
    potential REAL NOT NULL CHECK (potential BETWEEN 0 AND 100),
    base_control REAL NOT NULL,
    base_usage REAL NOT NULL,
    learned INTEGER NOT NULL,
    PRIMARY KEY (player_id, pitch_type)
);

-- Performance in the completed season and the resulting offseason change.
CREATE TABLE IF NOT EXISTS pitch_development_history (
    player_id INTEGER NOT NULL,
    pitch_type TEXT NOT NULL,
    season INTEGER NOT NULL,
    mastery_before REAL NOT NULL,
    mastery_after REAL NOT NULL,
    pitches INTEGER NOT NULL,
    hit_by_pitch INTEGER NOT NULL,
    swinging_strikes INTEGER NOT NULL,
    home_runs INTEGER NOT NULL,
    mean_squared_miss_zone REAL,
    PRIMARY KEY (player_id, pitch_type, season)
);
