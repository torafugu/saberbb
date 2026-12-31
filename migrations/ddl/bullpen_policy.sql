CREATE TABLE IF NOT EXISTS bullpen_policy (
    team_id INTEGER NOT NULL,
    manager_id INTEGER NOT NULL,
    policy TEXT NOT NULL CHECK(policy IN ('WinNow','Balanced','Protect')),
    parameters TEXT,
    PRIMARY KEY(team_id,manager_id)
);
