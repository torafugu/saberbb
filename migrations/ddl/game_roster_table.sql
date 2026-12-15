DROP TABLE IF EXISTS game_roster;
CREATE TABLE game_roster (
    game_id INTEGER NOT NULL,
    team_id INTEGER NOT NULL,
    player_id INTEGER NOT NULL,
    position TEXT NOT NULL,
    PRIMARY KEY (game_id, player_id)
);
