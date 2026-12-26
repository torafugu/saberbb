"""入団世代別の成長、起用、退団と補充を既存セーブから集計します。"""
from collections import defaultdict
import csv
import json
from pathlib import Path
from statistics import fmean

if __package__:
    from . import season_abilities as abilities
else:
    import season_abilities as abilities

balance = abilities.balance
# player_learning_history.gaps follows aptitude::SKILLS with timing appended.
INDEX = {"batting_eye": 3, "bat_control": 4, "swing_timing": 9, "control": 8}
LABELS = {k: abilities.LABELS[k] for k in INDEX}
GROUPS = {"all": "全在籍", "founders": "創設時在籍", "later": "後発入団",
          "incoming": "当年入団", "core": "主力", "reserve": "出場した控え",
          "unused": "未出場", "outgoing": "前年末退団", "retirement": "故障引退",
          "voluntary": "自主引退", "release": "戦力外", "age": "年齢帯",
          "cohort": "入団年度"}
COLUMNS = "year metric group band n missing reconstructed mean p10 p50 p90 weighted_mean initial_n initial potential_n potential paired_n paired_change split_n split_change learned residual since_entry replacement_gap league_change incumbent_effect turnover_effect usage_gap usage_effect weighted_change".split()


def mean(values):
    return fmean(values) if values else None


def summarize(ids, values, previous, initial, caps, changes, restored, weights):
    stats = abilities.distribution(values, ids, weights, previous)
    matched = ids & initial.keys() & values.keys()
    split = ids & changes.keys()
    return dict(stats, reconstructed=len(ids & restored),
                initial_n=len(matched), initial=mean([initial[i] for i in matched]),
                since_entry=mean([values[i] - initial[i] for i in matched]),
                potential_n=len(ids & caps.keys()), potential=mean([caps[i] for i in ids & caps.keys()]),
                split_n=len(split), split_change=mean([values[i] - previous[i] for i in split]),
                learned=mean([changes[i] for i in split]),
                residual=mean([values[i] - previous[i] - changes[i] for i in split]))


def audit(db, limit=30, start=None, end=None, include_partial=False):
    seasons = balance.audit(db, limit, start, end, include_partial)["seasons"]
    current, = db.execute("SELECT current_season FROM game_season").fetchone()
    founding, = db.execute("SELECT MIN(season) FROM game WHERE game_type='Regular' AND actual_date>'1900-01-01'").fetchone()
    if seasons[-1]["year"] > current:
        raise ValueError("現在年度より後に結果があります")
    people = db.execute("""SELECT p.id,p.birth_date,p.team_id,d.position
                         FROM player_info p JOIN defense_skills d ON d.player_id=p.id""").fetchall()
    births = {i: dob for i, dob, _, _ in people}
    pitchers = {i for i, _, _, pos in people if pos == "P"}
    active = {i for i, _, team, _ in people if team is not None}
    entered, exited, reasons = {}, {}, {}
    for year, old, new, reason in db.execute("SELECT season,outgoing,incoming,reason FROM season_turnover"):
        entered[new], exited[old], reasons[old] = year + 1, year, reason
    pool = active | exited.keys()
    entry = {i: entered.get(i, founding) for i in pool}
    history, caps = defaultdict(dict), defaultdict(dict)
    first = {}
    for pid, y, attr, v, cap in db.execute("""SELECT player_id,season,attribute,value,potential
            FROM player_ability_history WHERE attribute IN ('batter_info.batting_eye',
            'batter_info.bat_control','batter_info.swing_timing','pitcher_info.control')
            ORDER BY season"""):
        key = attr.split(".")[1]
        history[key, y][pid] = v
        caps[key, y][pid] = cap
        if key == "swing_timing":
            first.setdefault(pid, (y, v))
    for table, keys in (("pitcher_info", ["control"]), ("batter_info", list(INDEX)[:-1])):
        cols = {r[1] for r in db.execute(f"PRAGMA table_info({table})")}
        for key in keys:
            if key not in cols:
                continue
            for pid, v in db.execute(f"SELECT player_id,{key} FROM {table} WHERE {key} IS NOT NULL"):
                if pid in active:
                    history[key, current][pid] = v
                if key == "swing_timing":
                    first.setdefault(pid, (current, v))
    restored = defaultdict(set)
    for pid, (since, v) in first.items():
        if pid in pool and pid not in pitchers:
            for y in range(entry[pid], min(since, exited.get(pid, current) + 1)):
                history["swing_timing", y][pid] = v
                restored[y].add(pid)
    gaps = {}
    if db.execute("SELECT 1 FROM sqlite_master WHERE name='player_learning_history'").fetchone():
        gaps = {(pid, y): json.loads(raw) for pid, y, raw in
                db.execute("SELECT player_id,season,gaps FROM player_learning_history")}
    rows, warnings, last_usage = [], [], {}
    for season in seasons:
        y = season["year"]
        roster = {i for i in pool if entry[i] <= y <= exited.get(i, current)}
        prior = {i for i in pool if entry[i] <= y-1 <= exited.get(i, current)}
        weights, groups = abilities.usage(db, season, pitchers)
        groups["all"] = roster
        groups["reserve"] = groups["played"] - groups["core"]
        groups["unused"] = roster - groups["played"]
        for i in sorted(roster):
            groups["later" if i in entered else "founders"].add(i)
            if entry[i] == y:
                groups["incoming"].add(i)
            groups["age", balance.band(balance.age_at_open(y, births[i]))].add(i)
            groups["cohort", entry[i]].add(i)
        for i, last in exited.items():
            if last == y - 1:
                groups["outgoing"].add(i)
                groups[reasons[i]].add(i)
        for key, index in INDEX.items():
            role = pitchers if key == "control" else pool - pitchers
            values = history[key, y]
            prev = {i: v for i, v in history[key, y-1].items() if entry.get(i, y) < y}
            initial = {i: history[key, entry[i]][i] for i in pool & role if i in history[key, entry[i]]}
            changes = {}
            for i in roster & role & values.keys() & prev.keys():
                a, b = gaps.get((i, y-1), []), gaps.get((i, y), [])
                if index < min(len(a), len(b)):
                    changes[i] = a[index] - b[index]
            for tag, members in groups.items():
                group, band = tag if isinstance(tag, tuple) else (tag, "")
                if group not in GROUPS:
                    continue
                leaving = group in ("outgoing", "retirement", "voluntary", "release")
                ids = members & role & (pool if leaving else roster)
                if not ids:
                    continue
                year = y - int(leaving)
                stats = summarize(ids, history[key, year], {} if leaving else prev,
                                  initial, caps[key, year], {} if leaving else changes,
                                  restored[year] if key == "swing_timing" else set(),
                                  {} if leaving else weights)
                if group == "all" and stats["missing"]:
                    warnings.append(f"{y} {LABELS[key]} 欠測 {stats['missing']}人")
                if group == "all" and y > founding:
                    old = prior & role
                    if old and old <= prev.keys() and ids <= values.keys():
                        delta = stats["mean"] - fmean(prev[i] for i in old)
                        growth = sum(values[i] - prev[i] for i in old & ids) / len(ids)
                        stats.update(league_change=delta, incumbent_effect=growth,
                                     turnover_effect=delta-growth)
                if group == "all" and stats.get("weighted_mean") is not None and not stats["missing"]:
                    gap = stats["weighted_mean"] - stats["mean"]
                    stats["usage_gap"] = gap
                    if (key, y-1) in last_usage and "league_change" in stats:
                        stats["usage_effect"] = gap - last_usage[key, y-1]
                        stats["weighted_change"] = stats["league_change"] + stats["usage_effect"]
                    last_usage[key, y] = gap
                if group == "incoming" and stats["n"] == len(ids):
                    old = groups.get("outgoing", set()) & role
                    if old and old <= prev.keys():
                        stats["replacement_gap"] = stats["mean"] - fmean(prev[i] for i in old)
                rows.append(dict(year=y, metric=key, group=group, band=band, **stats))
    if not any(row["n"] for row in rows):
        raise ValueError("対象年度の能力記録がありません")
    return dict(founding=founding, years=[s["year"] for s in seasons],
                partial=[s["year"] for s in seasons if s["pending"]],
                labels=LABELS, groups=GROUPS, warnings=warnings, rows=rows)


def write_csv(report, stream):
    writer = csv.DictWriter(stream, fieldnames=COLUMNS, extrasaction="ignore")
    writer.writeheader()
    writer.writerows(report["rows"])


def html(report):
    return Path(__file__).with_suffix(".html").read_text(encoding="utf-8").replace(
        "/*REPORT*/", json.dumps(report, ensure_ascii=False, allow_nan=False).replace("<", "\\u003c"))


if __name__ == "__main__":
    abilities.run_report(__doc__, audit, html, write_csv)
