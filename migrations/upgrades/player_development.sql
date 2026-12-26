CREATE TABLE IF NOT EXISTS player_development (
 player_id INTEGER PRIMARY KEY REFERENCES player_info(id) ON DELETE CASCADE,
 season INTEGER NOT NULL,
 profile TEXT NOT NULL,
 origin TEXT NOT NULL,
 draft_pick INTEGER
);
CREATE TABLE IF NOT EXISTS player_ability_history (
 player_id INTEGER NOT NULL REFERENCES player_info(id) ON DELETE CASCADE,
 season INTEGER NOT NULL,
 attribute TEXT NOT NULL,
 value REAL NOT NULL,
 potential REAL NOT NULL,
 PRIMARY KEY(player_id,season,attribute)
);

CREATE TABLE IF NOT EXISTS founding_ability_sample (
 season INTEGER NOT NULL,
 selected INTEGER NOT NULL,
 ratings TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS player_learning_history (
 player_id INTEGER NOT NULL REFERENCES player_info(id) ON DELETE CASCADE,
 season INTEGER NOT NULL,
 gaps TEXT NOT NULL,
 PRIMARY KEY(player_id, season)
);

-- Season in which the change first affects the roster.
CREATE TABLE IF NOT EXISTS player_development_event (
 player_id INTEGER NOT NULL REFERENCES player_info(id) ON DELETE CASCADE,
 season INTEGER NOT NULL,
 event TEXT NOT NULL,
 PRIMARY KEY(player_id,season,event)
);
