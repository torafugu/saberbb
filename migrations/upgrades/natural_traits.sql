ALTER TABLE player_info ADD COLUMN natural_traits TEXT CHECK (json_valid(natural_traits) OR natural_traits IS NULL);
