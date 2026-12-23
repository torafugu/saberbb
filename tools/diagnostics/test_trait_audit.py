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

    def test_age_learning_and_pool(self):
        from trait_audit import adjusted, draft_pairs
        c = self.db
        self.assertIsNone(draft_pairs(c))
        c.executescript("""
        ALTER TABLE player_development ADD COLUMN season;
        UPDATE player_development SET season=2028,profile=json_set(profile,'$.age',20.5);
        CREATE TABLE player_learning_history(player_id,season,gaps);
        INSERT INTO player_learning_history VALUES(1,2026,'[0.1,0,0,0,0,0,0,1,0]'),
            (1,2028,'[0.09,0,0,0,0,0,0,0.9,0]');
        CREATE TABLE founding_ability_sample(selected,ratings);
        INSERT INTO founding_ability_sample VALUES(1,'{"speed":1,"velocity":3}'),
          (1,'{"speed":2,"velocity":4}'),(0,'{"speed":3,"velocity":1}');
        """)
        rows = collect(c)
        result = summarize(rows)
        p = next(r for r in rows if r['id'] == 1 and r['skill'] == 'velocity')
        self.assertAlmostEqual(p['physical_growth'], .36)
        self.assertAlmostEqual(p['learned_growth'], .36)
        self.assertAlmostEqual(p['learning_fraction'], .1)
        self.assertAlmostEqual(p['attainment'], .5)
        self.assertAlmostEqual(p['peak_age'], 20.5)
        self.assertEqual(result['skills']['velocity']['boundary_peaks'], 4)
        self.assertEqual(adjusted([1, 2, 3], [3, 2, 4], [1, 1, 2]), dict(n=2, r=-1.))
        pair = draft_pairs(c)[0]
        self.assertEqual(pair['selected'], dict(n=2, r=1.))
        self.assertLess(pair['pool']['r'], 0)
        c.execute("UPDATE player_development SET profile=json_set(profile,'$.body',1)")
        with self.assertRaisesRegex(ValueError, "Omit"):
            collect(c, founding=True)

    def test_direct_outputs_preserve_names_and_reject_database_aliases(self):
        import csv
        import io
        import os
        import tempfile
        from contextlib import redirect_stderr
        from pathlib import Path
        from unittest.mock import patch
        from trait_audit import main

        with tempfile.TemporaryDirectory() as tmp:
            source = Path(tmp)/"league.sqlite"
            out = Path(tmp)/"summary.json"
            table = Path(tmp)/"players.csv"
            self.db.execute("UPDATE player_info SET last_name='駿田', first_name='恭史'")
            self.db.commit()
            with sqlite3.connect(source) as db:
                self.db.backup(db)
            original = source.read_bytes()
            with patch.dict(os.environ, SABERBB_DB=str(source)):
                with patch("sys.argv", ["audit", "--output", str(out), "--csv-output", str(table)]):
                    main()
                self.assertEqual(json.loads(out.read_text(encoding="utf-8"))["players"], 4)
                self.assertTrue(table.read_bytes().startswith(bytes.fromhex("ef bb bf")))
                with table.open(encoding="utf-8-sig", newline="") as stream:
                    data = list(csv.DictReader(stream))
                self.assertEqual(len(data), 12)
                self.assertEqual(data[0]["last_name"]+data[0]["first_name"], "駿田恭史")
                for x, y in [(out, source), (source, table), (table, table)]:
                    with patch("sys.argv", ["audit", "--output", str(x), "--csv-output", str(y)]):
                        with redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
                            main()
                self.assertEqual(source.read_bytes(), original)
