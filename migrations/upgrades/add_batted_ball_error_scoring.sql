ALTER TABLE player_game_batting ADD COLUMN fielding_misplays TEXT CHECK (json_valid(fielding_misplays) OR fielding_misplays IS NULL);
