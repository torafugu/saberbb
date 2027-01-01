"""Compare saved fair batted balls and home-run rates across three lineups."""
import argparse
from bisect import bisect_right
from collections import Counter
from contextlib import closing
from dataclasses import dataclass, field
from html import escape
import json
import math
from pathlib import Path
import sqlite3

if __package__:
    from . import season_balance as balance
    from .diagnostic_db import db_from_env
    from .season_pitches import IN_PLAY, TERMINAL
else:
    import season_balance as balance
    from diagnostic_db import db_from_env
    from season_pitches import IN_PLAY, TERMINAL

GROUPS = {
    "home": "対象打線・本拠地",
    "away": "対象打線・敵地",
    "visitors": "相手打線・対象球場",
}
SPEED_EDGES = (20, 25, 30, 35, 40, 45, 50)
ANGLE_EDGES = (-10, 0, 10, 20, 25, 30, 35, 40, 50)
RESULTS = tuple(sorted(TERMINAL))
BATTING = f"""
    SELECT b.count_seq,c.inning_tb,b.result,b.outbound_result,b.launch_speed,b.launch_angle
    FROM player_game_batting b
    LEFT JOIN count c ON c.game_id=b.game_id AND c.seq=b.count_seq
    WHERE b.game_id=? AND b.result IN ({",".join("?" for _ in RESULTS)})
    ORDER BY b.count_seq
"""


@dataclass
class Profile:
    games: int = 0
    fair_batted_balls: int = 0
    home_runs: int = 0
    balls: Counter = field(default_factory=Counter)
    homers: Counter = field(default_factory=Counter)

    def add(self, result, speed, angle):
        self.fair_batted_balls += 1
        home_run = result == "HomeRun"
        self.home_runs += home_run
        if not (isinstance(speed, (int, float)) and math.isfinite(speed) and speed > 0
                and isinstance(angle, (int, float)) and math.isfinite(angle)):
            return
        band = (bisect_right(SPEED_EDGES, speed), bisect_right(ANGLE_EDGES, angle))
        self.balls[band] += 1
        self.homers[band] += home_run

    def summary(self):
        measured = sum(self.balls.values())
        return dict(games=self.games, fair_batted_balls=self.fair_batted_balls,
                    home_runs=self.home_runs, measured_batted_balls=measured,
                    unmeasured_batted_balls=self.fair_batted_balls - measured,
                    unmeasured_home_runs=self.home_runs - sum(self.homers.values()))

    def cell(self, band):
        balls = self.balls[band]
        homers = self.homers[band]
        return dict(batted_balls=balls, home_runs=homers,
                    home_run_rate=balance.ratio(homers, balls))


def collect_game(db, game_id, sides, profiles):
    for key in sides.values():
        profiles[key].games += 1
    seen = set()
    previous = None
    for seq, side, result, outbound, speed, angle in db.execute(BATTING, (game_id, *RESULTS)):
        if side not in {"Top", "Bottom"} or seq == previous:
            raise ValueError(f"試合 {game_id} の一球番号 {seq} のイニング表裏が欠損または重複しています。")
        previous = seq
        seen.add(side)
        if side in sides and result in IN_PLAY and outbound != "Foul":
            profiles[sides[side]].add(result, speed, angle)
    if seen != {"Top", "Bottom"}:
        raise ValueError(f"試合 {game_id} の打撃記録が表裏のいずれかで不足しています。")


def bands(edges):
    return [dict(min_inclusive=low, max_exclusive=high)
            for low, high in zip((None, *edges), (*edges, None))]


def distribution(profiles, totals, edges, axis):
    counts = {key: Counter() for key in profiles}
    for key, profile in profiles.items():
        for band, balls in profile.balls.items():
            counts[key][band[axis]] += balls
    return [
        dict(**band, groups={
            key: dict(batted_balls=counts[key][index],
                      share=balance.ratio(counts[key][index], totals[key]["measured_batted_balls"]))
            for key in profiles
        })
        for index, band in enumerate(bands(edges))
    ]


def audit(db, season, home_team, home_stadium):
    team = db.execute("SELECT name FROM team WHERE id=?", (home_team,)).fetchone()
    stadium = db.execute("SELECT name FROM stadium WHERE id=?", (home_stadium,)).fetchone()
    if team is None or stadium is None:
        raise ValueError(f"球団ID {home_team} と球場ID {home_stadium} を確認してください。")

    profiles = {key: Profile() for key in GROUPS}
    for game_id, host in db.execute(f"""
        SELECT g.id,g.home_team_id FROM game g
        WHERE g.season=? AND {balance.PLAYED}
          AND ((g.home_team_id=? AND g.stadium_id=?) OR (g.away_team_id=? AND g.stadium_id<>?))
        ORDER BY g.id
    """, (season, home_team, home_stadium, home_team, home_stadium)):
        sides = {"Bottom": "home", "Top": "visitors"} if host == home_team else {"Top": "away"}
        collect_game(db, game_id, sides, profiles)

    if not profiles["home"].games:
        raise ValueError(f"{season} 年に対象球団が指定球場で主催した実施済み公式戦がありません。")
    totals = {key: profile.summary() for key, profile in profiles.items()}
    speed = distribution(profiles, totals, SPEED_EDGES, axis=0)
    angle = distribution(profiles, totals, ANGLE_EDGES, axis=1)
    cells = [
        dict(speed_band=i, angle_band=j, groups={key: profile.cell((i, j)) for key, profile in profiles.items()})
        for i in range(len(speed)) for j in range(len(angle))
    ]
    return dict(season=season, home_team=dict(id=home_team, name=team[0]),
                home_stadium=dict(id=home_stadium, name=stadium[0]), groups=totals,
                launch_speed_ms=speed, launch_angle_deg=angle, home_run_rates_by_band=cells)


def band_label(band):
    low, high = band["min_inclusive"], band["max_exclusive"]
    if low is None:
        return f"{high}未満"
    if high is None:
        return f"{low}以上"
    return f"{low}以上 {high}未満"


def percentage(rate):
    return "—" if rate is None else f"{rate:.2%}"


def html(report):
    team = escape(report["home_team"]["name"])
    stadium = escape(report["home_stadium"]["name"])
    out = ["""<!doctype html><html lang="ja"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>SaberBB 打球速度・打ち出し角の比較</title><style>
body{font:15px/1.6 system-ui,sans-serif;background:#f4f7f8;color:#132e43;margin:4% auto;padding:0 3%;max-width:1100px}
div{overflow:auto}table{border-collapse:collapse;background:white;width:100%;font-variant-numeric:tabular-nums}
td,th{padding:8px 10px;white-space:nowrap;text-align:right;border-bottom:1px solid #dee8ec}
th{background:#16354d;color:white}td:first-child,th:first-child{text-align:left}
tbody tr:hover{background:#e2f3f1}small{display:block;color:#496472}
</style></head><body>""",
           f"<h1>{report['season']}年 {team}の打球速度・打ち出し角</h1>",
           f"<p>本拠地と相手打線は、{team}が{stadium}で主催した同じ実施済み公式戦。"
           "敵地は別球場でビジターとして出場した実施済み公式戦です。</p>",
           balance.table(["区分", "試合", "フェア打球", "本塁打", "速度・角度あり", "測定値不足", "うち本塁打"], [
               [GROUPS[key], group["games"], group["fair_batted_balls"], group["home_runs"],
                group["measured_batted_balls"], group["unmeasured_batted_balls"], group["unmeasured_home_runs"]]
               for key, group in report["groups"].items()
           ]),
           "<p>分布の割合は、速度・角度の両方を使えるフェア打球を各打線の分母にしています。</p>"]
    for title, key in (("打球速度（m/s）", "launch_speed_ms"), ("打ち出し角（度）", "launch_angle_deg")):
        out.extend([f"<h2>{title}の分布</h2>", balance.table([title, *GROUPS.values()], [
            [band_label(row), *[
                f"{percentage(value['share'])}<small>{value['batted_balls']:,}打球</small>"
                for value in row["groups"].values()
            ]]
            for row in report[key]
        ])])
    out.extend(["<h2>同じ速度・角度帯での本塁打率</h2>",
                "<p>各セルは公式本塁打数 ÷ その帯のフェア打球数。— は打球なし。"
                "いずれの打線にも打球がない帯は表から省いています。</p>",
                balance.table(["速度（m/s）", "角度（度）", *GROUPS.values()], [
                    [band_label(report["launch_speed_ms"][row["speed_band"]]),
                     band_label(report["launch_angle_deg"][row["angle_band"]]),
                     *[f"{percentage(cell['home_run_rate'])}"
                       f"<small>{cell['home_runs']:,}本 / {cell['batted_balls']:,}打球</small>"
                       for cell in row["groups"].values()]]
                    for row in report["home_run_rates_by_band"]
                    if any(cell["batted_balls"] for cell in row["groups"].values())
                ])])
    return "\n".join(out) + "</body></html>\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--season", type=int, required=True)
    parser.add_argument("--home-team", type=int, required=True)
    parser.add_argument("--home-stadium", type=int, required=True)
    parser.add_argument("--html", type=Path)
    parser.add_argument("--output", type=Path, help="JSON file (default stdout unless --html)")
    args = parser.parse_args()
    try:
        path = db_from_env().resolve()
        outputs = [p.resolve() for p in (args.output, args.html) if p is not None]
        if len(set(outputs)) != len(outputs) or any(p.exists() or p == path for p in outputs):
            raise ValueError("出力先にはそれぞれ異なる新しいファイル名を指定してください。")
        with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
            db.execute("BEGIN")
            report = audit(db, args.season, args.home_team, args.home_stadium)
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
