//! Read saved batted-ball and fielding records near a home park's fence.
use anyhow::{Context, Result, ensure};
use clap::Parser;
use rusqlite::{Connection, OpenFlags, params};
use saberbb::{
    domain::shared::{
        ball::{FOUL_DEGREE, OutboundResult},
        game::{BattingResult, TB},
        stadium::Stadium,
    },
    repositories::db::FromRow,
};
use serde::Serialize;
use serde_json::{Value, json};

#[derive(Parser)]
#[command(about = "Count near-fence landings and direct fence hits by direction from saved games")]
struct Args {
    #[arg(long)]
    season: u16,
    #[arg(long)]
    home_team: u16,
    #[arg(long)]
    home_stadium: u16,
    /// Maximum distance in metres between the first landing and the fence along the same ray.
    #[arg(long, default_value_t = 10.0)]
    near_m: f64,
}

#[derive(Clone, Copy, Serialize)]
struct Direction {
    id: &'static str,
    label: &'static str,
    min_deg: f64,
    max_deg: f64,
}

const DIRECTIONS: [Direction; 5] = [
    Direction {
        id: "left_line",
        label: "左翼線寄り",
        min_deg: -FOUL_DEGREE,
        max_deg: -27.0,
    },
    Direction {
        id: "left_center",
        label: "左中間",
        min_deg: -27.0,
        max_deg: -9.0,
    },
    Direction {
        id: "center",
        label: "中堅",
        min_deg: -9.0,
        max_deg: 9.0,
    },
    Direction {
        id: "right_center",
        label: "右中間",
        min_deg: 9.0,
        max_deg: 27.0,
    },
    Direction {
        id: "right_line",
        label: "右翼線寄り",
        min_deg: 27.0,
        max_deg: FOUL_DEGREE,
    },
];

fn direction_index(angle: f64) -> Option<usize> {
    if angle.abs() >= FOUL_DEGREE {
        return None;
    }
    DIRECTIONS
        .iter()
        .position(|d| (d.min_deg..d.max_deg).contains(&angle))
}

#[derive(Clone, Copy)]
struct Boundary {
    distance_m: f64,
    angle_deg: f64,
    time_sec: f64,
}

fn decode_event(values: [Option<f64>; 3]) -> std::result::Result<Option<Boundary>, ()> {
    match values {
        [None, None, None] => Ok(None),
        [Some(distance_m), Some(angle_deg), Some(time_sec)]
            if distance_m.is_finite()
                && distance_m >= 0.0
                && angle_deg.is_finite()
                && time_sec.is_finite()
                && time_sec > 0.0 =>
        {
            Ok(Some(Boundary {
                distance_m,
                angle_deg,
                time_sec,
            }))
        }
        _ => Err(()),
    }
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum EventKind {
    NearLanding,
    DirectFenceHit,
}

enum Classification {
    Event {
        kind: EventKind,
        boundary: Boundary,
        direction: usize,
        shortfall_m: Option<f64>,
    },
    FieldedBeforeEvent,
    UnknownFielding,
    IncompleteFlight,
    OutsideSavedFence,
    Other,
}

struct Flight {
    first_bounce: [Option<f64>; 3],
    fence_impact: [Option<f64>; 3],
    fielded_at: Option<f64>,
    caught_in_air: bool,
    outbound: OutboundResult,
}

impl Flight {
    fn classify(&self, stadium: &Stadium, near_m: f64) -> Result<Classification> {
        let (Ok(bounce), Ok(wall)) = (
            decode_event(self.first_bounce),
            decode_event(self.fence_impact),
        ) else {
            return Ok(Classification::IncompleteFlight);
        };
        let (kind, boundary) = match (bounce, wall) {
            (Some(bounce), Some(wall)) if wall.time_sec < bounce.time_sec => {
                (EventKind::DirectFenceHit, wall)
            }
            (Some(bounce), _) => (EventKind::NearLanding, bounce),
            (None, Some(wall)) => (EventKind::DirectFenceHit, wall),
            (None, None) if self.outbound == OutboundResult::HomeRun => {
                return Ok(Classification::Other);
            }
            (None, None) => return Ok(Classification::IncompleteFlight),
        };
        let Some(direction) = direction_index(boundary.angle_deg) else {
            return Ok(Classification::Other);
        };
        let shortfall_m = if matches!(kind, EventKind::NearLanding) {
            let remaining =
                stadium.fence_distance_at_angle(boundary.angle_deg)? - boundary.distance_m;
            if remaining < 0.0 {
                return Ok(Classification::OutsideSavedFence);
            }
            if remaining == 0.0 || remaining > near_m {
                return Ok(Classification::Other);
            }
            Some(remaining)
        } else {
            None
        };
        let fielded_at = self
            .fielded_at
            .filter(|time| time.is_finite() && *time >= 0.0);
        if self.caught_in_air || fielded_at.is_some_and(|time| time <= boundary.time_sec) {
            return Ok(Classification::FieldedBeforeEvent);
        }
        // Over-fence outcomes can end without a fielding record.
        if self.outbound == OutboundResult::InField && fielded_at.is_none() {
            return Ok(Classification::UnknownFielding);
        }
        Ok(Classification::Event {
            kind,
            boundary,
            direction,
            shortfall_m,
        })
    }
}

#[derive(Clone, Copy, Default)]
struct Counts {
    near_landings: u64,
    direct_fence_hits: u64,
}

impl Counts {
    fn report(self, fair_balls: u64) -> Value {
        let rate = |n| (fair_balls > 0).then(|| 100.0 * n as f64 / fair_balls as f64);
        json!({
            "near_landings": self.near_landings,
            "direct_fence_hits": self.direct_fence_hits,
            "near_landings_per_100_fair_balls": rate(self.near_landings),
            "direct_fence_hits_per_100_fair_balls": rate(self.direct_fence_hits),
        })
    }
}

#[derive(Default, Serialize)]
struct Coverage {
    fielded_before_event: u64,
    unknown_fielding: u64,
    incomplete_flight: u64,
    first_landing_outside_saved_fence: u64,
}

#[derive(Default)]
struct BattingSide {
    plate_appearances: u64,
    fair_batted_balls: u64,
    counts: [Counts; DIRECTIONS.len()],
    coverage: Coverage,
}

impl BattingSide {
    fn summary(&self) -> Value {
        let total = Counts {
            near_landings: self.counts.iter().map(|c| c.near_landings).sum(),
            direct_fence_hits: self.counts.iter().map(|c| c.direct_fence_hits).sum(),
        };
        json!({
            "plate_appearances": self.plate_appearances,
            "fair_batted_balls": self.fair_batted_balls,
            "counts": total.report(self.fair_batted_balls),
            "coverage": self.coverage,
        })
    }
}

#[derive(Clone, Copy, Serialize)]
struct Fixture {
    game_id: u32,
    opponent_id: u16,
}

fn read_fixtures(conn: &Connection, args: &Args) -> Result<Vec<Fixture>> {
    let mut query = conn.prepare(
        "SELECT id,away_team_id FROM game
         WHERE season=?1 AND home_team_id=?2 AND stadium_id=?3
               AND game_type='Regular' AND actual_date>'1900-01-01'
         ORDER BY id",
    )?;
    let fixtures = query
        .query_map(
            params![args.season, args.home_team, args.home_stadium],
            |r| {
                Ok(Fixture {
                    game_id: r.get(0)?,
                    opponent_id: r.get(1)?,
                })
            },
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    ensure!(
        !fixtures.is_empty(),
        "no completed regular-season home games at the selected stadium"
    );
    Ok(fixtures)
}

fn audit(conn: &Connection, args: &Args) -> Result<Value> {
    ensure!(
        args.near_m.is_finite() && args.near_m > 0.0,
        "--near-m must be positive and finite"
    );
    let fixtures = read_fixtures(conn, args)?;
    let stadium = {
        let mut query = conn.prepare("SELECT * FROM stadium WHERE id=?1")?;
        let mut rows = query.query([args.home_stadium])?;
        Stadium::from_row(rows.next()?.context("home stadium not found")?)?
    };
    let club_name: String =
        conn.query_row("SELECT name FROM team WHERE id=?1", [args.home_team], |r| {
            r.get(0)
        })?;
    let mut query = conn.prepare(
        "SELECT b.count_seq,c.inning_tb,b.result,b.outbound_result,
                b.first_bounce_distance,b.first_bounce_angle,b.first_bounce_time,
                b.fence_impact_distance,b.fence_impact_angle,b.fence_impact_time,
                f.time_to_field,COALESCE(f.play_type='CatchPlay',0)
         FROM player_game_batting b
         LEFT JOIN count c ON c.game_id=b.game_id AND c.seq=b.count_seq
         LEFT JOIN player_game_fielding f ON f.game_id=b.game_id AND f.count_seq=b.count_seq AND f.seq=1
         WHERE b.game_id=?1 ORDER BY b.count_seq",
    )?;
    let [mut own, mut opponents] = [BattingSide::default(), BattingSide::default()];
    let mut events = Vec::new();
    for fixture in &fixtures {
        let mut rows = query.query([fixture.game_id])?;
        let mut seen_sides = [false; 2];
        let mut previous_seq = None;
        while let Some(row) = rows.next()? {
            let result: BattingResult = row.get(2)?;
            if !result.completes_plate_appearance() {
                continue;
            }
            let seq: u16 = row.get(0)?;
            ensure!(
                previous_seq != Some(seq),
                "duplicate inning record: game {}, pitch {seq}",
                fixture.game_id
            );
            previous_seq = Some(seq);
            let inning: TB = row.get(1).with_context(|| {
                format!("missing inning side: game {}, pitch {seq}", fixture.game_id)
            })?;
            let (team_id, totals) = match inning {
                TB::Top => {
                    seen_sides[0] = true;
                    (fixture.opponent_id, &mut opponents)
                }
                TB::Bottom => {
                    seen_sides[1] = true;
                    (args.home_team, &mut own)
                }
            };
            totals.plate_appearances += 1;
            let outbound: OutboundResult = row.get(3)?;
            if outbound == OutboundResult::Foul
                || matches!(
                    result,
                    BattingResult::Walk | BattingResult::HitByPitch | BattingResult::Strikeout
                )
            {
                continue;
            }
            totals.fair_batted_balls += 1;
            let flight = Flight {
                first_bounce: [row.get(4)?, row.get(5)?, row.get(6)?],
                fence_impact: [row.get(7)?, row.get(8)?, row.get(9)?],
                fielded_at: row.get(10)?,
                caught_in_air: row.get(11)?,
                outbound,
            };
            match flight.classify(&stadium, args.near_m)? {
                Classification::Event {
                    kind,
                    boundary,
                    direction,
                    shortfall_m,
                } => {
                    match kind {
                        EventKind::NearLanding => totals.counts[direction].near_landings += 1,
                        EventKind::DirectFenceHit => {
                            totals.counts[direction].direct_fence_hits += 1
                        }
                    }
                    events.push(json!({
                        "game_id": fixture.game_id, "count_seq": seq, "team_id": team_id,
                        "inning": inning, "kind": kind, "direction": DIRECTIONS[direction].id,
                        "angle_deg": boundary.angle_deg, "distance_m": boundary.distance_m,
                        "time_sec": boundary.time_sec, "shortfall_m": shortfall_m, "batting_result": result,
                    }));
                }
                Classification::FieldedBeforeEvent => totals.coverage.fielded_before_event += 1,
                Classification::UnknownFielding => totals.coverage.unknown_fielding += 1,
                Classification::IncompleteFlight => totals.coverage.incomplete_flight += 1,
                Classification::OutsideSavedFence => {
                    totals.coverage.first_landing_outside_saved_fence += 1
                }
                Classification::Other => {}
            }
        }
        ensure!(
            seen_sides == [true, true],
            "missing batting records on one or both sides: game {}",
            fixture.game_id
        );
    }
    let directions: Vec<_> = DIRECTIONS
        .iter()
        .enumerate()
        .map(|(index, direction)| {
            json!({
                "direction": direction,
                "own": own.counts[index].report(own.fair_batted_balls),
                "opponents": opponents.counts[index].report(opponents.fair_batted_balls),
            })
        })
        .collect();
    Ok(json!({
        "season": args.season, "home_team_id": args.home_team, "home_team_name": club_name,
        "stadium_id": stadium.id, "stadium_name": stadium.name, "games": fixtures.len(),
        "near_m": args.near_m, "fixtures": fixtures,
        "totals": {"own": own.summary(), "opponents": opponents.summary()},
        "directions": directions, "events": events,
    }))
}

fn main() -> Result<()> {
    let args = Args::parse();
    let path = std::env::var("SABERBB_DB").context("SABERBB_DB is not set")?;
    ensure!(!path.trim().is_empty(), "SABERBB_DB is blank");
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.execute_batch("PRAGMA query_only=ON; BEGIN;")?;
    let report = audit(&conn, &args)?;
    conn.execute_batch("COMMIT;")?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stadium() -> Stadium {
        Stadium::new(2, "Kawasaki".into(), 100.0, 122.0, 4.0)
    }

    fn landing() -> Flight {
        Flight {
            first_bounce: [Some(116.0), Some(0.0), Some(4.0)],
            fence_impact: [None; 3],
            fielded_at: Some(5.0),
            caught_in_air: false,
            outbound: OutboundResult::InField,
        }
    }

    #[test]
    fn near_landing_uses_the_fence_on_the_landing_ray() {
        let park = stadium();
        let flight = landing();
        let Classification::Event {
            kind: EventKind::NearLanding,
            shortfall_m: Some(gap),
            direction: 2,
            ..
        } = flight.classify(&park, 10.0).unwrap()
        else {
            panic!("expected a center-field landing");
        };
        assert!((gap - 6.0).abs() < 1e-8);
        assert!(matches!(
            flight.classify(&park, 4.0).unwrap(),
            Classification::Other
        ));
        assert!(matches!(
            Flight {
                first_bounce: [Some(123.0), Some(0.0), Some(4.0)],
                ..flight
            }
            .classify(&park, 10.0)
            .unwrap(),
            Classification::OutsideSavedFence
        ));
    }

    #[test]
    fn wall_hits_use_the_impact_angle_and_must_precede_the_first_bounce() {
        let park = stadium();
        let flight = Flight {
            fence_impact: [Some(112.0), Some(31.0), Some(3.0)],
            ..landing()
        };
        assert!(matches!(
            flight.classify(&park, 10.0).unwrap(),
            Classification::Event {
                kind: EventKind::DirectFenceHit,
                direction: 4,
                shortfall_m: None,
                ..
            }
        ));
        let after_bounce = Flight {
            fence_impact: [Some(112.0), Some(31.0), Some(4.5)],
            ..flight
        };
        assert!(matches!(
            after_bounce.classify(&park, 10.0).unwrap(),
            Classification::Event {
                kind: EventKind::NearLanding,
                direction: 2,
                ..
            }
        ));
        let foul = Flight {
            fence_impact: [Some(100.0), Some(45.0), Some(3.0)],
            ..after_bounce
        };
        assert!(matches!(
            foul.classify(&park, 10.0).unwrap(),
            Classification::Other
        ));
    }

    #[test]
    fn fielded_projections_and_missing_evidence_are_counted_separately() {
        let park = stadium();
        assert!(matches!(
            Flight {
                caught_in_air: true,
                ..landing()
            }
            .classify(&park, 10.0)
            .unwrap(),
            Classification::FieldedBeforeEvent
        ));
        assert!(matches!(
            Flight {
                fielded_at: Some(3.5),
                ..landing()
            }
            .classify(&park, 10.0)
            .unwrap(),
            Classification::FieldedBeforeEvent
        ));
        assert!(matches!(
            Flight {
                fielded_at: None,
                ..landing()
            }
            .classify(&park, 10.0)
            .unwrap(),
            Classification::UnknownFielding
        ));
        assert!(matches!(
            Flight {
                first_bounce: [Some(116.0), None, Some(4.0)],
                ..landing()
            }
            .classify(&park, 10.0)
            .unwrap(),
            Classification::IncompleteFlight
        ));
        assert!(matches!(
            Flight {
                fielded_at: None,
                outbound: OutboundResult::GroundRuleDouble,
                ..landing()
            }
            .classify(&park, 10.0)
            .unwrap(),
            Classification::Event {
                kind: EventKind::NearLanding,
                ..
            }
        ));
    }
}
