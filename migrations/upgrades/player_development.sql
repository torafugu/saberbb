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
