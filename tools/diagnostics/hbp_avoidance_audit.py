"""Summarize recorded avoidance attempts and actual HBP by regular season."""

import argparse
import json
import sqlite3

from diagnostic_db import db_from_env
from wild_pitch_audit import optional_batting_column


def report(conn, season=None):
    # Missing flags include pre-upgrade games. Never count these as failed dodges.
    flag = optional_batting_column(conn, "hbp_avoided")
    rows = conn.execute(f"""
        SELECT g.season, count(DISTINCT g.id), count({flag}),
               sum({flag} IS 1), sum({flag} IS 0),
               sum({flag} IS 1 AND b.result IS 'Walk'),
               sum(b.result IS 'HitByPitch'),
               sum({flag} IS NULL AND b.result IS 'HitByPitch')
        FROM game g LEFT JOIN player_game_batting b ON b.game_id = g.id
        WHERE g.game_type = 'Regular' AND g.actual_date != '1900-01-01'
          AND (?1 IS NULL OR g.season = ?1)
        GROUP BY g.season ORDER BY g.season
    """, (season,))
    return [
        dict(season=year, games=games, candidates=attempts, avoided=avoided,
             failed=failed, avoidance_rate=avoided / attempts if attempts else None,
             walks_after_avoidance=walks, hit_by_pitch=hbp,
             hbp_without_avoidance_record=legacy)
        for year, games, attempts, avoided, failed, walks, hbp, legacy in rows
    ]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--season", type=int)
    args = parser.parse_args()
    try:
        uri = db_from_env().resolve().as_uri() + "?mode=ro"
        with sqlite3.connect(uri, uri=True) as conn:
            conn.execute("BEGIN")
            print(json.dumps(report(conn, args.season), indent=2))
    except (sqlite3.Error, ValueError) as err:
        parser.exit(1, f"{err}\n")


if __name__ == "__main__":
    main()
