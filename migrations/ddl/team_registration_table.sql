CREATE TABLE IF NOT EXISTS team_registration (
    team_id INTEGER NOT NULL,
    player_id INTEGER NOT NULL,
    active INTEGER NOT NULL CHECK (active IN (0,1)),
    eligible_on TEXT,
    PRIMARY KEY (team_id, player_id),
    CHECK (active = 0 OR eligible_on IS NULL)
);

-- Full setup recreates player_info and may reuse the old player IDs.
DELETE FROM team_registration WHERE NOT EXISTS (
    SELECT 1 FROM player_info p
    WHERE p.id = team_registration.player_id AND p.team_id = team_registration.team_id
);
