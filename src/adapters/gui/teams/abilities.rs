use super::{Player, Position, TableData, tr};
use crate::adapters::gui::locale::extra_base_tendency_name;
use crate::application::viewing::AbilityGrades;
use crate::domain::shared::player::{CatcherCallingStyle, PitcherInfo};
use crate::t;

fn field(key: &str, value: impl ToString) -> (String, String) {
    (t!(key), value.to_string())
}

fn two_columns(title: &str, mut fields: Vec<(String, String)>) -> TableData {
    let mut right = fields.split_off(fields.len().div_ceil(2)).into_iter();
    let rows = fields
        .into_iter()
        .map(|(label, value)| {
            let (other_label, other_value) = right.next().unwrap_or_default();
            vec![label, value, other_label, other_value]
        })
        .collect();
    TableData::new(title, &["パラメータ", "値", "パラメータ", "値"], rows)
}

fn horizontal(title: &str, fields: Vec<(String, String)>) -> TableData {
    let (columns, values) = fields.into_iter().unzip();
    TableData {
        title: title.into(),
        columns,
        rows: vec![values],
    }
}

// Use the same field identifier for the typed value, translation and DB scale.
macro_rules! ratings {
    ($grades:expr, $group:expr, $record:ident, $($key:ident),+ $(,)?) => {
        [$(field(stringify!($key), $grades.display($group, stringify!($key), $record.$key))),+]
    };
}

use crate::application::viewing::scouting::Staff;
struct DisplayRatings<'a> {
    id: i64,
    grades: &'a AbilityGrades,
    staff: Option<&'a Staff>,
}
impl DisplayRatings<'_> {
    fn display(&self, group: &str, field: &str, value: f64) -> String {
        match self.staff {
            Some(s) => s.rating(self.id, group, field, value),
            None => self.grades.display(group, field, value),
        }
    }
}
#[cfg(test)]
pub(super) fn player_tables(player: &Player, grades: &AbilityGrades) -> Vec<TableData> {
    assessed_tables(player, grades, None)
}
pub(super) fn assessed_tables(
    player: &Player,
    grades: &AbilityGrades,
    staff: Option<&Staff>,
) -> Vec<TableData> {
    let grades = &DisplayRatings {
        id: player.info.id,
        grades,
        staff,
    };
    let mut tables = Vec::new();
    if let Some(observer) = staff {
        let traits = observer.potential(
            player.info.id,
            player.defense_skills.position == Position::P,
        );
        if !traits.is_empty() {
            let title = super::bilingual(
                "監督・コーチによる資質評価（推定）".into(),
                "Staff assessment of potential (estimated)".into(),
            );
            tables.push(two_columns(
                &title,
                traits
                    .into_iter()
                    .map(|(ja, en, grade)| (super::bilingual(ja.into(), en.into()), grade))
                    .collect(),
            ));
        }
    }
    if let Some(b) = &player.offense_skills.batter {
        let mut rows = vec![
            field("batter_type", b.batter_type),
            field("zone_aptitude", b.zone_aptitude),
        ];
        rows.extend(ratings!(
            grades,
            "batter_info",
            b,
            hot_zone_scale,
            batting_eye,
            swing_speed,
            swing_power,
            attack_angle,
            bat_control,
            consistency
        ));
        if let Some(timing) = b.swing_timing {
            rows.push(field(
                "swing_timing",
                grades.display("batter_info", "swing_timing", timing),
            ));
        }
        tables.push(two_columns("打撃能力", rows));
    }
    let defense = &player.defense_skills;
    if defense.position != Position::P {
        let running = &player.offense_skills.running;
        let mut rows = vec![field(
            "speed",
            grades.display("running_skills", "running_speed", running.speed),
        )];
        rows.extend(ratings!(
            grades,
            "running_skills",
            running,
            lead_distance,
            start_reaction
        ));
        rows.push((
            tr("追加進塁傾向"),
            tr(extra_base_tendency_name(running.extra_base_tendency)),
        ));
        tables.push(horizontal("走塁能力", rows));
    }
    if let Some(p) = &defense.pitcher {
        let mut rows = vec![
            field("arm_slot", p.arm_slot),
            field("pitcher_style", p.pitcher_style),
            field("pitcher_character", p.pitcher_character),
        ];
        rows.extend(ratings!(
            grades,
            "pitcher_info",
            p,
            extension,
            velocity,
            spin_rate,
            control,
            stamina,
            injury_proneness,
            clutch,
            hpp,
            platoon_splitting,
            delivery_motion_time,
            consistency,
            set_position_stability
        ));
        tables.push(two_columns("投球基本能力", rows));
        tables.push(repertoire(p, grades));
    }

    // Show each profile once and list all positions sharing its ratings.
    let mut groups = vec![
        vec![Position::P],
        vec![Position::C],
        vec![Position::FB, Position::TB],
        vec![Position::SB, Position::SS],
        vec![Position::LF, Position::CF, Position::RF],
    ];
    groups.sort_by_key(|group| !group.contains(&defense.position));
    if defense.position == Position::DH {
        tables.push(horizontal(
            "守備能力",
            vec![field("position", Position::DH.long())],
        ));
    }
    for group in groups {
        let pos = group[0];
        let Ok(f) = player.fielder_at(pos) else {
            continue;
        };
        let names = group
            .iter()
            .map(|p| {
                let label = p.long().to_string();
                if *p == defense.position && group.len() > 1 {
                    format!("{label} ({})", tr("本職"))
                } else {
                    label
                }
            })
            .collect::<Vec<_>>()
            .join(" / ");
        let mut fields = vec![field("position", names)];
        fields.extend(ratings!(
            grades,
            "fielder_info",
            f,
            throw_speed,
            running_speed,
            reaction,
            prep_time,
            catching,
            reach_height
        ));
        fields.push(field(
            "reach_range",
            if staff.is_some() {
                grades.display("fielder_info", "reach_range", f.reach_range)
            } else {
                format!("{:.2}", f.reach_range)
            },
        ));
        if pos == Position::C
            && let Some(c) = &defense.catcher
        {
            let style = match c.calling_style {
                CatcherCallingStyle::Balanced => "バランス型",
                CatcherCallingStyle::Aggressive => "積極型",
                CatcherCallingStyle::Cautious => "慎重型",
                CatcherCallingStyle::Adaptive => "状況対応型",
            };
            fields.push(field("calling_style", tr(style)));
            fields.extend(ratings!(grades, "catcher_info", c, pitch_blocking));
        }
        tables.push(horizontal("守備能力", fields));
    }
    tables
}

fn repertoire(pitcher: &PitcherInfo, grades: &DisplayRatings) -> TableData {
    let rows = pitcher
        .pitch_skills
        .iter()
        .map(|s| {
            let mut row = vec![s.pitch_type.to_string()];
            row.extend(
                [
                    ("velocity", s.velocity),
                    ("control", s.control),
                    ("stamina", s.stamina),
                    ("injury_proneness", s.injury_proneness),
                    ("spin_rate", s.spin_rate),
                    ("spin_angle", s.spin_angle),
                    ("spin_efficiency", s.spin_efficiency),
                    ("usage", s.usage),
                ]
                .map(|(key, value)| grades.display(s.pitch_type.as_ref(), key, value)),
            );
            row
        })
        .collect();
    TableData::new(
        "球種",
        &[
            "球種名",
            "球速係数",
            "制球力",
            "スタミナ",
            "故障しやすさ",
            "回転数係数",
            "回転角補正",
            "回転効率",
            "使用頻度スコア",
        ],
        rows,
    )
}
