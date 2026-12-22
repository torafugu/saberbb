"""Read-only audit of PR #525 talent, shared ability correlations and development."""
import argparse
import csv
import json
import sqlite3
import statistics as stats
import sys
from collections import defaultdict
from itertools import combinations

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
    people = db.execute("""
        SELECT p.id,p.last_name,p.first_name,p.natural_traits,d.origin,d.draft_pick,d.profile,
               s.position FROM player_info p JOIN player_development d ON d.player_id=p.id
        JOIN defense_skills s ON s.player_id=p.id ORDER BY p.id""")
    records = []
    for pid, last, first, raw, origin, pick, profile, pos in people:
        if raw is None or (founding and pick is None):
            continue
        traits = json.loads(raw)
        curves = json.loads(profile).get("curves")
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
                       latest_rate=curves[i]["rate"] if curves else None,
                       latest_mastery=curves[i]["mastery"] if curves else None)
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
        report["skills"][key] = dict(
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
        report["pairs"].append(pair)
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--start", type=int)
    parser.add_argument("--end", type=int)
    parser.add_argument("--founding-525", action="store_true",
                        help="Only for leagues created by the PR #525 founding draft or later")
    parser.add_argument("--csv", action="store_true", help="Print individual rows instead of JSON")
    args = parser.parse_args()
    try:
        with sqlite3.connect(db_from_env().resolve().as_uri()+"?mode=ro", uri=True) as db:
            db.execute("BEGIN")
            rows = collect(db, args.start, args.end, args.founding_525)
        if args.csv:
            writer = csv.DictWriter(sys.stdout, fieldnames=list(rows[0]), lineterminator="\n")
            writer.writeheader()
            writer.writerows(rows)
        else:
            print(json.dumps(summarize(rows, args.founding_525), indent=2, allow_nan=False))
    except (ValueError, sqlite3.Error, KeyError) as err:
        parser.exit(1, f"{err}\n")


if __name__ == "__main__":
    main()
