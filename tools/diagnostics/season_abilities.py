"""年度ごとの投打能力分布。SABERBB_DB を読み取り専用で開きます。"""
import argparse
from collections import defaultdict
from contextlib import closing
import csv
import json
import math
from pathlib import Path
import sqlite3
from statistics import fmean, pstdev

if __package__:
    from . import season_balance as balance
else:
    import season_balance as balance

LABELS = {
    "control": "制球力", "velocity": "基準球速 (km/h)", "stamina": "スタミナ",
    "mastery": "実戦球種の平均習熟度", "arsenal": "実戦球種数（直球含む）",
    "batting_eye": "選球眼", "bat_control": "バットコントロール",
    "swing_timing": "スイングタイミング",
    "swing_speed": "スイング速度 (m/s)",
}
FIELDS = {"pitcher_info": ("control", "velocity", "stamina"),
          "batter_info": ("batting_eye", "bat_control", "swing_speed")}
GROUPS = {"all": "全在籍選手", "played": "出場選手", "core": "主力",
          "rookies": "年度更新で入団", **{b: b + "歳" for b in balance.BANDS[:-1]}}
STATS = ("n", "reconstructed", "missing", "mean", "sd", "min", "p10", "p25", "p50", "p75", "p90",
         "max", "weighted_mean", "paired_n", "paired_change")


def distribution(values, members, weights, previous):
    ids = members.intersection(values)
    xs = sorted(values[i] for i in ids)
    n = len(xs)
    result = dict(n=n, missing=len(members)-n)
    if not n:
        return result

    def percentile(q):
        i = (n - 1) * q / 100
        lo = int(i)
        return xs[lo] + (xs[math.ceil(i)] - xs[lo]) * (i - lo)

    total = sum(weights.get(i, 0) for i in ids)
    paired = ids.intersection(previous)
    result.update(mean=fmean(xs), sd=pstdev(xs), min=xs[0], max=xs[-1],
                  weighted_mean=(math.fsum(values[i]*weights.get(i, 0) for i in ids) / total
                                 if total else None),
                  paired_n=len(paired),
                  paired_change=fmean(values[i]-previous[i] for i in paired) if paired else None)
    result.update({f"p{q}": percentile(q) for q in (10, 25, 50, 75, 90)})
    return result


def initial_mastery(kind, control):
    # src/domain/development/pitches.rs: initial() for new pitches without development records.
    center, scale = {"FourSeamFastball": (0., 1.), "Curveball": (.8, .016)}.get(kind, (.9, .018))
    return min(90., max(40., 60. + 12. * (control-center)/scale))


def snapshot(db, year, current, roster):
    values = {key: {} for key in LABELS}
    pitches = defaultdict(list)
    if year == current:
        # Rookies have no history until their first rollover.
        for table, fields in FIELDS.items():
            for pid, *row in db.execute(f"SELECT player_id,{','.join(fields)} FROM {table}"):
                if pid in roster:
                    for key, value in zip(fields, row):
                        values[key][pid] = value
        for pid, kind, control, mastery in db.execute("""
                SELECT s.player_id,s.pitch_type,s.control,d.mastery FROM pitch_skill s
                LEFT JOIN pitch_development d USING(player_id,pitch_type)"""):
            if pid in roster:
                pitches[pid].append(initial_mastery(kind, control) if mastery is None else mastery)
    else:
        for pid, attr, value in db.execute("""
                SELECT player_id,attribute,value FROM player_ability_history
                WHERE season=? AND (attribute LIKE 'pitcher_info.%' OR attribute LIKE 'batter_info.%')""",
                                           (year,)):
            table, _, key = attr.partition(".")
            if pid in roster and (key in FIELDS.get(table, ()) or attr == "batter_info.swing_timing"):
                values[key][pid] = value
        for pid, mastery in db.execute("""
                SELECT player_id,mastery_before FROM pitch_development_history
                WHERE season=? AND mastery_before>=40""", (year,)):
            if pid in roster:
                pitches[pid].append(mastery)
    for pid, levels in pitches.items():
        values["arsenal"][pid] = len(levels)
        values["mastery"][pid] = fmean(levels)
    values["velocity"] = {pid: v*3.6 for pid, v in values["velocity"].items()}
    return values


def usage(db, row, pitchers):
    weights, groups = {}, defaultdict(set)
    games, teams = row["games"] * 2, row["teams"]
    for kind in balance.FIELDS:
        for pid, _, stats in balance.lines(db, row["year"], kind):
            if (kind == "pitching") != (pid in pitchers):
                continue
            if kind == "batting":
                if stats["pa"] > 0:
                    weights[pid] = stats["pa"]
                if stats["pa"] * teams >= 2 * games:
                    groups["core"].add(pid)
            elif stats["games"]:
                weights[pid] = stats["outs"]
                if stats["starts"] * teams * 10 >= games:
                    groups["starters"].add(pid)
                elif (stats["games"] - stats["starts"]) * teams * 5 >= games:
                    groups["relievers"].add(pid)
    groups["core"].update(groups["starters"] | groups["relievers"])
    groups["played"] = set(weights)
    return weights, groups


def audit(db, limit=30, start=None, end=None, include_partial=False):
    summary = balance.audit(db, limit, start, end, include_partial)
    current, = db.execute("SELECT current_season FROM game_season").fetchone()
    players = db.execute("""SELECT p.id,p.birth_date,p.team_id,d.position
                            FROM player_info p JOIN defense_skills d ON p.id=d.player_id""").fetchall()
    births = {pid: dob for pid, dob, _, _ in players}
    pitchers = {pid for pid, _, _, pos in players if pos == "P"}
    active = {pid for pid, _, team, _ in players if team is not None}
    arrivals, exits = {}, {}
    for y, old, new in db.execute("SELECT season,outgoing,incoming FROM season_turnover"):
        arrivals[new], exits[old] = y+1, y
    seasons, warnings = [], []
    # Timing was fixed until its first recorded rollover, including for retirees.
    stored, first = {}, {}
    if any(r[1] == "swing_timing" for r in db.execute("PRAGMA table_info(batter_info)")):
        stored = dict(db.execute("SELECT player_id,swing_timing FROM batter_info WHERE swing_timing IS NOT NULL"))
    for pid, y, v in db.execute("""SELECT player_id,season,value FROM player_ability_history
            WHERE attribute='batter_info.swing_timing' ORDER BY season"""):
        first.setdefault(pid, (y, v))
    previous = {}
    for row in summary["seasons"]:
        year = row["year"]
        if year > current:
            raise ValueError(f"{year}: 現在のシーズンより後に結果があります。")
        # The offseason also writes next-year values for players leaving that winter.
        roster = {i for i in active | exits.keys()
                  if arrivals.get(i, year) <= year <= exits.get(i, current)}
        values = snapshot(db, year, current, roster)
        reconstructed = set()
        for pid in roster - pitchers:
            since, value = first.get(pid, (current, stored.get(pid)))
            if year == current and pid in stored:
                values["swing_timing"][pid] = stored[pid]
            elif year < since and value is not None:
                values["swing_timing"][pid] = value
                reconstructed.add(pid)
        weights, groups = usage(db, row, pitchers)
        groups["all"] = roster
        groups["rookies"] = {i for i in roster if arrivals.get(i) == year}
        for i in roster:
            groups[balance.band(balance.age_at_open(year, births.get(i)))].add(i)
        if not seasons or seasons[-1]["year"] != year-1:
            previous = {}
        if set(weights) - roster:
            warnings.append(f"{year}: 在籍を確認できない出場選手 {len(set(weights)-roster)}人")
        stats = {}
        for key, data in values.items():
            is_pitcher = key not in FIELDS["batter_info"] and key != "swing_timing"
            pool = roster & pitchers if is_pitcher else roster - pitchers
            names = list(GROUPS) + (["starters", "relievers"] if is_pitcher else [])
            stats[key] = {g: distribution(data, groups[g] & pool, weights, previous.get(key, {}))
                          for g in names}
            if key == "swing_timing":
                for g in names:
                    stats[key][g]["reconstructed"] = len(groups[g] & reconstructed)
            missing = stats[key]["all"]["missing"]
            if missing:
                warnings.append(f"{year} {LABELS[key]}: {missing}人分の記録なし")
        previous = values
        seasons.append(dict(year=year, source="current" if year == current else "history",
                            games=row["games"], pending=row["pending"], rates=row["rates"], metrics=stats))
    if not any(m["all"]["n"] for s in seasons for m in s["metrics"].values()):
        raise ValueError("対象年度の能力値がありません。")
    return dict(seasons=seasons, warnings=warnings, skipped=summary["skipped"],
                labels=LABELS, groups={**GROUPS, "starters": "主力先発", "relievers": "主力救援"})


def write_csv(report, stream):
    writer = csv.writer(stream)
    writer.writerow(["year", "source", "metric", "group", *STATS, "rpg", "k_rate", "bb_rate"])
    for season in report["seasons"]:
        for key, groups in season["metrics"].items():
            for group, stats in groups.items():
                writer.writerow([season["year"], season["source"], key, group,
                                 *(stats.get(k) for k in STATS),
                                 *(season["rates"][k] for k in ("rpg", "k_rate", "bb_rate"))])


def html(report):
    template = Path(__file__).with_suffix(".html").read_text(encoding="utf-8")
    return template.replace("/*REPORT*/", json.dumps(report, ensure_ascii=False, allow_nan=False)
                            .replace("<", "\\u003c"))


def run_report(description, audit, html, write_csv):
    parser = argparse.ArgumentParser(description=description)
    parser.add_argument("--last", type=int)
    parser.add_argument("--from-season", type=int)
    parser.add_argument("--to-season", type=int)
    parser.add_argument("--include-partial", action="store_true")
    parser.add_argument("--html", type=Path)
    parser.add_argument("--csv", type=Path)
    parser.add_argument("--output", type=Path, help="JSON")
    args = parser.parse_args()
    start, end = args.from_season, args.to_season
    if args.last is not None and args.last < 1 or None not in (start, end) and start > end:
        parser.error("Invalid season range or --last")
    try:
        path = balance.db_from_env().resolve()
        outputs = [p.resolve() for p in (args.output, args.csv, args.html) if p]
        if len(set(outputs)) != len(outputs) or any(p.exists() or p == path for p in outputs):
            raise ValueError("出力先にはそれぞれ異なる新しいファイル名を指定してください。")
        with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
            db.execute("BEGIN")
            report = audit(db, args.last or (30 if start is None and end is None else None),
                           start, end, args.include_partial)
        if args.html:
            with args.html.open("x", encoding="utf-8") as f:
                f.write(html(report))
        if args.csv:
            with args.csv.open("x", newline="", encoding="utf-8-sig") as f:
                write_csv(report, f)
        if args.output:
            with args.output.open("x", encoding="utf-8") as f:
                json.dump(report, f, ensure_ascii=False, allow_nan=False, indent=2)
        if not outputs:
            print(json.dumps(report, ensure_ascii=False, allow_nan=False))
    except (OSError, ValueError, sqlite3.Error) as error:
        parser.error(str(error))


def main():
    run_report(__doc__, audit, html, write_csv)


if __name__ == "__main__":
    main()
