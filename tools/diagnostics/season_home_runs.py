"""Read-only home and away home-run splits from saved regular-season games."""
import argparse
from collections import defaultdict
from contextlib import closing
from dataclasses import dataclass
from html import escape
import json
from pathlib import Path
import sqlite3

if __package__:
    from . import season_balance as balance
    from .diagnostic_db import db_from_env
    from .season_pitches import TERMINAL
else:
    import season_balance as balance
    from diagnostic_db import db_from_env
    from season_pitches import TERMINAL

SIDES = {"home": "ホーム", "away": "ビジター"}
TERMINAL_RESULTS = tuple(sorted(TERMINAL))
TERMINAL_PARAMS = ",".join("?" for _ in TERMINAL_RESULTS)


@dataclass
class Split:
    games: int = 0
    pa: int = 0
    home_runs: int = 0
    opponent_pa: int = 0
    opponent_home_runs: int = 0

    def add(self, own, opponent):
        self.games += 1
        self.pa += own[0]
        self.home_runs += own[1]
        self.opponent_pa += opponent[0]
        self.opponent_home_runs += opponent[1]

    def summary(self):
        def batting(pa, hr):
            return dict(pa=pa, home_runs=hr, home_run_rate=balance.ratio(hr, pa),
                        home_runs_per_game=balance.ratio(hr, self.games))

        return dict(games=self.games, own=batting(self.pa, self.home_runs),
                    opponent=batting(self.opponent_pa, self.opponent_home_runs))


def select_teams(selectors, available, names, historical):
    aliases = {team: {names[team].casefold()} for team in available}
    for (_, team), name in historical.items():
        if team in aliases:
            aliases[team].add(name.casefold())
    selected = {}
    for value in selectors:
        query = value.strip().casefold()
        if not query:
            raise ValueError("--team に球団名またはIDを指定してください。")
        if query.isdecimal():
            matches = available & {int(query)}
        else:
            matches = {team for team, labels in aliases.items() if query in labels}
            if not matches:
                matches = {team for team, labels in aliases.items() if any(name.startswith(query) for name in labels)}
        if not matches:
            raise ValueError(f"対象期間に球団 {value!r} の実施済み公式戦がありません。")
        if len(matches) > 1:
            options = "、".join(f"{names[team]} ({team})" for team in sorted(matches))
            raise ValueError(f"球団名 {value!r} が複数に該当します。IDを指定してください。{options}")
        selected[next(iter(matches))] = None
    return list(selected) if selectors else sorted(available)


def game_batting(db, year, game_id, cache_ready):
    # Start from count so each event can look up its batting row by (game_id, count_seq).
    params = (game_id, *TERMINAL_RESULTS)
    halves = {side: (pa, hr) for side, pa, hr in db.execute(f"""
        SELECT c.inning_tb,COUNT(*),SUM(b.result='HomeRun')
        FROM count c CROSS JOIN player_game_batting b
        WHERE c.game_id=? AND b.game_id=c.game_id AND b.count_seq=c.seq
              AND b.result IN ({TERMINAL_PARAMS})
        GROUP BY c.inning_tb""", params)}
    logged = db.execute(f"""
        SELECT COUNT(*),COALESCE(SUM(result='HomeRun'),0) FROM player_game_batting
        WHERE game_id=? AND result IN ({TERMINAL_PARAMS})""", params).fetchone()
    joined = (sum(pa for pa, _ in halves.values()), sum(hr for _, hr in halves.values()))
    if set(halves) != {"Top", "Bottom"} or joined != logged:
        raise ValueError(f"{year} 年 試合 {game_id} の打撃記録とイニング表裏が一致しません。")
    if cache_ready:
        cached = db.execute("""
            SELECT SUM(pa),SUM(homerun) FROM game_batting_stat_cache WHERE game_id=?""", (game_id,)).fetchone()
        if logged != cached:
            raise ValueError(f"{year} 年 試合 {game_id} の打席・本塁打数が成績キャッシュと一致しません。")
    return halves["Top"], halves["Bottom"]


def audit(db, limit=30, start=None, end=None, include_partial=False, selectors=()):
    seasons, skipped = balance.select_seasons(db, limit, start, end, include_partial)
    tables = {name for name, in db.execute("SELECT name FROM sqlite_master WHERE type='table'")}
    stadium_column = "stadium_id" if any(col[1] == "stadium_id" for col in db.execute("PRAGMA table_info(game)")) else "NULL"
    fixtures = {
        year: db.execute(f"""
            SELECT g.id,g.away_team_id,g.home_team_id,{stadium_column}
            FROM game g WHERE {balance.PLAYED} AND g.season=? ORDER BY g.id""", (year,)).fetchall()
        for year, _, _ in seasons
    }
    available = {team for games in fixtures.values() for _, away, home, _ in games for team in (away, home)}
    historical = {}
    if "season_team_names" in tables:
        historical = {(year, team): name for year, team, name in db.execute("""
            SELECT season,team_id,name FROM season_team_names WHERE season BETWEEN ? AND ?
            ORDER BY season""", (seasons[0][0], seasons[-1][0])) if year in fixtures}
    names = {team: f"球団 {team}" for team in available}
    names.update({team: name for (_, team), name in historical.items()})
    names.update(db.execute("SELECT id,name FROM team"))
    selected = select_teams(selectors, available, names, historical)
    stadiums = dict(db.execute("SELECT id,name FROM stadium")) if "stadium" in tables else {}
    cache_ready = {"game_batting_stat_cache", "stat_cache_state"} <= tables and db.execute(
        "SELECT 1 FROM stat_cache_state WHERE id=1 AND ready=1").fetchone() is not None

    totals = {team: defaultdict(Split) for team in selected}
    by_year = {team: defaultdict(Split) for team in selected}
    by_venue = {team: defaultdict(Split) for team in selected}
    for year, games in fixtures.items():
        for game_id, away, home, stadium in games:
            if home not in totals and away not in totals:
                continue
            top, bottom = game_batting(db, year, game_id, cache_ready)
            for team, side, own, opponent in ((home, "home", bottom, top), (away, "away", top, bottom)):
                if team in totals:
                    totals[team][side].add(own, opponent)
                    by_year[team][year, side].add(own, opponent)
                    by_venue[team][stadium, side].add(own, opponent)

    clubs = []
    for team in selected:
        played_years = {year for year, _ in by_year[team]}
        annual = [dict(year=year, name=historical.get((year, team), names[team]), pending=pending,
                       **{side: by_year[team][year, side].summary() for side in SIDES})
                  for year, _, pending in seasons if year in played_years]
        venues = [
            dict(stadium_id=stadium, name=stadiums.get(stadium, f"球場 {stadium}" if stadium is not None else "球場不明"),
                 side=side, **split.summary())
            for (stadium, side), split in sorted(by_venue[team].items(),
                                                key=lambda item: (item[0][1] != "home", item[0][0] or 0))
        ]
        clubs.append(dict(team_id=team, name=annual[-1]["name"],
                          totals={side: totals[team][side].summary() for side in SIDES},
                          seasons=annual, venues=venues))
    return dict(seasons=[dict(year=year, games=games, pending=pending) for year, games, pending in seasons],
                skipped=skipped, teams=clubs)


def split_cells(split):
    cells = [split["games"]]
    for key in ("own", "opponent"):
        line = split[key]
        if not line["pa"]:
            cells.append("—")
            continue
        cells.append(f"{line['home_run_rate']:.2%}<small>{line['home_runs']:,}本 / {line['pa']:,}打席"
                     f"・{line['home_runs_per_game']:.2f}本/試合</small>")
    return cells


def side_cells(splits):
    return [cell for side in SIDES for cell in split_cells(splits[side])]


def delta_cell(splits, key):
    home, away = (splits[side][key]["home_run_rate"] for side in SIDES)
    return "—" if home is None or away is None else f"{(home - away) * 100:+.2f} pt"


def html(report):
    years = report["seasons"]
    side_headers = [f"{label} {key}" for label in SIDES.values() for key in ("試合", "自軍本塁打率", "相手本塁打率")]
    out = ["""<!doctype html><html lang="ja"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>SaberBB 本塁打率の本拠地・敵地比較</title><style>
body{font:15px/1.6 system-ui,sans-serif;background:#f4f7f8;color:#132e43;margin:4% auto;padding:0 3%;max-width:1320px}
div{overflow:auto}table{border-collapse:collapse;background:white;width:100%;font-variant-numeric:tabular-nums}
td,th{padding:8px 10px;white-space:nowrap;text-align:right;border-bottom:1px solid #dee8ec}
th{background:#16354d;color:white;font-size:13px}td:first-child,th:first-child{text-align:left}
tbody tr:hover{background:#e2f3f1}small{display:block;color:#496472}details{margin:1em 0}
summary{cursor:pointer;font-weight:bold}
</style></head><body>""",
           f"<h1>本塁打率の本拠地・敵地比較　{years[0]['year']}–{years[-1]['year']}</h1>",
           """<p>公式戦の本塁打率は本塁打数 ÷ 打席数。各セルに本塁打数・打席数・1試合あたり本塁打数を表示します。
ホームとビジターは日程上の区分です。実際の開催球場は球団ごとの明細に表示します。* は進行中の年度です。</p>
<h2>対象期間の合計</h2>"""]
    out.append(balance.table(["球団", *side_headers, "自軍 ホーム−敵地", "相手 ホーム−敵地"], [
        [escape(club["name"]), *side_cells(club["totals"]),
         delta_cell(club["totals"], "own"), delta_cell(club["totals"], "opponent")]
        for club in report["teams"]]))
    for club in report["teams"]:
        annual = []
        for row in club["seasons"]:
            year = str(row["year"]) + ("*" if row["pending"] else "")
            name = f"<small>{escape(row['name'])}</small>" if row["name"] != club["name"] else ""
            annual.append([year + name, *side_cells(row)])
        out.extend([f"<h2>{escape(club['name'])}</h2>",
                    "<details><summary>年度別</summary>",
                    balance.table(["年度", *side_headers], annual), "</details>",
                    "<details><summary>開催球場別</summary>",
                    balance.table(["球場", "区分", "試合", "自軍本塁打率", "相手本塁打率"], [
                        [escape(row["name"]), SIDES[row["side"]], *split_cells(row)] for row in club["venues"]
                    ]), "</details>"])
    return "\n".join(out) + "</body></html>\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--team", action="append", default=[], help="Club ID or name, repeatable")
    parser.add_argument("--last", type=int, help="Latest N eligible seasons (default 30, or all in range)")
    parser.add_argument("--from-season", type=int)
    parser.add_argument("--to-season", type=int)
    parser.add_argument("--include-partial", action="store_true")
    parser.add_argument("--html", type=Path)
    parser.add_argument("--output", type=Path, help="JSON file (default stdout unless --html)")
    args = parser.parse_args()
    start, end = args.from_season, args.to_season
    if args.last is not None and args.last < 1 or None not in (start, end) and start > end:
        parser.error("Invalid season range or --last")
    try:
        path = db_from_env().resolve()
        outputs = [p.resolve() for p in (args.output, args.html) if p]
        if len(set(outputs)) != len(outputs) or any(p.exists() or p == path for p in outputs):
            raise ValueError("出力先にはそれぞれ異なる新しいファイル名を指定してください。")
        with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
            db.execute("BEGIN")
            report = audit(db, args.last or (30 if start is None and end is None else None),
                           start, end, args.include_partial, args.team)
        if args.html:
            with args.html.open("x", encoding="utf-8") as stream:
                stream.write(html(report))
        if args.output:
            with args.output.open("x", encoding="utf-8") as stream:
                json.dump(report, stream, ensure_ascii=False, allow_nan=False, indent=2)
        elif not args.html:
            print(json.dumps(report, ensure_ascii=False, allow_nan=False))
    except (OSError, ValueError, sqlite3.Error) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
