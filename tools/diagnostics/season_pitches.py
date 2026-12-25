"""Read-only annual pitch accuracy, swing and strikeout report for SaberBB."""
import argparse
from collections import defaultdict
from contextlib import closing
import csv
from dataclasses import asdict, dataclass, fields
import json
import math
from pathlib import Path
import sqlite3
import sys

if __package__:
    from .diagnostic_db import db_from_env
else:
    from diagnostic_db import db_from_env

BALKS = {"BalkNoStop", "BalkInterruptedDelivery"}
IN_PLAY = {"Single", "Double", "Triple", "HomeRun", "FieldersChoice", "ReachedOnError",
           "Out", "DoublePlay", "SacrificeBunt"}
TERMINAL = IN_PLAY | {"Walk", "HitByPitch", "Strikeout"}
TAKES = {"Take", "Walk", "HitByPitch", "WildPitch"}
FAR = 0.5

# The count table stores the state AFTER each event, including non-pitch plays.
# Drive the two indexed lookups in half-inning order, one game at a time.
PITCHES = """
SELECT c.inning_seq,c.inning_tb,c.seq,c.ball,c.strike,p.pitch_type,p.aim_zone,
       p.aim_location_x,p.aim_location_y,p.actual_location_x,p.actual_location_y,
       b.result,{decision},b.adjusted_contact_type,{errors}
FROM count c
LEFT JOIN player_game_pitching p ON p.game_id=c.game_id AND p.count_seq=c.seq
LEFT JOIN player_game_batting b ON b.game_id=c.game_id AND b.count_seq=c.seq
WHERE c.game_id=? ORDER BY c.inning_seq,c.inning_tb,c.seq
"""


def ratio(x, n):
    return x/n if n else None


def swung(result, decision, contact):
    if decision in (0, 1):
        return bool(decision)
    if result == "Strikeout":
        return {"Take": False, "SwungAndMiss": True}.get(contact)
    if result in TAKES:
        return False
    if result in IN_PLAY or result in ("Foul", "StrikeSwung"):
        return True
    raise ValueError(f"Unknown batting result: {result}")


@dataclass(slots=True)
class Totals:
    pitches: int = 0
    pitchouts: int = 0
    distance: float = 0.
    squared: float = 0.
    abs_x: float = 0.
    abs_y: float = 0.
    aim_x: float = 0.
    aim_y: float = 0.
    actual_x: float = 0.
    actual_y: float = 0.
    target_inside: int = 0
    inside: int = 0
    far: int = 0
    swings: int = 0
    inside_swings: int = 0
    inside_unknown: int = 0
    outside_unknown: int = 0
    misses: int = 0
    inside_misses: int = 0
    fouls: int = 0
    pa: int = 0
    walks: int = 0
    hbp: int = 0
    called_k: int = 0
    swinging_k: int = 0
    unknown_k: int = 0

    measured_swings: int = 0
    zone_measured_swings: int = 0
    adapted_ms: float = 0.
    adapted_mm: float = 0.
    execution_ms: float = 0.
    execution_mm: float = 0.
    final_ms: float = 0.
    final_mm: float = 0.
    zone_final_ms: float = 0.
    zone_final_mm: float = 0.

    def add(self, aim, ax, ay, x, y, result, decision, contact, errors):
        dx, dy = x-ax, y-ay
        zone = abs(x) <= 1 and abs(y) <= 1
        self.pitches += 1
        self.pitchouts += aim in ("PitchoutLeft", "PitchoutRight")
        self.distance += math.hypot(dx, dy)
        self.squared += dx*dx + dy*dy
        self.abs_x += abs(dx)
        self.abs_y += abs(dy)
        self.aim_x += ax
        self.aim_y += ay
        self.actual_x += x
        self.actual_y += y
        self.target_inside += abs(ax) <= 1 and abs(ay) <= 1
        self.inside += zone
        self.far += math.hypot(max(abs(x)-1, 0), max(abs(y)-1, 0)) >= FAR
        self.pa += result in TERMINAL
        self.walks += result == "Walk"
        self.hbp += result == "HitByPitch"
        swing = swung(result, decision, contact)
        if swing is None:
            self.unknown_k += 1
            self.inside_unknown += zone
            self.outside_unknown += not zone
            return
        self.called_k += result == "Strikeout" and not swing
        self.swinging_k += result == "Strikeout" and swing
        self.swings += swing
        self.inside_swings += zone and swing
        if swing and all(v is not None and math.isfinite(v) for v in errors):
            ax0, az0, at, fx, fz, ft, timing_x = errors
            # Remove timing displacement before computing spatial error.
            fx -= timing_x
            self.measured_swings += 1
            self.adapted_ms += 1000 * abs(at)
            self.adapted_mm += 1000 * math.hypot(ax0, az0)
            self.execution_ms += 1000 * abs(ft - at)
            self.execution_mm += 1000 * math.hypot(fx - ax0, fz - az0)
            self.final_ms += 1000 * abs(ft)
            self.final_mm += 1000 * math.hypot(fx, fz)
            if zone:
                self.zone_measured_swings += 1
                self.zone_final_ms += 1000 * abs(ft)
                self.zone_final_mm += 1000 * math.hypot(fx, fz)
        miss = result == "StrikeSwung" or (result == "Strikeout" and swing)
        self.misses += miss
        self.inside_misses += zone and miss
        self.fouls += result == "Foul"

    def merge(self, other):
        for field in fields(self):
            setattr(self, field.name, getattr(self, field.name) + getattr(other, field.name))

    def summary(self, total):
        n = self.pitches
        k = self.called_k + self.swinging_k + self.unknown_k
        outside_swings = self.swings - self.inside_swings
        d = asdict(self)
        for key in tuple(d):
            if key.endswith(("_ms", "_mm")):
                count = self.zone_measured_swings if key.startswith("zone_") else self.measured_swings
                d["mean_" + key] = ratio(d.pop(key), count)
        for key in ("distance", "squared", "abs_x", "abs_y"):
            del d[key]
        for key in ("aim_x", "aim_y", "actual_x", "actual_y"):
            d["mean_" + key] = ratio(d.pop(key), n)
        return dict(d, pitch_share=ratio(n, total.pitches), k_per_all_pa=ratio(k, total.pa),
                    strikeouts=k, outside_swings=outside_swings,
                    mean_error=ratio(self.distance, n), rmse=math.sqrt(self.squared/n) if n else None,
                    mean_abs_x=ratio(self.abs_x, n), mean_abs_y=ratio(self.abs_y, n),
                    aim_zone_rate=ratio(self.target_inside, n), zone_rate=ratio(self.inside, n),
                    far_rate=ratio(self.far, n), whiff_rate=ratio(self.misses, self.swings),
                    zone_whiff_rate=ratio(self.inside_misses, self.inside_swings),
                    zone_swing_rate=ratio(self.inside_swings, self.inside-self.inside_unknown),
                    chase_rate=ratio(outside_swings, n-self.inside-self.outside_unknown),
                    chase_whiff_rate=ratio(self.misses-self.inside_misses, outside_swings),
                    foul_rate=ratio(self.fouls, self.swings), k_rate=ratio(k, self.pa),
                    called_k_rate=ratio(self.called_k, self.pa),
                    swinging_k_rate=ratio(self.swinging_k, self.pa),
                    bb_rate=ratio(self.walks, self.pa), hbp_rate=ratio(self.hbp, self.pa))


def game_rows(db, sql, gid, groups):
    before = None
    seen = 0
    balls = strikes = 0
    for inning, side, seq, after_b, after_s, kind, aim, ax, ay, x, y, result, decision, contact, *errors in db.execute(sql, (gid,)):
        if before != (inning, side):
            balls = strikes = 0
            before = inning, side
        count = f"{balls}-{strikes}"
        balls, strikes = after_b, after_s
        if kind is None:
            if result is not None and result not in BALKS:
                raise ValueError(f"game {gid}, seq {seq}: missing pitch")
            continue
        seen += 1
        if result in BALKS:
            continue
        if result is None or any(v is None or not math.isfinite(v) for v in (ax, ay, x, y)):
            raise ValueError(f"game {gid}, seq {seq}: missing outcome or invalid location")
        groups[kind, count].add(aim, ax, ay, x, y, result, decision, contact, errors)
    expected = db.execute("SELECT count(*) FROM player_game_pitching WHERE game_id=?", (gid,)).fetchone()[0]
    if not expected or seen != expected:
        raise ValueError(f"game {gid}: {seen}/{expected} pitches matched to count events")


def season(db, sql, year, ids, pending):
    groups = defaultdict(Totals)
    for gid in ids:
        game_rows(db, sql, gid, groups)
    overall, two = Totals(), Totals()
    pitches, counts = defaultdict(Totals), defaultdict(Totals)
    for (kind, count), group in sorted(groups.items()):
        overall.merge(group)
        pitches[kind].merge(group)
        counts[count].merge(group)
        if count.endswith("-2"):
            two.merge(group)
    return dict(year=year, games=len(ids), pending=pending, overall=overall.summary(overall),
                two_strikes=two.summary(overall),
                by_pitch={k: v.summary(overall) for k, v in pitches.items()},
                by_count={k: v.summary(overall) for k, v in counts.items()})


def audit(db, limit=30, start=None, end=None, include_partial=False, progress=False):
    cols = {row[1] for row in db.execute("PRAGMA table_info(player_game_batting)")}
    names = ("adapted_horizontal_offset_m", "adapted_vertical_offset_m", "adapted_timing_offset_sec",
             "contact_offset_x_m", "contact_offset_z_m", "timing_error", "timing_impact_x_m")
    errors = ",".join("b." + k if k in cols else "NULL" for k in names)
    sql = PITCHES.format(errors=errors, decision="b.decision_swung" if "decision_swung" in cols else "NULL")
    games, pending = defaultdict(list), defaultdict(int)
    for year, gid, date, weather in db.execute("""
            SELECT season,id,actual_date,weather FROM game
            WHERE game_type='Regular' AND season IS NOT NULL ORDER BY season,id"""):
        if (start is not None and year < start) or (end is not None and year > end):
            continue
        if date and date > "1900-01-01":
            games[year].append(gid)
        elif weather != "Rain":
            pending[year] += 1
    years = [y for y in games if include_partial or not pending[y]]
    if not years:
        raise ValueError("対象の公式戦がありません。途中の年度は --include-partial で指定できます。")
    selected = years[-limit:] if limit else years
    rows = []
    for i, year in enumerate(selected, 1):
        if progress:
            print(f"[{i}/{len(selected)}] {year} ({len(games[year])} games)", file=sys.stderr)
        rows.append(season(db, sql, year, games[year], pending[year]))
    return dict(far_distance=FAR, seasons=rows,
                skipped_pending={y: n for y, n in pending.items() if n and y not in selected})


def write_csv(report, stream):
    columns = list(report["seasons"][0]["overall"])
    writer = csv.DictWriter(stream, ["year", "games", "pending", "group", "key", *columns])
    writer.writeheader()
    for s in report["seasons"]:
        for group in ("overall", "two_strikes", "by_pitch", "by_count"):
            items = s[group].items() if group.startswith("by_") else [("", s[group])]
            for key, row in items:
                writer.writerow(dict(year=s["year"], games=s["games"], pending=s["pending"],
                                     group=group, key=key, **row))


def html(report):
    template = Path(__file__).with_suffix(".html").read_text(encoding="utf-8")
    return template.replace("/*REPORT*/", json.dumps(report, ensure_ascii=False, allow_nan=False)
                            .replace("<", "\\u003c"))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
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
        path = db_from_env().resolve()
        targets = [p.resolve() for p in (args.html, args.csv, args.output) if p]
        if len(set(targets)) != len(targets) or any(p.exists() or p == path for p in targets):
            raise ValueError("出力先にはそれぞれ異なる新しいファイル名を指定してください。")
        with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
            db.execute("BEGIN")
            report = audit(db, args.last or (30 if start is None and end is None else None),
                           start, end, args.include_partial, progress=True)
        if args.html:
            with args.html.open("x", encoding="utf-8") as f:
                f.write(html(report))
        if args.csv:
            with args.csv.open("x", newline="", encoding="utf-8-sig") as f:
                write_csv(report, f)
        if args.output:
            with args.output.open("x", encoding="utf-8") as f:
                json.dump(report, f, ensure_ascii=False, allow_nan=False, indent=2)
        if not targets:
            print(json.dumps(report, ensure_ascii=False, allow_nan=False))
    except (OSError, ValueError, sqlite3.Error) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
