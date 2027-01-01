"""Read-only multi-season audit of actual regular games, not synthetic careers."""
import argparse
from collections import Counter, defaultdict
from contextlib import closing
from datetime import date
from html import escape
import json
import math
import sys
from pathlib import Path
import sqlite3
from statistics import mean, median

if __package__:
    from .diagnostic_db import db_from_env
else:
    from diagnostic_db import db_from_env

BANDS = ("～22", "23–25", "26–28", "29–31", "32–34", "35～", "不明")
ROLES = {"batters": "打者", "starters": "先発", "relievers": "救援"}
FIELDS = {"batting": "pa ab single double triple homerun bb hbp sf so",
          "pitching": "games starts outs earned_runs unclassified_runs hits bb so"}
PLAYED = "g.game_type='Regular' AND g.actual_date>'1900-01-01'"
TEAM_TARGETS = {"avg": (.210, .300), "hr": (4, 11), "era": (2.0, 4.5)}
TARGET_LABELS = {"avg": "打率", "hr": "本塁打", "era": "防御率"}
TARGET_STAT_FIELDS = {"batting": "ab single double triple homerun",
                      "pitching": "outs runs earned_runs unclassified_runs"}
TARGET_REASONS = {"unattributed": "所属を特定できない成績あり", "missing_stats": "成績記録の欠落",
                  "runs_mismatch": "投手の失点とスコアが不一致", "unclassified_runs": "自責点の未分類あり",
                  "no_at_bats": "打数なし", "no_outs": "投球アウトなし"}


def ratio(n, d):
    return n / d if d else None


def age_at_open(year, birth):
    try:
        born = date.fromisoformat(birth)
        age = year - born.year - ((born.month, born.day) > (4, 1))
        return age if 0 < age < 100 else None
    except (TypeError, ValueError):
        return None


def band(age):
    if age is None:
        return BANDS[-1]
    return BANDS[sum(age > upper for upper in (22, 25, 28, 31, 34))]


def lines(db, year, kind):
    fields = FIELDS[kind].split()
    sums = ",".join(f"SUM(c.{name})" for name in fields)
    # Aggregate across trades before deciding whether a player is a regular.
    for pid, birth, *values in db.execute(f"""
            SELECT c.player_id,p.birth_date,{sums}
            FROM game g JOIN game_{kind}_stat_cache c ON c.game_id=g.id
            LEFT JOIN player_info p ON p.id=c.player_id
            WHERE {PLAYED} AND g.season=? GROUP BY c.player_id""", (year,)):
        yield pid, age_at_open(year, birth), dict(zip(fields, values))


def ages(players):
    known = [age for age, _ in players if age is not None]
    counts = Counter(band(age) for age, _ in players)
    use = Counter()
    for age, workload in players:
        use[band(age)] += workload
    total = sum(use.values())
    return dict(n=len(players), mean=mean(known) if known else None,
                median=median(known) if known else None,
                by_age=dict(sorted(Counter(known).items())), workload=total,
                bands={b: dict(n=counts[b], share=ratio(counts[b], len(players)),
                               workload=use[b], workload_share=ratio(use[b], total))
                       for b in BANDS})


def standings(db, year):
    records = defaultdict(Counter)
    game_sides = {}
    for game_id, away, home, a, h in db.execute(f"""
            SELECT id,away_team_id,home_team_id,away_points,home_points
            FROM game g WHERE {PLAYED} AND season=?""", (year,)):
        if a is None or h is None:
            raise ValueError(f"{year} 年の試合に得点がありません")
        game_sides[game_id] = {away: h, home: a}
        for team, scored, allowed in ((away, a, h), (home, h, a)):
            records[team].update(games=1, runs=scored, wins=int(scored > allowed),
                                 losses=int(scored < allowed))
    leagues = defaultdict(list)
    for team, league in db.execute("SELECT id,league_id FROM team"):
        if team in records:
            rec = records[team]
            leagues[league].append(rec["wins"] - rec["losses"])
    gaps = {str(k): (max(v) - min(v)) / 2 for k, v in leagues.items()}
    return records, gaps if sum(map(len, leagues.values())) == len(records) else {}, game_sides


def team_stat_counts(db, year, kind, game_sides, has_roster):
    fields = TARGET_STAT_FIELDS[kind].split()
    sums = ",".join(f"SUM(c.{field})" for field in fields)
    roster_join = ("LEFT JOIN game_roster r ON r.game_id=c.game_id AND r.player_id=c.player_id"
                   if has_roster else "")
    club = "COALESCE(r.team_id,p.team_id)" if has_roster else "p.team_id"
    appeared = "c.pa>0" if kind == "batting" else "c.games>0"
    totals, problems, seen = defaultdict(Counter), {}, set()
    for game_id, team, *values in db.execute(f"""
            SELECT g.id,{club},{sums}
            FROM game g JOIN game_{kind}_stat_cache c ON c.game_id=g.id
            LEFT JOIN player_info p ON p.id=c.player_id {roster_join}
            WHERE {PLAYED} AND g.season=? AND {appeared} GROUP BY 1,2""", (year,)):
        sides = game_sides[game_id]
        if team not in sides:
            for participant in sides:
                problems[participant] = "unattributed"
            continue
        seen.add((game_id, team))
        counts = dict(zip(fields, values))
        totals[team].update(counts)
        if kind == "pitching" and counts["runs"] != sides[team]:
            problems.setdefault(team, "runs_mismatch")
    for game_id, sides in game_sides.items():
        for team in sides:
            if (game_id, team) not in seen:
                problems.setdefault(team, "missing_stats")
    return totals, problems


def target_result(value, lower, upper, reason=None):
    if reason:
        return dict(value=None, lower=lower, upper=upper, status="unavailable", deviation=None, reason=reason)
    if value < lower:
        status, deviation = "below", value - lower
    elif value > upper:
        status, deviation = "above", value - upper
    else:
        status, deviation = "within", 0
    return dict(value=value, lower=lower, upper=upper, status=status, deviation=deviation)


def team_target_report(db, year, records, game_sides):
    tables = {name for name, in db.execute("""
        SELECT name FROM sqlite_master WHERE type='table' AND name IN ('game_roster','season_team_names')""")}
    names = dict(db.execute("SELECT id,name FROM team"))
    if "season_team_names" in tables:
        names.update(db.execute("SELECT team_id,name FROM season_team_names WHERE season=?", (year,)))
    batting, batting_problems = team_stat_counts(db, year, "batting", game_sides, "game_roster" in tables)
    pitching, pitching_problems = team_stat_counts(db, year, "pitching", game_sides, "game_roster" in tables)
    clubs = []
    for team, record in sorted(records.items()):
        games = record["games"]
        b, p = batting[team], pitching[team]
        batting_problem = batting_problems.get(team)
        era_problem = pitching_problems.get(team)
        if not era_problem and p["unclassified_runs"]:
            era_problem = "unclassified_runs"
        if not era_problem and not p["outs"]:
            era_problem = "no_outs"
        hits = b["single"] + b["double"] + b["triple"] + b["homerun"]
        hr_lower, hr_upper = TEAM_TARGETS["hr"]
        # Use exact integer bounds for 0.4 and 1.1 home runs per game.
        metrics = dict(
            avg=target_result(ratio(hits, b["ab"]), *TEAM_TARGETS["avg"],
                              batting_problem or ("no_at_bats" if not b["ab"] else None)),
            hr=target_result(b["homerun"], (hr_lower * games + 9) // 10, hr_upper * games // 10,
                             batting_problem),
            era=target_result(ratio(27 * p["earned_runs"], p["outs"]), *TEAM_TARGETS["era"], era_problem),
        )
        clubs.append(dict(team_id=team, name=names.get(team, f"球団 {team}"), games=games, metrics=metrics))

    summary = {}
    for metric in TEAM_TARGETS:
        results = [club["metrics"][metric] for club in clubs]
        counts = Counter(item["status"] for item in results)
        summary[metric] = {status: counts[status] for status in ("below", "within", "above", "unavailable")}
        summary[metric]["max_shortfall"] = max(
            (-item["deviation"] for item in results if item["status"] == "below"), default=0)
        summary[metric]["max_excess"] = max(
            (item["deviation"] for item in results if item["status"] == "above"), default=0)
    outside = sum(any(item["status"] in ("below", "above") for item in club["metrics"].values())
                  for club in clubs)
    return dict(out_of_range_teams=outside, summary=summary, teams=clubs)


def season(db, year, games, pending):
    for kind in FIELDS:
        covered = db.execute(f"""
            SELECT COUNT(*) FROM game g WHERE {PLAYED} AND g.season=?
            AND EXISTS(SELECT 1 FROM game_{kind}_stat_cache c
                       WHERE c.game_id=g.id AND c.{'pa' if kind == 'batting' else 'outs'}>0)
            """, (year,)).fetchone()[0]
        if covered != games:
            raise ValueError(f"{year} {kind} cache: {covered}/{games} games. "
                             "SaberBBで成績を再集計してください。")
    records, gaps, game_sides = standings(db, year)
    team_games = 2 * games
    teams = len(records)
    # Use integer comparisons, even for uneven schedules.
    players = {role: [] for role in ROLES}
    b, p = Counter(), Counter()
    entered = {}
    if db.execute("SELECT 1 FROM sqlite_master WHERE name='season_turnover'").fetchone():
        entered = {pid: str(y+1) for pid, y in db.execute("SELECT incoming,season FROM season_turnover")}
    cohorts = {role: Counter() for role in ROLES}
    young = Counter()
    by_age = {kind: defaultdict(Counter) for kind in FIELDS}
    for pid, age, row in lines(db, year, "batting"):
        if age is not None and age <= 25:
            young["pa"] += row["pa"]
        by_age["batting"][band(age)].update(row)
        b.update(row)
        if row["pa"] * teams >= 2 * team_games:
            players["batters"].append((age, row["pa"]))
            cohorts["batters"][entered.get(pid, "initial_or_unknown")] += 1
    for pid, age, row in lines(db, year, "pitching"):
        if age is not None and age <= 25:
            young["outs"] += row["outs"]
        by_age["pitching"][band(age)].update(row)
        p.update(row)
        if row["starts"] * teams * 10 >= team_games:
            cohorts["starters"][entered.get(pid, "initial_or_unknown")] += 1
            players["starters"].append((age, row["outs"]))
        elif (row["games"] - row["starts"]) * teams * 5 >= team_games:
            cohorts["relievers"][entered.get(pid, "initial_or_unknown")] += 1
            players["relievers"].append((age, row["outs"]))
    hits = b["single"] + b["double"] + b["triple"] + b["homerun"]
    bases = hits + b["double"] + 2 * b["triple"] + 3 * b["homerun"]
    walks = b["bb"] + b["hbp"]
    obp = ratio(hits + walks, b["ab"] + walks + b["sf"])
    slg = ratio(bases, b["ab"])
    runs = sum(r["runs"] for r in records.values())
    rates = dict(rpg=runs / team_games, avg=ratio(hits, b["ab"]), obp=obp, slg=slg,
                 ops=obp + slg if None not in (obp, slg) else None,
                 hr_per_game=b["homerun"] / team_games,
                 k_rate=ratio(b["so"], b["pa"]), bb_rate=ratio(b["bb"], b["pa"]),
                 era=None if p["unclassified_runs"] else ratio(27 * p["earned_runs"], p["outs"]),
                 ra9=ratio(27 * runs, p["outs"]), whip=ratio(3 * (p["hits"] + p["bb"]), p["outs"]))
    for line in by_age["batting"].values():
        line["avg"] = ratio(sum(line[k] for k in ("single", "double", "triple", "homerun")), line["ab"])
        line["k_rate"] = ratio(line["so"], line["pa"])
    for line in by_age["pitching"].values():
        line["era"] = None if line["unclassified_runs"] else ratio(27 * line["earned_runs"], line["outs"])
        line["k9"] = ratio(27 * line["so"], line["outs"])
    groups = {role: ages(rows) for role, rows in players.items()}
    for role, group in groups.items():
        group["entry_year_counts"] = cohorts[role]
        group["coverage"] = ratio(group["workload"], b["pa"] if role == "batters" else p["outs"])
    return dict(year=year, age_stats=by_age, games=games, pending=pending, teams=teams, runs=runs,
                games_per_team=team_games / teams, games_behind_by_league=gaps,
                under26_pa_share=ratio(young["pa"], b["pa"]),
                under26_outs_share=ratio(young["outs"], p["outs"]),
                batting=b, pitching=p, rates=rates, core=groups,
                team_targets=team_target_report(db, year, records, game_sides))


def select_seasons(db, limit, start, end, include_partial):
    schedules = db.execute("""
        SELECT season, SUM(CASE WHEN actual_date>'1900-01-01' THEN 1 ELSE 0 END),
            SUM(CASE WHEN (actual_date IS NULL OR actual_date<='1900-01-01')
                           AND weather IS NOT 'Rain' THEN 1 ELSE 0 END)
        FROM game WHERE game_type='Regular' AND season IS NOT NULL
        GROUP BY season ORDER BY season""")
    eligible, skipped = [], []
    for year, games, pending in schedules:
        if (start is not None and year < start) or (end is not None and year > end):
            continue
        if games and (not pending or include_partial):
            eligible.append((year, games, pending))
        else:
            skipped.append(dict(year=year, games=games, pending=pending))
    if not eligible:
        raise ValueError("対象の公式戦がありません。進行中の年も含めるには --include-partial を指定してください。")
    return eligible[-limit:] if limit else eligible, skipped


def audit(db, limit=10, start=None, end=None, include_partial=False):
    eligible, skipped = select_seasons(db, limit, start, end, include_partial)
    if not db.execute("SELECT 1 FROM stat_cache_state WHERE id=1 AND ready=1").fetchone():
        raise ValueError("成績キャッシュが未作成です。SaberBBで成績画面を開いてください。")
    rows = [season(db, *args) for args in eligible]
    if db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='season_turnover_review'").fetchone():
        reviewed = {y for y, in db.execute("SELECT season FROM season_turnover_review")}
        for row in rows:
            if row["year"] not in reviewed:
                continue
            events = db.execute("""
                SELECT t.reason,d.origin FROM season_turnover t
                JOIN player_development d ON d.player_id=t.incoming
                WHERE t.season=?""", (row["year"],)).fetchall()
            row["turnover"] = dict(total=len(events), exits=Counter(reason for reason, _ in events),
                                   entrants=Counter(origin for _, origin in events))
    if db.execute("SELECT 1 FROM sqlite_master WHERE name='game_player_injury'").fetchone():
        for row in rows:
            row["injuries"] = dict(db.execute(f"""
                SELECT i.severity,COUNT(*) FROM game_player_injury i JOIN game g ON g.id=i.game_id
                WHERE {PLAYED} AND g.season=? GROUP BY i.severity""", (row["year"],)))
    if db.execute("SELECT 1 FROM sqlite_master WHERE name='player_development_event'").fetchone():
        changes = defaultdict(dict)
        for year, event, n in db.execute("""SELECT season,event,COUNT(*) FROM player_development_event
                                            GROUP BY season,event"""):
            changes[year][event] = n
        for row in rows:
            if row["year"] in changes:
                row["development_events"] = changes[row["year"]]
    complete = [r for r in rows if not r["pending"]]
    trend = None
    if len(complete) >= 2:
        size = min(3, len(complete) // 2)
        first, last = complete[:size], complete[-size:]

        def comparison(get):
            a, b = ([get(r) for r in group] for group in (first, last))
            if None in a + b:
                return None
            return dict(first=mean(a), last=mean(b), change=mean(b) - mean(a))

        trend = dict(first=[r["year"] for r in first], last=[r["year"] for r in last],
                     rates={k: comparison(lambda r: r["rates"][k]) for k in rows[0]["rates"]},
                     mean_age={k: comparison(lambda r: r["core"][k]["mean"]) for k in ROLES})
    return dict(seasons=rows, skipped=skipped, trend=trend)


METRICS = {"rpg": "得点/試合", "avg": "打率", "obp": "出塁率", "slg": "長打率",
           "ops": "OPS", "hr_per_game": "本塁打/試合", "k_rate": "三振率",
           "bb_rate": "四球率", "era": "防御率", "ra9": "失点/9回", "whip": "WHIP"}


def fmt(x, spec=".3f"):
    return "—" if x is None else format(x, spec)


def table(headers, rows):
    head = "".join(f"<th>{escape(str(x))}</th>" for x in headers)
    body = "".join("<tr>" + "".join(f"<td>{x}</td>" for x in row) + "</tr>" for row in rows)
    return f"<div><table><thead><tr>{head}</tr></thead><tbody>{body}</tbody></table></div>"


def target_amount(value, metric, signed=False):
    if metric == "hr":
        return fmt(value, "+d" if signed else "d") + "本"
    return fmt(value, "+.6f" if signed else ".6f").rstrip("0").rstrip(".")


def target_cell(metric, item):
    status = item["status"]
    if status == "unavailable":
        return f"判定不可<small>{TARGET_REASONS[item['reason']]}</small>"
    value = fmt(item["value"], {"avg": ".3f", "hr": "d", "era": ".2f"}[metric])
    if metric == "hr":
        value += f"本<small>目標 {item['lower']}〜{item['upper']}本</small>"
    if status != "within":
        label = "下限未満" if status == "below" else "上限超過"
        delta = target_amount(item["deviation"], metric, signed=True)
        value += f' <span class="outside">{label} {delta}</span>'
    return value


def team_targets_html(rows, years):
    out = ["""<h2>球団別の目標判定</h2>
<p>打率 .210〜.300、本塁打 1試合あたり0.4〜1.1本、防御率 2.00〜4.50。境界値を含みます。
範囲外球団数は、いずれかの指標が範囲外だった球団数です。* の年度は実施済み試合での暫定値です。</p>"""]
    summary = []
    for row, year in zip(rows, years):
        targets = row["team_targets"]
        cells = []
        for metric, stats in targets["summary"].items():
            shortfall = target_amount(-stats["max_shortfall"], metric, signed=True) if stats["below"] else "—"
            excess = target_amount(stats["max_excess"], metric, signed=True) if stats["above"] else "—"
            cells.append(f"下限未満 {stats['below']} / 上限超過 {stats['above']} / 判定不可 {stats['unavailable']}"
                         f"<small>最大下振れ {shortfall} / 最大上振れ {excess}</small>")
        summary.append([year, row["teams"], targets["out_of_range_teams"], *cells])
    out.append(table(["年度", "球団数", "範囲外球団数", *TARGET_LABELS.values()], summary))
    for index, (row, year) in enumerate(reversed(list(zip(rows, years)))):
        targets = row["team_targets"]
        body = [[escape(club["name"]), club["games"],
                 *[target_cell(metric, club["metrics"][metric]) for metric in TEAM_TARGETS]]
                for club in targets["teams"]]
        opened = " open" if index == 0 else ""
        out.append(f"<details{opened}><summary>{year}年（範囲外 {targets['out_of_range_teams']}球団）</summary>"
                   + table(["球団", "試合", *TARGET_LABELS.values()], body) + "</details>")
    return "\n".join(out)


def check_changes(trend, limits):
    checks = []
    for item in limits:
        key, _, raw = item.partition("=")
        if key not in METRICS and key not in ROLES:
            raise ValueError(f"Unknown metric: {key}")
        limit = float(raw)
        if not math.isfinite(limit) or limit < 0:
            raise ValueError(f"Invalid tolerance: {item}")
        series = "rates" if key in METRICS else "mean_age"
        values = trend[series][key] if trend else None
        change = values["change"] if values else None
        status = "unavailable" if change is None else (
            "exceeded" if abs(change) > limit and not math.isclose(abs(change), limit) else "ok")
        checks.append(dict(metric=key, change=change, limit=limit, status=status))
    return checks


def html(report):
    rows, trend = report["seasons"], report["trend"]
    out = ["""<!doctype html><html lang="ja"><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>SaberBB 年度比較</title><style>
body{font:15px/1.6 system-ui,sans-serif;background:#f4f7f8;color:#132e43;margin:4% auto;padding:0 3%;max-width:1320px}
h2{margin:2em 0 .4em}div{overflow:auto}table{border-collapse:collapse;background:white;min-width:100%;font-variant-numeric:tabular-nums}
td,th{padding:8px 10px;white-space:nowrap;text-align:right;border-bottom:1px solid #dee8ec}
th{background:#16354d;color:white;font-size:13px}td:first-child{font-weight:bold;text-align:left}
tbody tr:hover{background:#e2f3f1}small{display:block;color:#496472}i{display:block;height:5px;background:#04847b}
details{margin:.7em 0}summary{cursor:pointer;font-weight:bold}.outside{color:#982a1a;font-weight:bold}
</style>""", f"<h1>SaberBB　年度比較　{rows[0]['year']}–{rows[-1]['year']}</h1>",
           "公式戦・全球団合計。得点と本塁打は1球団1試合あたり。* は進行中、— は算出不可。"]
    if report.get("checks"):
        labels = {**METRICS, **{k: v + " 平均年齢" for k, v in ROLES.items()}}
        states = {"ok": "範囲内", "exceeded": "超過", "unavailable": "判定不可"}
        out.append(table(["指標", "前後差", "許容幅（±）", "判定"], [
            [labels[c["metric"]], fmt(c["change"], "+.5f"), c["limit"], states[c["status"]]]
            for c in report["checks"]]))
    if report["skipped"]:
        out.append("<p>未完了・未開幕で除外　" + "、".join(
            f"{s['year']}年（{s['games']}試合終了）" for s in report["skipped"]) + "</p>")
    if trend:
        out.append("<h2>完了年度の比較</h2>各年を同じ重みで平均。差は後期から前期を引いた値。")
        changes = []
        for key, label in {**METRICS, **ROLES}.items():
            age = key in ROLES
            values = trend["mean_age" if age else "rates"][key]
            spec = ".2f" if age else ".2%" if key.endswith("_rate") else ".3f"
            changes.append([label + (" 平均年齢" if age else "")] +
                           [fmt(values[col], ("+" if col == "change" else "") + spec)
                            if values else "—" for col in ("first", "last", "change")])
        out.append(table(["指標", *["・".join(map(str, trend[k])) for k in ("first", "last")], "差"], changes))
    out.append("<h2>投打バランス</h2>")
    years = [str(r["year"]) + ("*" if r["pending"] else "") for r in rows]
    out.append(table(["年度", "試合", *METRICS.values(), "最大ゲーム差"], [
        [year, r["games"], *[fmt(r["rates"][k], ".1%" if k.endswith("_rate") else ".3f")
                            for k in METRICS],
         fmt(max(r["games_behind_by_league"].values(), default=None), ".1f")]
        for year, r in zip(years, rows)]))
    out.append("<p>自責点の未分類がある年は防御率を省略。最大ゲーム差は現在のリーグ区分で各リーグの勝敗差の幅を2で割り、最大値を表示。</p>")
    out.append(team_targets_html(rows, years))
    out.append("<h2>若手起用と負傷</h2>25歳以下の担当割合は主力以外を含む。初期・不明は入団履歴がない主力人数。")
    out.append(table(["年度", "若手打席率", "若手投球アウト率", "初期・不明 打者", "同 先発", "同 救援", "負傷件数"], [
        [year, fmt(r["under26_pa_share"], ".1%"), fmt(r["under26_outs_share"], ".1%"),
         *[r["core"][role]["entry_year_counts"].get("initial_or_unknown", 0) for role in ROLES],
         sum(r["injuries"].values()) if "injuries" in r else "—"]
        for year, r in zip(years, rows)]))
    if any("turnover" in r for r in rows):
        body = []
        for year, r in zip(years, rows):
            t = r.get("turnover")
            if t is None:
                body.append([year] + ["—"] * 7)
                continue
            body.append([year, t["total"],
                         *[t["exits"].get(k, 0) for k in ("voluntary", "retirement", "release")],
                         *[t["entrants"].get(k, 0) for k in ("HighSchool", "University", "Corporate")]])
        out.append("<h2>シーズン終了後の入退団</h2>翌年度への更新時に集計。— は未更新または記録なし。")
        out.append(table(["年度", "補充数", "現役引退", "負傷引退", "戦力外", "高卒", "大卒", "社会人"], body))
    if any("development_events" in r for r in rows):
        out.append("<h2>年度更新による変化</h2>影響が出る年度に記録。イベント記録のある年のみ表示。")
        keys = ("injury_damage", "rebuild_success", "rebuild_setback", "pitch_adjustment")
        out.append(table(["年度", "後遺症発生", "フォーム改造成功", "フォーム改造に苦戦", "新球種による制球難"],
                         [[year, *[r["development_events"].get(k, 0) for k in keys]]
                          for year, r in zip(years, rows) if "development_events" in r]))
    out.append("""<h2>主力の年齢分布</h2>4月1日現在。球団平均試合数の2倍以上の打席、10%以上の先発登板、
20%以上の救援登板を基準とし、投手は先発を優先。各セルは人数・人数比と担当量の割合（緑の棒）。
担当量の分母はその役割の主力全員の打席または投球アウト。カバー率は全打者・全投手に占める担当量。
年齢不明は平均・中央値から除外。""")
    for key, name in ROLES.items():
        body = []
        for year, r in zip(years, rows):
            group = r["core"][key]
            cells = []
            for item in group["bands"].values():
                width = fmt(item["workload_share"] or 0, ".2%")
                cells.append(f"""{item['n']}人 {fmt(item['share'], '.0%')}
                    <small>{fmt(item['workload_share'], '.1%')}</small><i style="width:{width}"></i>""")
            body.append([year, group["n"], fmt(group["mean"], ".1f"), fmt(group["median"], ".1f"),
                         fmt(group["coverage"], ".1%"), *cells])
        out.append(f"<h3>{name}</h3>" + table(["年度", "人数", "平均", "中央値", "カバー率", *BANDS], body))
    return "\n".join(out) + "</html>\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--last", type=int, help="Latest N eligible seasons (default 10, or all in range)")
    parser.add_argument("--from-season", type=int)
    parser.add_argument("--to-season", type=int)
    parser.add_argument("--include-partial", action="store_true")
    parser.add_argument("--check", action="append", default=[], metavar="METRIC=LIMIT",
                        help="Maximum absolute change in period means, repeatable: " +
                             ", ".join([*METRICS, *ROLES]))
    parser.add_argument("--html", type=Path)
    parser.add_argument("--output", type=Path, help="JSON file (default stdout unless --html)")
    args = parser.parse_args()
    start, end = args.from_season, args.to_season
    if args.last is not None and args.last < 1 or None not in (start, end) and start > end:
        parser.error("Invalid season range or --last")
    limit = args.last or (10 if start is None and end is None else None)
    try:
        db_path = db_from_env().resolve()
        targets = [path.resolve() for path in (args.output, args.html) if path]
        if len(set(targets)) != len(targets) or db_path in targets:
            raise ValueError("Use separate paths for the database, HTML and JSON")
        for path in targets:
            if path.exists():
                raise ValueError(f"Output already exists: {path}")
        with closing(sqlite3.connect(db_path.as_uri() + "?mode=ro", uri=True)) as db:
            db.execute("BEGIN")
            report = audit(db, limit, start, end, args.include_partial)
        report["checks"] = check_changes(report["trend"], args.check)
        if args.html:
            with args.html.open("x", encoding="utf-8") as f:
                f.write(html(report))
        if args.output:
            with args.output.open("x", encoding="utf-8") as f:
                json.dump(report, f, ensure_ascii=False, indent=2)
        elif not args.html:
            print(json.dumps(report, indent=2))
        for check in report["checks"]:
            print(f"{check['metric']}: {check['status']} (delta={fmt(check['change'], '+.6f')}, "
                  f"limit={check['limit']})", file=sys.stderr)
        if any(c["status"] == "unavailable" for c in report["checks"]):
            return 2
        if any(c["status"] == "exceeded" for c in report["checks"]):
            return 1
        return 0
    except (sqlite3.Error, ValueError, OSError) as exc:
        parser.error(str(exc))


if __name__ == "__main__":
    sys.exit(main())
