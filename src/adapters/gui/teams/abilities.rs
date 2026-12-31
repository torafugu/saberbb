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

fn heading(ja: &str, en: &str, estimated: bool) -> String {
    let title = super::bilingual(ja.into(), en.into());
    if estimated {
        title
            + &super::bilingual(
                "（監督・コーチ推定値、平均 0・標準偏差 1）".into(),
                " (staff estimates, mean 0, SD 1)".into(),
            )
    } else {
        title
    }
}

fn ability_name(line: &super::viewing::growth::Line, estimated: bool) -> String {
    let mut text = if line.key == "running_speed" && line.role.is_empty() {
        t!("speed")
    } else {
        t!(line.key)
    };
    if !line.role.is_empty() {
        text.push_str(&format!(" · {}", line.role));
    }
    if !estimated {
        text.push_str(match line.key {
            "velocity" => " (km/h)",
            "throw_speed" | "swing_speed" | "running_speed" => " (m/s)",
            "reaction" => " (ms)",
            _ => "",
        });
    }
    text
}

pub(super) fn initial_tables(
    player: &Player,
    status: &super::viewing::RosterStatus,
) -> Vec<TableData> {
    let label = |ja: &str, en: &str| super::bilingual(ja.into(), en.into());
    let estimated = status.staff.is_some();
    let mut tables = Vec::new();
    let traits = status.natural(player);
    if !traits.is_empty() {
        let title = if estimated {
            label(
                "潜在資質（監督・コーチによる推定）",
                "Natural traits (staff estimates)",
            )
        } else {
            label("潜在資質（0〜1）", "Natural traits (0–1)")
        };
        tables.push(two_columns(
            &title,
            traits
                .into_iter()
                .map(|(ja, en, value)| (label(ja, en), value))
                .collect(),
        ));
    }

    let mut rows = Vec::new();
    for line in status.progression(player) {
        if let (Some((y, (first, _))), Some((_, (last, _)))) =
            (line.years.first_key_value(), line.years.last_key_value())
        {
            rows.push(vec![
                ability_name(&line, estimated),
                y.to_string(),
                first.clone(),
                last.clone(),
            ]);
        }
    }
    tables.push(TableData {
        title: heading(
            "初期能力と最新能力",
            "Initial and latest abilities",
            estimated,
        ),
        columns: vec![
            label("能力", "Ability"),
            label("初回記録", "First season"),
            label("初期値", "Initial"),
            label("最新値", "Latest"),
        ],
        rows,
    });
    tables
}

fn event_label(event: &str) -> String {
    let (ja,en) = match event {
        "pitch_adjustment" => ("新球種の影響で制球難","Command loss after adding pitch"),
        "injury_damage" => ("故障の後遺症","Lasting injury effects"),
        "rebuild_success" => ("打撃フォーム改造成功","Successful swing change"),
        "rebuild_setback" => ("打撃フォーム改造に苦戦","Struggling with new swing"),
        _ => return String::new(),
    };
    super::bilingual(ja.into(),en.into())
}

pub(super) fn annual(
    player: &Player,
    status: &super::viewing::RosterStatus,
) -> dioxus::prelude::Element {
    use dioxus::prelude::*;
    let estimated = status.staff.is_some();
    let lines = status.progression(player);
    let years: std::collections::BTreeSet<_> =
        lines.iter().flat_map(|l| l.years.keys().copied()).collect();
    rsx! {
        section { class: "panel growth-record",
            h3 { {heading("成長記録","Growth history",estimated)} }
            div { class:"table-scroll",
                table {
                    thead { tr {
                        th { {super::bilingual("能力".into(),"Ability".into())} }
                        for year in years.iter().rev(){
                            th { "{year}"
                                for event in status.growth.events.get(&(player.info.id,*year)).into_iter().flatten() {
                                    div { class:"muted", {event_label(event)} }
                                }
                            }
                        }
                    } }
                    tbody {
                        for line in &lines {
                            tr {
                                td { {ability_name(line,estimated)} }
                                for year in years.iter().rev(){
                                    td {
                                        if let Some((level,delta))=line.years.get(year) {
                                            "{level}"
                                            if delta!="—" {
                                                span { class:if delta.starts_with('↑') {"gain"} else if delta.starts_with('↓') {"loss"} else {"muted"},
                                                    " ({delta})"
                                                }
                                            }
                                        } else { "—" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
#[cfg(all(test, feature = "gui-tests"))]
#[test]
fn player_views_respect_mode() {
    use crate::application::viewing::{RosterStatus, growth::History, scouting::Staff};
    use crate::domain::development::aptitude::Traits;
    use dioxus::prelude::*;
    use rusqlite::Connection;
    fn fixture(staff_mode: bool) -> Element {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE team(id,league_id);INSERT INTO team VALUES(1,1);
        CREATE TABLE league(id);INSERT INTO league VALUES(1);
        CREATE TABLE player_info(id,team_id); INSERT INTO player_info VALUES(2,1);
        CREATE TABLE player_ability_history(player_id,season,attribute,value);
        INSERT INTO player_ability_history VALUES(2,2026,'pitcher_info.velocity',40.1),
            (2,2027,'pitcher_info.velocity',39.8);
        CREATE TABLE normal_param(category1,category2,name,mean,coefficient,offset,std_dev);
        INSERT INTO normal_param VALUES('player','pitcher_info','velocity',40,1,0,1);",
        )
        .unwrap();
        if staff_mode {
            db.execute_batch(
                "CREATE TABLE user_game_mode(id,team_id); INSERT INTO user_game_mode VALUES(1,1);",
            )
            .unwrap();
        }
        let p = crate::domain::test_support::player(2, Position::P, None);
        let status = RosterStatus {
            date: chrono::NaiveDate::from_ymd_opt(2027, 4, 1).unwrap(),
            season: 2027,
            seed: None,
            form_enabled: true,
            injuries: vec![],
            training: Default::default(),
            fatigue: Default::default(),
            grades: Default::default(),
            staff: Staff::load(&db, 1).unwrap(),
            growth: History::load(&db, 1, !staff_mode).unwrap(),
        };
        let tables = initial_tables(&p, &status);
        assert_eq!(tables[0].rows.len(), 4);
        let raw = format!("{:.5}", Traits::new(2).explosiveness);
        assert_eq!(tables[0].rows[0][1] == raw, !staff_mode);
        assert_eq!(tables[1].rows[0][2] == "144.36000", !staff_mode);
        annual(&p, &status)
    }
    for mode in [false, true] {
        let mut dom = VirtualDom::new_with_props(fixture, mode);
        dom.rebuild_in_place();
        let html = dioxus_ssr::render(&dom);
        assert_eq!(html.contains("144.36000"), !mode);
        assert_eq!(html.contains("↓ -1.08000"), !mode);
        assert_eq!(html.contains("≈"), mode);
        assert!(html.find("2027").unwrap() < html.find("2026").unwrap());
    }
}
