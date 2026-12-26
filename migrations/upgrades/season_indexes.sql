CREATE INDEX IF NOT EXISTS game_season_date ON game(season, actual_date);
CREATE INDEX IF NOT EXISTS game_pending_round ON game(season, round_seq)
    WHERE actual_date IS NULL AND weather IS NOT 'Rain';
CREATE INDEX IF NOT EXISTS game_actual_date_seq ON game(actual_date, seq);
