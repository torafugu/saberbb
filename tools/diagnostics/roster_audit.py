"""Read-only regular-season registration, injury and pitcher workload report."""
import argparse
from collections import Counter, defaultdict
from contextlib import closing
from datetime import date, timedelta
import json
from pathlib import Path
import sqlite3

from diagnostic_db import db_from_env

STYLES = ("balanced", "batting_first", "defense_first", "condition_first")


def ratio(n, d):
    return round(n / d, 6) if d else None


def distribution(days):
    return dict(count=len(days), mean=ratio(sum(days), len(days)), histogram=Counter(days))


def columns(db, table):
    return {r[1] for r in db.execute(f"PRAGMA table_info({table})")}


def managers(db, clubs):
    policies = {}
    if columns(db, "bullpen_policy"):
        policies = {(t, m): p for t, m, p in db.execute(
            "SELECT team_id,manager_id,policy FROM bullpen_policy")}
    assigned = {}
    if columns(db, "team_manager") and columns(db, "manager"):
        style = "m.lineup_strategy" if "lineup_strategy" in columns(db, "manager") else "NULL"
        for team, mid, value in db.execute(f"""
                SELECT t.team_id,m.id,{style} FROM team_manager t JOIN manager m ON m.id=t.manager_id"""):
            assigned[team] = (mid, value or STYLES[(mid - 1) % len(STYLES)])
    result = {}
    for team, name in db.execute("SELECT id,name FROM team ORDER BY id"):
        if team in clubs:
            mid, style = assigned.get(team, (None, "balanced"))
            result[team] = dict(name=name, manager_id=mid, strategy=style,
                                bullpen_policy=policies.get((team, mid), "Balanced"))
    return result


def batting_history(db, season):
    if "pa" not in columns(db, "game_batting_stat_cache"):
        return None
    history = defaultdict(list)
    for pid, day, seq, game, *stats in db.execute("""
            SELECT b.player_id,g.actual_date,coalesce(g.seq,0),g.id,b.pa,b.ab,
              b.single+b.double+b.triple+b.homerun,b.bb+b.hbp,b.sf,
              b.single+2*b.double+3*b.triple+4*b.homerun
            FROM game_batting_stat_cache b JOIN game g ON g.id=b.game_id
            WHERE g.season=? AND g.game_type<>'Exhibition' AND g.actual_date>'1900-01-01'
            AND b.pa>0""", (season,)):
        history[pid].append(((date.fromisoformat(day), seq, game), stats))
    return history or None


def form(history, move, games):
    """Mirror batting_stat_cache::load_form_before_game for dated automatic moves."""
    if history is None or move["game_id"] is None:
        return None
    day, seq = games[move["game_id"]][:2]
    start = day - timedelta(days=14)
    lines = [stats for key, stats in history.get(move["player_id"], ())
             if start <= key[0] and key < (day, seq, move["game_id"])]
    if not lines:
        return dict(pa=0, adjustment=0.0)
    pa, ab, hits, walks, sf, bases = map(sum, zip(*lines))
    value = (hits + walks + 9.6) / (ab + walks + sf + 30) + (bases + 11.4) / (ab + 30) - .7
    return dict(pa=pa, adjustment=round(min(.4, max(-.4, value)), 6))


def move_summary(rows, team_games):
    up = [r for r in rows if r["active"]]
    down = [r for r in rows if not r["active"]]
    return dict(team_games=team_games, promotions=len(up), removals=len(down),
                promotions_by_reason=Counter(r["reason"] for r in up),
                removals_by_reason=Counter(r["reason"] for r in down),
                promotions_per_100_team_games=ratio(100 * len(up), team_games),
                game_linked_promotions=sum(r["game_id"] is not None for r in up))


def call_up_usage(by_player, history, positions, games):
    """Measure game-linked promotions through day nine, before the next removal."""
    if history is None or not positions:
        return None
    last_day = max(day for day, _ in games.values())
    counts = {"zero": 0, "one": 0, "two_plus": 0}
    details = []
    for (team, pid), events in sorted(by_player.items()):
        if positions.get(pid) in (None, "P"):
            continue
        for i, move in enumerate(events):
            gid = move["game_id"]
            if not move["active"] or gid is None:
                continue
            day, seq = games[gid]
            end = (day + timedelta(days=10), 0, 0)
            if i + 1 < len(events):
                nxt = events[i + 1]
                ng = nxt["game_id"]
                end = min(end, (*games[ng], ng) if ng is not None else (nxt["day"], 0, 0))
            lines = [(key, stats[0]) for key, stats in history.get(pid, ())
                     if key[2] in games and (day, seq, gid) <= key < end]
            first = min((key for key, _ in lines), default=None)
            complete = day + timedelta(days=9) <= last_day
            if complete:
                counts[("zero", "one", "two_plus")[min(2, len(lines))]] += 1
            details.append(dict(team_id=team, player_id=pid, promoted=move["moved_on"],
                                reason=move["reason"], games_with_pa=len(lines),
                                pa=sum(pa for _, pa in lines), complete=complete,
                                promotion_game_pa=bool(first and first[2] == gid),
                                days_to_first_pa=(first[0] - day).days if first else None))
    return dict(completed=sum(counts.values()), incomplete=len(details)-sum(counts.values()),
                promotion_game_pa=sum(row["promotion_game_pa"] for row in details),
                games_with_pa=counts, details=details)


def batting_rates(pa, ab, hits, free, sf, bases):
    avg = ratio(hits, ab)
    obp = ratio(hits + free, ab + free + sf)
    ops = round((hits + free) / (ab + free + sf) + bases / ab, 6) if ab else None
    return dict(pa=pa, avg=avg, obp=obp, ops=ops)


def farm_audit(db, games, by_player, history, positions):
    """Compare one automatic decision at a time, conditional on all earlier moves."""
    decisions = {}
    if columns(db, "registration_decision"):
        decisions = {key: json.loads(value) for key, value in db.execute("""
            SELECT d.history_id,d.detail FROM registration_decision d
            JOIN registration_history h ON h.id=d.history_id JOIN played g ON g.id=h.game_id""")}
    pitching = defaultdict(list)
    has_pitching = {"outs", "runs", "games"} <= columns(db, "game_pitching_stat_cache")
    if has_pitching:
        for pid, gid, outs, runs in db.execute("""
                SELECT player_id,game_id,outs,runs FROM game_pitching_stat_cache
                JOIN played ON id=game_id WHERE games>0"""):
            pitching[pid].append(((*games[gid], gid), outs, runs))

    def boundary(move):
        gid = move["game_id"]
        return (*games[gid], gid) if gid is not None else (move["day"], -1, -1)

    last = max(games.values())[0]
    details, effects = [], Counter()
    total = 0
    for (team, pid), events in sorted(by_player.items()):
        for i, move in enumerate(events):
            if not move["active"] or move["game_id"] is None:
                continue
            total += 1
            detail = decisions.get(move["id"])
            if not detail or "farm" not in detail:
                continue
            alternate = detail["without_farm"]
            if alternate is None:
                effect = "no_move"
            elif alternate["player_id"] != pid:
                effect = "different_player"
            elif alternate["removed_id"] != detail["removed_id"]:
                effect = "different_removal"
            else:
                effect = "same_players"
            effects[effect] += 1
            prev = events[i-1] if i and not events[i-1]["active"] else None
            following = events[i+1] if i+1 < len(events) else None
            start = boundary(move)
            end = (start[0] + timedelta(days=30), -1, -1)
            status = "complete" if last >= end[0] - timedelta(days=1) else "incomplete"
            if following and boundary(following) < end:
                end = boundary(following)
                if following["reason"] == "retirement" and following["game_id"] is not None:
                    # A career-ending injury is recorded after that game.
                    end = (*end[:2], end[2] + 1)
                status = "removed" if not following["active"] else "interrupted"
            removal = following if following and not following["active"] else None
            line = detail["farm"]
            stats = None
            if positions.get(pid) == "P" or line["innings"]:
                line["ra9"] = ratio(9 * line["runs"], line["innings"])
                if has_pitching:
                    games_pitched = [(o, r) for k, o, r in pitching[pid] if start <= k < end]
                    outs = sum(o for o, _ in games_pitched)
                    runs = sum(r for _, r in games_pitched)
                    stats = dict(games=len(games_pitched), outs=outs, runs=runs, ra9=ratio(27*runs, outs))
            else:
                line.update(batting_rates(line["ab"] + line["walks"], line["ab"], line["hits"],
                                          line["walks"], 0, line["bases"]))
                if history is not None:
                    rows = [s for k, s in history[pid] if k[2] in games and start <= k < end]
                    stats = batting_rates(*map(sum, zip(*rows))) if rows else batting_rates(0, 0, 0, 0, 0, 0)
                    stats["games_with_pa"] = len(rows)
            details.append(dict(team_id=team, player_id=pid, game_id=move["game_id"],
                                promoted=start[0].isoformat(), reason=move["reason"],
                                position=positions.get(pid), effect=effect,
                                previous_removal_cycle=decisions.get(prev["id"], {}).get("cycle") if prev else None,
                                days_to_next_removal=(removal["day"]-start[0]).days if removal else None,
                                next_reason=removal["reason"] if removal else None,
                                follow_up=status, first_team_30d=stats, **detail))
    return dict(game_linked=total, recorded=len(details), missing=total-len(details),
                effects=effects, follow_up=Counter(d["follow_up"] for d in details),
                training_changes=sum(d.get("cycle") != d.get("cycle_before_training") for d in details),
                training_observed=sum("cycle" in d for d in details), details=details)


def prior_pitching(db, season):
    """Historical regular-season context only. Missing history is not a rookie flag."""
    if not {"saves", "holds"} <= columns(db, "game_pitching_stat_cache"):
        return {}
    result = {}
    for pid, years, last, games, starts, saves, holds, outs, runs in db.execute("""
            SELECT p.player_id, COUNT(DISTINCT g.season), MAX(g.season), SUM(p.games),
                   SUM(p.starts), SUM(p.saves), SUM(p.holds), SUM(p.outs), SUM(p.runs)
            FROM game_pitching_stat_cache p JOIN game g ON g.id=p.game_id
            WHERE g.season<? AND g.game_type='Regular' AND g.actual_date>'1900-01-01'
              AND p.games>0 GROUP BY p.player_id""", (season,)):
        result[pid] = dict(seasons=years, last_season=last, games=games, starts=starts,
                           relief=games-starts, saves=saves, holds=holds, outs=outs, runs=runs,
                           ra9=ratio(27*runs, outs))
    return result


def pitcher_callups(db, games, by_player, positions, season):
    """One row per automatic promotion. Only recorded reviews establish eligibility."""
    if not positions or not {"outs", "runs", "games", "starts"} <= columns(db, "game_pitching_stat_cache"):
        return None

    def key(gid):
        return (*games[gid], gid)

    schedule = defaultdict(list)
    for gid, away, home in db.execute("SELECT id,away_team_id,home_team_id FROM played"):
        for team in (away, home):
            schedule[team].append(key(gid))
    for dates in schedule.values():
        dates.sort()
    roles = {}
    if columns(db, "game_bullpen"):
        roles = {(gid, pid): role for gid, pid, role in db.execute("""
            SELECT game_id,player_id,role FROM game_bullpen JOIN played ON id=game_id""")}
    outings = defaultdict(list)
    for gid, pid, outs, runs, starts in db.execute("""
            SELECT game_id,player_id,outs,runs,starts FROM game_pitching_stat_cache
            JOIN played ON id=game_id WHERE games>0"""):
        role = "Starter" if starts else roles.get((gid, pid), "ReliefUnknown")
        if not starts and role == "Starter":
            role = "ReliefUnknown"
        outings[pid].append((key(gid), outs, runs, role))
    if not outings:
        return None

    history = prior_pitching(db, season)
    observed = {}
    if columns(db, "game_pitcher_review"):
        for gid, team, details in db.execute("""
                SELECT game_id,team_id,details FROM game_pitcher_review JOIN played ON id=game_id"""):
            for row in json.loads(details):
                observed[gid, team, row["player_id"]] = row

    def totals(lines):
        outs = sum(x[1] for x in lines)
        runs = sum(x[2] for x in lines)
        return dict(games=len(lines), outs=outs, runs=runs, ra9=ratio(27*runs, outs))

    def split(lines):
        return {role: totals([x for x in lines if x[3] == role]) for role in sorted({x[3] for x in lines})}

    last = max(games.values())[0]
    details, pooled, gates, retained = [], [], Counter(), Counter()
    for (team, pid), events in sorted(by_player.items()):
        if positions.get(pid) != "P":
            continue
        for i, move in enumerate(events):
            if not move["active"] or move["game_id"] is None:
                continue
            start = key(move["game_id"])
            cutoff = (start[0] + timedelta(days=30), -1, -1)
            following = events[i+1] if i+1 < len(events) else None
            end = (last + timedelta(days=1), -1, -1)
            if following:
                gid = following["game_id"]
                end = key(gid) if gid is not None else (following["day"], -1, -1)
                if following["reason"] == "retirement" and gid is not None:
                    end = (*end[:2], gid + 1)
            prior = totals([x for x in outings[pid] if x[0] < start])
            lines = sorted(x for x in outings[pid] if start <= x[0] < end)
            early = [x for x in lines if x[0] < cutoff]
            pooled.extend(early)
            reached = 0 if prior["outs"] >= 54 else None
            outs = prior["outs"]
            for k, n, _, _ in lines:
                outs += n
                if reached is None and outs >= 54:
                    reached = (k[0]-start[0]).days

            # The promotion happens after that game's review. The review that
            # removes the pitcher happens before his last (excluded) game.
            dates = [k for k in schedule[team] if start <= k < end]
            checks = [k for k in dates if k > start]
            if following and not following["active"] and following["reason"] != "retirement" and following["game_id"]:
                checks.append(end)
            rows, blocked = [], Counter()
            for k in checks:
                row = observed.get((k[2], team, pid))
                if row is None:
                    continue
                removed = k == end
                rows.append(dict(game_id=k[2], date=k[0].isoformat(), removed=removed, **row))
                gates[row["gate"]] += 1
                if row["vulnerable"] and not removed:
                    reason = row["gate"]
                    if reason == "qualified":
                        reason = ("cooldown" if row["cooldown"] else
                                  "coverage_short" if row["coverage_short"] else "other_priority")
                    blocked[reason] += 1
                    retained[reason] += 1
            details.append(dict(team_id=team, player_id=pid, promoted=move["moved_on"],
                                game_id=move["game_id"], reason=move["reason"],
                                prior_seasons=history.get(pid), season_before=prior, days_to_season_18_ip=reached,
                                days_to_observed_threshold=next(
                                    ((date.fromisoformat(v["date"])-start[0]).days for v in rows
                                     if "required_outs" in v and v["season_outs"] >= v["required_outs"]), None),
                                team_games_30d=sum(k < cutoff for k in dates),
                                days_to_first_outing=(lines[0][0][0]-start[0]).days if lines else None,
                                first_30d=totals(early), roles_30d=split(early), stint=totals(lines),
                                follow_up=("removed" if following and not following["active"] and end < cutoff else
                                           "complete" if end >= cutoff else "incomplete"),
                                days_to_removal=(following["day"]-start[0]).days
                                if following and not following["active"] else None,
                                next_reason=following["reason"] if following else None,
                                review_games=len(checks), recorded=len(rows), retained_at_risk=blocked or None,
                                reviews=rows))
    # Use the same entry cohort at each horizon even when an early removal
    # would otherwise make a late-season promotion look fully observed.
    follow_up = {}
    for days in (30, 60, 90):
        cohort = [x for x in details if (last-date.fromisoformat(x["promoted"])).days >= days-1]
        removed = [x for x in cohort if x["days_to_removal"] is not None and x["days_to_removal"] < days]
        follow_up[str(days)] = dict(eligible=len(cohort), removed=len(removed),
                                    by_reason=Counter(x["next_reason"] for x in removed))
    return dict(promotions=len(details), roles_30d=split(pooled), follow_up=follow_up,
                review_games=sum(x["review_games"] for x in details),
                recorded=sum(x["recorded"] for x in details), gates=gates,
                retained_at_risk=retained, details=details)


def transactions(db, games, clubs, team_games, history, positions, season):
    dates = [g[0] for g in games.values()]
    rows = []
    for r in db.execute("""SELECT * FROM registration_history
            WHERE moved_on BETWEEN ? AND ? ORDER BY moved_on,id""", (min(dates).isoformat(), max(dates).isoformat())):
        if r["team_id"] in clubs and (r["game_id"] is None or r["game_id"] in games):
            rows.append(dict(r, day=date.fromisoformat(r["moved_on"])))
    by_player = defaultdict(list)
    for r in rows:
        by_player[r["team_id"], r["player_id"]].append(r)
    stays, returns, players = [], [], []
    for (team, pid), events in sorted(by_player.items()):
        cycles = 0
        for i, (a, b) in enumerate(zip(events, events[1:])):
            days = (b["day"] - a["day"]).days
            if a["active"] and not b["active"]:
                stays.append(days)
            if a["active"] or not b["active"] or a["reason"] == "retirement":
                continue
            cycles += 1
            next_down = events[i + 2] if i + 2 < len(events) and not events[i + 2]["active"] else None
            pair = dict(team_id=team, player_id=pid, position=positions.get(pid),
                        removed=a["moved_on"], reason=a["reason"], returned=b["moved_on"],
                        return_reason=b["reason"], farm_days=days,
                        next_removal=next_down and next_down["moved_on"],
                        next_reason=next_down and next_down["reason"],
                        days_to_next_removal=next_down and (next_down["day"] - b["day"]).days)
            if positions.get(pid) not in ("P", None):
                pair.update(form_at_removal=form(history, a, games),
                            form_at_return=form(history, b, games))
            returns.append(pair)
        up = sum(e["active"] for e in events)
        players.append(dict(team_id=team, player_id=pid, promotions=up,
                            removals=len(events)-up, round_trips=cycles))
    performance = [r for r in returns if r["reason"] == "performance"]
    repeats = [r for r in performance if r["next_reason"] == "performance"]
    teams = {t: dict(**club, **move_summary([r for r in rows if r["team_id"] == t], team_games[t]))
             for t, club in clubs.items()}
    strategies = {}
    for style in sorted({c["strategy"] for c in clubs.values()}):
        ids = [t for t, c in clubs.items() if c["strategy"] == style]
        strategies[style] = dict(teams=ids, **move_summary(
            [r for r in rows if r["team_id"] in ids], sum(team_games[t] for t in ids)))
    summary = dict(total=move_summary(rows, sum(team_games.values())), teams=teams,
                   by_strategy=strategies, active_days=distribution(stays),
                   farm_days=distribution([r["farm_days"] for r in returns]),
                   pitcher_callups=pitcher_callups(db, games, by_player, positions, season),
                   farm_audit=farm_audit(db, games, by_player, history, positions),
                   call_up_usage=call_up_usage(by_player, history, positions, games),
                   performance_returns=len(performance),
                   performance_returns_day_10=sum(r["farm_days"] == 10 for r in performance),
                   repeat_performance_removals=len(repeats),
                   day_10_then_performance_removal=sum(r["farm_days"] == 10 for r in repeats),
                   returns=returns, players=players)
    return summary, by_player


def injury_audit(db, games, moves):
    teams = dict(db.execute("SELECT id,team_id FROM player_info"))
    roster = {}
    if columns(db, "game_roster"):
        roster = {(g, p): t for g, p, t in db.execute(
            "SELECT game_id,player_id,team_id FROM game_roster JOIN played ON id=game_id")}
    events, keys, delays, matched = [], set(), [], set()
    for r in db.execute("""SELECT * FROM game_player_injury JOIN played ON id=game_id
                            ORDER BY injured_on,game_id,player_id"""):
        pid, game = r["player_id"], r["game_id"]
        keys.add((game, pid))
        start = date.fromisoformat(r["injured_on"])
        end = date.fromisoformat(r["eligible_on"])
        team = roster.get((game, pid), teams.get(pid))
        candidates = moves.get((team, pid), []) if moves is not None else []
        # Moves are pregame except for same-game retirements. Exclude later
        # moves on the same roster spell once another transaction intervenes.
        def after_injury(m):
            if m["day"] != start:
                return m["day"] > start
            if m["game_id"] == game:
                return m["reason"] == "retirement"
            return m["game_id"] is not None and (games[m["game_id"]][1], m["game_id"]) > (games[game][1], game)

        move = next((m for m in candidates if m["day"] < end and after_injury(m)), None)
        if move and move["active"]:
            move = None
        delay = (move["day"] - start).days if move else None
        if move:
            delays.append(delay)
            matched.add(move["id"])
        events.append(dict(player_id=pid, team_id=team, game_id=game, severity=r["severity"],
                           region=r["region"], injured_on=r["injured_on"],
                           removal_reason=move and move["reason"], days_to_removal=delay))
    report = dict(events=len(events), players=len({e["player_id"] for e in events}),
                  by_severity=Counter(e["severity"] for e in events),
                  by_region=Counter(e["region"] for e in events), details=events)
    if moves is not None:
        removed = {e["player_id"] for e in events if e["removal_reason"]}
        report.update(distinct_removals=len(matched), removed_players=len(removed), player_removal_rate=ratio(len(removed), report["players"]),
                      event_removal_rate=ratio(len(delays), len(events)), days_to_removal=distribution(delays),
                      matched_reasons=Counter(e["removal_reason"] for e in events if e["removal_reason"]))
    return report, keys


def pitching(db, games, injured):
    workload = {(r["game_id"], r["player_id"]): dict(r) for r in db.execute(
        "SELECT w.* FROM game_pitcher_workload w JOIN played ON w.game_id=played.id")}
    bullpen = {}
    if columns(db, "game_bullpen"):
        bullpen = {(r["game_id"], r["player_id"]): r for r in db.execute(
            "SELECT b.* FROM game_bullpen b JOIN played ON b.game_id=played.id")}
    starts = {}
    if columns(db, "game_pitching_stat_cache"):
        starts = {(g, p): s for g, p, s in db.execute(
            "SELECT game_id,player_id,starts FROM game_pitching_stat_cache JOIN played ON game_id=id WHERE games>0")}
    days = defaultdict(set)
    for g, pid in workload:
        days[pid].add(games[g][0])
    # Include inactive snapshots here only, so resting pitchers are not counted as outings.
    selection = defaultdict(Counter)
    for key, b in bullpen.items():
        load = b["entering"] / b["reference_pitches"]
        band = "under25" if load < .25 else "25to50" if load < .5 else "50plus"
        line = selection[band]
        line.update(snapshots=1, outings=int(key in workload),
                    prepared_only=int(key not in workload and b["warmup"] > 0),
                    unused=int(key not in workload and b["warmup"] == 0))
    groups = defaultdict(Counter)
    for key in sorted(workload.keys() | bullpen.keys()):
        game, pid = key
        w, b = workload.get(key, {}), bullpen.get(key)
        warm = b["warmup"] if b else 0
        if not w and not warm:
            continue
        day = games[game][0]
        streak = 1
        while day - timedelta(days=streak) in days[pid]:
            streak += 1
        bucket = str(streak) if streak < 4 else "4+"
        kind = ("prepared_only" if not w else "starter" if starts.get(key)
                else "relief" if key in starts or warm == 10 else "unclassified")
        pitches, picks = w.get("pitches", 0), w.get("pickoffs", 0)
        cost = pitches + .25 * picks + warm
        labels = [("by_player", pid), ("by_use", kind), ("overall", "total"),
                  ("by_role", b["role"] if b else "unknown")]
        if w:
            labels.append(("by_consecutive_day", bucket))
            if kind == "relief":
                labels.append(("relief_by_consecutive_day", bucket))
        for label in labels:
            c = groups[label]
            c.update(events=1, outings=int(bool(w)), prepared_only=int(not w),
                     injuries=int(injured is not None and key in injured), pitches=pitches,
                     pickoffs=picks, warmup=warm, total_pitch_equivalents=cost)
            if b:
                ref = b["reference_pitches"]
                entering = b["entering"] / ref
                c.update(snapshots=1, entering_sum=entering, leaving_sum=entering + cost / ref,
                         slow_equivalents=cost * b["slow_share"], entering_50_plus=int(entering >= .5))
                c["peak_leaving"] = max(c["peak_leaving"], entering + cost / ref)
    result = defaultdict(dict)
    for (group, key), c in groups.items():
        n = c["snapshots"]
        entering, leaving = c.pop("entering_sum", 0), c.pop("leaving_sum", 0)
        result[group][key] = dict(c, snapshots=n, mean_entering=ratio(entering, n),
                                  mean_leaving=ratio(leaving, n),
                                  injuries=c["injuries"] if injured is not None else None,
                                  injuries_per_100_outings=ratio(100*c["injuries"], c["outings"])
                                  if injured is not None and c["events"] == c["outings"] else None,
                                  injuries_per_100_events=ratio(100*c["injuries"], c["events"])
                                  if injured is not None else None)
    result["selection_by_entering_load"] = {
        band: dict(c, usage_rate=ratio(c["outings"], c["snapshots"])) for band, c in selection.items()}
    result["coverage"] = dict(games_with_workload=len({g for g, _ in workload}),
                              games_with_bullpen=len({g for g, _ in bullpen}),
                              outings_without_snapshot=len(workload.keys() - bullpen.keys()),
                              cached_appearances_without_workload=len(starts.keys() - workload.keys()))
    return result


def audit(db, season):
    db.row_factory = sqlite3.Row
    db.execute("BEGIN")
    db.execute(f"""CREATE TEMP VIEW played AS SELECT id,actual_date,seq,away_team_id,home_team_id
               FROM game WHERE season={int(season)} AND game_type='Regular'
               AND actual_date>'1900-01-01'""")
    games, team_games = {}, Counter()
    for gid, day, seq, away, home in db.execute("SELECT * FROM played"):
        games[gid] = (date.fromisoformat(day), seq or 0)
        team_games.update([away, home])
    if not games:
        raise ValueError("No completed regular games for the selected season")
    clubs = managers(db, team_games)
    positions = dict(db.execute("SELECT player_id,position FROM defense_skills")) if columns(db, "defense_skills") else {}
    history = batting_history(db, season)
    warnings = []
    moves = by_player = injuries = keys = pitchers = None
    if columns(db, "registration_history"):
        moves, by_player = transactions(db, games, clubs, team_games, history, positions, season)
        if not positions or history is None:
            warnings.append("Position or batting cache unavailable. Form comparisons may be missing.")
    else:
        warnings.append("No registration_history table. Registration analysis unavailable.")
    if columns(db, "game_player_injury"):
        injuries, keys = injury_audit(db, games, by_player)
    else:
        warnings.append("No game_player_injury table. Injury rates unavailable.")
    if columns(db, "game_pitcher_workload"):
        pitchers = pitching(db, games, keys)
        if pitchers["coverage"]["games_with_workload"] < len(games):
            warnings.append("Incomplete pitcher workload. Check coverage before comparing rates.")
        if pitchers["coverage"]["cached_appearances_without_workload"]:
            warnings.append("Some recorded appearances have no pitch or pickoff workload.")
        if pitchers["coverage"]["outings_without_snapshot"]:
            warnings.append("Some outings lack bullpen snapshots. Fatigue uses recorded snapshots only.")
    else:
        warnings.append("No game_pitcher_workload table. Pitching analysis unavailable.")
    return dict(season=season, games=len(games), team_games=team_games,
                first_game=min(games.values())[0].isoformat(), last_game=max(games.values())[0].isoformat(),
                warnings=warnings, transactions=moves, injuries=injuries, pitching=pitchers)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--season", required=True, type=int)
    parser.add_argument("--output", type=Path, help="Write UTF-8 JSON instead of printing it")
    args = parser.parse_args()
    try:
        source = db_from_env().resolve()
        with closing(sqlite3.connect(source.as_uri() + "?mode=ro", uri=True)) as db:
            report = audit(db, args.season)
        text = json.dumps(report, indent=2, allow_nan=False)
        if args.output:
            if args.output.suffix.lower() != ".json" or (args.output.exists() and args.output.samefile(source)):
                parser.error("--output must be a JSON file separate from the database")
            args.output.write_text(text + "\n", encoding="utf-8")
        else:
            print(text)
    except (ValueError, sqlite3.Error, OSError) as exc:
        parser.error(str(exc))


if __name__ == "__main__":
    main()
