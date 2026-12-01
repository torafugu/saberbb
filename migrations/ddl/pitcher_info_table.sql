DROP TABLE IF EXISTS pitcher_info;

CREATE TABLE pitcher_info(
    player_id INTEGER PRIMARY KEY,
    height REAL NOT NULL,
    extension REAL NOT NULL,
    throw_side TEXT NOT NULL,
    arm_slot TEXT NOT NULL,
    pitcher_style TEXT NOT NULL,
    pitcher_character TEXT NOT NULL,
    velocity REAL NOT NULL,
    spin_rate REAL NOT NULL,
    control REAL NOT NULL,
    stamina REAL NOT NULL,
    injury_proneness REAL NOT NULL,
    clutch REAL NOT NULL,
    hpp REAL NOT NULL,
    platoon_splitting REAL NOT NULL,
    delivery_motion_time REAL NOT NULL,
    set_position_stability REAL NOT NULL DEFAULT 0 CHECK (set_position_stability BETWEEN -2 AND 2),
    consistency REAL NOT NULL
);
