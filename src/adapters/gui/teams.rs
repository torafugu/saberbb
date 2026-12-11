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
use crate::domain::shared::player::{Player, Position};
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

#[component]
fn TeamRoster(team: u16, refresh: u32) -> Element {
    let today = Local::now().date_naive();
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
        blocking(move || Ok((viewing::players(team)?, viewing::manager_profile(team)?))).await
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
            Some(Ok((players,manager)))=>rsx!{
                if tab() == RosterTab::Staff {
                    div {class:"manager",
                        if let Some((m, profile))=manager {
                            strong {{format!("{}: {}",tr("監督"),m.name)}}
                            if let Some(bio) = &profile.bio {
                                span { {bilingual(
                                    format!(" / 背番号 {} · {}生（{}歳） · {} cm · {} kg · {}", profile.uniform_number, bio.birth_date, profile.age_on(today).unwrap_or_default(), bio.height_cm, bio.weight_kg, bio.birthplace),
                                    format!(" / #{} · Born {} (age {}) · {} cm · {} kg · {}", profile.uniform_number, bio.birth_date, profile.age_on(today).unwrap_or_default(), bio.height_cm, bio.weight_kg, bio.birthplace),
                                )} }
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
                        thead {tr {th {{tr("選手")}} th {{tr("背番号")}} th {{tr("年齢")}} th {{tr("守備位置")}} th {{tr("打撃傾向")}}}}
                        tbody {for p in players.iter().filter(|p|tab().includes(p.defense_skills.position)) {
                            tr {td {button {id:format!("roster-{}",p.info.id),class:"roster-button",onclick:{let id=p.info.id;move |_|selected.set(Some(id))},"{p.info.full_name()}"}}
                                td {"{p.info.uniform_number}"} td {{p.info.age_on(today).map_or_else(|| "—".to_owned(), |age| age.to_string())}} td {"{p.defense_skills.position}"} td {"{p.batting_character:?}"}
                            }
                        }}
                    }}}
                    if let Some(p)=players.iter().find(|p|Some(p.info.id)==selected() && tab().includes(p.defense_skills.position)) {
                        section { class: "panel player-detail",
                            h2 { "{p.info.full_name()}" }
                            p { class: "muted", "#{p.info.uniform_number} · {p.defense_skills.position}" }
                            if let Some(bio) = &p.info.bio {
                                p { {bilingual(
                                    format!("生年月日 {}（{}歳） · 身長 {} cm · 体重 {} kg · 出身地 {}", bio.birth_date, p.info.age_on(today).unwrap_or_default(), bio.height_cm, bio.weight_kg, bio.birthplace),
                                    format!("Born {} (age {}) · Height {} cm · Weight {} kg · Birthplace {}", bio.birth_date, p.info.age_on(today).unwrap_or_default(), bio.height_cm, bio.weight_kg, bio.birthplace),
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
