import json
import sqlite3
import unittest

from trait_audit import SKILLS, collect, corr, summarize


class TalentAuditTests(unittest.TestCase):
    def setUp(self):
        c = self.db = sqlite3.connect(":memory:")
        self.addCleanup(c.close)
        c.executescript("""
        CREATE TABLE player_info(id,last_name,first_name,natural_traits);
        CREATE TABLE player_development(player_id,origin,draft_pick,profile);
        CREATE TABLE defense_skills(player_id,position);
        CREATE TABLE player_ability_history(player_id,season,attribute,value,potential);
        """)
        for pid in range(1, 5):
            traits = {k: .5 for _, _, weights in SKILLS.values() for k in weights}
            traits["explosiveness"] = pid / 5
            profile = {"curves": [{"mastery": .2, "rate": i/10} for i in range(9)]}
            c.execute("INSERT INTO player_info VALUES(?, 'Test','A',?)", (pid, json.dumps(traits)))
            c.execute("INSERT INTO player_development VALUES(?,'HighSchool',?,?)",
                      (pid, pid if pid < 4 else None, json.dumps(profile)))
            c.execute("INSERT INTO defense_skills VALUES(?,'P')", (pid,))
            for year in (2026, 2027, 2028):
                for key, value, step in [
                    ("pitcher_info.velocity", 39 + pid, .1*pid),
                    ("running_skills.speed", 7 + pid/10, .01),
                    ("fielder_info.reactionPitcher", .5, -.01),
                    ("fielder_info.reactionCatcher", .6, -.01),
                ]:
                    c.execute("INSERT INTO player_ability_history VALUES(?,?,?,?,?)",
                              (pid, year, key, value + step*(year-2026), value + 4*step))

    def test_pairs_and_growth(self):
        rows = collect(self.db, founding=True)
        report = summarize(rows, True)
        self.assertEqual(report["players"], 3)
        self.assertEqual(len(rows), 9)
        p = next(p for p in report["pairs"] if p["x"] == "speed" and p["y"] == "velocity")
        self.assertAlmostEqual(p["r_initial"], 1)
        self.assertIn("r_without_bonus", p)
        pitch = next(r for r in rows if r["skill"] == "velocity")
        self.assertAlmostEqual(pitch["without_bonus"], (40 + .36)*3.6)
        self.assertAlmostEqual(pitch["growth"], .72)
        self.assertEqual(pitch["latest_rate"], .7)
        reaction = next(r for r in rows if r["skill"] == "reaction")
        self.assertAlmostEqual(reaction["initial"], .55)
        self.assertAlmostEqual(reaction["growth"], .02)

    def test_window_and_legacy(self):
        rows = collect(self.db, 2027, 2028)
        self.assertEqual(summarize(rows)["players"], 4)
        self.assertNotIn("without_bonus", rows[0])
        self.assertIsNone(corr([1, 1], [2, 3]))
        with self.assertRaises(ValueError):
            collect(self.db, 2027, 2027)
        self.db.execute("DELETE FROM player_ability_history")
        with self.assertRaisesRegex(ValueError, "snapshots"):
            collect(self.db)
