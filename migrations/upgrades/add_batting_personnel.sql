-- Idempotent, non-destructive. Existing people and assignments are retained.
BEGIN TRANSACTION;
CREATE TABLE IF NOT EXISTS player_batting_character (
    player_id INTEGER PRIMARY KEY REFERENCES player_info(id),
    character_json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS manager (
    id INTEGER PRIMARY KEY,
    player_info_id INTEGER NOT NULL UNIQUE REFERENCES player_info(id),
    batting_policy TEXT NOT NULL,
    lineup_strategy TEXT,
    steal_policy TEXT,
    pitchout_policy TEXT,
    extra_base_policy TEXT,
    hit_and_run_policy TEXT
);
CREATE TABLE IF NOT EXISTS team_manager (
    team_id INTEGER PRIMARY KEY REFERENCES team(id),
    manager_id INTEGER NOT NULL UNIQUE REFERENCES manager(id)
);
COMMIT;
