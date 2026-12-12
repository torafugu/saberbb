use super::locale::{
    bilingual, extra_base_tendency_name, lineup_strategy_name, pitchout_policy_name,
    steal_policy_name, tr,
};
use super::{
    blocking,
    game::GamePanel,
    tables::{DataTable, ErrorPanel},
};
use crate::application::viewing::{self, TableData};
use crate::domain::shared::{
    injury::{InjuryRegion, InjurySeverity, PlayerInjury},
    player::{Player, PlayerInfo, Position, RL},
    player_form::{FormCycle, form_cycle_on},
};
use chrono::{Datelike, Local, Months, NaiveDate};
use dioxus::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum TeamTab {
    Schedule,
    HeadToHead,
    Roster,
    Batting,
    Pitching,
}

#[component]
pub(super) fn Teams(team: u16, refresh: u32, mut tab: Signal<TeamTab>, children: Element) -> Element {
    let mut game = use_signal(|| None::<u32>);
    if team == 0 {
        return rsx! { p { class: "empty", {tr("上のフィルターからチームを選択してください。")} } };
    }
    if let Some(id) = game() {
        return rsx! { GamePanel { key: "team-game-{id}-{refresh}", id, refresh, onclose: move |_| game.set(None) } };
    }
    let tabs = [
        (TeamTab::Schedule, "schedule", "日程・結果"),
        (TeamTab::HeadToHead, "head-to-head", "対戦成績"),
        (TeamTab::Roster, "roster", "選手一覧"),
        (TeamTab::Batting, "batting", "打撃成績"),
        (TeamTab::Pitching, "pitching", "投手成績"),
    ];
    rsx! {
        div { class: "tabs",
            for (destination, id, label) in tabs {
                button {
                    key: "{id}", id: "team-tab-{id}",
                    class: if tab() == destination { "active" } else { "" },
                    onclick: move |_| tab.set(destination),
                    {tr(label)}
                }
            }
        }
        match tab() {
            TeamTab::Schedule => rsx! { TeamSchedule { key: "schedule-{team}-{refresh}", team, refresh, onopen: move |id| game.set(Some(id)) } },
            TeamTab::HeadToHead => rsx! {},
            TeamTab::Roster => rsx! { TeamRoster { team, refresh } },
            TeamTab::Batting | TeamTab::Pitching => children,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum RosterTab {
    Pitchers,
    Catchers,
    Infielders,
    Outfielders,
    Staff,
}

impl RosterTab {
    fn includes(self, position: Position) -> bool {
        use Position::*;
        match self {
            Self::Pitchers => position == P,
            Self::Catchers => position == C,
            Self::Infielders => matches!(position, FB | SB | TB | SS | DH),
            Self::Outfielders => position.is_outfielder(),
            Self::Staff => false,
        }
    }
}

fn roster_header(staff: bool) -> Element {
    rsx! {
        thead { tr {
            th { {tr(if staff { "監督" } else { "選手" })} }
            for label in ["背番号", "年齢", "身長", "体重", "投", "打"] {
                th { {tr(label)} }
            }
            if !staff {
                th { {tr("調子")} }
                th { {tr("怪我")} }
            }
            th { {tr("備考")} }
        } }
    }
}

fn side_label(side: Option<RL>) -> String {
    match side {
        Some(RL::Right) => tr("右"),
        Some(RL::Left) => tr("左"),
        None => "—".into(),
    }
}

fn profile_cells(info: &PlayerInfo, player: Option<&Player>, date: NaiveDate) -> Element {
    let bio = info.bio.as_ref();
    let bats = player
        .and_then(|p| p.offense_skills.batter.as_ref())
        .map(|b| b.batting_side);
    let throws = player
        .and_then(|p| p.defense_skills.pitcher.as_ref())
        .map(|p| p.throw_side);
    rsx! {
        td { "{info.uniform_number}" }
        td { {info.age_on(date).map_or_else(|| "—".into(), |age| age.to_string())} }
        td { {bio.map_or_else(|| "—".into(), |b| format!("{} cm", b.height_cm))} }
        td { {bio.map_or_else(|| "—".into(), |b| format!("{} kg", b.weight_kg))} }
        td { {side_label(bats)} }
        td { {side_label(throws)} }
    }
}

fn form_arrow(p: &Player, status: &viewing::RosterStatus) -> Element {
    let (consistency, pitching) = if let Some(pitcher) = &p.defense_skills.pitcher {
        (pitcher.consistency, true)
    } else if let Some(batter) = &p.offense_skills.batter {
        (batter.consistency, false)
    } else {
        return rsx! { "—" };
    };
    let cycle = form_cycle_on(
        p.info.id,
        status.season,
        status.date,
        status.seed,
        consistency,
        pitching,
    );
    cycle_arrow(cycle)
}

fn cycle_arrow(cycle: FormCycle) -> Element {
    let (arrow, size, label) = match cycle {
        FormCycle::Hot => ("↑", "24px", "普通 → 好調"),
        FormCycle::AfterHot => ("↓", "15px", "好調 → 普通"),
        FormCycle::Cold => ("↓", "24px", "普通 → 不調"),
        FormCycle::AfterCold => ("↑", "15px", "不調 → 普通"),
    };
    rsx! {
        span { class: "form-arrow", role: "img", title: tr(label), aria_label: tr(label),
            style: "font-size:{size};font-weight:700;line-height:1", "{arrow}"
        }
    }
}

fn injury_text(injury: &PlayerInjury) -> String {
    let region = match injury.region {
        InjuryRegion::Shoulder => "肩",
        InjuryRegion::Elbow => "肘",
        InjuryRegion::WristHand => "手首・手",
        InjuryRegion::Back => "背中・腰",
        InjuryRegion::Knee => "膝",
        InjuryRegion::Hamstring => "ハムストリング",
        InjuryRegion::AnkleFoot => "足首・足",
    };
    let severity = match injury.severity {
        InjurySeverity::Mild => "軽症",
        InjurySeverity::Moderate => "中等症",
        InjurySeverity::Severe => "重症",
    };
    format!(
        "{}（{}）{} {}",
        tr(region),
        tr(severity),
        tr("回復予定"),
        injury.eligible_on
    )
}

#[component]
fn TeamRoster(team: u16, refresh: u32) -> Element {
    let mut selected = use_signal(|| None::<i64>);
    let mut tab = use_signal(|| RosterTab::Pitchers);
    let tabs = [
        (RosterTab::Pitchers, "pitchers", "投手"),
        (RosterTab::Catchers, "catchers", "捕手"),
        (RosterTab::Infielders, "infielders", "内野手"),
        (RosterTab::Outfielders, "outfielders", "外野手"),
        (RosterTab::Staff, "staff", "監督・コーチ"),
    ];
    let roster = use_resource(use_reactive((&team, &refresh), |(team, _refresh)| async move {
        blocking(move || Ok((viewing::players(team)?, viewing::manager_profile(team)?, viewing::roster_status(team)?))).await
    }));
    rsx! {
        div { class: "tabs", role: "group", aria_label: tr("選手一覧"),
            for (group, id, label) in tabs {
                button {
                    key: "{id}", id: "position-tab-{id}",
                    class: if tab() == group { "active" } else { "" },
                    aria_pressed: tab() == group,
                    onclick: move |_| {
                        if tab() != group {
                            tab.set(group);
                            selected.set(None);
                        }
                    },
                    {tr(label)}
                }
            }
        }
        match roster.read().as_ref() {
            None=>rsx!{p {class:"loading",{tr("選手を読み込み中…")}}},
            Some(Err(e))=>rsx!{ErrorPanel {message:e.clone()}},
            Some(Ok((players,manager,status)))=>rsx!{
                p {class:"muted", {tr("基準日")} " {status.date}"}
                if tab() == RosterTab::Staff {
                    div {class:"manager",
                        if let Some((m, profile))=manager {
                            div {class:"table-scroll", table {
                                {roster_header(true)}
                                tbody {tr {
                                    td {strong {"{m.name}"}}
                                    {profile_cells(profile, None, status.date)}
                                    td {}
                                }}
                            }}
                            if let Some(bio) = &profile.bio {
                                span { "{bio.birth_date} · {bio.birthplace}" }
                            }
                            span {" / {m.batting_policy:?}"}
                            span {{format!(" / {}: {}", tr("先発起用"), tr(lineup_strategy_name(m.lineup_strategy)))}}
                            span {{format!(" / {}: {}", tr("盗塁方針"), tr(steal_policy_name(m.steal_policy)))}}
                            span {{format!(" / {}: {}", tr("追加進塁方針"), tr(extra_base_tendency_name(m.extra_base_policy)))}}
                            span {{format!(" / {}", tr(if m.hit_and_run_policy.is_off() {
                                "ヒットエンドランなし"
                            } else {
                                "ヒットエンドランを適宜使う"
                            }))}}
                            span {{format!(" / {}: {}", tr("走塁警戒"), tr(pitchout_policy_name(m.pitchout_policy)))}}
                        }
                        else {{tr("監督未配置（管理画面の選手・監督作成で補充できます）")}}
                    }
                } else {
                    section {class:"panel", div {class:"table-scroll",table {
                        {roster_header(false)}
                        tbody {for p in players.iter().filter(|p|tab().includes(p.defense_skills.position)) {
                            tr {td {button {id:format!("roster-{}",p.info.id),class:"roster-button",onclick:{let id=p.info.id;move |_|selected.set(Some(id))},"{p.info.full_name()}"}}
                                {profile_cells(&p.info, Some(p), status.date)}
                                td { {form_arrow(p, status)} }
                                td {
                                    for injury in status.injuries.iter().filter(|i| i.player_id == p.info.id) {
                                        div { {injury_text(injury)} }
                                    }
                                }
                                td {}
                            }
                        }}
                    }}}
                    if let Some(p)=players.iter().find(|p|Some(p.info.id)==selected() && tab().includes(p.defense_skills.position)) {
                        section { class: "panel player-detail",
                            h2 { "{p.info.full_name()}" }
                            p { class: "muted", "#{p.info.uniform_number} · {p.defense_skills.position}" }
                            if let Some(bio) = &p.info.bio {
                                p { {bilingual(
                                    format!("生年月日 {}（{}歳） · 身長 {} cm · 体重 {} kg · 出身地 {}", bio.birth_date, p.info.age_on(status.date).unwrap_or_default(), bio.height_cm, bio.weight_kg, bio.birthplace),
                                    format!("Born {} (age {}) · Height {} cm · Weight {} kg · Birthplace {}", bio.birth_date, p.info.age_on(status.date).unwrap_or_default(), bio.height_cm, bio.weight_kg, bio.birthplace),
                                )} }
                            }
                        }
                        for (index, table) in player_tables(p).into_iter().enumerate() {
                            DataTable {key:"player-{p.info.id}-{index}",data:table,interactive:false}
                        }
                    }
                }
            },
        }
    }
}

fn player_tables(player:&Player)->Vec<TableData> {
    let sections=[("打撃能力",serde_json::to_value(&player.offense_skills.batter).unwrap()),
        ("走塁能力",serde_json::to_value(player.offense_skills.running).unwrap()),
        ("守備・投球能力",serde_json::to_value(&player.defense_skills).unwrap())];
    sections.into_iter().filter(|(_,v)|!v.is_null()).map(|(title,value)| {
        let mut rows=Vec::new(); flatten("",&value,&mut rows);
        if title == "走塁能力" {
            rows.retain(|row| row[0] != "extra_base_tendency");
            rows.push(vec![
                tr("追加進塁傾向"),
                tr(extra_base_tendency_name(player.offense_skills.running.extra_base_tendency)),
            ]);
        }
        TableData::new(title,&["パラメータ","値"],rows)
    }).collect()
}
fn flatten(prefix:&str,value:&serde_json::Value,rows:&mut Vec<Vec<String>>) {
    match value {
        serde_json::Value::Object(map)=>for (key,v) in map { flatten(&if prefix.is_empty(){key.clone()}else{format!("{prefix} / {key}")},v,rows); },
        serde_json::Value::Array(items)=>for (i,v) in items.iter().enumerate() {flatten(&format!("{prefix} / {}",i+1),v,rows);},
        serde_json::Value::Null=>{},
        serde_json::Value::String(s)=>rows.push(vec![prefix.to_owned(),s.clone()]),
        other=>rows.push(vec![prefix.to_owned(),other.to_string()]),
    }
}

#[component]
fn TeamSchedule(team:u16,refresh:u32,onopen:EventHandler<u32>)->Element {
    let mut month=use_signal(||format!("{}-{:02}",Local::now().year(),Local::now().month()));
    let data=use_resource(move || {
        let month=month();
        async move { blocking(move || {
            let from=NaiveDate::parse_from_str(&format!("{month}-01"),"%Y-%m-%d")?;
            let to=from.checked_add_months(Months::new(1)).ok_or_else(||anyhow::anyhow!("invalid month"))?.pred_opt().unwrap();
            viewing::schedule(team,from,to)
        }).await }
    });
    // The parent key includes refresh; a manual refresh remounts this resource.
    let _=refresh;
    rsx!{
        div {class:"toolbar",label {{tr("月")} input {id:format!("schedule-month"),r#type:"month",value:month,onchange:move |e|month.set(e.value())}}}
        match data.read().as_ref() {
            None=>rsx!{p {class:"loading",{tr("日程を読み込み中…")}}},Some(Err(e))=>rsx!{ErrorPanel {message:e.clone()}},
            Some(Ok(games))=>rsx!{
                if games.is_empty(){p {class:"empty",{tr("この月の日程はありません。")}}}
                div {class:"game-list",for g in games {
                    button {class:"game-card",disabled:g.actual_date.is_none(),onclick:{let id=g.id;move |_|onopen.call(id)},
                        time {"{g.planned_date}"} strong {"{g.away_team.name}"}
                        span {class:"score",{format!("{} : {}", g.away_points.map(|v|v.to_string()).unwrap_or_else(||"—".into()), g.home_points.map(|v|v.to_string()).unwrap_or_else(||"—".into()))}}
                        strong {class:"home","{g.home_team.name}"} span {class:"tag",if g.actual_date.is_some(){{tr("結果を見る")}}else{{tr("未実施")}}}
                    }
                }}
            },
        }
    }
}

#[cfg(all(test, feature = "gui-tests"))]
#[test]
fn roster_renders_profiles_four_arrows_and_staff_columns() {
    fn fixture() -> Element {
        use super::locale::Language;
        use crate::domain::test_support::player;
        use FormCycle::*;
        use_context_provider(|| Signal::new(Language::Japanese));
        let date = NaiveDate::from_ymd_opt(2026, 4, 1).unwrap();
        let mut p = player(1, Position::P, None);
        p.defense_skills.pitcher.as_mut().unwrap().throw_side = RL::Left;
        let injury = PlayerInjury {
            player_id: 1,
            region: InjuryRegion::Elbow,
            severity: InjurySeverity::Moderate,
            injured_on: date,
            eligible_on: date + chrono::Days::new(7),
        };
        rsx! {
            table {
                {roster_header(false)}
                tbody { tr {
                    {profile_cells(&p.info, Some(&p), date)}
                    td { for cycle in [Hot, AfterHot, Cold, AfterCold] { {cycle_arrow(cycle)} } }
                    td { {injury_text(&injury)} }
                } }
            }
            table { {roster_header(true)} }
        }
    }
    let mut dom = VirtualDom::new(fixture);
    dom.rebuild_in_place();
    let html = dioxus_ssr::render(&dom);
    let (players, staff) = html.split_once("</table>").unwrap();
    assert!(players.contains("<td>—</td><td>左</td>"));
    assert!(players.contains("肘（中等症）回復予定 2026-04-08"));
    for label in ["調子", "怪我"] {
        assert!(players.contains(label) && !staff.contains(label));
    }
    assert!(players.contains("備考") && staff.contains("備考"));
    for (span, (size, arrow)) in players.split("<span").skip(1).zip([
        ("24px", "↑"),
        ("15px", "↓"),
        ("24px", "↓"),
        ("15px", "↑"),
    ]) {
        let content = span.split_once("</span>").unwrap().0;
        assert!(content.contains(size) && content.ends_with(arrow));
    }
    assert_eq!(players.matches("form-arrow").count(), 4);
}
