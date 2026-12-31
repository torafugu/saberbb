mod abilities;
mod calendar;
use calendar::TeamSchedule;
mod season;
mod career;
#[cfg(any(feature = "desktop", feature = "gui-tests"))]
pub(super) mod window;
#[cfg(test)]
use abilities::player_tables;
use super::locale::{bilingual, tr};
use super::{
    blocking,
    game::GamePanel,
    tables::{DataTable, ErrorPanel},
};
use crate::application::viewing::{self, TableData};
use crate::domain::shared::{
    injury::InjurySeverity,
    player::{Player, PlayerInfo, Position, RL},
    player_form::{FormCycle, form_cycle_on},
};
use chrono::NaiveDate;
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
    let season = use_signal(|| None::<u16>);
    let month = use_signal(|| None::<u32>);
    let mut game = use_signal(|| None::<u32>);
    if team == 0 {
        return rsx! { p { class: "empty", {tr("チームなし")} } };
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
            TeamTab::Schedule => rsx! { TeamSchedule { key: "schedule-{team}-{refresh}", team, season, month, onopen: move |id| game.set(Some(id)) } },
            TeamTab::HeadToHead => rsx! {},
            TeamTab::Roster => rsx! { TeamRoster { key: "roster-{team}", team, refresh } },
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
                th { style: "text-align:center", {tr("調子")} }
                th { {tr("疲労")} }
                th { {tr("怪我")} }
            }
            th { {tr("備考")} }
        } }
    }
}

fn fatigue_text(
    fatigue: crate::repositories::season_workload::RosterFatigue,
    administrator: bool,
) -> String {
    if administrator {
        return format!("{:.5}", fatigue.ratio);
    }
    let percent = (fatigue.ratio * 10.0).round() * 10.0;
    let days = fatigue.recovery_days;
    bilingual(
        format!("{percent:.0}%（全回復まで{days}日）"),
        format!("{percent:.0}% ({days} d to recover)"),
    )
}

pub(super) fn side_label(side: RL) -> String {
    match side {
        RL::Right => tr("右"),
        RL::Left => tr("左"),
    }
}

fn profile_cells(info: &PlayerInfo, date: NaiveDate) -> Element {
    let bio = info.bio.as_ref();
    rsx! {
        td { "{info.uniform_number}" }
        td { {info.age_on(date).map_or_else(|| "—".into(), |age| age.to_string())} }
        td { {bio.map_or_else(|| "—".into(), |b| format!("{} cm", b.height_cm))} }
        td { {bio.map_or_else(|| "—".into(), |b| format!("{} kg", b.weight_kg))} }
        td { {side_label(info.throw_side)} }
        td { {side_label(info.batting_side)} }
    }
}

fn farm_summary(line: crate::domain::registration::farm::Line) -> String {
    if line.innings > 0 {
        bilingual(
            format!("二軍推計（28日）{}回 失点率 {:.2}", line.innings, line.ra9()),
            format!("Farm est. (28d) {} IP RA9 {:.2}", line.innings, line.ra9()),
        )
    } else if line.pa() > 0 {
        bilingual(
            format!("二軍推計（28日）{}打席 OPS {:.3}", line.pa(), line.ops()),
            format!("Farm est. (28d) {} PA OPS {:.3}", line.pa(), line.ops()),
        )
    } else {
        bilingual("二軍推計（28日）登板なし".into(), "Farm est. (28d) No outings".into())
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
    use crate::domain::shared::player_form::{spell_on,Spell};
    if !status.form_enabled {
        return rsx! { "—" };
    }
    if let Some(spell) = spell_on(p.info.id,status.season,status.date,status.seed,consistency,pitching) {
        let label = match spell {
            Spell::Slump(_) => bilingual("スランプ".into(),"Slump".into()),
            Spell::Yips(_) => bilingual("イップス".into(),"Yips".into()),
        };
        return rsx! { span { style:"color:#8a3b19;font-weight:700;font-size:12px", "{label}" } };
    }
    let cycle = form_cycle_on(
        p.info.id,
        status.season,
        status.date,
        status.seed,
        consistency,
        pitching,
    );
    let adjusted = status.training.get(&p.info.id)
        .map_or(cycle, |w| w.adjust(p.info.id, status.date, status.seed, cycle));
    cycle_arrow(adjusted)
}

fn cycle_arrow(cycle: FormCycle) -> Element {
    let (arrow, size, color, label) = match cycle {
        FormCycle::Hot => ("↑", "24px", "#c62828", "普通 → 好調"),
        FormCycle::AfterHot => ("↓", "15px", "#1565c0", "好調 → 普通"),
        FormCycle::Cold => ("↓", "24px", "#1565c0", "普通 → 不調"),
        FormCycle::AfterCold => ("↑", "15px", "#c62828", "不調 → 普通"),
    };
    rsx! {
        span { class: "form-arrow", role: "img", title: tr(label), aria_label: tr(label),
            style: "color:{color};font-size:{size};font-weight:700;display:block;line-height:24px", "{arrow}"
        }
    }
}

pub(super) fn injury_text(severity: InjurySeverity) -> String {
    tr(match severity {
        InjurySeverity::Mild => "軽症",
        InjurySeverity::Moderate => "中等症",
        InjurySeverity::Severe => "重症",
        InjurySeverity::LongTerm => "重症・長期離脱",
        InjurySeverity::CareerEnding => "負傷引退",
    })
}

#[derive(Clone, Copy, PartialEq)]
enum DetailTab {
    Abilities,
    Growth,
    Season,
    Career,
}

#[component]
fn TeamRoster(team: u16, refresh: u32) -> Element {
    let detail = use_signal(|| DetailTab::Abilities);
    let mut selected = use_signal(|| None::<i64>);
    let mut tab = use_signal(|| RosterTab::Pitchers);
    let mut first_team = use_signal(|| true);
    let tabs = [
        (RosterTab::Pitchers, "pitchers", "投手"),
        (RosterTab::Catchers, "catchers", "捕手"),
        (RosterTab::Infielders, "infielders", "内野手"),
        (RosterTab::Outfielders, "outfielders", "外野手"),
        (RosterTab::Staff, "staff", "監督・コーチ"),
    ];
    let mode = use_context::<super::app::GameMode>();
    let controller = use_context::<super::management::Controller>();
    let observer = (mode.team)();
    let managed = observer == Some(team);
    let mut saving = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut revision = use_signal(|| 0u32);
    let disabled = saving() || (mode.saving)() || controller.state.read().busy;
    let limit = crate::domain::registration::LIMIT;
    let roster = use_resource(use_reactive((&team, &refresh, &revision(), &observer), |(team, _, _, _)| async move {
        blocking(move || {
            let players = viewing::players(team)?;
            let board = viewing::registration(team, &players)?;
            let status = viewing::team_status(team, &players, &board.active)?;
            Ok((players, viewing::manager_profile(team)?, status, board))
        }).await
    }));
    let mut transfer = move |id: i64, promote: bool| {
        if disabled || saving() { return; }
        saving.set(true);
        error.set(None);
        spawn(async move {
            let result = blocking(move || crate::application::management::change_registration(team, id, promote)).await;
            error.set(result.err());
            revision += 1;
            saving.set(false);
        });
    };
    if let Some(id) = selected()
        && let Some(Ok((players, _, status, _))) = roster.read().as_ref()
        && status.staff.is_some() == observer.is_some()
        && let Some(player) = players.iter().find(|p| p.info.id == id)
    {
        return player_view(player, status, refresh, detail, Some(selected));
    }
    rsx! {
        div { class: "tabs roster-tabs",
            div { class: "roster-positions", role: "group", aria_label: tr("守備位置"),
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
            div { class: "roster-tiers", role: "group", aria_label: tr("登録"),
                for (first, id, label) in [(true, "first", "一軍"), (false, "farm", "二軍")] {
                    button {
                        key: "{id}", id: "tier-tab-{id}",
                        class: if first_team() == first { "active" } else { "" },
                        aria_pressed: first_team() == first,
                        onclick: move |_| first_team.set(first),
                        {tr(label)}
                    }
                }
            }
        }
        match roster.read().as_ref() {
            None=>rsx!{p {class:"loading",{tr("選手を読み込み中…")}}},
            Some(Err(e))=>rsx!{ErrorPanel {message:e.clone()}},
            Some(Ok((players,manager,status,board)))=>rsx!{
                if tab() == RosterTab::Staff {
                    div {class:"manager",
                        if let Some((m, profile))=manager {
                            div {class:"table-scroll", table {
                                {roster_header(true)}
                                tbody {tr {
                                    td {strong {"{m.name}"}}
                                    {profile_cells(profile, status.date)}
                                    td {}
                                }}
                            }}
                        }
                        else {{tr("監督未配置（管理画面の選手・監督作成で補充できます）")}}
                    }
                } else {
                    if managed && !board.missing.is_empty() {
                        p { role:"alert",
                            {tr("試合に必要な選手を一軍に登録してください")}
                            for position in &board.missing { "　" {position.long().to_string()} }
                        }
                    }
                    if saving() || roster.pending() {
                        span {class:"loading", {tr("選手を読み込み中…")}}
                    }
                    if let Some(message) = error() { ErrorPanel {message} }
                    section {class:"panel", div {class:"table-scroll",table {
                        {roster_header(false)}
                        tbody {for p in players.iter().filter(|p| {
                            tab().includes(p.defense_skills.position)
                                && board.active.contains(&p.info.id) == first_team()
                                && board.locked.get(&p.info.id) != Some(&crate::domain::shared::injury::PlayerInjury::NEVER)
                        }) {
                            tr {key:"{p.info.id}", td {button {id:format!("roster-{}",p.info.id),class:"roster-button",onclick:{let id=p.info.id;move |_|selected.set(Some(id))},"{p.info.full_name()}"}}
                                {profile_cells(&p.info, status.date)}
                                td { style: "text-align:center", {form_arrow(p, status)} }
                                td { class:"roster-fatigue", {fatigue_text(status.fatigue.get(&p.info.id).copied().unwrap_or_default(), observer.is_none())} }
                                td {
                                    for injury in status.injuries.iter().filter(|i| i.player_id == p.info.id) {
                                        div { {injury_text(injury.severity)} }
                                    }
                                }
                                td {
                                    if managed {
                                        {
                                            let id = p.info.id;
                                            let promote = !first_team();
                                            let full = promote && board.active.len() >= limit;
                                            let protected = !promote && board.protected.contains(&id);
                                            rsx! {
                                                button {
                                                    id: format!("roster-move-{id}"),
                                                    class: "roster-move",
                                                    title: if protected { tr("交代要員なし") } else if full { tr("一軍の登録枠が満員です") } else { String::new() },
                                                    disabled: disabled || protected || full || board.locked.contains_key(&id),
                                                    onclick: move |_| transfer(id, promote),
                                                    {tr(if promote { "一軍へ" } else { "二軍へ" })}
                                                }
                                            }
                                        }
                                    }
                                    if !first_team() && let Some(window) = status.training.get(&p.info.id) {
                                        div { class:"muted", {farm_summary(window.line(p, status.seed))} }
                                    }
                                    if let Some(date) = board.locked.get(&p.info.id) {
                                        small { class:"muted", {tr("再登録可能日")} " {date}" }
                                    }
                                }
                            }
                        }}
                    }}}
                }
            },
        }
    }
}

fn player_view(
    player: &Player,
    status: &viewing::RosterStatus,
    refresh: u32,
    mut detail: Signal<DetailTab>,
    back: Option<Signal<Option<i64>>>,
) -> Element {
    let id = player.info.id;
    rsx! {
        div { class: "toolbar",
            if let Some(mut selected) = back {
                button { id: format!("player-back"), onclick: move |_| {
                    detail.set(DetailTab::Abilities);
                    selected.set(None);
                }, {tr("戻る")} }
            }
            for (destination, key, label) in [
                (DetailTab::Abilities, "abilities", "選手の能力"),
                (DetailTab::Growth, "growth", "成長記録"),
                (DetailTab::Season, "season", "今シーズンの成績"),
                (DetailTab::Career, "career", "通算成績"),
            ] {
                button {
                    key: "{key}", id: "player-tab-{key}",
                    class: if detail() == destination { "active" } else { "" },
                    aria_pressed: detail() == destination,
                    onclick: move |_| detail.set(destination),
                    {tr(label)}
                }
            }
        }
        {player_detail(player, status, detail() == DetailTab::Abilities)}
        if detail() == DetailTab::Growth {
            p { class: "muted", {bilingual(
                "括弧内は前年からの変化です。↑ 向上 · ↓ 低下 · → 表示上の変化なし。反応時間は短縮が向上です。年度更新後に新しい列が追加されます。".into(),
                "Parentheses show annual changes. ↑ Better · ↓ Worse · → No visible change. Faster reactions count as improvement. A column is added at each rollover.".into()
            )} }
            {abilities::annual(player, status)}
        } else if detail() == DetailTab::Season {
            season::Season {
                key: "{id}-{status.season}-{refresh}",
                id, year: status.season, pitcher: player.defense_skills.position == Position::P,
            }
        } else if detail() == DetailTab::Career {
            career::Career {
                key: "{id}-{status.season}-{refresh}",
                id, pitcher: player.defense_skills.position == Position::P,
            }
        }
    }
}

fn player_detail(p: &Player, status: &viewing::RosterStatus, show_abilities: bool) -> Element {
    let date = status.date;
    rsx! {
        section { class: "panel player-detail",
            h2 { "{p.info.full_name()}" }
            p { class: "muted",
                "#{p.info.uniform_number} · {p.defense_skills.position} · "
                {bilingual(format!("{}投げ", p.info.throw_side), format!("Throws {}", p.info.throw_side))}
                if p.defense_skills.position != Position::P {
                    {bilingual(format!("・{}打ち", p.info.batting_side), format!(" · Bats {}", p.info.batting_side))}
                }
            }
            if let Some(bio) = &p.info.bio {
                p { {bilingual(
                    format!("生年月日 {}（{}歳） · 身長 {} cm · 体重 {} kg · 出身地 {}", bio.birth_date, p.info.age_on(date).unwrap_or_default(), bio.height_cm, bio.weight_kg, bio.birthplace),
                    format!("Born {} (age {}) · Height {} cm · Weight {} kg · Birthplace {}", bio.birth_date, p.info.age_on(date).unwrap_or_default(), bio.height_cm, bio.weight_kg, bio.birthplace),
                )} }
            }
        }
        if show_abilities {
            for (index, table) in abilities::initial_tables(p, status).into_iter().chain(abilities::assessed_tables(p, &status.grades, status.staff.as_ref())).enumerate() {
                DataTable {
                    key: "player-{p.info.id}-{index}",
                    show_heading: table.title != "守備能力",
                    data: table,
                    interactive: false,
                }
            }
        }
    }
}

#[cfg(test)]
#[test]
fn pitcher_detail_keeps_pitching_repertoire_and_fielding_separate() {
    let player = crate::domain::test_support::player(1, Position::P, None);
    let tables = player_tables(&player, &viewing::AbilityGrades::default());
    assert_eq!(
        tables.iter().map(|t| t.title.as_str()).collect::<Vec<_>>(),
        ["投球基本能力", "球種", "守備能力"]
    );
    let basic = &tables[0];
    assert_eq!(basic.columns.len(), 4);
    assert_eq!(basic.rows.len(), 8);
    assert!(basic.rows.iter().all(|row| row.len() == 4));
    let names: Vec<_> = basic
        .rows
        .iter()
        .flat_map(|r| [r[0].as_str(), r[2].as_str()])
        .filter(|s| !s.is_empty())
        .collect();
    assert_eq!(names.len(), 15);
    assert!(names.contains(&crate::t!("control").as_str()));
    assert!(!names.contains(&crate::t!("height").as_str()));
    assert!(!names.contains(&crate::t!("throw_side").as_str()));
    let pitches = &tables[1];
    assert_eq!(pitches.rows.len(), 2);
    assert!(
        pitches
            .rows
            .iter()
            .all(|row| row.len() == pitches.columns.len())
    );
    assert_ne!(pitches.rows[0][0], pitches.rows[1][0]);
    assert_eq!(pitches.rows[1][8], "0.300");
    let defense = &tables[2];
    assert_eq!(defense.columns.len(), 8);
    assert_eq!(defense.rows.len(), 1);
    assert_eq!(defense.rows[0].len(), defense.columns.len());
    assert!(defense.columns.contains(&crate::t!("throw_speed")));
    assert_eq!(defense.columns[0], crate::t!("position"));
    assert!(!defense.columns.contains(&crate::t!("fielder_type")));
}

#[cfg(test)]
#[test]
fn fielder_detail_pairs_batting_fields_and_lists_running_skills_in_one_row() {
    let player = crate::domain::test_support::player(1, Position::SS, None);
    let dom = VirtualDom::new(|| rsx! {});
    let tables = dom.in_scope(ScopeId::ROOT, || {
        player_tables(&player, &viewing::AbilityGrades::default())
    });
    let batting = &tables[0];
    assert_eq!(batting.title, "打撃能力");
    assert_eq!(batting.columns.len(), 4);
    assert_eq!(batting.rows.len(), 5);
    assert!(batting.rows.iter().all(|row| row.len() == 4));
    assert!(!batting.rows.iter().flatten().any(|v| v == &crate::t!("batting_side")));
    let running = &tables[1];
    assert_eq!(running.title, "走塁能力");
    assert_eq!(running.columns.len(), 4);
    assert_eq!(running.columns[0], crate::t!("speed"));
    assert_eq!(running.rows.len(), 1);
    assert_eq!(running.rows[0].len(), 4);
}

#[cfg(test)]
#[test]
fn catcher_fielding_keeps_calling_and_blocking_and_formats_reach() {
    let mut player = crate::domain::test_support::player(1, Position::C, None);
    player
        .defense_skills
        .catcher
        .as_mut()
        .unwrap()
        .fielder_info
        .reach_range = 1.2;
    let dom = VirtualDom::new(|| rsx! {});
    let tables = dom.in_scope(ScopeId::ROOT, || {
        player_tables(&player, &viewing::AbilityGrades::default())
    });
    let defense = tables.last().unwrap();
    assert_eq!(defense.rows[0].len(), 10);
    assert_eq!(defense.rows[0][7], "1.20");
    assert_eq!(defense.columns[8], crate::t!("calling_style"));
    assert_eq!(defense.columns[9], crate::t!("pitch_blocking"));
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
        p.info.throw_side = RL::Left;
        let fatigue = crate::repositories::season_workload::RosterFatigue {
            ratio: 0.74231,
            recovery_days: 4,
        };
        rsx! {
            table {
                {roster_header(false)}
                tbody { tr {
                    {profile_cells(&p.info, date)}
                    td { for cycle in [Hot, AfterHot, Cold, AfterCold] { {cycle_arrow(cycle)} } }
                    td { {fatigue_text(fatigue, true)} }
                    td { {fatigue_text(fatigue, false)} }
                    for severity in [InjurySeverity::Mild, InjurySeverity::Moderate, InjurySeverity::Severe] {
                        td { {injury_text(severity)} }
                    }
                } }
            }
            table { {roster_header(true)} }
        }
    }
    let mut dom = VirtualDom::new(fixture);
    dom.rebuild_in_place();
    let html = dioxus_ssr::render(&dom);
    let (players, staff) = html.split_once("</table>").unwrap();
    assert!(players.contains("<td>左</td><td>右</td>"));
    assert!(players.contains("<td>軽症</td><td>中等症</td><td>重症</td>"));
    assert!(players.contains("text-align:center"));
    for label in ["調子", "疲労", "怪我"] {
        assert!(players.contains(label) && !staff.contains(label));
    }
    assert!(players.contains("調子</th><th>疲労</th><th>怪我"));
    assert!(players.contains("<td>0.74231</td><td>70%（全回復まで4日）</td>"));
    assert!(players.contains("備考") && staff.contains("備考"));
    for (span, (size, arrow)) in players.split("<span").skip(1).zip([
        ("24px", "↑"),
        ("15px", "↓"),
        ("24px", "↓"),
        ("15px", "↑"),
    ]) {
        let content = span.split_once("</span>").unwrap().0;
        let color = if arrow == "↑" { "#c62828" } else { "#1565c0" };
        assert!(content.contains(color) && content.contains(size) && content.ends_with(arrow));
    }
    assert_eq!(players.matches("form-arrow").count(), 4);
}
