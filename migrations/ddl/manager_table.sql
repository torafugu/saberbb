DROP TABLE IF EXISTS manager;
CREATE TABLE manager (
    id INTEGER PRIMARY KEY,
    player_info_id INTEGER NOT NULL UNIQUE REFERENCES player_info(id),
    batting_policy TEXT NOT NULL,
    lineup_strategy TEXT,
    steal_policy TEXT,
    pitchout_policy TEXT,
    extra_base_policy TEXT,
    hit_and_run_policy TEXT
);
