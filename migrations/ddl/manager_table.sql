DROP TABLE IF EXISTS manager;
CREATE TABLE manager (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    batting_policy TEXT NOT NULL,
    lineup_strategy TEXT,
    steal_policy TEXT,
    pitchout_policy TEXT,
    extra_base_policy TEXT
);
