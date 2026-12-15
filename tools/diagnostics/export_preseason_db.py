"""Export a read-only SaberBB source into a compact, replayable season DB."""

import argparse
from contextlib import closing
import os
from pathlib import Path
import sqlite3


# Keep player identities and settings, and copy the rest of the schema empty.
ROSTER_TABLES = (
    "league", "team", "stadium", "game_season", "player_info", "batter_info",
    "catcher_info", "defense_skills", "fielder_info", "pitcher_info", "pitch_skill",
    "running_skills", "manager", "team_manager", "bullpen_policy", "player_batting_character",
    "gamma_param", "normal_param", "item_weighted", "simulation_settings",
)


def identifier(name):
    return '"' + name.replace('"', '""') + '"'


def export(source, output, season):
    if not source.is_file():
        raise ValueError(f"Source DB does not exist: {source}")
    # Reserve a fresh file, even when the supplied output points to the source.
    output.open("xb").close()
    try:
        with closing(sqlite3.connect(output.as_uri(), uri=True)) as db, db:
            db.execute("ATTACH DATABASE ? AS source", (source.as_uri() + "?mode=ro",))
            db.execute("BEGIN")
            schema = db.execute(
                "SELECT type, name, sql FROM source.sqlite_schema "
                "WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite_%' ORDER BY rowid"
            ).fetchall()
            tables = {name for kind, name, _ in schema if kind == "table"}
            games, rounds, first_round = db.execute(
                "SELECT COUNT(*), COUNT(DISTINCT round_seq), MIN(round_seq) "
                "FROM source.game WHERE season=? AND game_type='Regular'",
                (season,),
            ).fetchone()
            if not games or first_round is None:
                raise ValueError(f"No regular-season schedule found for {season}")

            for kind, _, ddl in schema:
                if kind == "table":
                    db.execute(ddl)
            for name in ROSTER_TABLES:
                if name in tables:
                    table = identifier(name)
                    db.execute(f"INSERT INTO main.{table} SELECT * FROM source.{table}")

            clear_on_replay = {"actual_date", "away_points", "home_points"}
            columns = [
                name
                for _, name, _, _, _, _ in db.execute("PRAGMA source.table_info('game')")
            ]
            fields = ", ".join(map(identifier, columns))
            values = ", ".join(
                "NULL" if name in clear_on_replay else identifier(name) for name in columns
            )
            db.execute(
                f"INSERT INTO main.game ({fields}) SELECT {values} FROM source.game "
                "WHERE season=? AND game_type='Regular'",
                (season,),
            )
            cursor = db.execute(
                "UPDATE main.game_season SET current_season=?, scheduled_season=?, current_round_seq=?",
                (season, season, first_round),
            )
            if cursor.rowcount != 1:
                raise ValueError("Expected one row in game_season")
            for kind, _, ddl in schema:
                if kind != "table":
                    db.execute(ddl)
        return games, rounds
    except Exception:
        output.unlink()
        raise


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--season", type=int, required=True)
    parser.add_argument("--output", type=Path, required=True, help="New compact DB file")
    args = parser.parse_args()
    source = os.environ.get("SABERBB_DB", "").strip()
    if not source:
        parser.error("Set SABERBB_DB to the source database")
    try:
        path = args.output.resolve()
        games, rounds = export(Path(source).expanduser().resolve(), path, args.season)
    except (OSError, ValueError, sqlite3.Error) as error:
        parser.exit(1, f"Export failed: {error}\n")
    print(f"{path}: {games} games, {rounds} pending rounds, {path.stat().st_size:,} bytes")


if __name__ == "__main__":
    main()
