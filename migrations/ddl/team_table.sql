DROP TABLE IF EXISTS team;

CREATE TABLE team (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    league_id INTEGER NOT NULL,
    name TEXT NOT NULL,
    home_city TEXT,
    UNIQUE(league_id, name)
);