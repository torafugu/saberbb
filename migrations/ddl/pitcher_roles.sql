CREATE TABLE IF NOT EXISTS pitcher_roles (
    team_id INTEGER NOT NULL,
    manager_id INTEGER NOT NULL,
    player_id INTEGER NOT NULL,
    role TEXT NOT NULL CHECK(role IN ('Starter','Long','Middle','Setup','Closer','MopUp')),
    PRIMARY KEY(team_id, manager_id, player_id)
);
