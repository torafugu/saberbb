use super::{Player, Position, TableData, tr};
use crate::adapters::gui::locale::extra_base_tendency_name;
use crate::application::viewing::AbilityGrades;
use crate::domain::shared::player::{CatcherCallingStyle, PitcherInfo};
use crate::t;

fn field(key: &str, value: impl ToString) -> (String, String) {
    (t!(key), value.to_string())
}

fn table(title: &str, fields: Vec<(String, String)>) -> TableData {
    let rows = fields
        .into_iter()
        .map(|(label, value)| vec![label, value])
        .collect();
    TableData::new(title, &["パラメータ", "値"], rows)
}

// Use the same field identifier for the typed value, translation and DB scale.
macro_rules! ratings {
    ($grades:expr, $group:expr, $record:ident, $($key:ident),+ $(,)?) => {
        [$(field(stringify!($key), $grades.display($group, stringify!($key), $record.$key))),+]
    };
}

pub(super) fn player_tables(player: &Player, grades: &AbilityGrades) -> Vec<TableData> {
    let mut tables = Vec::new();
    if let Some(b) = &player.offense_skills.batter {
        let mut rows = vec![
            field("batting_side", b.batting_side),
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
        tables.push(table("打撃能力", rows));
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
        tables.push(table("走塁能力", rows));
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
        let half = rows.len().div_ceil(2);
        let mut right = rows.split_off(half).into_iter();
        let rows = rows
            .into_iter()
            .map(|(label, value)| {
                let (other_label, other_value) = right.next().unwrap_or_default();
                vec![label, value, other_label, other_value]
            })
            .collect();
        tables.push(TableData::new(
            "投球基本能力",
            &["パラメータ", "値", "パラメータ", "値"],
            rows,
        ));
        tables.push(repertoire(p, grades));
    }

    let mut fields = vec![field("position", defense.position.long())];
    if let Ok(f) = player.fielder() {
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
        fields.push(field("reach_range", format!("{:.2}", f.reach_range)));
        if let Some(c) = &defense.catcher {
            let style = match c.calling_style {
                CatcherCallingStyle::Balanced => "バランス型",
                CatcherCallingStyle::Aggressive => "積極型",
                CatcherCallingStyle::Cautious => "慎重型",
                CatcherCallingStyle::Adaptive => "状況対応型",
            };
            fields.push(field("calling_style", tr(style)));
            fields.extend(ratings!(grades, "catcher_info", c, pitch_blocking));
        }
    }
    let (columns, values) = fields.into_iter().unzip();
    tables.push(TableData {
        title: "守備能力".into(),
        columns,
        rows: vec![values],
    });
    tables
}

fn repertoire(pitcher: &PitcherInfo, grades: &AbilityGrades) -> TableData {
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
