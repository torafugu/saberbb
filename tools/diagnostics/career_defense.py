"""Defensive side of a career audit. All reads share the caller's snapshot."""

from collections import Counter, defaultdict
from statistics import mean


def ratio(n, d):
    return n / d if d else None


def field_rates(c):
    chances = c["putouts"] + c["assists"] + c["errors"]
    return {
        "putouts": c["putouts"],
        "assists": c["assists"],
        "errors": c["errors"],
        "chances": chances,
        "fielding_pct": ratio(chances - c["errors"], chances),
        "tagged_plays": c["tagged"],
        "handling_failures": c["failed"],
        "clean_handling_rate": ratio(c["tagged"] - c["failed"], c["tagged"]),
    }


def summarize(c):
    unearned = c["charged"] - c["earned"] - c["unknown"]
    return dict(
        allowed=c["allowed"],
        charged=c["charged"],
        earned=c["earned"],
        unearned=unearned,
        unclassified=c["unknown"],
        attribution_gap=c["allowed"] - c["charged"],
        bb=c["bb"],
        hbp=c["hbp"],
        strikeouts=c["so"],
        faced=c["faced"],
        walk_rate=ratio(c["bb"], c["faced"]),
        hbp_rate=ratio(c["hbp"], c["faced"]),
        strikeout_rate=ratio(c["so"], c["faced"]),
        appearances=c["appearances"],
        missing_pitch_counts=c["missing"],
        starts_150_plus=c["long_starts"],
        appearances_180_plus=c["extreme"],
        **field_rates(c),
    )


def defense(db, games, warnings):
    """Use the actual game roster for historical defensive assignments."""
    selected = """g.game_type='Regular' AND g.actual_date!='1900-01-01'
                  AND g.home_points IS NOT NULL AND g.away_points IS NOT NULL"""
    calendar = {}
    for year, n, start, end, wrong_plan, wrong_actual in db.execute("""
        SELECT season,COUNT(*),MIN(planned_date),MAX(planned_date),
            SUM(CAST(substr(planned_date,1,4) AS INTEGER)<>season),
            SUM(CASE WHEN actual_date!='1900-01-01' AND
                CAST(substr(actual_date,1,4) AS INTEGER)<>season THEN 1 ELSE 0 END)
        FROM game WHERE game_type='Regular' GROUP BY season ORDER BY season"""):
        calendar[year] = {
            "scheduled": n,
            "first": start,
            "last": end,
            "planned_year_mismatch": wrong_plan,
            "actual_year_mismatch": wrong_actual,
        }
        if wrong_plan or wrong_actual:
            warnings.append(
                f"{year}: calendar mismatches planned={wrong_plan}, actual={wrong_actual}; check overlapping fatigue histories"
            )
    sides = {}
    for gid, year, home, away, h, a in db.execute(f"""
            SELECT id,season,home_team_id,away_team_id,home_points,away_points
            FROM game g WHERE {selected}"""):
        sides[gid, home] = (year, Counter(allowed=a))
        sides[gid, away] = (year, Counter(allowed=h))
    roles = defaultdict(Counter)
    outings = defaultdict(list)
    fallback = Counter()

    def rows(source, fields, extra="", player="player_id", where=""):
        return db.execute(f"""SELECT f.game_id,COALESCE(r.team_id,p.team_id),r.team_id,{fields}
            FROM {source} f JOIN game g ON g.id=f.game_id
            LEFT JOIN game_roster r ON r.game_id=f.game_id AND r.player_id=f.{player}
            LEFT JOIN player_info p ON p.id=f.{player} {extra}
            WHERE {selected} {where}""")

    def side(gid, team, historical):
        if historical is None:
            fallback[gid] += 1
        if (gid, team) not in sides:
            raise ValueError(f"Cannot assign defensive record to a team in game {gid}")
        return sides[gid, team]

    for gid, t, h, pos, po, a, e in rows(
        "game_fielding_stat_cache", "f.position,f.putouts,f.assists,f.errors"
    ):
        year, c = side(gid, t, h)
        for dest in (c, roles[year, t, pos]):
            dest.update(putouts=po, assists=a, errors=e)
    for gid, t, h, pos, count, failed in rows(
        "player_game_fielding",
        """f.catch_fielder_position,COUNT(*),
            SUM(CASE WHEN f.catch_type='Fumble' OR f.error_type NOT IN ('','None')
                THEN 1 ELSE 0 END)""",
        player="catch_fielder_id",
        where="""AND f.catch_type IN ('DirectFly','BounceCatch','FinalPickup','Fumble')
            GROUP BY f.game_id,2,3,f.catch_fielder_position""",
    ):
        year, c = side(gid, t, h)
        for dest in (c, roles[year, t, pos]):
            dest.update(tagged=count, failed=failed)
    workload = db.execute(
        "SELECT 1 FROM sqlite_master WHERE type='table' AND name='game_pitcher_workload'"
    ).fetchone()
    join = (
        """LEFT JOIN game_pitcher_workload w ON w.game_id=f.game_id
              AND w.player_id=f.player_id"""
        if workload
        else ""
    )
    fields = """f.player_id,f.starts,f.outs,f.runs,f.earned_runs,f.unclassified_runs,
                f.so,f.bb,f.hbp,f.faced,""" + ("w.pitches" if workload else "NULL")
    for gid, t, h, pid, start, outs, r, er, u, k, b, hbp, bf, n in rows(
        "game_pitching_stat_cache", fields, join, where="AND f.games>0"
    ):
        year, c = side(gid, t, h)
        c.update(
            appearances=1,
            missing=int(n is None),
            long_starts=int(start and (n or 0) >= 150),
            extreme=int((n or 0) >= 180),
            charged=r,
            earned=er,
            unknown=u,
            so=k,
            bb=b,
            hbp=hbp,
            faced=bf,
        )
        if (n or 0) >= 150 or b + hbp >= 8 or r >= 10:
            c["flagged"] = 1
        outings[year, t].append(
            {
                "game_id": gid,
                "team_id": t,
                "player_id": pid,
                "starter": bool(start),
                "pitches": n,
                "outs": outs,
                "bb": b,
                "hbp": hbp,
                "runs": r,
                "earned": er,
                "unclassified": u,
            }
        )
    if fallback:
        warnings.append(
            f"Current team used for missing roster entries in {len(fallback)} games"
        )
    if db.execute(
        "SELECT 1 FROM sqlite_master WHERE type='table' AND name='game_bullpen'"
    ).fetchone():
        for (
            gid,
            t,
            n,
            total,
            peak,
        ) in db.execute(f"""SELECT b.game_id,b.team_id,COUNT(*),SUM(b.entering),MAX(b.entering)
              FROM game_bullpen b JOIN game g ON g.id=b.game_id
              WHERE {selected} GROUP BY b.game_id,b.team_id"""):
            c = sides[gid, t][1]
            c.update(bullpen_n=n, entering=total, peak=peak)
    grouped = defaultdict(list)
    for (gid, t), (year, c) in sides.items():
        grouped[year, t].append((gid, c))
    snapshots = defaultdict(list)
    for year, pid, key, v in db.execute("""SELECT season,player_id,attribute,value
           FROM player_ability_history WHERE attribute LIKE 'fielder_info.%'"""):
        snapshots[year, key].append((pid, v))

    def rollup(year, ids, membership):
        total, ordinary = Counter(), Counter()
        flagged = []
        mismatch = []
        missing = []
        peaks = []
        for t in ids:
            for gid, c in grouped[year, t]:
                total.update(c)
                if c["bullpen_n"]:
                    peaks.append(c["peak"])
                if c["charged"] != c["allowed"]:
                    mismatch.append(gid)
                if not c["appearances"]:
                    missing.append(gid)
                if c["flagged"]:
                    flagged.append(gid)
                else:
                    ordinary.update(c)
        if mismatch or missing:
            warnings.append(
                f"{year} teams {ids}: gaps in {len(mismatch)} lines, missing pitching in {len(missing)}"
            )
        by_pos = defaultdict(Counter)
        for (y, t, pos), values in roles.items():
            if y == year and t in ids:
                by_pos[pos].update(values)
        abilities = {}
        for (y, key), values in snapshots.items():
            if y == year:
                xs = [v for pid, v in values if membership.get(pid) in ids]
                if xs:
                    abilities[key] = {"n": len(xs), "mean": mean(xs)}
        lines = [row for t in ids for row in outings[year, t]]
        n = sum(games[year][t]["g"] for t in ids)
        return dict(
            **summarize(total),
            team_games=n,
            bullpen_records=total["bullpen_n"],
            mean_entering_load=ratio(total["entering"], total["bullpen_n"]),
            max_entering_load=max(peaks, default=None),
            positions={pos: field_rates(v) for pos, v in by_pos.items()},
            ratings=abilities,
            unmatched_games=mismatch,
            missing_pitching_games=missing,
            flagged_team_games=len(flagged),
            flagged_allowed=total["allowed"] - ordinary["allowed"],
            ordinary_allowed_per_game=ratio(ordinary["allowed"], n - len(flagged)),
            ordinary_unearned=ordinary["charged"]
            - ordinary["earned"]
            - ordinary["unknown"],
            most_pitches=sorted(
                (l for l in lines if l["pitches"] is not None),
                key=lambda l: -l["pitches"],
            )[:5],
            most_free_passes=sorted(lines, key=lambda l: -(l["bb"] + l["hbp"]))[:5],
        )

    return rollup, calendar
