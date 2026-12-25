"""Read-only audit of PR #525 talent, shared ability correlations and development."""
import argparse
import csv
import json
import math
import sqlite3
import statistics as stats
import sys
from collections import defaultdict
from itertools import combinations
from pathlib import Path

if __package__:
    from .diagnostic_db import db_from_env
else:
    from diagnostic_db import db_from_env

# Same order as development/aptitude.rs. Reaction is oriented toward faster times.
SKILLS = {
    "speed": ("running_skills.speed", .4, {"explosiveness": 1}),
    "throw_speed": ("fielder_info.throw_speed", 1.6, {"explosiveness": .75, "flexibility": .25}),
    "swing_speed": ("batter_info.swing_speed", 1.4, {"explosiveness": .8, "coordination": .2}),
    "batting_eye": ("batter_info.batting_eye", .45, {"vision": .75, "learning": .25}),
    "bat_control": ("batter_info.bat_control", .45, {"coordination": .65, "spatial": .35}),
    "stamina": ("pitcher_info.stamina", .45, {"endurance": .7, "resilience": .3}),
    "reaction": ("fielder_info.reaction", .04, {"vision": .6, "spatial": .4}),
    "velocity": ("pitcher_info.velocity", 1.6, {"explosiveness": .75, "flexibility": .25}),
    "control": ("pitcher_info.control", .45, {"coordination": .8, "flexibility": .2}),
    "swing_timing": ("batter_info.swing_timing", 0.,
                     {"coordination": .4, "vision": .3, "learning": .2, "spatial": .1}),
}


def corr(xs, ys):
    if len(set(xs)) < 2 or len(set(ys)) < 2:
        return None
    return stats.correlation(xs, ys)


def spread(xs):
    result = dict(n=len(xs), mean=stats.mean(xs), sd=stats.pstdev(xs),
                  median=stats.median(xs), declining=sum(x < 0 for x in xs))
    if len(xs) > 1:
        cuts = stats.quantiles(xs, n=10, method="inclusive")
        result.update(p10=cuts[0], p90=cuts[-1])
    return result


def snapshots(db):
    # Store all role rows first. Average a player's defensive profiles once.
    rows = defaultdict(list)
    for pid, year, attr, value, cap in db.execute(
            "SELECT player_id,season,attribute,value,potential FROM player_ability_history"):
        for key, (column, _, _) in SKILLS.items():
            if attr == column or (column.startswith("fielder_info.") and attr.startswith(column)):
                rows[pid, year, key].append((value, cap))
                break
    result = defaultdict(dict)
    for (pid, year, key), pairs in rows.items():
        result[year][pid, key] = tuple(stats.mean(x) for x in zip(*pairs))
    return result


def exists(db, table):
    return bool(db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name=?",
                           (table,)).fetchone())


def draft_pairs(db):
    if not exists(db, "founding_ability_sample"):
        return None
    pool = [(chosen, json.loads(raw)) for chosen, raw in db.execute(
        "SELECT selected, ratings FROM founding_ability_sample")]
    result = []
    for x, y in combinations(sorted(SKILLS), 2):
        row = dict(x=x, y=y)
        for name, selected in (("pool", False), ("selected", True)):
            pairs = [(p[x], p[y]) for chosen, p in pool
                     if (chosen or not selected) and x in p and y in p]
            if pairs:
                r = corr(*zip(*pairs))
                row[name] = dict(n=len(pairs), r=-r if r is not None and "reaction" in (x, y) else r)
        if "pool" in row:
            result.append(row)
    return result or None


def adjusted(xs, ys, groups):
    buckets = defaultdict(list)
    for x, y, group in zip(xs, ys, groups):
        if group is not None:
            buckets[group].append((x, y))
    a, b = [], []
    for pairs in buckets.values():
        if len(pairs) < 2:
            continue
        mx, my = map(stats.mean, zip(*pairs))
        for x, y in pairs:
            a.append(x-mx)
            b.append(y-my)
    return dict(n=len(a), r=corr(a, b))


def matched(data):
    # Largest contrast among adjacent initial ratings within one origin.
    by_origin = defaultdict(list)
    for row in data:
        by_origin[row["origin"]].append(row)
    limit = stats.pstdev(r["initial"] for r in data) * .05
    pairs = []
    for group in by_origin.values():
        group.sort(key=lambda r: r["initial"])
        for a, b in zip(group, group[1:]):
            if b["initial"]-a["initial"] <= limit:
                pairs.append((a, b))
    if not pairs:
        return None
    return [{k: r[k] for k in ("id", "origin", "initial", "growth", "final")}
            for r in max(pairs, key=lambda pair: abs(pair[0]["growth"]-pair[1]["growth"]))]


def collect(db, start=None, end=None, founding=False):
    if "natural_traits" not in {r[1] for r in db.execute("PRAGMA table_info(player_info)")}:
        raise ValueError("PR #525 natural_traits missing. Advance the season after upgrading.")
    history = snapshots(db)
    if not history:
        raise ValueError("No ability snapshots. Advance into the next season first.")
    start = min(history) if start is None else start
    end = max(history) if end is None else end
    if start not in history or end not in history or start >= end:
        raise ValueError(f"Select two increasing snapshot years from {sorted(history)}")
    gaps = {}
    if exists(db, "player_learning_history"):
        gaps = {(pid, year): json.loads(raw) for pid, year, raw in db.execute(
            "SELECT player_id,season,gaps FROM player_learning_history WHERE season IN (?,?)",
            (start, end))}
    profile_year = "d.season" if "season" in {r[1] for r in db.execute(
        "PRAGMA table_info(player_development)")} else "NULL"
    people = db.execute(f"""
        SELECT p.id,p.last_name,p.first_name,p.natural_traits,d.origin,d.draft_pick,d.profile,
               s.position,{profile_year} FROM player_info p JOIN player_development d ON d.player_id=p.id
        JOIN defense_skills s ON s.player_id=p.id ORDER BY p.id""")
    records = []
    for pid, last, first, raw, origin, pick, profile, pos, year in people:
        if raw is None or (founding and pick is None):
            continue
        traits = json.loads(raw)
        profile = json.loads(profile)
        if founding and profile.get("body"):
            raise ValueError("New draft model detected. Omit --founding-525.")
        curves = profile.get("curves") or []
        if curves and profile.get("timing_curve"):
            curves = [*curves, profile["timing_curve"]]
        age = profile["age"] + start - year if year and "age" in profile else None
        for i, (key, (column, span, weights)) in enumerate(SKILLS.items()):
            if (pid, key) not in history[start] or (pid, key) not in history[end]:
                continue
            if column.startswith("pitcher_info.") and pos != "P":
                continue
            if column.startswith("batter_info.") and pos == "P":
                continue
            a, cap = history[start][pid, key]
            b, _ = history[end][pid, key]
            unit = 3.6 if key == "velocity" else 1
            sign = -1 if key == "reaction" else 1
            row = dict(id=pid, last_name=last, first_name=first, position=pos, origin=origin,
                       skill=key, start=start, end=end, initial=a*unit, final=b*unit,
                       growth=(b-a)*unit*sign, ceiling=cap*unit, headroom=(cap-a)*unit*sign,
                       latest_rate=curves[i]["rate"] if i < len(curves) else None,
                       latest_mastery=curves[i]["mastery"] if i < len(curves) else None)
            observed = [(y, sign*values[pid, key][0]) for y, values in history.items()
                        if start <= y <= end and (pid, key) in values]
            peak = max(sorted(observed), key=lambda entry: entry[1])[0]
            row.update(start_age=age, peak_age=age+peak-start if age is not None else None,
                       peak_at_boundary=peak in (start, end), learned_growth=None,
                       physical_growth=None, learning_fraction=None)
            if all(i < len(gaps.get((pid, y), ())) for y in (start, end)):
                room = gaps[pid, start][i]
                learned = room - gaps[pid, end][i]
                row.update(learned_growth=learned*unit, physical_growth=row["growth"]-learned*unit,
                           learning_fraction=learned/room if room > 1e-8 else None)
            row.update({k: v for k, v in traits.items() if k != "seed"})
            if founding:
                bonus = span * (sum(traits[k]*w for k, w in weights.items()) - .5)
                row["without_bonus"] = (a - sign*bonus)*unit
            records.append(row)
    if not records:
        raise ValueError("No players with traits and matching start/end snapshots.")
    return records


def summarize(rows, founding=False):
    skills = defaultdict(dict)
    for row in rows:
        skills[row["skill"]][row["id"]] = row
    report = dict(start=rows[0]["start"], end=rows[0]["end"],
                  players=len({r["id"] for r in rows}), skills={}, pairs=[])
    for key, group in skills.items():
        data = list(group.values())
        orient = -1 if key == "reaction" else 1
        growth = [r["growth"] for r in data]
        initial = [orient*r["initial"] for r in data]
        headroom = [r["headroom"] for r in data]
        by_origin = defaultdict(list)
        for r in data:
            by_origin[r["origin"]].append(r["growth"])
        minimum = max(1e-8, .05*stats.pstdev(initial))
        for r in data:
            r["attainment"] = r["growth"]/r["headroom"] if r["headroom"] >= minimum else None
        def related(field, other):
            pairs = [(r[field], r[other]) for r in data if r[field] is not None and r[other] is not None]
            return corr(*zip(*pairs)) if pairs else None

        def distribution(field):
            xs = [r[field] for r in data if r[field] is not None]
            return spread(xs) if xs else None

        report["skills"][key] = dict(
            matched_example=matched(data), observed_peak_age=distribution("peak_age"),
            boundary_peaks=sum(r["peak_at_boundary"] for r in data),
            attainment=distribution("attainment"), minimum_headroom=minimum,
            learned_growth=distribution("learned_growth"), physical_growth=distribution("physical_growth"),
            learning_fraction=distribution("learning_fraction"),
            r_learning_attainment=related("learning", "attainment"),
            r_learning_fraction=related("learning", "learning_fraction"),
            r_learning_rate=related("learning", "latest_rate"),
            r_trait_rate={t: related(t, "latest_rate") for t in SKILLS[key][2]},
            r_trait_ceiling={t: corr([r[t] for r in data], [orient*r["ceiling"] for r in data])
                             for t in SKILLS[key][2]},
            growth=spread(growth), initial_headroom=spread(headroom),
            growth_by_origin={k: spread(v) for k, v in by_origin.items()},
            r_headroom_growth=corr(headroom, growth),
            r_trait_initial={t: corr([r[t] for r in data], initial) for t in SKILLS[key][2]},
            r_learning_growth=corr([r["learning"] for r in data], growth))
    for x, y in combinations(sorted(skills), 2):
        ids = sorted(skills[x].keys() & skills[y].keys())
        if not ids:
            continue

        def values(key, field):
            sign = -1 if key == "reaction" and field != "growth" else 1
            return [sign*skills[key][pid][field] for pid in ids]

        pair = dict(x=x, y=y, n=len(ids))
        for field in ["initial", "final", "growth"] + (["without_bonus"] if founding else []):
            pair["r_"+field] = corr(values(x, field), values(y, field))
        group = [skills[x][pid] for pid in ids]
        for field, labels in (
                ("origin", [r["origin"] for r in group]),
                ("origin_age", [(r["origin"], math.floor(r["start_age"]))
                                if r["start_age"] is not None else None for r in group])):
            pair["growth_within_"+field] = adjusted(values(x, "growth"), values(y, "growth"), labels)
        report["pairs"].append(pair)
    return report


def write_csv(rows, stream):
    writer = csv.DictWriter(stream, fieldnames=list(rows[0]), lineterminator="\n")
    writer.writeheader()
    writer.writerows(rows)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--start", type=int)
    parser.add_argument("--end", type=int)
    parser.add_argument("--founding-525", action="store_true",
                        help="Only for leagues created by the original PR #525 additive draft model")
    parser.add_argument("--csv", action="store_true", help="Print individual rows instead of JSON")
    parser.add_argument("--output", type=Path, help="Write JSON directly as UTF-8")
    parser.add_argument("--csv-output", type=Path, help="Write CSV directly as UTF-8 with BOM")
    args = parser.parse_args()
    if args.csv and (args.output or args.csv_output):
        parser.error("--csv is for stdout only. Use --csv-output to write a file.")
    try:
        source = db_from_env().resolve()
        outputs = [p.resolve() for p in (args.output, args.csv_output) if p]
        for x, y in combinations([source, *outputs], 2):
            if x == y or (x.exists() and y.exists() and x.samefile(y)):
                parser.error("Database and output paths must be distinct.")
        for path in outputs:
            if path.exists() and not path.is_file():
                parser.error(f"Not a regular file: {path}")
        with sqlite3.connect(source.as_uri()+"?mode=ro", uri=True) as db:
            db.execute("BEGIN")
            rows = collect(db, args.start, args.end, args.founding_525)
            report = summarize(rows, args.founding_525)
            if not args.csv:
                report["draft_pairs"] = draft_pairs(db)
        if args.csv:
            write_csv(rows, sys.stdout)
        elif args.output or args.csv_output:
            if args.output:
                args.output.write_text(json.dumps(report, indent=2, allow_nan=False)+"\n",
                                       encoding="utf-8")
            if args.csv_output:
                with args.csv_output.open("w", encoding="utf-8-sig", newline="") as stream:
                    write_csv(rows, stream)
        else:
            print(json.dumps(report, indent=2, allow_nan=False))
    except (ValueError, sqlite3.Error, KeyError, OSError) as err:
        parser.exit(1, f"{err}\n")


if __name__ == "__main__":
    main()
