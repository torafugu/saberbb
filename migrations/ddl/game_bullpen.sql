CREATE TABLE IF NOT EXISTS game_bullpen (
    game_id INTEGER NOT NULL,
    team_id INTEGER NOT NULL,
    manager_id INTEGER NOT NULL,
    player_id INTEGER NOT NULL,
    role TEXT NOT NULL,
    warmup INTEGER NOT NULL,
    slow_share REAL NOT NULL,
    reference_pitches REAL NOT NULL,
    entering REAL NOT NULL,
    streak INTEGER NOT NULL,
    PRIMARY KEY(game_id,player_id)
);
CREATE INDEX IF NOT EXISTS bullpen_player ON game_bullpen(player_id,game_id);
