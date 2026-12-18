"""Replay one regular season on disposable copies, or audit the saved season.

A: unrestricted, B: first team only, C: first team and bench, D: C + moves,
E: D + automatic roles. All use current game physics and reset registrations.
"""
import argparse
from collections import Counter, defaultdict
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from datetime import date
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import tempfile

from export_preseason_db import export


def reader(path):
    return closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True))


def process(binary, path, seed, case):
    env = dict(os.environ, SABERBB_DB=str(path), SABERBB_ROSTER_TRIAL=case,
               SABERBB_TRIAL_SEED=str(seed))
    while True:
        with reader(path) as db:
            rounds = db.execute("""SELECT count(DISTINCT round_seq) FROM game
                WHERE actual_date IS NULL AND weather IS NOT 'Rain'""").fetchone()[0]
        if not rounds:
            break
        subprocess.run([binary, "--process", str(min(rounds, 127))], env=env,
                       stdout=subprocess.DEVNULL, check=True)


def ratio(a, b):
    return round(a / b, 5) if b else None


def pitch_exposure(db, entering):
    """Measure fatigue immediately before each pitch, including earlier pickoffs."""
    events = db.execute("""
        SELECT p.game_id, p.pitcher_id, p.count_seq, b.result='HomeRun', 1.0
        FROM player_game_pitching p JOIN played g ON g.id=p.game_id
        LEFT JOIN player_game_batting b ON b.game_id=p.game_id AND b.count_seq=p.count_seq
        UNION ALL
        SELECT f.game_id, f.catch_fielder_id, f.count_seq, 0, 0.25
        FROM player_game_fielding f JOIN played g ON g.id=f.game_id WHERE f.play_type='Pickoff'
        ORDER BY 1,2,3""")
    totals = defaultdict(Counter)
    thrown = Counter()
    for game, player, _, hr, cost in events:
        key = game, player
        if key not in entering:
            raise ValueError(f"Missing pitcher workload for game {game}, pitcher {player}")
        load, ref = entering[key]
        fatigue = load + thrown[key] / ref
        thrown[key] += cost
        if cost == 1:
            band = "under50" if fatigue <= .5 else "50to100" if fatigue < 1 else "100plus"
            totals[band].update(pitches=1, hr=hr or 0)
    return {k: dict(pitches=v["pitches"], hr=v["hr"],
                    hr_per_1000=ratio(1000 * v["hr"], v["pitches"])) for k, v in totals.items()}


def summarize(path, season):
    games, pa, outs, starts, relief = (Counter() for _ in range(5))
    history = defaultdict(list)
    entering = {}
    groups = defaultdict(Counter)
    with reader(path) as db:
        db.execute("""CREATE TEMP VIEW played AS SELECT * FROM game
            WHERE game_type='Regular' AND actual_date IS NOT NULL
            AND actual_date!='1900-01-01' AND season=""" + str(int(season)))
        for away, home in db.execute("SELECT away_team_id, home_team_id FROM played"):
            games.update([away, home])
        if not games:
            raise ValueError("No completed games")
        bullpen = {}
        usage = defaultdict(Counter)
        injured = set(db.execute("""SELECT game_id,player_id FROM game_player_injury
            JOIN played ON game_id=id""")) if db.execute(
            "SELECT 1 FROM sqlite_schema WHERE name='game_player_injury'").fetchone() else set()
        if db.execute("SELECT 1 FROM sqlite_schema WHERE name='game_bullpen'").fetchone():
            for game, player, role, warm, streak, load, ref in db.execute("""
                    SELECT game_id,player_id,role,warmup,streak,entering,reference_pitches
                    FROM game_bullpen JOIN played ON game_id=id"""):
                bullpen[game, player] = load / ref, warm
                if warm:
                    if warm == 10:
                        usage[role]["load_sum"] += load / ref
                    usage[role].update(injuries=int((game, player) in injured),
                                       prepared_only=int(warm == 6), relief=int(warm == 10),
                                       third_day=int(warm == 10 and streak == 2),
                                       fourth_or_later=int(warm == 10 and streak >= 3))
        for line in usage.values():
            line["mean_entering_load"] = ratio(line.pop("load_sum", 0), line["relief"])
        teams = dict(db.execute("SELECT id,team_id FROM player_info"))
        for player, count in db.execute("""SELECT player_id,sum(pa)
                FROM game_batting_stat_cache JOIN played ON game_id=id GROUP BY player_id"""):
            pa[player] = count
        rows = db.execute("""SELECT g.id,actual_date,s.player_id,starts,outs,earned_runs,hits,
                home_runs,at_bats,pitches,pickoffs,reference_pitches
            FROM game_pitching_stat_cache s JOIN played g ON s.game_id=g.id
            LEFT JOIN game_pitcher_workload w USING(game_id,player_id)
            WHERE s.games>0 ORDER BY actual_date,coalesce(seq,0),g.id""")
        for game, day, player, start, n, er, hits, hr, ab, pitches, picks, ref in rows:
            day = date.fromisoformat(day).toordinal()
            prev = history[player]
            fatigue = sum(cost * 2 ** (-(day - last) * base / 100)
                          for last, cost, base in prev)
            fatigue, warm = bullpen.get((game, player), (fatigue, 0))
            kind = "starter" if start else "relief"
            band = "under25" if fatigue < .25 else "25to50" if fatigue < .5 else "50plus"
            for key in ("all", kind, kind + "_" + band):
                row = groups[key]
                row.update(games=1, outs=n, er=er, hits=hits, hr=hr, ab=ab,
                           pitches=pitches or 0, fatigue=fatigue, tired=int(fatigue >= .5))
                if prev:
                    row.update(rest=max(0, day - prev[-1][0] - 1), intervals=1)
            if ref:
                entering[game, player] = fatigue + warm / ref, ref
                prev.append((day, (pitches + .25 * picks) / ref, ref))
            outs[player] += n
            (starts if start else relief)[player] += 1
        if not pa or sum(starts.values()) != sum(games.values()) or not any(history.values()):
            raise ValueError("Incomplete statistics. Rebuild the statistics cache first.")
        exposure = pitch_exposure(db, entering)
        moves = db.execute("""SELECT count(*) FROM registration_history r
            JOIN played g ON r.game_id=g.id WHERE active=1""").fetchone()[0] if db.execute(
            "SELECT 1 FROM sqlite_schema WHERE name='registration_history'").fetchone() else None
    top_nine = sum(sum(sorted((n for pid, n in pa.items() if teams[pid] == team),
                                reverse=True)[:9]) for team in games)
    return dict(bullpen=usage, pitch_exposure=exposure, top_nine_pa_share=ratio(top_nine, sum(pa.values())), team_games=games, promotions=moves, starters=len(starts),
                relievers=len(relief), max_relief=max(relief.values(), default=0),
                pa_per_team_game=ratio(sum(pa.values()), sum(games.values())),
                qualified_batters=sum(n >= (31 * games[teams[p]] + 5) // 10 for p, n in pa.items()),
                qualified_pitchers=sum(n >= 3 * games[teams[p]] for p, n in outs.items()),
                splits={k: dict(appearances=r["games"], pitches=r["pitches"], ab=r["ab"], hr=r["hr"],
                                avg=ratio(r["hits"], r["ab"]), hr_per_100_ab=ratio(100*r["hr"], r["ab"]),
                                era=ratio(27*r["er"], r["outs"]), ip_per_game=ratio(r["outs"], 3*r["games"]),
                                mean_rest=ratio(r["rest"], r["intervals"]),
                                mean_entering_load=ratio(r["fatigue"], r["games"]), tired=r["tired"])
                        for k, r in groups.items()})


def batting_trial(db, case):
    """Override only the requested batting parameters on a disposable copy."""
    schema = Path(__file__).resolve().parents[2] / "migrations/ddl/simulation_settings.sql"
    db.executescript(schema.read_text())
    row = db.execute("SELECT settings_json FROM simulation_settings WHERE id=1").fetchone()
    # Mark an empty DB as a modern profile so legacy defaults are not imported.
    config = json.loads(row[0]) if row else {"swing_speed_multiplier": 1.0}
    scale, _, cap = case.partition("_eye_")
    config["bat_transfer_scale"] = float(scale)
    if cap:
        if "batting_eye" not in config:
            raise ValueError("Save a full batting profile before testing an eye cap")
        config["batting_eye"]["cap"] = float(cap)
    db.execute("INSERT OR REPLACE INTO simulation_settings VALUES(1,?)", (json.dumps(config),))
    return "E" if config.get("pitcher_roles", True) else "D"


def batting_leaders(path):
    with reader(path) as db:
        rows = db.execute("""
            WITH teams AS (
                SELECT away_team_id AS team FROM game WHERE actual_date IS NOT NULL
                UNION ALL SELECT home_team_id FROM game WHERE actual_date IS NOT NULL
            ), games AS (SELECT team,count(*) AS n FROM teams GROUP BY team)
            SELECT player_id,sum(pa),sum(ab),sum(single+double+triple+homerun),sum(homerun),n
            FROM game_batting_stat_cache b JOIN player_info p ON p.id=b.player_id
            JOIN games ON games.team=p.team_id GROUP BY player_id ORDER BY player_id""").fetchall()
    qualified = [(hits / ab, pid) for pid, pa, ab, hits, _, n in rows
                 if ab and pa >= (31 * n + 5) // 10]
    best, leader = max(qualified, default=(None, None))
    return dict(top_avg=best, top_avg_id=leader, qualified_400=sum(avg >= .4 for avg, _ in qualified),
                top_hr=max((row[4] for row in rows), default=0))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--season", type=int, required=True)
    parser.add_argument("--seed", type=int, default=42)
    parser.add_argument("--jobs", type=int, default=1)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--observed-only", action="store_true")
    mode.add_argument("--policies", action="store_true",
                      help="Compare WinNow, Balanced and Protect with automatic roles")
    mode.add_argument("--bat-transfer", action="store_true",
                      help="Compare 1.00, 0.99 and 0.98 with the same pitching policy")
    parser.add_argument("--eye-cap", type=float,
                        help="Add a separate 0.99 case with this adjusted batting-eye cap")
    args = parser.parse_args()
    if args.eye_cap is not None and (not args.bat_transfer or not float("-inf") < args.eye_cap < float("inf")):
        parser.error("--eye-cap requires --bat-transfer and a finite number")
    if not os.getenv("SABERBB_DB", "").strip():
        parser.error("Set SABERBB_DB to the source database")
    source = Path(os.environ["SABERBB_DB"]).expanduser().resolve()
    if args.observed_only:
        print(json.dumps(summarize(source, args.season), indent=2))
        return
    root = Path(__file__).resolve().parents[2]
    target = Path(os.environ.get("CARGO_TARGET_DIR", root / "target")).resolve()
    subprocess.run(["cargo", "build", "--release", "--features", "roster-trials",
                    "--bin", "saberbb", "--target-dir", target], cwd=root, check=True)
    binary = target / "release" / ("saberbb.exe" if os.name == "nt" else "saberbb")
    with tempfile.TemporaryDirectory() as folder:
        base = Path(folder).resolve() / "base.db"
        export(source, base, args.season)

        def run(case):
            path = base.with_name(case + ".db")
            shutil.copyfile(base, path)
            if args.policies:
                with closing(sqlite3.connect(path)) as db, db:
                    db.executescript((root / "migrations/ddl/bullpen_policy.sql").read_text())
                    db.execute("INSERT OR REPLACE INTO bullpen_policy SELECT team_id,manager_id,? FROM team_manager", (case,))
            trial = "E" if args.policies else case
            if args.bat_transfer:
                with closing(sqlite3.connect(path)) as db, db:
                    trial = batting_trial(db, case)
            process(binary, path, args.seed, trial)
            result = summarize(path, args.season)
            if args.bat_transfer:
                result.update(batting_leaders(path))
            path.unlink()
            return case, result

        with ThreadPoolExecutor(max_workers=args.jobs) as pool:
            cases = ["WinNow", "Balanced", "Protect"] if args.policies else "ABCDE"
            if args.bat_transfer:
                cases = ["1.00", "0.99", "0.98"]
                if args.eye_cap is not None:
                    cases.append(f"0.99_eye_{args.eye_cap}")
            results = dict(pool.map(run, cases))
        print(json.dumps(dict(season=args.season, seed=args.seed, cases=results), indent=2))


if __name__ == "__main__":
    main()
