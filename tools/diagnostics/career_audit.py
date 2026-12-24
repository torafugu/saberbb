"""Read a PR #519 or newer SaberBB save without mutating it. Python 3.10+."""
import argparse
import json
import os
import sqlite3
import statistics as stats
import sys
from collections import Counter, defaultdict
from datetime import date
from pathlib import Path

if __package__:
    from .career_defense import defense
else:
    from career_defense import defense


def ratio(x, y):
    return x / y if y else None


def correlation(x, y):
    if len(set(x)) > 1 and len(set(y)) > 1:
        return stats.correlation(x, y)


def rates(c):
    hits = c["single"] + c["double"] + c["triple"] + c["homerun"]
    obp = ratio(hits + c["bb"] + c["hbp"], c["ab"] + c["bb"] + c["hbp"] + c["sf"])
    slg = ratio(hits + c["double"] + 2*c["triple"] + 3*c["homerun"], c["ab"])
    denominator = c["ab"] - c["so"] - c["homerun"] + c["sf"]
    return {"bip": denominator+c["sh"], "babip": ratio(hits-c["homerun"],denominator),
                "k_rate": ratio(c["so"],c["pa"]), "bb_rate": ratio(c["bb"],c["pa"]),
                "hbp_rate": ratio(c["hbp"],c["pa"]), "hbp": c["hbp"], "bb": c["bb"], "so": c["so"],
                "pa": c["pa"], "avg": ratio(hits, c["ab"]), "obp": obp, "slg": slg,
                "ops": obp+slg if obp is not None and slg is not None else None,
                "hr": c["homerun"], "outs": c["outs"], "era": ratio(27*c["earned_runs"], c["outs"])}


def ranks(records):
    result = {}
    for team, pct in records.items():
        if pct is not None:
            result[team] = 1 + sum((v > pct) + 0.5*(v == pct)
                                   for k, v in records.items() if k != team and v is not None)
    return result


def summarize(players, counts, abilities):
    totals = Counter()
    values = defaultdict(list)
    for pid in players:
        totals.update(counts[pid])
        for key, value in abilities.get(pid, {}).items():
            values[key].append(value)
    grouped = {}
    for key, xs in values.items():
        top = sorted(xs, reverse=True)[:6 if key.startswith("pitcher") else 9]
        grouped[key] = {"n": len(xs), "mean": stats.mean(xs), "sd": stats.pstdev(xs),
                            "top_mean": stats.mean(top)}
    return dict(players=len(players), **rates(totals), abilities=grouped)


def movement(players, counts, current, following):
    pairs = defaultdict(list)
    for pid in players:
        for key, v in current.get(pid, {}).items():
            if key in following.get(pid, {}):
                use = "outs" if key.startswith("pitcher") else "pa"
                pairs[key].append((counts[pid][use], following[pid][key]-v))
    result = {}
    for key, values in pairs.items():
        x, y = zip(*values)
        result[key] = {"n": len(x), "mean_change": stats.mean(y),
                           "exposure": "outs" if key.startswith("pitcher") else "pa",
                           "correlation": correlation(x, y)}
    return result


def audit(db):
    db.row_factory = sqlite3.Row
    db.execute("BEGIN")
    if not db.execute("SELECT 1 FROM stat_cache_state WHERE ready=1").fetchone():
        raise ValueError("Statistics cache is not ready. Run --rebuild-stats separately.")
    teams = {r["id"]: r for r in db.execute("SELECT id,name,league_id FROM team")}
    roster = list(db.execute("""SELECT p.id,p.team_id,p.birth_date,d.position,v.draft_pick
        FROM player_info p JOIN defense_skills d ON d.player_id=p.id
        LEFT JOIN player_development v ON v.player_id=p.id"""))
    entered, departed = {}, {}
    if db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='season_turnover'").fetchone():
        for year, team, old, new in db.execute("SELECT season,team_id,outgoing,incoming FROM season_turnover"):
            entered[new] = year + 1
            departed[old] = year, team
    draft = defaultdict(list)
    for p in roster:
        if p["draft_pick"] and teams and p["id"] not in entered:
            slot = (p["draft_pick"]-1) % len(teams) + 1
            for role in {p["position"], "pitchers" if p["position"] == "P" else "hitters"}:
                draft[departed.get(p["id"], (None, p["team_id"]))[1], role].append(slot)
    report = {"draft": [{"team": t, "name": teams[t]["name"], "role": k,
                             "picks": len(v), "mean_slot": stats.mean(v)}
                        for (t, k), v in sorted(draft.items())], "seasons": [], "warnings": []}
    history = defaultdict(lambda: defaultdict(dict))
    for year, pid, attr, value in db.execute("""SELECT season,player_id,attribute,value
            FROM player_ability_history WHERE attribute NOT LIKE 'fielder_info.%'"""):
        history[year][pid][attr] = value
    results = defaultdict(lambda: defaultdict(Counter))
    for home, away, year, h, a in db.execute("""SELECT home_team_id,away_team_id,season,
            home_points,away_points FROM game WHERE game_type='Regular'
            AND actual_date!='1900-01-01' AND home_points IS NOT NULL AND away_points IS NOT NULL"""):
        for team, scored, allowed in [(home,h,a),(away,a,h)]:
            results[year][team].update(g=1,w=int(scored>allowed),l=int(scored<allowed),
                                       runs=scored, allowed=allowed)
    if not results:
        raise ValueError("No completed regular season games")
    rollup, report["calendar"] = defense(db, results, report["warnings"])
    previous = {}
    for year, games in sorted(results.items()):
        counts = defaultdict(Counter)
        affiliations = {}
        for table, cols in [("batting","ab,single,double,triple,homerun,pa,bb,hbp,sf,sh,so"),
                            ("pitching","outs,earned_runs")]:
            for row in db.execute(f"SELECT player_id,team_id,{cols} FROM player_{table}_history WHERE season=?", (year,)):
                pid = row["player_id"]
                if affiliations.setdefault(pid, row["team_id"]) != row["team_id"]:
                    raise ValueError("Multi-team season found. Split roster analysis is unsupported.")
                counts[pid].update({k:row[k] for k in cols.split(",")})
        if not counts:
            raise ValueError(f"Missing annual statistics for {year}")
        if not history[year]:
            report["warnings"].append(f"{year}: no annual ability snapshot")
        leagues = defaultdict(list)
        for t in games:
            leagues[teams[t]["league_id"]].append(t)
        names = dict(db.execute("SELECT team_id,name FROM season_team_names WHERE season=?", (year,)))
        for league, ids in leagues.items():
            by_team, ages = defaultdict(list), defaultdict(list)
            players = []
            for p in roster:
                pid = p["id"]
                last, club = departed.get(pid, (year, p["team_id"]))
                if year < entered.get(pid, year) or year > last:
                    continue
                t = affiliations.get(pid, club)
                if t not in ids:
                    continue
                birth = date.fromisoformat(p["birth_date"])
                age = year - birth.year - ((birth.month,birth.day) > (4,1))
                by_team[t].append(pid)
                ages[age].append(pid)
                players.append(pid)
            pct = {t:ratio(games[t]["w"], games[t]["w"]+games[t]["l"]) for t in ids}
            rank = ranks(pct)
            old = previous.get((year-1, league), {})
            common = sorted(rank.keys() & old.keys())
            rho = correlation([rank[t] for t in common], [old[t] for t in common])
            previous[year,league] = rank
            diff = [games[t]["w"]-games[t]["l"] for t in ids]
            valid = [v for v in pct.values() if v is not None]
            summary = summarize(players, counts, history[year])
            membership = {pid:t for t,ps in by_team.items() for pid in ps}
            summary.update(year=year,league=league, defense=rollup(year,ids,membership),
                runs_per_team_game=sum(games[t]["runs"] for t in ids)/sum(games[t]["g"] for t in ids),
                max_gap=(max(diff)-min(diff))/2, win_pct_sd=stats.pstdev(valid) if valid else None,
                previous_rank_correlation=rho,
                teams=[dict(id=t,name=names.get(t,teams[t]["name"]),win_pct=pct[t],rank=rank.get(t),
                            defense=rollup(year,[t],membership), **games[t],**summarize(by_team[t],counts,history[year]))
                       for t in sorted(ids,key=lambda t:rank.get(t,999))],
                age={a:summarize(ps,counts,history[year]) for a,ps in sorted(ages.items())},
                next_year=movement(players,counts,history[year],history.get(year+1,{})))
            report["seasons"].append(summary)
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    raw = os.environ.get("SABERBB_DB", "").strip()
    if not raw:
        parser.error("Set SABERBB_DB to your existing database")
    path = Path(raw).resolve()
    db = sqlite3.connect(path.as_uri()+"?mode=ro", uri=True)
    try:
        report = audit(db)
    finally:
        db.close()
    data = json.dumps(report, ensure_ascii=False, allow_nan=False, indent=2)
    if args.output:
        with args.output.open("x", encoding="utf-8") as f:
            f.write(data)
        print("Year League AVG OPS ERA R/G Gap SD RankCorr")
        for s in report["seasons"]:
            print(s["year"], s["league"], *("-" if s[k] is None else round(s[k],4) for k in
                  ("avg","ops","era","runs_per_team_game","max_gap","win_pct_sd","previous_rank_correlation")))
        print("Year League Allowed ER Unearned Unknown Gap Errors BB HBP 180+")
        for s in report["seasons"]:
            print(s["year"],s["league"],*(s["defense"][k] for k in
                ("allowed","earned","unearned","unclassified","attribution_gap",
                 "errors","bb","hbp","appearances_180_plus")))
        for warning in report["warnings"]:
            print(warning,file=sys.stderr)
    else:
        print(data)


if __name__ == "__main__":
    try:
        main()
    except (sqlite3.Error, OSError, ValueError, KeyError) as error:
        sys.exit(f"Career audit failed: {error}")
