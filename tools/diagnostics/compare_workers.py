"""Compare SaberBB worker limits on disposable copies of one SQLite snapshot."""
import argparse
from contextlib import closing
import json
import os
from pathlib import Path
import sqlite3
from statistics import median
import subprocess
import sys
import tempfile


def trial(source, binary, rounds, workers, seed):
    with tempfile.TemporaryDirectory(prefix="saberbb-workers-") as folder:
        db = Path(folder) / "trial.db"
        with closing(sqlite3.connect(db)) as copy:
            source.backup(copy)
            row = copy.execute(
                "SELECT settings_json FROM simulation_settings WHERE id=1"
            ).fetchone()
            if not row:
                raise ValueError("Open the save in the current app and save simulation settings first")
            settings = json.loads(row[0])
            settings["scheduled_game_seed"] = seed
            copy.execute("UPDATE simulation_settings SET settings_json=? WHERE id=1",
                         (json.dumps(settings, ensure_ascii=False),))
            copy.commit()
        subprocess.run(
            [str(binary), "--process", str(rounds), "--workers", str(workers)],
            env=dict(os.environ, SABERBB_DB=str(db), SABERBB_PERF="1"),
            cwd=folder, stdout=sys.stderr, check=True,
        )
        report = json.loads((Path(folder) / "saberbb_perf.jsonl").read_text(encoding="utf-8"))
        if not report["ok"] or report["rounds"] != rounds or not report["games"]:
            raise ValueError("Incomplete run or no games played. Check the remaining schedule.")
        if report["worker_limit"] != workers:
            raise ValueError("Worker limit mismatch")
        return dict(report, workers=workers, ms_per_game=report["elapsed_ms"] / report["games"])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    exe = "saberbb.exe" if os.name == "nt" else "saberbb"
    parser.add_argument("--binary", type=Path, default=Path("target/release") / exe)
    parser.add_argument("--rounds", type=int, default=5)
    parser.add_argument("--repeat", type=int, default=1)
    parser.add_argument("--include-lower", action="store_true", help="Also measure 1 and 2 workers")
    args = parser.parse_args()
    if not 1 <= args.rounds <= 127 or args.repeat < 1:
        parser.error("Use 1-127 rounds and a positive repeat count")
    path = os.environ.get("SABERBB_DB", "")
    if not path.strip():
        parser.error("SABERBB_DB is not set or is blank")
    binary = args.binary.resolve(strict=True)
    results = []
    with closing(sqlite3.connect(Path(path).resolve().as_uri() + "?mode=ro", uri=True)) as source:
        # Pin one read snapshot across all backups, including WAL databases.
        source.execute("BEGIN")
        pending = source.execute(
            "SELECT season, COUNT(DISTINCT round_seq) FROM game "
            "WHERE actual_date IS NULL AND weather IS NOT 'Rain' "
            "GROUP BY season ORDER BY season LIMIT 1"
        ).fetchone()
        if not pending or pending[1] < args.rounds:
            parser.error("Schedule enough pending rounds in one season or reduce --rounds")
        # Use the largest round in this sample, including both leagues.
        cap = source.execute("""
            WITH pending AS (
                SELECT round_seq, away_team_id, home_team_id FROM game
                WHERE season=? AND actual_date IS NULL AND weather IS NOT 'Rain'
            ), teams AS (
                SELECT round_seq, away_team_id FROM pending
                UNION SELECT round_seq, home_team_id FROM pending
            )
            SELECT MAX(n) FROM (
                SELECT COUNT(*) / 2 AS n FROM teams GROUP BY round_seq ORDER BY round_seq LIMIT ?
            )""", (pending[0], args.rounds)).fetchone()[0]
        if not cap:
            parser.error("No playable teams in the selected rounds")
        limits = sorted({min(n, cap) for n in (3, 6, 9, cap)})
        if args.include_lower:
            limits.extend(n for n in (1, 2) if n < min(3, cap))
        for i in range(args.repeat):
            offset = i % len(limits)
            for workers in limits[offset:] + limits[:offset]:
                print(f"Run {i+1}/{args.repeat}, workers={workers}", file=sys.stderr)
                result = trial(source, binary, args.rounds, workers, 42 + i)
                results.append(dict(result, repeat=i+1, seed=42+i))
    times = {n: median(r["ms_per_game"] for r in results if r["workers"] == n)
             for n in limits}
    print(json.dumps(dict(season=pending[0], median_ms_per_game=times,
                          worker_cap=cap,
                          **{f"speedup_vs_{limits[0]}": {n: times[limits[0]]/times[n] for n in limits}},
                          runs=results), indent=2))


if __name__ == "__main__":
    main()
