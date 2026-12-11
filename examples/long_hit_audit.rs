//! Reconstruct batted-ball spin and inspect the first defensive play in a saved season.
use anyhow::{Context, Result, bail, ensure};
use clap::Parser;
use rusqlite::{Connection, OpenFlags, params};
use saberbb::domain::{
    resolver::{
        batting_resolver::{
            SpinVector, calculate_collision_spin_from_offsets, calculate_trajectory,
        },
        running_resolver::RunnersOnBase,
    },
    shared::{
        ball::BattedBall,
        game_state::ActiveRunner,
        player::RunningSkills,
        stadium::{Base, Stadium},
    },
};
use saberbb::repositories::db::FromRow;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{self, Write},
    time::Duration,
};

const EV_TOLERANCE_MS: f64 = 1.0;
const VLA_TOLERANCE_DEG: f64 = 2.0;
const HLA_TOLERANCE_DEG: f64 = 5.0;

#[derive(Parser)]
struct Args {
    #[arg(long)]
    season: u16,
    #[arg(long)]
    batter_id: i64,
    /// Number of teammates, ranked by saved plate appearances.
    #[arg(long, default_value_t = 10)]
    top: u32,
}

#[derive(Deserialize, Serialize)]
struct Play {
    game_id: i64,
    count_seq: i64,
    stadium_id: i64,
    batter_id: i64,
    pitcher_id: i64,
    result: String,
    outbound_result: String,
    ev_ms: f64,
    vla_deg: f64,
    hla_deg: f64,
    final_distance_m: f64,
    final_angle_deg: f64,
    flight_total_time_sec: f64,
    first_bounce_distance_m: Option<f64>,
    first_bounce_time_sec: Option<f64>,
    fence_impact_distance_m: Option<f64>,
    fence_impact_time_sec: Option<f64>,
    bat_speed_ms: Option<f64>,
    length_offset_m: Option<f64>,
    thickness_offset_m: Option<f64>,
    pitch_spin_rpm: Option<f64>,
    pitch_spin_axis_deg: Option<f64>,
    catch_fielder_id: Option<i64>,
    catch_fielder_position: Option<String>,
    final_fielder_position: Option<String>,
    catch_type: Option<String>,
    fielding_error_type: Option<String>,
    time_to_field_sec: Option<f64>,
    defense_time_sec: Option<f64>,
    throw_target_base: Option<String>,
    target_runner_id: Option<i64>,
    target_runner_time_sec: Option<f64>,
    running_ruling: Option<String>,
    defense_play_type: Option<String>,
    runner_1st_after_id: Option<i64>,
    runner_2nd_after_id: Option<i64>,
    runner_3rd_after_id: Option<i64>,
    roster_running_speed_ms: Option<f64>,
    roster_batting_side: Option<String>,
}

impl Play {
    fn flight(&self, stadium: &Stadium, rpm: f64, axis_deg: f64) -> Result<BattedBall> {
        calculate_trajectory(
            self.ev_ms,
            self.vla_deg,
            self.hla_deg,
            rpm,
            axis_deg,
            stadium,
        )
        .map_err(|_| anyhow::anyhow!("trajectory_failed"))
    }

    fn spin(&self) -> Result<(f64, f64)> {
        let [speed, length, thickness, pitch_spin, pitch_axis] = [
            self.bat_speed_ms,
            self.length_offset_m,
            self.thickness_offset_m,
            self.pitch_spin_rpm,
            self.pitch_spin_axis_deg,
        ]
        .map(|value| value.filter(|v| v.is_finite()));
        let (Some(speed), Some(length), Some(thickness), Some(pitch_spin), Some(pitch_axis)) =
            (speed, length, thickness, pitch_spin, pitch_axis)
        else {
            bail!("missing_spin_inputs");
        };
        ensure!(
            speed > 0.0 && length >= 0.0 && thickness >= 0.0 && pitch_spin >= 0.0,
            "invalid_spin_inputs"
        );
        Ok(calculate_collision_spin_from_offsets(
            length, thickness, speed, pitch_spin, pitch_axis,
        ))
    }

    fn verify_flight(&self, stadium: &Stadium, rpm: f64, axis_deg: f64) -> Result<()> {
        ensure!(
            [self.ev_ms, self.vla_deg, self.hla_deg]
                .iter()
                .all(|x| x.is_finite()),
            "invalid_launch_inputs"
        );
        let ball = self.flight(stadium, rpm, axis_deg)?;
        let angle_diff =
            (ball.final_position.angle - self.final_angle_deg + 180.0).rem_euclid(360.0) - 180.0;
        ensure!(
            ball.outbound_result.as_ref() == self.outbound_result
                && (ball.final_position.distance - self.final_distance_m).abs() < 1e-5
                && angle_diff.abs() < 1e-5
                && (ball.total_time - self.flight_total_time_sec).abs() < 1e-6,
            "baseline_reconstruction_mismatch"
        );
        Ok(())
    }

    fn matched_launch(&self, peer: &Self) -> bool {
        let angle_diff = (self.hla_deg - peer.hla_deg + 180.0).rem_euclid(360.0) - 180.0;
        self.stadium_id == peer.stadium_id
            && (self.ev_ms - peer.ev_ms).abs() <= EV_TOLERANCE_MS
            && (self.vla_deg - peer.vla_deg).abs() <= VLA_TOLERANCE_DEG
            && angle_diff.abs() <= HLA_TOLERANCE_DEG
    }

    fn batter_second_time_logged_sec(&self) -> Option<f64> {
        self.target_runner_time_sec.filter(|&time| {
            self.throw_target_base.as_deref() == Some("Second")
                && self.target_runner_id == Some(self.batter_id)
                && time.is_finite()
                && time > 0.0
        })
    }

    fn batter_second_time_roster_sec(&self) -> Option<f64> {
        let speed = self
            .roster_running_speed_ms
            .filter(|&v| v.is_finite() && v > 0.0)?;
        let batting_side = self.roster_batting_side.as_deref()?.parse().ok()?;
        let runners = RunnersOnBase {
            batter_runner: Some(ActiveRunner {
                id: self.batter_id,
                skills: RunningSkills {
                    extra_base_tendency: Default::default(),
                    speed,
                    lead_distance: 0.0,
                    start_reaction: 0.0,
                },
            }),
            ..Default::default()
        };
        runners
            .batter_runner_time_to(Base::Second, true, batting_side)
            .ok()
    }
}

#[derive(Default, Serialize)]
struct SpinComparison {
    selected_plays: u32,
    selected_plays_with_matched_replays: u32,
    recorded_home_runs_in_matched_plays: u32,
    baseline_fence_clearances_in_matched_plays: u32,
    expected_fence_clearances_using_peer_backspin: f64,
}

impl SpinComparison {
    fn add(&mut self, play: &Play, rate: Option<f64>) {
        self.selected_plays += 1;
        if let Some(rate) = rate {
            self.selected_plays_with_matched_replays += 1;
            self.recorded_home_runs_in_matched_plays += u32::from(play.result == "HomeRun");
            self.baseline_fence_clearances_in_matched_plays +=
                u32::from(play.outbound_result == "HomeRun");
            self.expected_fence_clearances_using_peer_backspin += rate;
        }
    }
}

#[derive(Default, Serialize)]
struct MeanTime {
    observations: usize,
    mean_sec: Option<f64>,
}

impl MeanTime {
    fn add(&mut self, time: Option<f64>) {
        if let Some(time) = time.filter(|v| v.is_finite()) {
            self.observations += 1;
            let mean = self.mean_sec.unwrap_or(time);
            self.mean_sec = Some(mean + (time - mean) / self.observations as f64);
        }
    }
}

#[derive(Default, Serialize)]
struct RunningComparison {
    plays: usize,
    throw_targets: BTreeMap<String, usize>,
    defense_time: MeanTime,
    batter_second_time_logged: MeanTime,
    batter_second_time_roster_estimate: MeanTime,
    defense_minus_batter_second_roster_estimate: MeanTime,
}

fn read_plays(conn: &Connection, args: &Args, team_id: i64) -> Result<(Vec<i64>, Vec<Play>)> {
    let mut stmt = conn.prepare(
        "SELECT b.batter_id FROM player_game_batting b
         JOIN game g ON g.id=b.game_id JOIN player_info p ON p.id=b.batter_id
         WHERE g.season=?1 AND p.team_id=?2 AND b.batter_id<>?3
           AND b.result IN ('Single','Double','Triple','HomeRun','Strikeout','Out',
                            'FieldersChoice','ReachedOnError','DoublePlay','Walk','HitByPitch')
         GROUP BY b.batter_id ORDER BY COUNT(*) DESC, b.batter_id LIMIT ?4",
    )?;
    let peers = stmt
        .query_map(
            params![args.season, team_id, args.batter_id, args.top],
            |row| row.get(0),
        )?
        .collect::<rusqlite::Result<Vec<i64>>>()?;
    let ids = std::iter::once(args.batter_id)
        .chain(peers.iter().copied())
        .collect::<Vec<_>>();
    let mut stmt = conn.prepare(
        "SELECT b.game_id,b.count_seq,b.batter_id,b.pitcher_id,g.stadium_id,b.result,b.outbound_result,
                b.launch_speed AS ev_ms,b.launch_angle AS vla_deg,b.final_hla_deg AS hla_deg,
                b.polar_distance AS final_distance_m,b.polar_angle AS final_angle_deg,
                b.total_time AS flight_total_time_sec,b.first_bounce_distance AS first_bounce_distance_m,
                b.first_bounce_time AS first_bounce_time_sec,b.fence_impact_distance AS fence_impact_distance_m,
                b.fence_impact_time AS fence_impact_time_sec,b.bat_speed AS bat_speed_ms,
                b.length_offset_m,b.thickness_offset_m,p.spin_rate AS pitch_spin_rpm,
                p.spin_angle AS pitch_spin_axis_deg,
                f.catch_fielder_id,f.catch_fielder_position,f.final_fielder_position,f.catch_type,
                f.error_type AS fielding_error_type,f.time_to_field AS time_to_field_sec,
                r.defense_time AS defense_time_sec,r.throw_target_base,r.target_runner_id,
                NULLIF(r.runner_time,0) AS target_runner_time_sec,r.ruling AS running_ruling,
                r.play_type AS defense_play_type,r.runner_1st_id AS runner_1st_after_id,
                r.runner_2nd_id AS runner_2nd_after_id,r.runner_3rd_id AS runner_3rd_after_id,
                s.speed AS roster_running_speed_ms,i.batting_side AS roster_batting_side
         FROM player_game_batting b JOIN game g ON g.id=b.game_id
         LEFT JOIN player_game_pitching p
           ON p.game_id=b.game_id AND p.count_seq=b.count_seq AND p.pitcher_id=b.pitcher_id
         LEFT JOIN player_game_fielding f ON f.game_id=b.game_id AND f.count_seq=b.count_seq AND f.seq=1
         LEFT JOIN player_game_running r
           ON r.game_id=b.game_id AND r.count_seq=b.count_seq AND r.seq=1 AND r.event='GrounderPlay'
         LEFT JOIN running_skills s ON s.player_id=b.batter_id
         LEFT JOIN batter_info i ON i.player_id=b.batter_id
         WHERE g.season=?1 AND b.batter_id IN (SELECT value FROM json_each(?2))
           AND b.launch_speed>0 AND b.outbound_result<>'Foul' AND COALESCE(b.decision_swung,1)<>0
           AND b.result IN ('Single','Double','Triple','HomeRun','Out',
                            'FieldersChoice','ReachedOnError','DoublePlay')
         ORDER BY b.game_id,b.count_seq",
    )?;
    let rows = stmt.query(params![args.season, serde_json::to_string(&ids)?])?;
    let plays = serde_rusqlite::from_rows(rows).collect::<serde_rusqlite::Result<Vec<Play>>>()?;
    Ok((peers, plays))
}

fn audit(conn: &Connection, args: &Args) -> Result<Value> {
    let team_id = conn
        .query_row(
            "SELECT team_id FROM player_info WHERE id=?",
            [args.batter_id],
            |r| r.get(0),
        )
        .with_context(|| format!("loading roster team for batter {}", args.batter_id))?;
    let (peers, plays) = read_plays(conn, args, team_id)?;
    ensure!(
        plays.iter().any(|p| p.batter_id == args.batter_id),
        "no saved fair contacts for batter {} in season {}",
        args.batter_id,
        args.season
    );

    let mut stadiums = BTreeMap::new();
    let mut stmt = conn.prepare("SELECT * FROM stadium")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let stadium = Stadium::from_row(row)?;
        stadiums.insert(i64::from(stadium.id), stadium);
    }

    let replay: Vec<_> = plays
        .iter()
        .map(|p| {
            let spin = p.spin();
            let baseline = match &spin {
                Ok((rpm, axis)) => stadiums
                    .get(&p.stadium_id)
                    .context("missing_stadium")
                    .and_then(|stadium| p.verify_flight(stadium, *rpm, *axis)),
                Err(reason) => Err(anyhow::anyhow!(reason.to_string())),
            };
            (spin, baseline)
        })
        .collect();
    let mut coverage = BTreeMap::<_, BTreeMap<_, usize>>::new();
    let mut comparisons = BTreeMap::<_, SpinComparison>::from([
        ("all", SpinComparison::default()),
        ("ev_40_to_50_vla_20_to_30", SpinComparison::default()),
        ("ev_40_to_50_vla_30_to_40", SpinComparison::default()),
    ]);
    let mut running = BTreeMap::<_, BTreeMap<_, RunningComparison>>::new();
    let mut report_plays = Vec::with_capacity(plays.len());
    for (play, (spin, baseline)) in plays.iter().zip(&replay) {
        let selected = play.batter_id == args.batter_id;
        let cohort = if selected { "selected" } else { "teammate" };
        let status = match baseline {
            Ok(()) => "verified".into(),
            Err(reason) => reason.to_string(),
        };
        *coverage
            .entry(cohort)
            .or_default()
            .entry(status.clone())
            .or_default() += 1;
        let spin_vector = spin
            .as_ref()
            .ok()
            .map(|&(rpm, axis)| SpinVector::from_polar(rpm, axis));
        let mut trials = 0;
        let mut failed = 0;
        let mut fence_clearances = 0;
        if let Some(spin) = spin_vector
            .as_ref()
            .filter(|_| selected && baseline.is_ok())
        {
            let stadium = &stadiums[&play.stadium_id];
            for (peer, (peer_spin, peer_baseline)) in plays.iter().zip(&replay) {
                if peer.batter_id == args.batter_id
                    || peer_baseline.is_err()
                    || !play.matched_launch(peer)
                {
                    continue;
                }
                let &(rpm, axis) = peer_spin.as_ref().expect("verified spin");
                let vector = SpinVector {
                    x: spin.x,
                    y: SpinVector::from_polar(rpm, axis).y,
                };
                let (rpm, axis) = vector.to_polar();
                trials += 1;
                match play.flight(stadium, rpm, axis) {
                    Ok(ball) => {
                        fence_clearances += u32::from(ball.outbound_result.as_ref() == "HomeRun")
                    }
                    Err(_) => failed += 1,
                }
            }
        }
        let rate =
            (trials > 0 && failed == 0).then(|| f64::from(fence_clearances) / f64::from(trials));
        if selected {
            comparisons.get_mut("all").unwrap().add(play, rate);
            if (40.0..50.0).contains(&play.ev_ms) {
                for (band, angles) in [
                    ("ev_40_to_50_vla_20_to_30", 20.0..30.0),
                    ("ev_40_to_50_vla_30_to_40", 30.0..40.0),
                ] {
                    if angles.contains(&play.vla_deg) {
                        comparisons.get_mut(band).unwrap().add(play, rate);
                    }
                }
            }
        }
        let logged_second = play.batter_second_time_logged_sec();
        let roster_second = play.batter_second_time_roster_sec();
        let roster_margin = play.defense_time_sec.zip(roster_second).map(|(d, r)| d - r);
        let fence_before_fielding = play
            .time_to_field_sec
            .map(|field| play.fence_impact_time_sec.is_some_and(|wall| wall < field));
        if matches!(play.result.as_str(), "Single" | "Double")
            && matches!(
                play.catch_fielder_position.as_deref(),
                Some("LF" | "CF" | "RF")
            )
            && fence_before_fielding == Some(true)
            && (40.0..50.0).contains(&play.ev_ms)
            && (20.0..30.0).contains(&play.vla_deg)
        {
            let group = running
                .entry(cohort)
                .or_default()
                .entry(play.result.as_str())
                .or_default();
            group.plays += 1;
            if let Some(base) = &play.throw_target_base {
                *group.throw_targets.entry(base.clone()).or_default() += 1;
            }
            group.defense_time.add(play.defense_time_sec);
            group.batter_second_time_logged.add(logged_second);
            group.batter_second_time_roster_estimate.add(roster_second);
            group
                .defense_minus_batter_second_roster_estimate
                .add(roster_margin);
        }
        report_plays.push(json!({
            "cohort": cohort,
            "saved": play,
            "flight_replay_status": status,
            "reconstructed_spin": spin.as_ref().ok().zip(spin_vector).map(|(&(rpm, axis), v)| {
                json!({"rpm": rpm, "axis_deg": axis, "backspin_rpm": v.y, "sidespin_rpm": v.x})
            }),
            "peer_backspin_replay": selected.then(|| json!({
                "trials": trials, "failed_trials": failed, "fence_clearance_rate": rate,
            })),
            "batter_second_time_logged_sec": logged_second,
            "batter_second_time_roster_estimate_sec": roster_second,
            "defense_minus_batter_second_logged_sec": play.defense_time_sec.zip(logged_second).map(|(d, r)| d - r),
            "defense_minus_batter_second_roster_estimate_sec": roster_margin,
            "fence_before_fielding": fence_before_fielding,
            "defense_after_first_fielding_sec": play.defense_time_sec.zip(play.time_to_field_sec).map(|(defense, field)| defense - field),
        }));
    }
    Ok(json!({
        "season": args.season,
        "batter_id": args.batter_id,
        "roster_team_id": team_id,
        "teammate_ids": peers,
        "flight_replay_coverage": coverage,
        "peer_backspin_match": {"same_stadium": true, "ev_ms": EV_TOLERANCE_MS, "vla_deg": VLA_TOLERANCE_DEG, "hla_deg": HLA_TOLERANCE_DEG},
        "spin_comparison": comparisons,
        "running_comparison_ev_40_to_50_vla_20_to_30_after_outfield_wall": running,
        "plays": report_plays,
    }))
}

fn main() -> Result<()> {
    let args = Args::parse();
    let path = std::env::var("SABERBB_DB").context("SABERBB_DB is not set")?;
    ensure!(!path.trim().is_empty(), "SABERBB_DB is blank");
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.busy_timeout(Duration::from_secs(30))?;
    conn.execute_batch("PRAGMA query_only=ON;BEGIN;")?;
    let report = audit(&conn, &args)?;
    let mut output = io::BufWriter::new(io::stdout().lock());
    serde_json::to_writer_pretty(&mut output, &report)?;
    writeln!(output)?;
    output.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn save_contact(
        conn: &Connection,
        seq: i64,
        batter: i64,
        vla: f64,
        pitch_axis: f64,
        result: &str,
    ) -> BattedBall {
        let (rpm, axis) = calculate_collision_spin_from_offsets(0.0, 0.0, 35.0, 2400.0, pitch_axis);
        let ball = calculate_trajectory(44.0, vla, 0.0, rpm, axis, &Stadium::default()).unwrap();
        conn.execute("INSERT INTO player_game_batting (game_id,count_seq,pitcher_id,batter_id,
            timing_error,bat_speed,angular_velocity,approach_variation_deg,pull_bias_deg,timing_angle_error,
            final_hla_deg,thickness_offset_m,length_offset_m,original_contact_type,adjusted_contact_type,
            launch_speed,launch_angle,polar_distance,polar_angle,total_time,fence_impact_time,outbound_result,result)
            VALUES (1,?1,10,?2,0,35,0,0,0,0,0,0,0,'SolidContact','SolidContact',44,?3,?4,?5,?6,?7,?8,?9)",
            params![seq,batter,vla,ball.final_position.distance,ball.final_position.angle,ball.total_time,
                ball.fence_impact_time,ball.outbound_result.as_ref(),result]).unwrap();
        conn.execute(
            "INSERT INTO player_game_pitching VALUES
            (1,?1,10,'Fastball',40,2400,?2,1,0,0,0,0,'Center',0,0,0,0,0,0,0,0,0,1,1,0,0,0)",
            params![seq, pitch_axis],
        )
        .unwrap();
        ball
    }

    #[test]
    fn compares_verified_flights_and_joins_the_correct_runner() {
        let conn = Connection::open_in_memory().unwrap();
        for ddl in [
            include_str!("../migrations/ddl/game_table.sql"),
            include_str!("../migrations/ddl/stadium_table.sql"),
            include_str!("../migrations/ddl/player_info_table.sql"),
            include_str!("../migrations/ddl/player_game_batting_table.sql"),
            include_str!("../migrations/ddl/player_game_pitching_table.sql"),
            include_str!("../migrations/ddl/player_game_fielding_table.sql"),
            include_str!("../migrations/ddl/player_game_running_table.sql"),
            include_str!("../migrations/ddl/running_skills_table.sql"),
            include_str!("../migrations/ddl/batter_info_table.sql"),
        ] {
            conn.execute_batch(ddl).unwrap();
        }
        conn.execute_batch("INSERT INTO game(id,season,planned_date,away_team_id,home_team_id,stadium_id,game_type)
                VALUES(1,2026,'2026-04-01',2,1,1,'Regular');
            INSERT INTO stadium VALUES(1,'Test',98,120,NULL,2);
            INSERT INTO player_info(id,team_id,first_name,last_name,birth_date,height_cm,weight_kg,birthplace,uniform_number) VALUES
                (1,1,'A','B','2006-01-01',181,87,'東京都',1),(2,1,'C','D','2006-02-02',180,86,'大阪府',2),(3,2,'E','F','2006-03-03',179,85,'北海道',3);
            INSERT INTO running_skills VALUES(1,8,0,0);
            INSERT INTO batter_info (
                player_id, batting_side, batter_type, zone_aptitude, hot_zone_scale,
                batting_eye, swing_speed, swing_power, attack_angle, bat_control, consistency
            ) VALUES(1,'Right','ContactHitter','{}',1,1,35,1,10,1,1);").unwrap();
        let selected = save_contact(&conn, 1, 1, 35.0, 0.0, "Double");
        let peer = save_contact(&conn, 2, 2, 35.0, 180.0, "Single");
        assert_ne!(selected.outbound_result, peer.outbound_result);
        save_contact(&conn, 3, 1, 35.0, 0.0, "Out");
        save_contact(&conn, 4, 2, 35.0, 0.0, "Out");
        save_contact(&conn, 5, 3, 35.0, 0.0, "Out");
        save_contact(&conn, 6, 1, 25.0, 0.0, "Single");
        conn.execute_batch("UPDATE player_game_pitching SET pitcher_id=11 WHERE count_seq=3;
            UPDATE player_game_batting SET polar_distance=polar_distance+1 WHERE count_seq=4;
            UPDATE player_game_batting SET fence_impact_time=4.1 WHERE count_seq=6;
            INSERT INTO player_game_running VALUES
                (1,1,0,3,3,'Second',9,'BaseSteal','TagPlay','Out',0,NULL,NULL,NULL),
                (1,1,1,8,7.1,'Second',1,'GrounderPlay','TagPlay','Safe',0,NULL,1,NULL),
                (1,1,2,9,9,'Third',1,'DoublePlay','TagPlay','Safe',0,NULL,NULL,1),
                (1,2,1,6,4,'Second',9,'GrounderPlay','TagPlay','Safe',0,2,9,NULL),
                (1,6,1,8,6,'Third',9,'GrounderPlay','TagPlay','Safe',0,1,NULL,9);
            INSERT INTO player_game_fielding(game_id,count_seq,seq,catch_fielder_id,catch_fielder_position,time_to_field,play_type)
                VALUES (1,1,0,8,'C',0,'TagPlay'),(1,1,1,9,'LF',5,'TagPlay'),(1,6,1,9,'LF',5,'TagPlay');
            PRAGMA query_only=ON;").unwrap();
        let report = audit(
            &conn,
            &Args {
                season: 2026,
                batter_id: 1,
                top: 10,
            },
        )
        .unwrap();
        assert_eq!(report["teammate_ids"], json!([2]));
        assert_eq!(
            report["flight_replay_coverage"],
            json!({
                "selected": {"missing_spin_inputs": 1, "verified": 2},
                "teammate": {"baseline_reconstruction_mismatch": 1, "verified": 1},
            })
        );
        let comparison = &report["spin_comparison"]["ev_40_to_50_vla_30_to_40"];
        assert_eq!(comparison["selected_plays_with_matched_replays"], 1);
        assert_eq!(
            comparison["baseline_fence_clearances_in_matched_plays"],
            u32::from(selected.outbound_result.as_ref() == "HomeRun")
        );
        assert_eq!(
            comparison["expected_fence_clearances_using_peer_backspin"],
            f64::from(u32::from(peer.outbound_result.as_ref() == "HomeRun"))
        );
        let plays = report["plays"].as_array().unwrap();
        assert_eq!(plays.len(), 5);
        assert_eq!(plays[0]["peer_backspin_replay"]["trials"], 1);
        assert_eq!(plays[0]["saved"]["catch_fielder_position"], "LF");
        assert_eq!(plays[0]["batter_second_time_logged_sec"], 7.1);
        assert!(
            plays[0]["batter_second_time_roster_estimate_sec"]
                .as_f64()
                .unwrap()
                > 7.1
        );
        assert_eq!(plays[0]["defense_after_first_fielding_sec"], 3.0);
        assert_eq!(plays[1]["saved"]["target_runner_time_sec"], 4.0);
        assert!(plays[1]["batter_second_time_logged_sec"].is_null());
        assert!(plays[2]["saved"]["defense_time_sec"].is_null());
        let running = &report["running_comparison_ev_40_to_50_vla_20_to_30_after_outfield_wall"]["selected"]
            ["Single"];
        assert_eq!(running["plays"], 1);
        assert_eq!(running["defense_time"]["mean_sec"], 8.0);
        assert_eq!(running["throw_targets"], json!({"Third": 1}));
        assert!(running["batter_second_time_logged"]["mean_sec"].is_null());
    }
}
