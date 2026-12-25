import csv
import io
import sqlite3
import unittest
from pathlib import Path

if __package__:
    from . import season_pitches as audit
else:
    import season_pitches as audit


class SeasonPitches(unittest.TestCase):
    def setUp(self):
        db = self.db = sqlite3.connect(":memory:")
        self.addCleanup(db.close)
        ddl = Path(__file__).resolve().parents[2] / "migrations" / "ddl"
        for table in ("game", "count"):
            db.executescript((ddl / (table + "_table.sql")).read_text(encoding="utf-8"))
        db.executescript("""
            CREATE TABLE player_game_pitching(game_id,count_seq,pitch_type,aim_zone,
                aim_location_x,aim_location_y,actual_location_x,actual_location_y,
                PRIMARY KEY(game_id,count_seq));
            CREATE TABLE player_game_batting(game_id,count_seq,result,decision_swung,
                adjusted_contact_type,PRIMARY KEY(game_id,count_seq));
            INSERT INTO game(id,season,planned_date,actual_date,game_type,weather,away_team_id,home_team_id)
            VALUES (1,2026,'a','2026-04-01','Regular',NULL,1,2),
                   (2,2026,'b',NULL,'Regular','Rain',1,2),
                   (3,2026,'c','2026-04-02','Exhibition',NULL,1,2),
                   (4,2027,'d','2027-04-01','Regular',NULL,1,2),
                   (5,2027,'e',NULL,'Regular',NULL,1,2);
            INSERT INTO count(game_id,inning_seq,inning_tb,seq,point,ball,strike,out)
            VALUES (1,1,'Top',1,0,0,1,0),(1,1,'Top',2,0,0,1,0),
                   (1,1,'Top',3,0,0,2,0),(1,1,'Top',4,0,0,2,0),
                   (1,1,'Top',5,0,0,0,1),(1,1,'Top',6,0,1,0,1),
                   (1,1,'Bottom',7,0,0,0,1),(4,1,'Top',1,0,0,0,0);
            INSERT INTO player_game_pitching VALUES
                (1,1,'Slider','Center',0,0,1,1),(1,3,'Slider','Center',0,0,-1.5,0),
                (1,4,'Slider','Center',0,0,0,0),(1,5,'Curveball','Center',0,0,0,0),
                (1,6,'Slider','Center',0,0,0,1.4),(1,7,'Slider','Center',0,0,0,0),
                (4,1,'Slider','Center',0,0,0,0);
            INSERT INTO player_game_batting VALUES
                (1,1,'Take',0,'Take'),(1,2,'BalkNoStop',NULL,NULL),
                (1,3,'StrikeSwung',1,'SwungAndMiss'),(1,4,'Foul',1,'WeakContact'),
                (1,5,'Strikeout',0,'Take'),(1,6,'WildPitch',0,'Take'),
                (1,7,'Out',1,'SolidContact'),(4,1,'Single',1,'SolidContact');
        """)

    def test_timing_displacement_and_missing_measurements(self):
        self.assertIsNone(audit.audit(self.db)["seasons"][0]["overall"]["mean_final_ms"])
        for key, v in zip(("adapted_horizontal_offset_m", "adapted_vertical_offset_m",
                           "adapted_timing_offset_sec", "contact_offset_x_m", "contact_offset_z_m",
                           "timing_error", "timing_impact_x_m"), (0, .004, -.002, .023, .004, .001, .020)):
            self.db.execute(f"ALTER TABLE player_game_batting ADD COLUMN {key} REAL")
            self.db.execute(f"UPDATE player_game_batting SET {key}=? WHERE count_seq IN (1,4)", (v,))
        d = audit.audit(self.db)["seasons"][0]["overall"]
        self.assertEqual(d["measured_swings"], 1)
        self.assertAlmostEqual(d["mean_zone_final_mm"], 5)
        self.assertAlmostEqual(d["mean_execution_mm"], 3)
        self.assertAlmostEqual(d["mean_execution_ms"], 3)
        self.assertAlmostEqual(d["mean_final_ms"], 1)

    def test_pre_pitch_count_and_denominators(self):
        self.db.execute("PRAGMA query_only=ON")
        row, = audit.audit(self.db)["seasons"]
        overall = row["overall"]
        self.assertEqual((row["games"], overall["pitches"], overall["pa"]), (1, 6, 2))
        self.assertEqual(row["by_count"]["0-0"]["pitches"], 3)
        self.assertEqual(row["two_strikes"]["foul_rate"], 1)
        self.assertEqual(row["two_strikes"]["called_k"], 1)
        self.assertEqual(row["by_pitch"]["Curveball"]["k_per_all_pa"], .5)
        self.assertEqual(overall["zone_rate"], 4/6)
        self.assertEqual(overall["far_rate"], 1/6)
        self.assertEqual(overall["chase_rate"], .5)
        self.assertEqual(overall["whiff_rate"], 1/3)
        self.assertEqual(overall["zone_whiff_rate"], 0)
        self.assertAlmostEqual(overall["mean_error"], (2**.5 + 1.5 + 1.4)/6)
        self.assertIsNone(row["by_count"]["0-1"]["k_rate"])

    def test_old_and_unknown_decisions(self):
        self.db.execute("ALTER TABLE player_game_batting DROP COLUMN decision_swung")
        for contact, key in (("Take", "called_k"), ("SwungAndMiss", "swinging_k"), (None, "unknown_k")):
            self.db.execute("UPDATE player_game_batting SET adjusted_contact_type=? WHERE count_seq=5", (contact,))
            row = audit.audit(self.db)["seasons"][0]["by_pitch"]["Curveball"]
            self.assertEqual(row[key], 1)
            self.assertEqual(row["strikeouts"], 1)
            if not contact:
                self.assertIsNone(row["zone_swing_rate"])

    def test_range_exports_and_partial(self):
        report = audit.audit(self.db, limit=1, include_partial=True)
        self.assertEqual(report["seasons"][0]["pending"], 1)
        self.assertNotIn("/*REPORT*/", audit.html(report))
        out = io.StringIO()
        audit.write_csv(report, out)
        rows = list(csv.DictReader(io.StringIO(out.getvalue())))
        self.assertEqual([r["group"] for r in rows], ["overall", "two_strikes", "by_pitch", "by_count"])
        self.assertEqual(rows[0]["year"], "2027")
        with self.assertRaises(ValueError):
            audit.audit(self.db, start=2027)

    def test_incomplete_pitch_logs_are_rejected(self):
        self.db.execute("DELETE FROM count WHERE seq=5")
        with self.assertRaisesRegex(ValueError, "5/6"):
            audit.audit(self.db)
