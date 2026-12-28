# saberbb

`saberbb` is a Rust CLI baseball simulation and statistics app. It generates
players, schedules seasons, simulates games, stores results in SQLite, and provides a Dioxus desktop GUI for management, standings and game results.

## Features

- Generate simulated baseball players with batting, pitching, fielding, and
  running attributes
- Schedule seasons and process game rounds
- Persist players, schedules, games, counts, and player game stats in SQLite
- Manage seasons and view standings and processed games in the desktop GUI
- Step through individual game counts in the desktop replay
- Support English and Japanese UI text through Fluent locale files

## Requirements

- Rust toolchain with Cargo
- A SQLite database initialized with the project schema and seed data from
  [`migrations/`](migrations/)

The project uses Rust edition 2024. If your installed Rust version is old,
update it with `rustup update`.

## Quick Start

```sh
cargo build
cargo test
cargo run -- --help
```

With an initialized database, launch the desktop app from the project root:

```sh
cargo run --release --features desktop
```

For a fresh database or an intentional reset only, run:

```sh
cargo run -- --setup
```

This runs all `.sql` files in `migrations/ddl` followed by `migrations/dml`,
in filename order within each directory, then imports `migrations/data/first_names.csv`
and `migrations/data/last_names.csv` into their respective tables, preserving IDs
and all CSV fields. Both CSV files are required. Everything runs in a single
transaction; if a script or import fails, the changes are rolled back.
The scripts recreate tables and reset their
data, so use this command for a fresh database or an intentional reset. Setup
runs before any other options supplied in the same invocation.

For an existing database created before
`pitcher_character` was added, run
[`migrations/upgrades/add_pitcher_character.sql`](migrations/upgrades/add_pitcher_character.sql)
once instead of rebuilding the tables. This preserves existing pitchers and assigns
`Balanced` to them. Do not run this upgrade on a newly initialized database.

For databases created before `catcher_info` was added, run
[`migrations/upgrades/add_catcher_info.sql`](migrations/upgrades/add_catcher_info.sql)
once. It preserves catcher fielding data and initializes their calling style to
`Balanced`. New databases use `migrations/ddl/catcher_info_table.sql` instead.

Existing databases also need
[`migrations/upgrades/add_catcher_calling_style_weights.sql`](migrations/upgrades/add_catcher_calling_style_weights.sql)
once to configure randomized calling styles for newly generated catchers. New
databases receive these weights from `migrations/dml/item_weighted_sample.sql`.

For existing databases, run
[`migrations/upgrades/add_batting_contact_diagnostics.sql`](migrations/upgrades/add_batting_contact_diagnostics.sql)
once before saving new games. This preserves existing records; the new diagnostic
columns remain `NULL` for historical rows and takes. See
[`docs/batting_contact_diagnostics.md`](docs/batting_contact_diagnostics.md) for field definitions and analysis queries.

For existing databases, also run
[`migrations/upgrades/add_fielding_catch_diagnostics.sql`](migrations/upgrades/add_fielding_catch_diagnostics.sql)
once to enable fielding catch diagnostics. See
[`docs/fielding_catch_diagnostics.md`](docs/fielding_catch_diagnostics.md) for columns and single-pitch queries.

To record one diagnostic row per active fielder and fielded pitch, apply
[`migrations/upgrades/add_fielding_candidate_diagnostics.sql`](migrations/upgrades/add_fielding_candidate_diagnostics.sql).
This additive migration is repeatable. New databases also need
`migrations/ddl/player_game_fielding_candidate_table.sql`. See
[`docs/fielding_candidate_diagnostics.md`](docs/fielding_candidate_diagnostics.md)
for stage counts, maximum arrival margins, and analysis queries.

For the independent 10 ms airborne probe of all active fielders, apply
[`migrations/upgrades/add_fielding_air_probe.sql`](migrations/upgrades/add_fielding_air_probe.sql)
once after creating the candidate table. Historical probe columns remain `NULL`.
See [`docs/fielding_air_probe.md`](docs/fielding_air_probe.md) for interpretation and queries.

Typical simulation flow:

```sh
cargo run -- --generate 100
cargo run -- --schedule 1
cargo run -- --process 10
cargo run --release --features desktop
```

The default database file is created at the platform-specific config path for
`jp.cosmi.saberbb`. Override `database_path` in the generated config file if you
want to point the app at a different SQLite file.

## Development

Build:

```sh
cargo build
```

Run tests:

```sh
cargo test
```

Format code:

```sh
cargo fmt
```

## Usage

Show CLI help:

```sh
cargo run -- --help
```

Available commands:

```sh
cargo run -- --setup           # Recreate tables and load seed data
cargo run -- --generate 10     # Generate 10 players and fill vacant team manager positions
cargo run -- --schedule 1      # Schedule 1 season
cargo run -- --process 5       # Process 5 game rounds without detailed contact diagnostics
cargo run -- --analysis 5      # Process 5 game rounds with detailed contact diagnostics
cargo run -- --sampleyear      # Clear game data, reset to this year, schedule 1 season, analyze 40 rounds
cargo run -- --maintenance     # Run SQLite VACUUM and PRAGMA optimize
cargo run --release --features desktop  # Desktop management, results and statistics
```

`--process` and `--analysis` default to one round when the count is omitted.
`--sampleyear` uses the same analysis path as `--analysis`, recording contact states.
Ordinary processing skips both the detailed contact calculations and their persistence
in `player_game_contact_state`; existing records are retained. Explicit-seed diagnostic
runs continue to record contact states. Recording does not change game outcomes.

Run regular processing from Windows Command Prompt:

```cmd
set "SABERBB_DB=C:\path\to\saberbb.db"
cargo run --release -- --process 40
```

Automatic CLI and desktop rounds simulate independent fixtures with the same
season, date and sequence in parallel. Weather, makeups and database writes stay
in schedule order. Games sharing a team run sequentially, as do live manager rounds.
Management lets you choose Auto or up to half the team count (rounded down) in the Game progress
tab and when processing a new schedule. Both views save the same setting, which
also applies to CLI processing. Auto uses available CPU parallelism unless
`SABERBB_GAME_WORKERS` specifies a positive integer. With Auto selected,
to run one game at a time in Windows Command Prompt:

```cmd
set "SABERBB_GAME_WORKERS=1"
cargo run --release -- --process 5
```

Use `--process 5 --workers 3` to override the saved limit for one run.
Each round caps all settings at half the number of participating teams. A larger
saved preference is preserved for saves with more teams.
See [the performance guide](tools/diagnostics/season_perf.md) to compare limits
on disposable copies of one save.

With a fixed scheduled seed, worker count does not change the results. Pitcher
evaluation now excludes other clubs' simultaneous games from the league baseline.
This can change new simulations compared with older versions. Completed games
retain their original cutoff for replay.

Short flags are also available:

```sh
cargo run -- -g 10
cargo run -- -s 1
cargo run -- -p 5
cargo run -- -m
cargo run -- -n
```

## Configuration

Open **Management > Balance Settings** to edit gameplay parameters and click
**Save**. The settings are stored in the selected SQLite database. GUI and CLI
game processing use the saved values at the start of each round. Completed
games retain their results. Diagnostic replays use the saved settings where
they use the live game settings, and explicit diagnostic overrides still apply.

The first use of balance settings or game processing in an unconfigured
database imports any legacy `[simulation]` values from the application config.
Omitted values use the built-in defaults. After import, edit the database's
settings in Management. `SABERBB_DB` selects the database, so each database can
have its own settings. For example, set the same scheduled game seed and
different batter adaptation modes on separate pregame copies for a comparison.

**Position-player execution fatigue** is enabled by default. It uses the sum of
entering fatigue and work accumulated during the game. The penalty grows
linearly from 0.20 total fatigue to its maximum at 1.20. At maximum fatigue,
bat and throw speeds fall by 3%, and running speeds fall by 4%. Swing timing,
bat control, defensive reaction, catching, and catcher blocking also decline.
The switch in Management → Balance Settings leaves fatigue-based lineup and
substitution decisions active when execution penalties are disabled.

To compare two batters with the fatigue penalty on and off, point `SABERBB_DB`
at the season database. The schedule diagnostic runs both settings with each
listed seed:

```sh
cargo run --release --example offense_season_check -- --season 2026 --position-player-fatigue-batters 938 909 --seeds 7,42,20261108
```

The diagnostic replays completed regular-season games for the selected
batters' current teams. The report shows batting outcomes and both effective
and logged swing speeds by fatigue at the pitch. Each arm starts a game with the same pregame history from
the database. Replays use the current rosters and settings and do not save game
results or change the database settings.

To compare player form on and off for selected batters, point `SABERBB_DB`
at a preseason or completed season database:

```sh
cargo run --release --example offense_season_check -- --season 2026 --player-form-batters 909,938,1140 --seeds 7,42,20261108
```

Each arm uses the same game seeds and pregame history. In a preseason database,
this history starts empty for every replay. Replays skip injuries and do not
carry simulated results into later games. Both arms group games by the form
scheduled in the enabled arm. The report gives the share of measured fair
contacts in the same power window used by the batting ability diagnostics
(EV ≥40 m/s and VLA from 20° inclusive to 50° exclusive), the fraction of those
contacts that become home runs, and the home runs outside that window.

To compare catcher usage at 45% and 60% daily fatigue retention, use the
completed regular-season schedule:

```sh
cargo run --release --example offense_season_check -- --season 2026 --catcher-fatigue-recovery-comparison --seeds 7,42,20261108
```

Both arms enable fatigue penalties and carry their own simulated position-player
workload forward. The output reports catcher starts, defensive innings, longest
consecutive start streaks, and next-day start rates by the starting catcher's
prior pitch count. Use `SABERBB_DB` to select a source database. The comparison
reads from that database and writes the report to standard output.

To compare the standard, half, and quarter opening-lineup fatigue
deductions for catchers, keep daily retention at 45% and use:

```sh
cargo run --release --example offense_season_check -- --season 2026 --catcher-lineup-fatigue-comparison --seeds 7,42,20261108
```

Pass `--catcher-lineup-fatigue-scales 0.35,0.40` to compare those two
deduction multipliers at the same 45% retention.

The report groups next-day starts by the prior starting catcher's workload
(under 100, 100–129, 130–149, and 150 or more pitches). All arms use the same
in-game fatigue penalties and substitution rules.

The `player_info.base_recovery` rating measures innate position-player
recovery. A rating of 1.0 is neutral, and higher ratings recover faster.
Existing players use 1.0 by default. The live recovery model uses the current
roster age and a cumulative workload that halves every 28 days without play.
Older players and players with more accumulated work retain more fatigue.
Player creation automatically adds the column to older databases. The
catcher calibration diagnostic still uses uniform retention for its comparisons.

**Player injuries** are enabled for regular-season and postseason game
processing. Games can produce mild, moderate, or severe injuries by body
region. Pitcher risk uses `pitcher_info.injury_proneness` alongside workload.
Position-player risk uses recorded game workload and entering fatigue. Age and
`player_info.base_recovery` affect the number of calendar days until return.

Mild injuries allow normal lineup consideration with reduced abilities.
Moderate injuries allow return at 50% recovery and severe injuries at 80%.
Body-region-specific penalties fade through full recovery. If no eligible player
can fill a slot, an injured player closest to returning can fill the gap with
reduced abilities. Simultaneous injuries to different regions can affect one
player. Prior injuries increase risk at the same region, with a one-year
half-life over three years of recorded history. Recorded workloads from the
previous year influence risk according to role and body region.
The engine checks injuries after the game. Use Management → Balance Settings
to toggle player injuries.

For a JSON report with availability, first playable date, and recovery progress from 0 to 1 at the
most recent simulated game date, set `SABERBB_DB` and run:

```sh
cargo run -- --injuries
```

**Player form** is enabled for scheduled games and can be switched off in
Management → Balance Settings. Every player alternates between hot, neutral,
and cold stretches in calendar days. Near the standard `consistency` value of
0.03, hot and cold stretches last 5–9 days with 2–4 neutral days in between.
Higher consistency lengthens hot stretches and shortens cold stretches.

Form changes swing speed, bat control, swing timing, and batting eye for
batters, and velocity and control for pitchers. Each adjusted ability gets a
smaller hot boost and a larger cold penalty as its baseline rises. Form
affects lineup selection and game execution. Swing-speed caps still apply.
A player's form is reproducible by player, season, date, and the scheduled
game seed. A fixed fallback is used when the scheduled game seed is blank,
and stored player ratings are preserved.

The application continues to read UI preferences from `default-config.toml`.

- macOS: `~/Library/Application Support/jp.cosmi.saberbb/default-config.toml`
- Linux: `${XDG_CONFIG_HOME:-~/.config}/saberbb/default-config.toml`
- Windows: `%APPDATA%\cosmi\saberbb\config\default-config.toml`

For calibration procedures and diagnostic commands, see the
[balance adjustment guide](docs/balance_adjustment.md).

Configuration is loaded with `confy` under the app name `saberbb`. On first run,
missing settings use these defaults:

```toml
version = 1
language = "en-US"
database_path = "/path/to/saberbb.db"
```

The default database path is `saberbb.db` inside the platform-specific config
directory for `jp.cosmi.saberbb`. Set `language` to `en-US` or `ja-JP` to switch
UI text.

Logs are written as daily JSON log files under the platform-specific data
directory for `jp.cosmi.saberbb`.

## Database

The SQLite schema and seed SQL files live in:

- [`migrations/`](migrations/)

Database documentation is generated in:

- [`docs/db/README.md`](docs/db/README.md)

The generated docs include the table list and ER diagram.

The DB docs are generated with [`tbls`](https://github.com/k1LoW/tbls):

```sh
tbls doc
```

## Project Structure

```text
src/
  adapters/       Desktop GUI components
  domain/         Baseball simulation and business logic
  repositories/   SQLite persistence layer
  config.rs       App configuration defaults and loading
  i18n.rs         Localization setup
  main.rs         CLI entry point

docs/
  db/             Generated database documentation
  mmd/            Mermaid diagrams for domain flows and classes
  wiki/           Domain notes

migrations/       SQL schema and seed files
locales/          Fluent translation files
tests/            Integration and simulation tests
```

### Generated managers

`--generate N` generates and distributes N players, then generates one manager for
every team that has no manager. Existing managers and assignments are preserved;
repeating the command when all teams have managers creates no extra managers.
`--generate 0` fills manager vacancies without creating players.
Manager names use the same language-specific dictionaries as player names. Each
manager receives one of the four existing batting policies with equal probability:
`let_batter_decide`, `put_ball_in_play`, `seek_line_drive`, or `situational`.
Manager IDs are allocated by SQLite independently of player IDs. Creation and team
assignment are saved together, and concurrent assignments never replace an existing
manager. Existing databases require the batting personnel migration:
`migrations/upgrades/add_batting_personnel.sql`.

### Opening lineup strategy

Each generated manager receives a lineup strategy independently of the batting
policy. It ranks eligible starters at their registered positions for season games.
The balanced batting/fielding split is 70/30 for 1B, 3B, LF and RF, 60/40 for 2B,
SS and CF, and 45/55 for catcher. DH is ranked on batting and condition.
`batting_first` and `defense_first` move 15 percentage points toward the
corresponding skill. `condition_first` keeps the balanced skill weights and
puts more weight on fatigue and current batting form.

Batting form uses the previous 14 days of completed games in the same season.
On-base and slugging rates are each shrunk toward a neutral baseline to reduce
the effect of small samples. Unmanaged teams use `balanced`. Existing managers
without a saved strategy receive a stable style based on their manager ID.
Set a specific strategy for a manager with the existing personnel command,
using that manager's ID, name and batting policy:

```sh
cargo run --bin batting_personnel -- set-manager --id 1 --name "Manager Name" --policy situational --lineup-strategy condition_first
```

Omit `--team-id` to keep the manager's team assignment. Omitting
`--lineup-strategy` also preserves the current strategy.

Use `--steal-policy` with `set-manager` to set the steal policy
to `hold`, `conservative`, `balanced`, or `aggressive`. Existing managers
and unassigned teams use `balanced` by default. Omitting the option preserves
an explicitly saved policy. The desktop Tactics screen describes the available
policies, and the Teams screen shows the policy for the assigned manager.
The policy covers single steals of second and third, and double steals from
first and second or first and third. On a first-and-third double steal, the
runner from third breaks as the catcher starts the throw. The defense contests one base,
with a relay available to cover home. A partner's advance stands when one
runner is caught, with stolen-base credit withheld. A run counts if it scores
before a third out on a tag.

Use `--pitchout-policy off|balanced|aggressive` with `set-manager` to set the
manager's runner awareness. The default is `balanced`. The catcher uses the
runner's speed, lead, reaction and the count to call an occasional pitchout.
Pitchouts are skipped with three balls. An accurately placed pitchout lets the
catcher begin the throw sooner, while a taken pitchout outside the zone counts
as a ball. The desktop Defense tactics tab lists the policies, and pitch-by-pitch
replay marks pitchouts.

A larger lead makes a pickoff throw more likely. A runner who gets back safely
shortens their lead for the next three pitches. An errant throw lets the runners
advance one base and is charged as a throwing error. Pickoff throws are logged
separately from pitches to the batter, and each adds 0.25 pitch equivalents to
the pitcher's workload for the game and subsequent recovery.


## Desktop GUI

Dioxus provides management, results and statistics in one desktop app. The GUI
and CLI share the application logic for scheduling, player and manager generation,
and ordinary or diagnostic game processing.

```sh
cargo run --release --features desktop
```

Use `cargo run --features desktop` for a debug build during development.
For simulations, use the release command above. On Windows, double-click
`target/release/saberbb.exe` after building with `cargo build --release --features desktop`.

A desktop build opens the GUI when launched without arguments. CLI tasks such
as `--process`, `--setup` and `--maintenance` run and exit without opening a window.
The optional `--gui` flag still opens the GUI explicitly, including after CLI tasks.
For example, to process five rounds and then open the GUI, run

```sh
cargo run --release --features desktop -- --process 5 --gui
```

The GUI reads the same configured SQLite database as the CLI. It includes league
and team filters, processed-season game lists, scoreboards, game summaries,
per-game batting/pitching tables, pitch-by-pitch navigation and pitch-zone/runner
SVGs, cumulative standings and player statistics, team schedules, player abilities,
pitch repertoires, and manager information. Tables support search, numeric sorting,
and pagination. Games, Standings, Batting and Pitching each show a season selector
built from the processed seasons. Each statistics screen keeps its own selection and
opens on the latest processed season; choosing **全シーズン / All seasons** restores
the cumulative aggregation over all saved games. Refresh reloads the
catalog and active data after management operations. Database work runs off the UI
thread. Viewing screens do not read `player_game_contact_state`.

GUI support is optional so ordinary CLI builds do not require a WebView SDK.
On macOS, install Apple's command-line tools (`xcode-select --install`). Linux
builds need GTK 3 and WebKitGTK 4.1 development packages, e.g. on Debian/Ubuntu:
`libgtk-3-dev libwebkit2gtk-4.1-dev libxdo-dev libayatana-appindicator3-dev`.
See [Dioxus desktop setup](https://dioxuslabs.com/learn/0.7/guides/platforms/desktop/).

For headless renderer testing, the local-only LiveView example uses the exact same
Dioxus components and database reads, without the native window wrapper:

```sh
cargo test --features gui-tests --lib application::viewing
cargo test --features gui-tests --lib adapters::gui
cargo run --features gui-tests --example gui_browser
# With a test DB containing processed games, dispatch real UI events and save HTML:
cargo run --features gui-tests --example gui_snapshots -- /tmp/saberbb-gui-snapshots
# http://127.0.0.1:8787 ; test harness only, not a public server
```

### GUI language and saved statistics

Use the **日本語 / English** buttons in the header of the **管理 / Management**
screen to switch labels and player name order immediately. Japanese uses family
name followed by given name; English uses given name followed by family name. The
preference is saved in the existing configuration file, retaining the database path.
Startup language initialization now overrides any earlier lazy
default initialization.

Batting/pitching displays read `batting_stat_totals` and `pitching_stat_totals`.
At game-result save time, the same database transaction updates per-game rows in
`game_batting_stat_cache` / `game_pitching_stat_cache`, then refreshes totals for
only the affected players. Display queries never aggregate pitch logs or per-game
rows. The batting table shows the player's current team and either the totals of the
selected season or, on **全シーズン / All seasons**, the career totals from all saved
games; a selected season sums the same per-game rows as one year of that career.
Batting rates use saved counts, with scoring tag-ups counted
as sacrifice flies and excluded from at-bats. A rate with no qualifying
opportunities displays an em dash. Sacrifice bunts display zero because the
simulator has no bunt outcome. Fielding errors count the recorded fielding
errors attributed to the defender at the interception position.

The fielding display reads the same way: career totals come from
`fielding_stat_totals`, and a season or position filter sums `game_fielding_stat_cache`,
which is keyed by game, player, and position so a single position can be scoped. Games
and the position list are re-derived per player from the distinct game/position rows.
Display queries never aggregate the fielding, running, or entry logs.

Existing databases are backfilled automatically on the first statistics request,
which may take time once. The additive schema is also in
`migrations/upgrades/add_stat_cache.sql`; manual SQL application is optional.
To explicitly rebuild derived statistics after manually editing/deleting raw logs:

```sh
cargo run -- --rebuild-stats
```

Rebuilds replace derived values; they do not add counts twice or alter raw pitch
records. `--setup` and `--sampleyear` clear all derived tables with the game data.
Neither the backfill nor display queries read `player_game_contact_state`.

Concurrent first-time statistics requests share one backfill within the application;
changing tabs or filters waits for that backfill instead of starting another writer.
No new games are needed to build statistics from existing logs. A database with no
played games displays empty statistics. Pooled connections wait up to 30 seconds
for locks held by other database work/processes; a persistent lock requires ending
the other transaction and refreshing, not resetting the database. To precompute
an existing database before opening the GUI, close other writers and run
`cargo run -- --rebuild-stats` once.

### GUI management

Open **管理 / Management** in the sidebar to run the management operations.
The operations are split into three tabs, and each tab shows only its own form:

| Operation | Count | Behavior |
| --- | --- | --- |
| Generate players & managers | 0–65535 players | Distribute players and fill vacant manager positions; 0 fills managers only. Enable **Delete existing players and managers** to clear all players, managers and assignments before generating a new roster and filling every manager vacancy |
| Create schedule | 1–255 seasons | Add future season schedules. **Delete games** is checked by default to remove all existing game results/statistics and rebuild the schedule from the current year; uncheck it to keep existing results. **Advance season** is checked by default to simulate the created schedule without diagnostics; uncheck it to only create the schedule |
| Game progress | Season or round count | Simulate all remaining games or the next specified number of rounds in the selected season; enable **With diagnostics** to save detailed contact diagnostics |

In **Game progress**, select the earliest season with pending games. **Season**
(the default) plays all remaining rounds, including rain makeups. Choose **Round**
and leave the count at **1** to play only the next scheduled round. The count
cannot exceed the remaining rounds in that season. Any newly added makeup rounds
stay pending when the requested count is reached.

Progress is reported after each saved player, season, or completed round. Only one
management job runs at a time in the GUI. Keep the app open until it finishes; page
navigation does not stop a running job. Language and manual refresh controls are
disabled while running. On success or failure, the catalog, statistics, games and
rosters refresh automatically; successful work saved before a failure is retained.
The management operations apply across the leagues rather than to viewing filters.

Game processing selects the first unfinished scheduled round, including when
moving from the initial seed year or an exhausted season into a scheduled future
season. No pending games is an error without advancing the cursor. Unprocessed
past-season games require inspecting the cursor rather than silently skipping them.
The GUI and CLI use the same cursor behavior.

The optional mutating event harness below must use an isolated, freshly initialized
test database with no players or schedules. It checks the real GUI events and DB
writes, including duplicate clicks, page navigation during processing, normal vs.
diagnostic recording, error recovery and automatic refresh:

```sh
cargo run --features gui-tests --example gui_snapshots -- /tmp/gui-management --management
```

### Diagnostic duplicate-key repair

`--setup` now clears additive fielding-candidate/contact diagnostics together with
recreated game data. Older setup runs could leave these rows behind and reuse
game IDs, causing diagnostic primary-key conflicts. See
[the investigation and targeted repair](docs/fielding_candidate_duplicate_investigation.md).
Existing affected databases can remove diagnostics without completed parent games
using `migrations/upgrades/remove_orphaned_game_diagnostics.sql`; this preserves
completed-game diagnostics, results, rosters and schedules. Do not use `--setup`
as a repair command on a database whose existing game data should be retained.

### Expanded standings

The standings panel fills the pane width; only the table inside uses 90% of the panel width, centered with equal side margins.
Every team is shown without a row count or pagination.
A Season selector offers all seasons (the default) and each scheduled year, including seasons with no completed games.
Selecting a year scopes results, batting/fielding totals, rate denominators, and remaining games to that year.
Season views sum the small saved per-game team cache; they do not reaggregate pitch logs.

The GUI standings follow the column order of the
[Sports Navi standings](https://baseball.yahoo.co.jp/npb/standings/): rank, team,
games, wins, losses, draws, winning percentage, games behind, remaining games,
runs, runs allowed, home runs, stolen bases, batting average, ERA, and errors.
Standings use compact fixed-width columns to fit the available horizontal space.
League and season filters are shown; team selection and table search remain available
on other screens. A team selected on another screen does not restrict standings.
Win percentages and
team batting averages omit the leading zero (`.625`, `.250`); `1.000` remains
unchanged. Rates without a denominator display `—` (winning percentage remains
`.000` without a decisive game).

With All seasons selected, remaining games count all created but unplayed schedules,
including future seasons. With a year selected, only that season’s unplayed schedules
are counted. Remaining games are not a fixed league game limit minus games played.
Ranking and games behind are calculated within each league.

`game_team_stat_cache` and `team_stat_totals` are updated in the game-result save
transaction. Team attribution uses the game header and each count's top/bottom
side, preserving history when players change teams. A version-4 cache backfill
runs once on existing databases; `--rebuild-stats`, setup and season reset include
these new derived tables. Subsequent standings reads use saved team totals and
lightweight schedule counts, without reading detailed batting/running/fielding
logs, contact states or fielder-candidate diagnostics.

Team statistics use the following recorded information:

- Runs/runs allowed: completed game scores; home runs: batting results.
- Stolen bases: successful `BaseSteal` events; caught stealing and tag-ups excluded.
- Batting average: hits divided by completed at-bat outcomes (`Single`, `Double`,
  `Triple`, `HomeRun`, `Strikeout`, `Out`, `FieldersChoice`, `DoublePlay`). Takes,
  intermediate strikes, fouls, walks and HBP are excluded. Sacrifice plays are
  not separately classified by the current engine. Existing individual-player
  AB/AVG definitions are unchanged.
- ERA: **reference run-average**, runs allowed × 27 / recorded defensive outs.
  Earned runs are not yet stored. Outs come from the maximum recorded cumulative
  outs in each defensive half-inning; partial walk-off innings count only their
  recorded outs. This limitation is disclosed in the GUI.
- Errors: fielding records with an `error_type` other than NULL/empty/`None`.
  This is the engine's recorded fielding-error count, not an external scorer's
  ruling. Filtered/non-selected fielder-candidate diagnostics are not counted.

## License

MIT. See [`LICENSE`](LICENSE).
