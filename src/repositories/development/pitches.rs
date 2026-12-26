use super::*;
use crate::domain::{
    development::pitches::{self, Pitch, Record},
    shared::player::PitchType,
};
const SCHEMA: &str = include_str!("../../../migrations/upgrades/pitch_development.sql");

fn records(c: &Connection, year: u16) -> Result<HashMap<(i64, PitchType), Record>> {
    let mut result = HashMap::new();
    let mut st = c.prepare(
        "SELECT p.pitcher_id,p.pitch_type,count(*),
        sum(b.result IS 'HitByPitch'),sum(b.result IS 'StrikeSwung' OR (b.result IS 'Strikeout' AND b.decision_swung IS 1)),sum(b.result IS 'HomeRun'),
        avg((p.actual_location_x-p.aim_location_x)*(p.actual_location_x-p.aim_location_x)
           +(p.actual_location_y-p.aim_location_y)*(p.actual_location_y-p.aim_location_y))
        FROM game g CROSS JOIN player_game_pitching p ON p.game_id=g.id
        LEFT JOIN player_game_batting b USING(game_id,count_seq,pitcher_id)
        WHERE g.season=? AND g.game_type='Regular' AND g.actual_date!='1900-01-01'
        GROUP BY p.pitcher_id,p.pitch_type",
    )?;
    let mut rows = st.query([year])?;
    while let Some(r) = rows.next()? {
        result.insert(
            (r.get(0)?, r.get::<_, String>(1)?.parse()?),
            Record {
                thrown: r.get(2)?,
                hbp: r.get(3)?,
                whiffs: r.get(4)?,
                homers: r.get(5)?,
                mean_square_error: r.get(6)?,
            },
        );
    }
    Ok(result)
}

pub(super) fn advance(
    c: &Connection,
    year: u16,
    profiles: &HashMap<i64, (Career, Career)>,
) -> Result<Vec<i64>> {
    let mut promoted = Vec::new();
    if profiles.is_empty() || !c.table_exists(None, "pitch_skill")? {
        return Ok(promoted);
    }
    c.execute_batch(SCHEMA)?;
    let stats = records(c, year)?;
    let mut read = c.prepare(ARSENAL)?;
    let mut save=c.prepare("INSERT INTO pitch_development(player_id,pitch_type,mastery,potential,base_control,base_usage,learned)
        VALUES(?,?,?,?,?,?,?) ON CONFLICT(player_id,pitch_type) DO UPDATE SET mastery=excluded.mastery")?;
    let mut log=c.prepare("INSERT INTO pitch_development_history
        (player_id,pitch_type,season,mastery_before,mastery_after,pitches,hit_by_pitch,swinging_strikes,home_runs,mean_squared_miss_zone)
        VALUES(?,?,?,?,?,?,?,?,?,?)")?;
    let mut update =
        c.prepare("UPDATE pitch_skill SET control=?,usage=? WHERE player_id=? AND pitch_type=?")?;
    let mut promote=c.prepare("INSERT INTO pitch_skill(player_id,pitch_type,velocity,control,stamina,injury_proneness,spin_rate,spin_angle,spin_efficiency,usage)
        SELECT ?1,?2,max(CASE name WHEN 'velocity' THEN mean END),?3,
        max(CASE name WHEN 'stamina' THEN mean END),max(CASE name WHEN 'injury_proneness' THEN mean END),
        max(CASE name WHEN 'spin_rate' THEN mean END),max(CASE name WHEN 'spin_angle' THEN mean END),
        max(CASE name WHEN 'spin_efficiency' THEN mean END),?4 FROM normal_param
        WHERE category1='pitch_type' AND category2=?2")?;
    for (&id, &(career, _)) in profiles {
        let mut arsenal = load(&mut read, id)?;
        for pitch in &mut arsenal {
            pitch.record = stats.get(&(id, pitch.kind)).copied().unwrap_or_default();
        }
        let before: Vec<_> = arsenal.iter().map(|p| p.mastery).collect();
        pitches::advance(id, career, &mut arsenal);
        for (index, p) in arsenal.into_iter().enumerate() {
            let kind = p.kind.as_ref();
            let s = p.record;
            let old = before.get(index).copied().unwrap_or_default();
            save.execute(params![
                id,
                kind,
                p.mastery,
                p.cap,
                p.base_control,
                p.base_usage,
                p.learned
            ])?;
            log.execute(params![
                id,
                kind,
                year,
                old,
                p.mastery,
                s.thrown,
                s.hbp,
                s.whiffs,
                s.homers,
                s.mean_square_error
            ])?;
            if old >= 40. {
                update.execute(params![p.control(), p.usage(), id, kind])?;
            } else if p.mastery >= 40. {
                promoted.push(id);
                promote.execute(params![id, kind, p.control(), p.usage()])?;
            }
        }
    }
    Ok(promoted)
}

const ARSENAL:&str="SELECT pitch_type,base_control,base_usage,mastery,potential,learned FROM pitch_development WHERE player_id=?1
        UNION ALL SELECT pitch_type,control,usage,NULL,NULL,0 FROM pitch_skill s WHERE player_id=?1
        AND NOT EXISTS (SELECT 1 FROM pitch_development d WHERE d.player_id=s.player_id AND d.pitch_type=s.pitch_type)
        ORDER BY pitch_type";

fn load(read: &mut rusqlite::Statement<'_>, id: i64) -> Result<Vec<Pitch>> {
    let mut arsenal = Vec::new();
    let mut rows = read.query([id])?;
    while let Some(r) = rows.next()? {
        let kind = r.get::<_, String>(0)?.parse()?;
        let mut pitch = Pitch::existing(id, kind, r.get(1)?, r.get(2)?);
        if let Some(mastery) = r.get(3)? {
            pitch.mastery = mastery;
            pitch.cap = r.get(4)?;
            pitch.learned = r.get(5)?;
        }

        arsenal.push(pitch);
    }

    Ok(arsenal)
}

pub(crate) fn progress(id: i64) -> Result<Vec<Pitch>> {
    let c = crate::repositories::db::DbClient::new()?.get_conn()?;
    if !c.table_exists(None, "pitch_skill")? {
        return Ok(Vec::new());
    }
    let sql = if c.table_exists(None, "pitch_development")? {
        ARSENAL
    } else {
        "SELECT pitch_type,control,usage,NULL,NULL,0 FROM pitch_skill WHERE player_id=? ORDER BY pitch_type"
    };
    let mut arsenal = load(&mut c.prepare(sql)?, id)?;
    arsenal.sort_by(|a, b| b.mastery.total_cmp(&a.mastery));
    Ok(arsenal)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn offseason_promotes_once_and_keeps_pitch_history() -> Result<()> {
        let c = Connection::open_in_memory()?;
        c.execute_batch(include_str!(
            "../../../migrations/ddl/pitch_skill_table.sql"
        ))?;
        c.execute_batch(include_str!(
            "../../../migrations/ddl/normal_param_table.sql"
        ))?;
        c.execute_batch(include_str!(
            "../../../migrations/dml/normal_param_sample.sql"
        ))?;
        c.execute_batch(SCHEMA)?;
        c.execute_batch("CREATE TABLE game(id,season,game_type,actual_date);
            INSERT INTO game VALUES(1,2026,'Regular','2026-04-02'),(2,2026,'Exhibition','2026-03-01');
            CREATE TABLE player_game_pitching(game_id,count_seq,pitcher_id,pitch_type,aim_location_x,aim_location_y,actual_location_x,actual_location_y);
            INSERT INTO player_game_pitching VALUES(1,1,7,'FourSeamFastball',0.,0.,1.,2.),(2,1,7,'FourSeamFastball',0.,0.,1.,2.);
            CREATE TABLE player_game_batting(game_id,count_seq,pitcher_id,result,decision_swung);
            INSERT INTO player_game_batting VALUES(1,1,7,'HitByPitch',0);
            INSERT INTO pitch_skill VALUES(7,'FourSeamFastball',1.,0.,0.,0.,1.,0.,1.,0.);
            INSERT INTO pitch_development VALUES(7,'Slider',10.,88.,0.9,0.,1);")?;
        let career = Career::new(Origin::HighSchool, 18., || 0.5);
        let profiles = HashMap::from([(7, (career, career))]);
        let active = || {
            c.query_row(
                "SELECT count(*) FROM pitch_skill WHERE pitch_type='Slider'",
                [],
                |r| r.get::<_, u32>(0),
            )
        };
        advance(&c, 2026, &profiles)?;
        assert_eq!(active()?, 0);
        assert!(c.query_row("SELECT pitches=1 AND hit_by_pitch=1 AND mean_squared_miss_zone=5 FROM pitch_development_history WHERE pitch_type='FourSeamFastball'",[],|r|r.get::<_,bool>(0))?);
        for year in 2027..2032 {
            advance(&c, year, &profiles)?;
        }
        assert_eq!(active()?, 1);
        assert!(c.query_row("SELECT spin_rate=1.1 AND spin_efficiency=0.85 FROM pitch_skill WHERE pitch_type='Slider'",[],|r|r.get::<_,bool>(0))?);
        super::super::reset_games(&c, 2026)?;
        assert_eq!(active()?, 1);
        assert_eq!(
            c.query_row("SELECT count(*) FROM pitch_development_history", [], |r| {
                r.get::<_, u32>(0)
            })?,
            0
        );
        Ok(())
    }
}
