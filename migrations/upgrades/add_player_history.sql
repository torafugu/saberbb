-- Keep the team name as it was when the season was played.
CREATE TABLE IF NOT EXISTS season_team_names (
    season INTEGER NOT NULL, team_id INTEGER NOT NULL, name TEXT NOT NULL,
    PRIMARY KEY (season, team_id)
);

CREATE TABLE IF NOT EXISTS player_batting_history (
    player_id INTEGER NOT NULL, season INTEGER NOT NULL, team_id INTEGER NOT NULL,
    first_game TEXT NOT NULL,
    ab INTEGER NOT NULL,
    single INTEGER NOT NULL,
    double INTEGER NOT NULL,
    triple INTEGER NOT NULL,
    homerun INTEGER NOT NULL,
    rbi INTEGER NOT NULL,
    games INTEGER NOT NULL,
    pa INTEGER NOT NULL,
    runs INTEGER NOT NULL,
    so INTEGER NOT NULL,
    bb INTEGER NOT NULL,
    hbp INTEGER NOT NULL,
    sf INTEGER NOT NULL,
    sb INTEGER NOT NULL,
    cs INTEGER NOT NULL,
    gidp INTEGER NOT NULL,
    risp_hits INTEGER NOT NULL,
    risp_ab INTEGER NOT NULL,
    errors INTEGER NOT NULL,
    sh INTEGER NOT NULL,
    PRIMARY KEY (player_id, season, team_id)
);

CREATE TABLE IF NOT EXISTS player_pitching_history (
    player_id INTEGER NOT NULL, season INTEGER NOT NULL, team_id INTEGER NOT NULL,
    first_game TEXT NOT NULL,
    games INTEGER NOT NULL,
    outs INTEGER NOT NULL,
    runs INTEGER NOT NULL,
    wins INTEGER NOT NULL,
    losses INTEGER NOT NULL,
    saves INTEGER NOT NULL,
    holds INTEGER NOT NULL,
    so INTEGER NOT NULL,
    bb INTEGER NOT NULL,
    starts INTEGER NOT NULL,
    complete_games INTEGER NOT NULL,
    shutouts INTEGER NOT NULL,
    quality_starts INTEGER NOT NULL,
    uncertain_starts INTEGER NOT NULL,
    relief_wins INTEGER NOT NULL,
    hits INTEGER NOT NULL,
    home_runs INTEGER NOT NULL,
    hbp INTEGER NOT NULL,
    wild_pitches INTEGER NOT NULL,
    balks INTEGER NOT NULL,
    earned_runs INTEGER NOT NULL,
    unclassified_runs INTEGER NOT NULL,
    at_bats INTEGER NOT NULL,
    faced INTEGER NOT NULL,
    finishes INTEGER NOT NULL,
    no_walks INTEGER NOT NULL,
    PRIMARY KEY (player_id, season, team_id)
);
