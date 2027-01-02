use super::locale::{Language, tr};
use super::{
    blocking,
    game::Games,
    tables::{DataTable, ErrorPanel},
    tactics::Tactics,
    teams::{TeamTab, Teams},
};
use crate::application::viewing::{self, Catalog};
use crate::domain::shared::player::{FieldingPosition, Position};
use crate::repositories::game_mode;
use dioxus::prelude::*;
use futures::StreamExt;

const TEAM_VIEW: u8 = 5;
const MANAGEMENT_VIEW: u8 = 6;
const TACTICS_VIEW: u8 = 7;
const LABORATORY_VIEW: u8 = 8;
const GAME_PROGRESS_VIEW: u8 = 9;
const NOTICES_VIEW: u8 = 10;

#[derive(Clone, Copy)]
pub(super) struct GameMode {
    pub team: Signal<Option<u16>>,
    pub saving: Signal<bool>,
    pub error: Signal<Option<String>>,
    writer: Coroutine<Option<u16>>,
}

impl GameMode {
    pub fn save(mut self, team: Option<u16>) {
        if *self.saving.peek() {
            return;
        }
        self.error.set(None);
        self.saving.set(true);
        self.writer.send(team);
    }
}

#[component]
pub fn App() -> Element {
    #[cfg(any(feature = "desktop", feature = "gui-tests"))]
    super::teams::window::provide_player_window();
    let language = use_signal(super::locale::Language::current);
    use_context_provider(|| language);
    let mut team = use_signal(|| None::<u16>);
    let mut saving = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    // Keep writes alive if the user leaves the management screen.
    let writer = use_coroutine(move |mut requests: UnboundedReceiver<Option<u16>>| async move {
        while let Some(next) = requests.next().await {
            match blocking(move || game_mode::save(next)).await {
                Ok(()) => team.set(next),
                Err(message) => error.set(Some(message)),
            }
            saving.set(false);
        }
    });
    use_context_provider(|| GameMode { team, saving, error, writer });
    let mut refresh = use_signal(|| 0u32);
    #[cfg(any(feature = "desktop", feature = "gui-tests"))]
    super::teams::window::refresh_on_change(team, refresh);
    super::management::provide_controller(refresh);
    let catalog = use_resource(move || {
        // Reload the views with the catalog that belongs to this refresh.
        let revision = refresh();
        async move {
            let (catalog, saved) =
                blocking(|| Ok((viewing::catalog()?, game_mode::load()?))).await?;
            team.set(saved.filter(|id| catalog.teams.iter().any(|t| t.id == *id)));
            Ok::<_, String>((catalog, revision))
        }
    });
    rsx! {
        style { {include_str!("style.css")} }
        div { class: "app-shell",
            match catalog.read().as_ref() {
                None => rsx! { main { class:"loading", {tr("データベースを読み込み中…")} } },
                Some(Err(e)) => rsx! { main { ErrorPanel {message:e.clone()} button {onclick:move |_|refresh+=1,{tr("再読み込み")}} } },
                Some(Ok((data, revision))) => rsx! { Browser { catalog:data.clone(), refresh:*revision, onrefresh:move |_|refresh+=1 } },
            }
        }
    }
}

#[component]
pub(super) fn Browser(catalog: Catalog, refresh: u32, onrefresh: EventHandler<()>) -> Element {
    let mut view = use_signal(|| 0u8);
    let live_active = use_signal(|| false);
    let mut live_dirty = use_signal(|| false);
    let mut league = use_signal(|| 0u16);
    let mut team = use_signal(|| 0u16);
    // The Games screen keeps its own season/search/week state so those filters can
    // share the League/Team row rendered here.
    let mut games_season = use_signal(|| catalog.seasons.first().copied().unwrap_or(0));
    let current_season = catalog.seasons.iter().copied()
        .find(|year| *year == games_season())
        .or_else(|| catalog.seasons.first().copied()).unwrap_or(0);
    let mut games_query = use_signal(String::new);
    let mut games_date = use_signal(|| None::<chrono::NaiveDate>);
    // The selected game lives here so its back button can render in the header
    // row and the Games filters can be hidden while the detail is open.
    let mut selected_game = use_signal(|| None::<u32>);
    // Follow the latest processed season until the user picks a year.
    let standings_season = use_signal(|| None::<u16>);
    let batting_season = use_signal(|| None::<u16>);
    let pitching_season = use_signal(|| None::<u16>);
    let fielding_season = use_signal(|| None::<u16>);
    let batting_position = use_signal(|| None::<FieldingPosition>);
    let fielding_position = use_signal(|| None::<FieldingPosition>);
    let team_tab = use_signal(|| TeamTab::Schedule);
    // League setup can reuse IDs for unrelated teams or remove them entirely.
    use_effect(use_reactive((&catalog.leagues, &catalog.teams), move |_| {
        league.set(0);
        team.set(0);
        selected_game.set(None);
        games_date.set(None);
    }));
    let team_view = view() == TEAM_VIEW;
    let first_league = catalog.leagues.first().map_or(0, |entry| entry.id);
    let filter_league = match (view(), league()) {
        (TEAM_VIEW, 0) => catalog
            .teams
            .iter()
            .find(|entry| entry.id == team())
            .map_or(first_league, |entry| entry.league),
        (1, 0) => first_league,
        (_, selected) => selected,
    };
    let available_teams = catalog
        .teams
        .iter()
        .filter(|entry| filter_league == 0 || entry.league == filter_league);
    let filter_team = if team_view {
        available_teams
            .clone()
            .find(|entry| entry.id == team())
            .or_else(|| available_teams.clone().next())
            .map_or(0, |entry| entry.id)
    } else {
        team()
    };
    let stats_view = match (view(), filter_team, team_tab()) {
        (TEAM_VIEW, 1.., TeamTab::Batting) => 2,
        (TEAM_VIEW, 1.., TeamTab::Pitching) => 3,
        (view, _, _) => view,
    };
    let season_filter = match stats_view {
        1 => Some((standings_season, "standings-season-filter")),
        2 => Some((batting_season, "batting-season-filter")),
        3 => Some((pitching_season, "pitching-season-filter")),
        4 => Some((fielding_season, "fielding-season-filter")),
        _ => None,
    };
    let stats_season = season_filter
        .and_then(|(selected, _)| selected())
        .filter(|year| catalog.seasons.contains(year))
        .or_else(|| catalog.seasons.last().copied());
    let position_filter = match stats_view {
        2 => Some((batting_position, "batting-position-filter")),
        4 => Some((fielding_position, "fielding-position-filter")),
        _ => None,
    };
    let position = position_filter.and_then(|(selected, _)| selected());
    let designated_hitter = (stats_view == 2).then_some(FieldingPosition::Position(Position::DH));
    let qualified_batters = use_signal(|| false);
    let qualified_pitchers = use_signal(|| false);
    let qualified_fielders = use_signal(|| false);
    let qualification_filter = match stats_view {
        2 => Some((
            qualified_batters,
            "qualified-batting-filter",
            "規定打席以上のみ",
        )),
        3 => Some((
            qualified_pitchers,
            "qualified-pitching-filter",
            "規定投球回以上のみ",
        )),
        4 => Some((
            qualified_fielders,
            "qualified-fielding-filter",
            "規定試合数",
        )),
        _ => None,
    };
    let qualified_only = qualification_filter.is_some_and(|(checked, _, _)| checked());
    let locale = super::locale::language();
    let stats_team = if view() == 1 { 0 } else { filter_team };
    let controller = use_context::<super::management::Controller>();
    let busy = controller.state.read().busy;
    let headings = [
        "試合結果",
        "順位表",
        "打撃成績",
        "投手成績",
        "守備成績",
        "チーム",
        "管理",
        "戦術",
        "実験室",
        "試合進行",
        "公示",
    ];
    let mode = use_context::<GameMode>();
    let manager = mode.team.read().is_some();
    let heading = |destination| {
        tr(if manager && destination == TACTICS_VIEW { "監督室" } else { headings[usize::from(destination)] })
    };
    let navigation = [
        GAME_PROGRESS_VIEW,
        0,
        1,
        2,
        3,
        4,
        NOTICES_VIEW,
        TEAM_VIEW,
        TACTICS_VIEW,
        LABORATORY_VIEW,
        MANAGEMENT_VIEW,
    ]
    .into_iter()
    .filter(|destination| match *destination {
        GAME_PROGRESS_VIEW => manager,
        LABORATORY_VIEW => !manager,
        _ => true,
    });
    let statistics = rsx! {
        if matches!(stats_view, 1..=4) {
            if let Some(year) = stats_season {
                if stats_view == 1 && filter_league == 0 {
                    p { class: "empty", {tr("リーグなし")} }
                } else {
                    Statistics {
                        key: "stats-{stats_view}-{team_view}-{filter_league}-{stats_team}-{year}-{qualified_only}-{locale:?}-{position:?}",
                        kind: stats_view, catalog: catalog.clone(), league: filter_league, team: stats_team,
                        season: year, qualified_only, refresh, position, team_view
                    }
                }
            } else {
                p { class: "empty", {tr("完了試合なし")} }
            }
        }
    };
    rsx! {
        aside { class:"sidebar",
            div { class: "brand", lang: locale.code(),
                img { class: "brand-mark", src: super::branding::icon_src(), alt: "" }
                div {
                    if locale == Language::Japanese {
                        strong { "セイバー" wbr {} "野球シム" }
                        small { "物理と統計で記録を生み出す" }
                    } else {
                        strong { "SABERBB" }
                        small { "A BASEBALL WORLD," br {} "PITCH BY PITCH" }
                    }
                }
            }
            nav {
                for destination in navigation {
                    button { id: format!("nav-{destination}"), class: if view() == destination {"nav-item selected"} else {"nav-item"},
                        disabled: (mode.saving)() || live_active() || (busy && destination == GAME_PROGRESS_VIEW),
                        onclick: move |_| {
                            if live_active() { return; }
                            if live_dirty() {
                                live_dirty.set(false);
                                onrefresh.call(());
                            }
                            view.set(destination);
                            selected_game.set(None);
                        },
                        strong { {heading(destination)} }
                    }
                }
            }
        }
        main {
            header { class:"topbar", div {
                    if !matches!(view(), TACTICS_VIEW | LABORATORY_VIEW | GAME_PROGRESS_VIEW) { p {class:"eyebrow","SEASON ARCHIVE / LIVE DATABASE"} }
                    h1 { {heading(view())} }
                }
                if view() == MANAGEMENT_VIEW { super::locale::LanguageSwitch {disabled:busy} }
                if view() != GAME_PROGRESS_VIEW && (view() != TACTICS_VIEW || manager) {
                    button {id:format!("refresh"),class:"refresh",disabled:busy || (mode.saving)(),onclick:move |_|onrefresh.call(()),{tr("↻ 再読み込み")}}
                }
            }
            if busy { button {class:"job-banner",onclick:move |_|view.set(MANAGEMENT_VIEW),{tr("管理処理を実行中…")}} }
            if (view() != 0 || selected_game().is_none())
                && !matches!(view(), MANAGEMENT_VIEW | TACTICS_VIEW | LABORATORY_VIEW | GAME_PROGRESS_VIEW | NOTICES_VIEW)
            {
            div { class: if position_filter.is_some() { "filters statistics-filters" } else { "filters" },
                if view()==0 { label { {tr("シーズン")} select { id:format!("season-filter"), value:current_season.to_string(), onchange:move |e|{games_season.set(e.value().parse().unwrap_or(0));games_date.set(None);},
                    if catalog.seasons.is_empty() { option {value:"0",{tr("完了試合なし")}} }
                    for year in &catalog.seasons { option {value:year.to_string(),selected:current_season==*year,"{year}"} }
                } } }
                if let Some((mut selected, id)) = season_filter { label { {tr("シーズン")} select {
                    id: id, value:stats_season.map_or_else(String::new, |year| year.to_string()), disabled:stats_season.is_none(),
                    onchange:move |e|selected.set(e.value().parse().ok()),
                    if stats_season.is_none() { option {value:"",{tr("完了試合なし")}} }
                    for year in &catalog.seasons { option {value:year.to_string(),selected:stats_season==Some(*year),"{year}"} }
                } } }
                label { {tr("リーグ")} select { id:format!("league-filter"), value:filter_league.to_string(),
                    disabled: (view()==1 || team_view) && catalog.leagues.is_empty(),
                    onchange:move |e|{league.set(e.value().parse().unwrap_or(0));team.set(0);games_date.set(None);},
                    if view()!=1 && !team_view { option {value:"0",selected:filter_league==0,{tr("全リーグ")}} }
                    else if catalog.leagues.is_empty() { option {value:"0",{tr("リーグなし")}} }
                    for l in &catalog.leagues { option {value:l.id.to_string(),selected:filter_league==l.id,"{l.name}"} }
                } }
                if view()!=1 { label { {tr("チーム")} select { id:format!("team-filter"), value:filter_team.to_string(),
                    disabled: team_view && filter_team==0,
                    onchange:move |e|{team.set(e.value().parse().unwrap_or(0));games_date.set(None);},
                    if !team_view { option {value:"0",selected:filter_team==0,{tr("全チーム")}} }
                    else if filter_team==0 { option {value:"0",{tr("チームなし")}} }
                    for t in available_teams { option {value:t.id.to_string(),selected:filter_team==t.id,"{t.name}"} }
                } }
                }
                if let Some((mut selected, id)) = position_filter {
                    label { {tr("守備位置")}
                        select {
                            id: id,
                            value: position.map(|p| p.code().to_owned()).unwrap_or_default(),
                            onchange: move |event| selected.set(event.value().parse().ok()),
                            option { value: "", selected: position.is_none(), {tr("全守備位置")} }
                            for choice in FieldingPosition::ALL.into_iter().chain(designated_hitter) {
                                option { value: choice.code(), selected: position == Some(choice), {choice.label()} }
                            }
                        }
                    }
                }
                if view()==0 {
                    input { id:format!("game-search"), class:"game-search", r#type:"search", "aria-label":tr("試合を検索"), placeholder:tr("日付・チームを検索…"), value:games_query,
                        oninput:move |e|{games_query.set(e.value());games_date.set(None);} }
                }
                if let Some((mut checked, id, label)) = qualification_filter {
                    label { class: "qualification-filter",
                        input { id: id, r#type: "checkbox", checked: checked(),
                            onchange: move |event| checked.set(event.checked())
                        }
                        {tr(label)}
                    }
                }
            }
            }
            match view() {
                0 => rsx!{ Games {
                    key:"games-{league()}-{team()}-{refresh}", catalog:catalog.clone(), league:league(), team:team(), refresh,
                    season:current_season, query:games_query(), date:games_date(),
                    selected:selected_game(), onselect:move |next|selected_game.set(next),
                    ondate:move |next|games_date.set(Some(next)),
                } },
                1..=4 => statistics,
                NOTICES_VIEW => rsx! { super::notices::Notices {
                    key:"notices-{refresh}", leagues:catalog.leagues.clone(), teams:catalog.teams.clone(),
                    processed_seasons:catalog.seasons.clone()
                } },
                TEAM_VIEW => rsx! { Teams { key: "team-{filter_team}", team: filter_team, refresh, tab: team_tab, {statistics} } },
                GAME_PROGRESS_VIEW => rsx! {
                    if let Some(id) = (mode.team)() {
                        super::game::LiveGame { team:id, active:live_active, dirty:live_dirty }
                    }
                },
                TACTICS_VIEW => if let Some(team) = (mode.team)() {
                    rsx! { super::manager_office::ManagerOffice { key: "office-{team}-{refresh}", team } }
                } else { rsx! { Tactics {} } },
                LABORATORY_VIEW => rsx! { super::matchup_lab::MatchupLab {
                    key: "lab-{refresh}", leagues: catalog.leagues.clone(), teams: catalog.teams.clone(), busy
                } },
                _ => rsx!{ super::management::Management { refresh, catalog:catalog.clone() } },
            }
        }
    }
}

#[component]
fn Statistics(
    kind: u8,
    catalog: Catalog,
    league: u16,
    team: u16,
    season: u16,
    qualified_only: bool,
    refresh: u32,
    position: Option<FieldingPosition>,
    team_view: bool,
) -> Element {
    let layout = (kind, team_view);
    let data = use_resource(use_reactive(
        (
            &layout,
            &league,
            &team,
            &season,
            &qualified_only,
            &refresh,
            &catalog,
            &position,
        ),
        |((kind, team_view), league, team, season, qualified_only, _refresh, catalog, position)| async move {
            blocking(move || match (kind, team_view) {
                (1, _) => viewing::season_standings(season, league, &catalog),
                (4, _) => viewing::fielding_statistics(season, league, team, position, qualified_only),
                (_, true) => viewing::team_statistics(kind, team, &catalog, qualified_only, season, position),
                _ => viewing::statistics_with_filter(
                    kind,
                    league,
                    team,
                    &catalog,
                    qualified_only,
                    season,
                    position,
                ),
            })
            .await
        },
    ));
    rsx! { match data.read().as_ref() {
        None=>rsx!{p {class:"loading",{tr(if kind == 4 {"守備成績を読み込み中…"} else {"成績を読み込み中…（初回のみ集計します）"})}}},
        Some(Err(e))=>rsx!{ErrorPanel {message:e.clone()}},
        Some(Ok(table))=>rsx!{
            DataTable {
                data: table.clone(),
                searchable: kind!=1,
                paginated: kind!=1,
                show_rank: !team_view && matches!(kind, 2 | 3),
                initial_sort: match (kind, team_view) {
                    (1, _) => None,
                    (2, _) => Some((5, true)),
                    (3, true) => Some((2, true)),
                    _ => Some((3, true)),
                },
                empty_message: (qualified_only && table.rows.is_empty()).then_some("規定に達した選手はいません。"),
            }
        },
    } }
}
