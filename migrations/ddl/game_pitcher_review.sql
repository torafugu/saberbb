CREATE TABLE IF NOT EXISTS game_pitcher_review (
    game_id INTEGER NOT NULL,
    team_id INTEGER NOT NULL,
    details TEXT NOT NULL,
    PRIMARY KEY (game_id, team_id)
);
