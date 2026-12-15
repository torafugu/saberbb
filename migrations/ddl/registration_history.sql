CREATE TABLE IF NOT EXISTS registration_history (
    id INTEGER PRIMARY KEY,
    moved_on TEXT NOT NULL,
    game_id INTEGER,
    team_id INTEGER NOT NULL,
    player_id INTEGER NOT NULL,
    active INTEGER NOT NULL CHECK (active IN (0, 1)),
    eligible_on TEXT,
    reason TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS registration_history_team_date
    ON registration_history(team_id, moved_on);
