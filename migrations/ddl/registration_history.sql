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

CREATE TABLE IF NOT EXISTS registration_decision (
    history_id INTEGER PRIMARY KEY REFERENCES registration_history(id) ON DELETE CASCADE,
    detail TEXT NOT NULL
);
-- Setup also clears history on connections with foreign keys disabled.
CREATE TRIGGER IF NOT EXISTS clear_registration_decision AFTER DELETE ON registration_history
BEGIN
    DELETE FROM registration_decision WHERE history_id=OLD.id;
END;
