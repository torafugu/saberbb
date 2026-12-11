DROP TABLE IF EXISTS player_info;

CREATE TABLE player_info (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    team_id INTEGER NOT NULL,
    first_name TEXT NOT NULL,
    last_name TEXT NOT NULL,
    birth_date TEXT NOT NULL,
    height_cm INTEGER NOT NULL,
    weight_kg INTEGER NOT NULL,
    birthplace TEXT NOT NULL,
    uniform_number INTEGER NOT NULL,
    base_recovery REAL NOT NULL DEFAULT 1.0 CHECK (base_recovery BETWEEN 0.5 AND 1.5)
);