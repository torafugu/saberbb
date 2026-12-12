use super::*;
use rusqlite::Statement;
use saberbb::domain::{
    resolver::fielding_formation::FieldingFormation,
    shared::game_state::SCHEDULED_OUTFIELD_DEPTH_OFFSET_M, util::PolarPosition,
};

const HITS:&str="
SELECT b.game_id,b.count_seq,b.result,c.fielding_positions,f.catch_fielder_position,
       f.time_to_field,r.throw_target_base,r.play_type
FROM game g JOIN player_game_batting b ON b.game_id=g.id
JOIN player_game_fielding f ON f.game_id=g.id AND f.count_seq=b.count_seq AND f.seq=1
LEFT JOIN count c ON c.game_id=g.id AND c.seq=b.count_seq
LEFT JOIN player_game_running r ON r.game_id=g.id AND r.count_seq=b.count_seq AND r.seq=1 AND r.event='GrounderPlay'
WHERE g.season=? AND g.game_type='Regular' AND g.actual_date!='1900-01-01'
 AND b.result IN ('Single','Double','Triple')
 AND coalesce(b.outbound_result,'')!='GroundRuleDouble'
 AND f.catch_fielder_position IN ('LF','CF','RF')
ORDER BY b.game_id,b.count_seq";

type Skills = HashMap<(i64, FielderType), FielderInfo>;
type Key = (u32, u16);

fn lineup(q: &mut Statement, key: Key, skills: &Skills) -> Result<Option<[ActiveFielder; 9]>> {
    let mut players = Vec::with_capacity(9);
    let mut it = q.query(key)?;
    while let Some(row) = it.next()? {
        let pos: Position = row.get(0)?;
        let id: i64 = row.get(1)?;
        let kind = match pos {
            Position::P => FielderType::Pitcher,
            Position::C => FielderType::Catcher,
            Position::FB | Position::TB => FielderType::CornerInfielder,
            Position::SB | Position::SS => FielderType::MiddleInfielder,
            Position::LF | Position::CF | Position::RF => FielderType::Outfielder,
            _ => return Ok(None),
        };
        let Some(&info) = skills.get(&(id, kind)) else {
            return Ok(None);
        };
        let mut f = ActiveFielder::new(pos, id, info);
        let start = FieldingPositions::default()
            .get(pos)
            .context("invalid position")?;
        f.polar_position = if pos.is_outfielder() {
            PolarPosition::new(
                start.distance + f64::from(SCHEDULED_OUTFIELD_DEPTH_OFFSET_M),
                start.angle,
            )
        } else {
            start
        };
        players.push(f);
    }
    Ok(players.try_into().ok())
}

#[derive(Default, Serialize)]
struct Timing {
    n: usize,
    cutoff_late: usize,
    min_cutoff_margin_seconds: Option<f64>,
    min_cover_margin_seconds: Option<f64>,
    direct_cover_late: usize,
    relay_cover_late: usize,
    direct_selected: usize,
    movement_delays_best: usize,
    max_delay_seconds: f64,
}

impl Timing {
    fn add(&mut self, f: &FieldingFormation) {
        self.n += 1;
        let cutoff = f.first_throw_arrival - f.cutoff_ready;
        let cover = f.direct_ball.min(f.relay_ball) - f.cover_ready;
        self.min_cutoff_margin_seconds = Some(
            self.min_cutoff_margin_seconds
                .map_or(cutoff, |m| m.min(cutoff)),
        );
        self.min_cover_margin_seconds = Some(
            self.min_cover_margin_seconds
                .map_or(cover, |m| m.min(cover)),
        );
        self.cutoff_late += usize::from(f.cutoff_ready > f.first_throw_arrival);
        self.direct_cover_late += usize::from(f.cover_ready > f.direct_ball);
        self.relay_cover_late += usize::from(f.cover_ready > f.relay_ball);
        self.direct_selected += usize::from(f.direct <= f.relay);
        self.movement_delays_best += usize::from(f.best() > f.tag_only + 1e-9);
        self.max_delay_seconds = self.max_delay_seconds.max(f.best() - f.tag_only);
    }
}

#[derive(Default, Serialize)]
struct Third {
    timing: Timing,
    clear: usize,
    beat_baseline: usize,
    beat_tag_only: usize,
    beat_formation: usize,
    lead_over_0_2s: usize,
}

impl Third {
    fn add(&mut self, f: &FieldingFormation, r: &Race) {
        self.timing.add(f);
        if r.clear() {
            self.clear += 1;
            self.beat_baseline += usize::from(r.runner_third < f.baseline);
            self.beat_tag_only += usize::from(r.runner_third < f.tag_only);
            self.beat_formation += usize::from(r.runner_third < f.best());
            self.lead_over_0_2s += usize::from(r.runner_third + 0.2 < f.best());
        }
    }
}

pub(super) fn audit(c: &Connection, season: u16, skills: &Skills, rows: &[Race]) -> Result<Value> {
    let races: HashMap<_, _> = rows.iter().map(|r| ((r.game_id, r.count_seq), r)).collect();
    let mut candidates = c.prepare(
        "SELECT fielder_position,fielder_id FROM player_game_fielding_candidate
         WHERE game_id=? AND count_seq=? ORDER BY fielder_position",
    )?;
    let mut q = c.prepare(HITS)?;
    let mut hits = q.query([season])?;
    let mut total = 0;
    let mut recorded = Timing::default();
    let mut targets = std::collections::BTreeMap::<String, Timing>::new();
    let mut thirds = Third::default();
    let mut sides = std::collections::BTreeMap::<String, Third>::new();
    let mut examples = Vec::new();
    let mut largest_wait = None;
    let mut max_wait = 0.;
    while let Some(row) = hits.next()? {
        total += 1;
        let key: Key = (row.get("game_id")?, row.get("count_seq")?);
        let handler: Position = row.get("catch_fielder_position")?;
        let Some(raw) = row.get::<_, Option<String>>("fielding_positions")? else {
            continue;
        };
        let Some(origin) = serde_json::from_str::<FieldingPositions>(&raw)?.get(handler) else {
            continue;
        };
        let Some(players) = lineup(&mut candidates, key, skills)? else {
            continue;
        };
        let Some(pickup) = row.get::<_, Option<f64>>("time_to_field")? else {
            continue;
        };
        let plan = |base, touch| {
            FieldingFormation::outfield_hit(&players, handler, origin, pickup, base, touch)
        };
        if let (Some(base), Some(kind)) = (
            row.get::<_, Option<String>>("throw_target_base")?,
            row.get::<_, Option<String>>("play_type")?,
        ) && let Ok(dest) = base.parse::<Base>()
            && let Some(f) = plan(dest, kind == "TouchPlay")
        {
            recorded.add(&f);
            targets.entry(base).or_default().add(&f);
            let wait = f.cutoff_ready - f.first_throw_arrival;
            if wait > max_wait {
                max_wait = wait;
                largest_wait = Some(json!({
                    "game_id": key.0,
                    "count_seq": key.1,
                    "result": row.get::<_, String>("result")?,
                    "plan": f
                }));
            }
        }
        if let Some(r) = races.get(&key)
            && let Some(f) = plan(Base::Third, true)
        {
            thirds.add(&f, r);
            sides
                .entry(handler.as_ref().to_owned())
                .or_default()
                .add(&f, r);
            if r.clear() {
                examples.push((f.best() - r.runner_third, r, f));
            }
        }
    }
    examples.sort_by(|a, b| b.0.total_cmp(&a.0));
    let sample: Vec<_> = examples
        .into_iter()
        .take(5)
        .map(|(lead, r, f)| {
            json!({
                "game_id": r.game_id,
                "count_seq": r.count_seq,
                "runner_third": r.runner_third,
                "lead": lead,
                "plan": f
            })
        })
        .collect();
    Ok(json!({
        "outfield_hits": total,
        "unmodeled_target": total - recorded.n,
        "at_recorded_target": recorded,
        "by_target": targets,
        "doubles_to_third": thirds,
        "missing_double_plans": rows.len() - thirds.timing.n,
        "by_handler_to_third": sides,
        "largest_cutoff_wait": largest_wait,
        "top_clear_doubles": sample,
        "assumptions": [
            "Seconds from contact. Scheduled default starts and roster skills, saved handler location and pickup. Actual shifts and fatigue may differ.",
            "Hypothetical direct and relay routes at the recorded base, not a replay of the recorded choice. No retries, errors or runner decisions.",
            "Baseline allows an immediately available cutoff without a tag. Tag-only includes the tag on both routes for touch plays. Movement then adds readiness constraints."
        ]
    }))
}
