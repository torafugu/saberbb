DROP TABLE IF EXISTS stadium;

CREATE TABLE stadium (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    home_team_id INTEGER,
    is_dome INTEGER NOT NULL DEFAULT 0,
    foul_pole_distance REAL NOT NULL,
    center_fence_distance REAL NOT NULL,
    fence_line TEXT,
    fence_height REAL NOT NULL
);
