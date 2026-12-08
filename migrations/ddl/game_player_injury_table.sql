CREATE TABLE IF NOT EXISTS game_player_injury (
    game_id INTEGER NOT NULL,
    player_id INTEGER NOT NULL,
    region TEXT NOT NULL,
    severity TEXT NOT NULL,
    injured_on TEXT NOT NULL,
    eligible_on TEXT NOT NULL CHECK (eligible_on > injured_on),
    PRIMARY KEY (game_id, player_id)
);

CREATE INDEX IF NOT EXISTS game_player_injury_eligibility
    ON game_player_injury (eligible_on, player_id);
