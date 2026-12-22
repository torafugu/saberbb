"""Compare four avoidance models on recorded PR #523 candidates, without replaying games."""
import argparse
import json
import math
import sqlite3
import statistics
from bisect import bisect_right
from collections import Counter, defaultdict
from dataclasses import asdict, dataclass

if __package__:
    from .diagnostic_db import db_from_env
else:
    from diagnostic_db import db_from_env


@dataclass(frozen=True)
class Model:
    recognition_ms: int
    reaction_ms: int
    acceleration_m_s2: float
    spread_m: float = 0.035

    def avoidance(self, flight_s, eye, depth_m):
        # Mirror game_state::avoidance_probability, including zero available time.
        available = flight_s - (self.recognition_ms / 1000 - 0.025 * math.tanh(eye))
        available -= self.reaction_ms / 1000
        if available <= 0:
            return 0.0
        movement = 0.5 * self.acceleration_m_s2 * available**2
        return 1 / (1 + math.exp((depth_m - movement) / self.spread_m))


MODELS = {
    "previous": Model(180, 100, 14),
    "A": Model(200, 110, 10),
    "B": Model(220, 110, 8),
    "C": Model(230, 120, 6),
}
MODELS["current"] = MODELS["C"]
COMPLETED = """g.game_type='Regular' AND g.actual_date!='1900-01-01'"""
EYE = "batter_info.batting_eye"
CONTROL = "pitcher_info.control"


def ratio(x, y):
    return x / y if y else None


def band(value, cuts):
    i = bisect_right(cuts, value)
    if i == 0:
        return f"<{cuts[0]}"
    if i == len(cuts):
        return f">={cuts[-1]}"
    return f"[{cuts[i-1]},{cuts[i]})"


def summarize(counts, *, depth_only=False):
    n = counts["candidates"]
    pitches = counts["pitches"]
    modeled = counts["modeled"]
    result = {
        "candidates": n,
        "avoided": counts["avoided"],
        "observed_avoidance_rate": ratio(counts["avoided"], n),
        "failed": n - counts["avoided"],
        "rms_miss_zone": math.sqrt(counts["squared_miss"] / pitches) if pitches else None,
        "mean_abs_x_miss_cm": ratio(counts["x_miss_cm"], pitches),
        "modeled_candidates": modeled,
        "models": {
            name: {
                "expected_hbp": counts[name] if modeled else None,
                "avoidance_rate": 1 - counts[name] / modeled if modeled else None,
            } for name in MODELS
        },
    }
    if not depth_only:
        result.update(pitches=pitches, candidates_per_1000_pitches=ratio(1000 * n, pitches))
    return result


def pitching_totals(conn, tables, year, games):
    # A loose pitch only counts as WP when it advances a runner beyond ordinary
    # awards. Use official scoring, including wild ball four and passed balls.
    if not {"game_pitching_stat_cache", "stat_cache_state"} <= tables:
        return None
    if not conn.execute("SELECT 1 FROM stat_cache_state WHERE id=1 AND ready=1").fetchone():
        return None
    covered, walks, wild = conn.execute(f"""
        SELECT count(DISTINCT g.id), sum(c.bb), sum(c.wild_pitches)
        FROM game g JOIN game_pitching_stat_cache c ON c.game_id=g.id
        WHERE {COMPLETED} AND g.season=?
    """, (year,)).fetchone()
    if covered == games:
        return {"walks": walks, "wild_pitches": wild,
                "walks_per_game": walks / games, "wild_pitches_per_game": wild / games}
    return None


def season_report(conn, tables, year, games, latest):
    ratings = {EYE: {}, CONTROL: {}}
    if "player_ability_history" in tables:
        for pid, attr, value in conn.execute("""
            SELECT player_id,attribute,value FROM player_ability_history
            WHERE season=? AND attribute IN (?,?)
        """, (year, EYE, CONTROL)):
            ratings[attr][pid] = value

    # Only use current ratings for the current season. Never project a veteran's
    # present ratings backwards onto their rookie season.
    current = {EYE: {}, CONTROL: {}}
    if year == latest:
        for attr in current:
            table, column = attr.split(".")
            if table in tables:
                current[attr] = dict(conn.execute(f"SELECT player_id,{column} FROM {table}"))

    total = Counter()
    eye_sources = Counter()
    usage = Counter()
    groups = {key: defaultdict(Counter) for key in
              ("speed_kmh", "pitch_type", "penetration_cm", "pitcher_control")}
    recorded_games = set()
    rows = conn.execute(f"""
        SELECT p.game_id,p.pitcher_id,p.pitch_type,p.speed,p.flight_time,
               p.aim_location_x,p.aim_location_y,p.actual_location_x,p.actual_location_y,
               b.batter_id,b.result,b.hbp_avoided
        FROM game g CROSS JOIN player_game_pitching p ON p.game_id=g.id
        LEFT JOIN player_game_batting b ON b.game_id=p.game_id AND b.count_seq=p.count_seq
        WHERE {COMPLETED} AND g.season=?
    """, (year,))
    for game, pid, kind, speed, flight, ax, ay, x, y, batter, result, flag in rows:
        recorded_games.add(game)
        usage[pid] += 1
        control = ratings[CONTROL].get(pid, current[CONTROL].get(pid))
        control_band = "unknown" if control is None else band(control, [-1, 0, 1])
        buckets = [total, groups["pitch_type"][kind],
                   groups["speed_kmh"][band(speed * 3.6, [120, 130, 140, 150, 160])],
                   groups["pitcher_control"][control_band]]
        depth = (abs(x) - 1.8) * 0.216
        if flag is not None:
            buckets.append(groups["penetration_cm"][band(depth * 100, [5, 10, 15, 20, 25])])
        miss = (x - ax)**2 + (y - ay)**2
        for group in buckets:
            group["pitches"] += 1
            group["squared_miss"] += miss
            group["x_miss_cm"] += abs(x - ax) * 21.6
        total["hit_by_pitch"] += result == "HitByPitch"
        total["unmatched"] += batter is None
        if flag is None:
            total["untracked_hbp"] += result == "HitByPitch"
            continue
        if result not in (("Take", "Walk") if flag else ("HitByPitch",)):
            raise ValueError(f"{year} game {game}: inconsistent HBP record")
        total["walks_after_avoidance"] += result == "Walk"
        for group in buckets:
            group["candidates"] += 1
            group["avoided"] += flag
        if not (0 < flight < math.inf and 1.8 < abs(x) <= 3.2 and -2.2 <= y < 2.5):
            continue
        if batter in ratings[EYE]:
            eye, source = ratings[EYE][batter], "annual"
        elif batter in current[EYE]:
            eye, source = current[EYE][batter], "current"
        else:
            eye, source = 0.0, "neutral"
        eye_sources[source] += 1
        for group in buckets:
            group["modeled"] += 1
        for name, model in MODELS.items():
            failure = 1 - model.avoidance(flight, eye, depth)
            for group in buckets:
                group[name] += failure

    values = {pid: ratings[CONTROL].get(pid, current[CONTROL].get(pid)) for pid in usage}
    known = {pid: v for pid, v in values.items() if v is not None}
    control_summary = {
        "pitchers_used": len(usage), "known": len(known),
        "annual": len(usage.keys() & ratings[CONTROL].keys()),
        "distribution": dict(Counter(band(v, [-1, 0, 1]) for v in known.values())),
        "mean": statistics.mean(known.values()) if known else None,
        "sd": statistics.pstdev(known.values()) if known else None,
        "pitch_weighted_mean": ratio(sum(v * usage[k] for k, v in known.items()),
                                     sum(usage[k] for k in known)),
    }
    totals = pitching_totals(conn, tables, year, games)
    warnings = []
    if totals is None:
        warnings.append("Scoring cache unavailable or incomplete. BB and WP omitted.")
    if total["untracked_hbp"]:
        warnings.append("Untracked HBP present. Recorded candidate rates may understate exposure.")
    if total["unmatched"] or len(recorded_games) != games:
        warnings.append("Incomplete pitch or batting logs.")
    if not total["candidates"]:
        warnings.append("No recorded candidates. This season may predate avoidance.")
    if total["candidates"] != total["modeled"]:
        warnings.append("Invalid flight time or location excluded from model estimates.")
    if eye_sources["neutral"]:
        warnings.append("Missing eye ratings replaced with zero.")
    return {
        "season": year, "games": games, "warnings": warnings,
        "hit_by_pitch": total["hit_by_pitch"], "untracked_hbp": total["untracked_hbp"],
        "walks_after_avoidance": total["walks_after_avoidance"],
        "scored": totals, "control": control_summary, "eye_sources": dict(eye_sources),
        **summarize(total),
        "breakdowns": {
            key: {label: summarize(group, depth_only=key == "penetration_cm")
                  for label, group in bins.items()}
            for key, bins in groups.items()
        },
    }


def report(conn, season=None):
    if "hbp_avoided" not in {r[1] for r in conn.execute("PRAGMA table_info(player_game_batting)")}:
        raise ValueError("No hbp_avoided column. Recorded PR #523 pitches are required.")
    tables = {r[0] for r in conn.execute("SELECT name FROM sqlite_schema WHERE type='table'")}
    games = dict(conn.execute(f"SELECT season,count(*) FROM game g WHERE {COMPLETED} GROUP BY season"))
    if not games or (season is not None and season not in games):
        raise ValueError("No completed regular-season games for the requested period.")
    latest = max(games)
    if "player_development" in tables:
        latest = max(latest, conn.execute("SELECT max(season) FROM player_development").fetchone()[0] or 0)
    return {
        "scope": "Fixed recorded candidates only. Annual ratings omit in-game modifiers.",
        "parameters": {name: asdict(model) for name, model in MODELS.items()},
        "seasons": [season_report(conn, tables, year, count, latest)
                    for year, count in games.items() if season is None or year == season],
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--season", type=int)
    args = parser.parse_args()
    try:
        uri = db_from_env().resolve().as_uri() + "?mode=ro"
        with sqlite3.connect(uri, uri=True) as conn:
            conn.execute("BEGIN")
            print(json.dumps(report(conn, args.season), indent=2, allow_nan=False))
    except (sqlite3.Error, ValueError) as err:
        parser.exit(1, f"{err}\n")


if __name__ == "__main__":
    main()
