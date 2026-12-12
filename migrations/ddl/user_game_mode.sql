-- An empty table means administrator mode. A manager always has a team.
CREATE TABLE IF NOT EXISTS user_game_mode (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    team_id INTEGER NOT NULL
);

-- A full setup recreates the team table before seeding new teams.
DELETE FROM user_game_mode WHERE NOT EXISTS (SELECT 1 FROM team WHERE id = user_game_mode.team_id);

-- League setup may reuse IDs. SQLite foreign key enforcement varies by connection.
CREATE TRIGGER IF NOT EXISTS clear_mode_on_team_delete
AFTER DELETE ON team
BEGIN
    DELETE FROM user_game_mode WHERE team_id = OLD.id;
END;

CREATE TRIGGER IF NOT EXISTS clear_mode_on_league_delete
AFTER DELETE ON league
BEGIN
    DELETE FROM user_game_mode WHERE team_id IN (SELECT id FROM team WHERE league_id = OLD.id);
END;
