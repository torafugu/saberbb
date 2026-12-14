mod live;
mod presentation;
pub(super) use live::LiveGame;
mod weekly;
mod batting_box;
mod pitch_sequence;
mod lineup;
use super::locale::{tr,bilingual};
use dioxus::prelude::*;
use std::sync::Arc;
use crate::application::viewing::{self,Catalog};
use crate::domain::resolver::running_resolver::RunningEvent;
use crate::domain::shared::{
    game::{GameDetail, TB}, game_cursor::GameCursor, game_state::Ruling, stadium::Base,
};
use super::{blocking,tables::{DataTable,ErrorPanel}};

#[component]
pub(super) fn Games(
    catalog:Catalog,
    league:u16,
    team:u16,
    season:u16,
    query:String,
    date:Option<chrono::NaiveDate>,
    refresh:u32,
    selected:Option<u32>,
    onselect:EventHandler<Option<u32>>,
    ondate:EventHandler<chrono::NaiveDate>,
)->Element {
    // Season, search text and the selected week live in the filter row so they can
    // sit next to the League/Team selectors; manual refresh arrives via the key.
    let data=use_resource(use_reactive((&season,&league,&team,&catalog),move |(season,league,team,catalog)| {
        async move {blocking(move ||viewing::games(season,league,team,&catalog)).await}
    }));
    if let Some(id)=selected {return rsx!{GamePanel {key:"game-{id}-{refresh}",id,refresh,onclose:move |_|onselect.call(None)}};}
    rsx!{
        match data.read().as_ref() {
            None=>rsx!{p {class:"loading",{tr("試合を読み込み中…")}}},Some(Err(e))=>rsx!{ErrorPanel {message:e.clone()}},
            Some(Ok(games))=>weekly::results(games, &query, date, ondate, onselect),
        }
    }
}

#[derive(Clone)]
struct SharedGame(Arc<GameDetail>);
impl PartialEq for SharedGame {fn eq(&self,other:&Self)->bool {Arc::ptr_eq(&self.0,&other.0)}}

#[component]
pub(super) fn GamePanel(id: u32, refresh: u32, onclose: EventHandler<()>) -> Element {
    let data=use_resource(use_reactive((&id,&refresh),|(id,_refresh)|async move {blocking(move ||viewing::game(id)).await}));
    let mut tab = use_signal(|| 0u8);
    let loaded = matches!(data.read().as_ref(), Some(Ok(_)));
    rsx!{
        div { class: "filters tabs game-detail-navigation",
            button { id: format!("back-to-games"), onclick: move |_| onclose.call(()), {tr("← 一覧へ")} }
            if loaded {
                for (index, label) in ["試合概要", "一球速報", "打撃成績", "投手成績"].into_iter().enumerate() {
                    button {
                        id: "game-tab-{index}",
                        class: if usize::from(tab()) == index { "active" } else { "" },
                        onclick: move |_| tab.set(index as u8),
                        {tr(label)}
                    }
                }
            }
        }
        match data.read().as_ref() {
            None=>rsx!{p {class:"loading",{tr("試合詳細を読み込み中…")}}},Some(Err(e))=>rsx!{ErrorPanel {message:e.clone()}},
            Some(Ok(game))=>rsx!{GameLoaded {key:"loaded-{id}-{refresh}",game:SharedGame(Arc::new(game.clone())), tab}},
        }
    }
}

#[component]
fn GameLoaded(game: SharedGame, tab: Signal<u8>) -> Element {
    let cursor=use_signal(||GameCursor::new((*game.0).clone()));
    let final_cursor=use_signal(||viewing::final_game_cursor((*game.0).clone()));
    let final_c=final_cursor.read();
    let detail=&game.0;
    rsx!{
        div { class: "game-title",
            p { class: "eyebrow", "{detail.actual_date} / {detail.game_type} / {detail.stadium.name}"
                if let Some(weather) = detail.weather { " / " {super::locale::weather_label(weather)} }
             }
            h2 { "{detail.away_team.name} vs {detail.home_team.name}" }
        }
        if tab()!=1 {DataTable {data:viewing::scoreboard(&final_c.final_scoreboard()),interactive:false,show_heading:false}}
        match tab(){
            0=>rsx!{
                div {class:"split",
                    section {class:"panel",div {class:"card-body",h3 {{tr("投手結果")}}ul {class:"summary-list",for d in final_c.pitching_decisions(){li {"{d.decision}  {d.pitcher.full_name()}"}}}
                        h3 {{tr("本塁打")}}ul {class:"summary-list",for h in final_c.home_run_summaries(){li {{format!("{}  {} / {}",h.batter.full_name(),crate::I18nManager::global().homerun(h.season_home_runs),crate::I18nManager::global().inning(h.inning_seq,h.inning_tb))}}}}
                    }}
                    section {class:"panel",div {class:"card-body",h3 {{tr("バッテリー")}}for b in final_c.battery_summaries(){
                        p {strong {"{b.team_name}"}br {} {format!("{}: {}",tr("投手"), b.pitchers.iter().map(|p|p.full_name()).collect::<Vec<_>>().join(" → "))}br {}{format!("{}: {}",tr("捕手"), b.catchers.iter().map(|p|p.full_name()).collect::<Vec<_>>().join(" → "))}}
                    }}}
                }
            },
            1=>rsx!{Replay {game:game.clone(),cursor}},
            2 => rsx! { batting_box::BattingBox { game: game.clone() } },
            _ => rsx! { PitchingBox { game: game.clone() } },
        }
    }
}

#[component]
fn PitchingBox(game: SharedGame) -> Element {
    let tables = use_resource(move || {
        let detail = game.0.clone();
        async move { blocking(move || viewing::game_pitching(&detail)).await }
    });
    let tables = tables.read();
    match tables.as_ref() {
        Some(Ok(tables)) => rsx! {
            div { class: "game-pitching-box",
                for table in tables {
                    DataTable { data: table.clone(), interactive: false }
                }
            }
        },
        Some(Err(error)) => rsx! { ErrorPanel { message: error.clone() } },
        None => rsx! { p { class: "loading", {tr("試合詳細を読み込み中…")} } },
    }
}

#[component]
fn Replay(game:SharedGame,cursor:Signal<GameCursor>)->Element {
    let id = game.0.id;
    let matchups = use_resource(move || async move { blocking(move || viewing::replay_matchups(id)).await });
    replay_body(game, cursor.read().clone(), Some(cursor), matchups.read().as_ref().map(Result::as_ref), None)
}

fn replay_body(
    game: SharedGame,
    mut c: GameCursor,
    cursor: Option<Signal<GameCursor>>,
    matchups: Option<Result<&viewing::ReplayMatchups, &String>>,
    live: Option<&crate::application::management::live::Frame>,
) -> Element {
    let count = c.has_counts().then(|| c.current_count());
    if count.is_none() && live.is_none() {
        return rsx! {p {class:"empty",{tr("この試合の一球記録はありません。")}}};
    }
    let (balls, strikes, outs) = count.map(|c| (c.ball, c.strike, c.out)).unwrap_or_default();
    let mut positions:Vec<_>=game.0.innings.iter().flat_map(|i|i.counts.iter().map(move |c|(i.seq,i.tb,c.seq))).collect();
    positions.sort_by_key(|(_,_,seq)|*seq);
    let mut inning_starts = std::collections::BTreeMap::new();
    let mut half_inning_starts = std::collections::BTreeMap::new();
    for &position in &positions {
        let (inning, half, _) = position;
        let column = usize::from(inning);
        let row = match half {
            TB::Top => 0,
            TB::Bottom => 1,
        };
        inning_starts.entry(column).or_insert(position);
        half_inning_starts.entry((row, column)).or_insert(position);
    }
    let inning_columns = inning_starts.keys().copied().collect::<Vec<_>>();
    let seek = move |(inning, half, seq)| {
        let Some(mut cursor) = cursor else { return };
        let mut cursor = cursor.write();
        cursor.inning_seq = inning;
        cursor.inning_tb = half;
        cursor.count_seq = seq;
    };
    let current=positions.iter().position(|(_,_,seq)|*seq==c.count_seq).unwrap_or(0);
    let max=positions.len().saturating_sub(1);
    let mut board = c.current_scoreboard();
    if live.is_some() { board.max_inning_num = board.max_inning_num.max(9); }
    let current_board = viewing::scoreboard(&board);
    half_inning_starts.retain(|&(row, column), _| {
        current_board.rows[row].get(column).is_some_and(|score| score.parse::<u8>().is_ok())
    });
    let score_cells = half_inning_starts.keys().copied().collect::<Vec<_>>();
    let batting=c.current_batting_view();
    let runners_view = c.current_running_view();
    let pickoff = runners_view.as_ref().filter(|play| play.event.is_pickoff());
    let pitching=c.current_pitching_view().ok();
    let caught_stealing = c.current_steal_views().any(|play| play.ruling == Ruling::Out);
    let base_runners = runners_view.as_ref().map_or([None; 3], |play| {
        [play.runner_1st.as_ref(), play.runner_2nd.as_ref(), play.runner_3rd.as_ref()]
    });
    let edge=live.filter(|f| current==max && f.next.0!=0);
    let base_runners = if let Some(frame)=edge {
        frame.runners.each_ref().map(Option::as_ref)
    } else if let Some(ids)=live.and_then(|f|f.bases.get(&c.count_seq)) {
        ids.map(|id|id.and_then(|id|game.0.player_entries.iter().find(|e| e.player.id==id).map(|e| &e.player)))
    } else { base_runners };
    let lineup_seq = c.count_seq + u16::from(edge.is_some());
    let lineup_stats = matchups.and_then(Result::ok).map(|stats| (stats, c.count_seq));
    let active = edge.map_or_else(|| batting.map(|b| b.batter.id), |frame| frame.batter);
    let runners = base_runners.map(|runner| runner.is_some());
    let inning = crate::I18nManager::global().inning(c.inning_seq, c.inning_tb);
    let (sequence, matchup) = if let Some(frame) = live.filter(|_| count.is_none()) {
        pitch_sequence::opening(frame)
    } else {
        pitch_sequence::render(&game.0, &c, matchups, live.is_some_and(|f| f.next.0 != 0))
    }.unzip();
    rsx!{
        if let Some(mut cursor) = cursor {
        div {class:"replay-controls",
            button {id:format!("replay-prev"),disabled:current==0,onclick:move |_|cursor.write().prev(),{tr("前へ")}}
            input {id:format!("replay-slider"),r#type:"range","aria-label":tr("投球を選択"),min:"0",max:max.to_string(),value:current.to_string(),
                oninput: move |event| {
                    if let Some(position) = event.value().parse::<usize>().ok()
                        .and_then(|index| positions.get(index)).copied()
                    {
                        seek(position);
                    }
                }
            }
            button {id:format!("replay-next"),disabled:current==max,onclick:move |_|cursor.write().next(),{tr("次へ")}}
        }
        }
        DataTable {
            data: current_board,
            interactive: false,
            show_heading: false,
            action_columns: if cursor.is_some() { inning_columns } else { vec![] },
            on_header_click: move |column| {
                if let Some(&position) = inning_starts.get(&column) {
                    seek(position);
                }
            },
            action_cells: if cursor.is_some() { score_cells } else { vec![] },
            on_cell_click: move |cell| {
                if let Some(&position) = half_inning_starts.get(&cell) {
                    seek(position);
                }
            },
        }
        div {class:"replay-layout", div {class:"replay-grid",
            section {class:"replay-summary",
                div {class:"replay-count",
                    strong {"{inning}"}
                    for (label, color, value) in [("BALL", "ball", balls), ("STRIKE", "strike", strikes), ("OUT", "out", outs)] {
                        span {class:"replay-count-group {color}", role:"img", aria_label:"{label} {value}",
                            span {"{label}"}
                            for _ in 0..value {
                                span {class:"count-light"}
                            }
                        }
                    }
                }
                if count.is_some_and(|c| c.hit_and_run) {
                    p {class:"muted", {tr("ヒットエンドラン")}}
                }
                if let Some(p)=pitching {
                    if p.ball.aim_zone.is_pitchout() {
                        p {class:"muted", {tr("ウエスト")}}
                    }
                }
            }
            if runners.into_iter().any(|occupied| occupied) {
                div { class: "replay-base-runners",
                    for (base, runner) in ["一塁", "二塁", "三塁"].into_iter().zip(base_runners) {
                        if let Some(runner) = runner {
                            span { key: "{base}", {format!("{}: {}", tr(base), runner.full_name())} }
                        }
                    }
                }
            }
            div { class: "replay-sequence", {sequence} }
            div { class: "replay-field-column",
                section {class:"replay-runners",
                    div { class: "replay-field-diagram",
                        if let Some(frame)=live {
                            {presentation::overlay(frame, &c, runners, current == max)}
                        }
                        ReplayField {game: game.clone(), runners, positions: count.and_then(|c| c.fielding_positions).unwrap_or_default(),
                            ball_path: batting.map(|b| b.ball.replay_path(b.time_to_field)).unwrap_or_default()}
                        if let Some(hit) = batting.filter(|hit| hit.ball.launch_speed > 0.0) {
                            div { class: "replay-hit-metrics",
                                div { {format!("{} {:.1} km/h", bilingual("打球速度".into(), "Exit velocity".into()), hit.ball.launch_speed * 3.6)} }
                                div { {format!("{} {:.1}°", bilingual("打球角度".into(), "Launch angle".into()), hit.ball.launch_angle)} }
                            }
                        }
                    }
                    if let Some(play) = pickoff {
                        p {
                            if let Some(runner) = &play.target_runner { "{runner.full_name()} · " }
                            {tr(match (play.event, play.ruling) {
                                (RunningEvent::PickoffError, _) => "牽制悪送球",
                                (_, Ruling::Out) => "牽制アウト",
                                _ => "牽制球・帰塁",
                            })}
                        }
                    }
                    for steal in c.current_steal_views() {
                        p { key: "{steal.seq}",
                            {format!(
                                "{} · {} · {}",
                                steal.target_runner.as_ref().map(|runner| runner.full_name()).unwrap_or_else(|| "—".into()),
                                tr(match steal.throw_target_base {
                                    Base::Home => "本塁",
                                    Base::First => "一塁",
                                    Base::Second => "二塁",
                                    Base::Third => "三塁",
                                }),
                                tr(match steal.ruling {
                                    Ruling::Out => "盗塁アウト",
                                    Ruling::Safe if caught_stealing => "盗塁で進塁",
                                    Ruling::Safe => "盗塁成功",
                                }),
                            )}
                        }
                    }
                }
                {matchup}
            }
            {lineup::render(&game.0.away_team, &game.0, lineup_seq, active, false, lineup_stats)}
            {lineup::render(&game.0.home_team, &game.0, lineup_seq, active, true, lineup_stats)}
        } }
    }
}

#[component]
fn ReplayField(
    game: SharedGame,
    runners: [bool; 3],
    positions: crate::domain::shared::stadium::FieldingPositions,
    ball_path: Vec<crate::domain::shared::ball::ReplaySegment>,
) -> Element {
    let stadium = &game.0.stadium;
    let accessibility_label = format!(
        "{} · {}",
        stadium.name,
        bilingual(
            "守備位置と塁上の走者".into(),
            "Fielders and baserunners".into()
        )
    );
    let accessibility_label = if ball_path.is_empty() {
        accessibility_label
    } else {
        format!(
            "{} · {}",
            accessibility_label,
            bilingual("打球の軌跡".into(), "Batted-ball path".into())
        )
    };
    let drawing = stadium
        .replay_play_svg(runners, positions, &ball_path)
        .to_string();
    rsx! {
        div { class: "field", role: "img", aria_label: accessibility_label,
            dangerous_inner_html: drawing,
        }
    }
}
