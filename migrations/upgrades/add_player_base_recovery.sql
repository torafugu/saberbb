ALTER TABLE player_info ADD COLUMN base_recovery REAL NOT NULL DEFAULT 1.0
    CHECK (base_recovery BETWEEN 0.5 AND 1.5);
