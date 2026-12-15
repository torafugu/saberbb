use super::*;
use crate::application::management::live::{self, Command, Finish, Frame, Mode};
use crate::domain::game_service::live::personnel::{OptionForSlot, Role};
use crate::domain::shared::player::Position;
use std::{collections::BTreeSet, sync::mpsc, time::Duration};
use crate::domain::game_service::bench::{LIMIT, missing};
mod selection;

const INTERVAL: Duration = Duration::from_secs(3);

#[component]
pub(in crate::adapters::gui) fn LiveGame(
    team: u16,
    mut active: Signal<bool>,
    mut dirty: Signal<bool>,
) -> Element {
    let mut upcoming = use_resource(move || blocking(move || live::preview(team)));
    let mut manual = use_signal(|| false);
    let mut reviewing = use_signal(|| false);
    let mut commands = use_signal(|| None::<mpsc::Sender<Command>>);
    let mut current = use_signal(|| None::<Arc<Frame>>);
    let mut finished = use_signal(|| None::<&'static str>);
    let mut error = use_signal(|| None::<String>);
    let mut delegating = use_signal(|| false);
    let mut waiting = use_signal(|| false);
    let mut confirm = use_signal(|| false);
    let mut outgoing = use_signal(|| None::<i64>);
    let mut incoming = use_signal(|| None::<i64>);
    let mut edits = use_signal(|| None::<BTreeSet<i64>>);
    let preview = match upcoming.read().as_ref() {
        Some(Ok(Some(game))) => game.clone(),
        Some(Ok(None)) => {
            return rsx! {p {class:"empty",{tr("担当チームの試合予定がありません。管理画面でスケジュールを作成してください。")}}};
        }
        Some(Err(e)) => return rsx! {ErrorPanel {message:e.clone()}},
        None => return rsx! {p {class:"loading",{tr("試合予定を読み込み中…")}}},
    };
    let fixture = preview.fixture.clone();
    let selected = edits().unwrap_or_else(|| preview.recommended.clone());
    let missing_for = |ids: &BTreeSet<i64>| missing(preview.players.iter()
        .filter(|p| p.available && ids.contains(&p.id)).map(|p| p.roles));
    let missing_manual = missing_for(&selected);
    let manual_invalid = !missing_manual.is_empty() || selected.len() > LIMIT;
    let auto_invalid = !missing_for(&preview.recommended).is_empty();
    let mut send = move |cmd| {
        let delegate = matches!(cmd, Command::Delegate);
        if !waiting()
            && commands
                .peek()
                .as_ref()
                .is_some_and(|tx| tx.send(cmd).is_ok())
        {
            delegating.set(delegate);
            waiting.set(true);
            confirm.set(false);
            outgoing.set(None);
            incoming.set(None);
        }
    };
    let frame = current();
    let pitch_count = frame.as_ref().map_or(0, |f| f.game.player_pitchings.len());
    let paused = frame.as_ref().is_some_and(|f| f.paused);
    let title = format!(
        "{}  ·  {} vs {}  ·  {}",
        fixture.date, fixture.away, fixture.home, fixture.park
    );
    let picks = selected.clone();
    let mut start = move |mode| {
        if waiting() {
            return;
        }
        manual.set(mode == Mode::Manual);
        if active() {
            if mode == Mode::Manual && !paused {
                send(Command::Pause);
            } else if mode == Mode::Auto && paused {
                send(Command::Advance(mode));
            }
            return;
        }
        if finished().is_some() {
            return;
        }
        let game = fixture.clone();
        let chosen = (mode == Mode::Manual).then(|| picks.clone());
        let (tx, rx) = mpsc::channel();
        let (updates, mut frames) = tokio::sync::mpsc::unbounded_channel();
        commands.set(Some(tx));
        active.set(true);
        waiting.set(true);
        dirty.set(true);
        spawn(async move {
            let worker =
                tokio::task::spawn_blocking(move || live::play(game, mode, chosen, rx, updates, INTERVAL));
            while let Some(frame) = frames.recv().await {
                reviewing.set(false);
                current.set(Some(Arc::new(frame)));
                waiting.set(false);
            }
            let result = worker
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| r.map_err(|e| format!("{e:#}")));
            match result {
                Ok(Finish::Played(last)) => {
                    current.set(Some(Arc::new(last)));
                    finished.set(Some("試合終了"));
                }
                Ok(Finish::Rain) => finished.set(Some("雨天中止")),
                Ok(Finish::Discarded) => {
                    current.set(None);
                    finished.set(Some("試合を破棄しました。"));
                }
                Err(e) => {
                    error.set(Some(e));
                    finished.set(Some("試合進行に失敗しました。"));
                }
            }
            delegating.set(false);
            commands.set(None);
            waiting.set(false);
            active.set(false);
        });
    };
    let mut auto = start.clone();
    rsx! {
        div {class:"live-bar",
            strong {"{title}"}
            if let Some(result)=finished() {
                span {role:"status", {tr(result)}}
                button {id:format!("live-next"), onclick:move |_|{
                    current.set(None);
                    finished.set(None);
                    error.set(None);
                    manual.set(false);
                    edits.set(None);
                    upcoming.clear();
                    upcoming.restart();
                }, {tr("試合予定を確認")}}
            } else {
                button {id:format!("live-play"),class:if !manual() {"primary"},aria_pressed:!manual(),
                    disabled:waiting() || (active() && !paused) || (!active() && auto_invalid),onclick:move |_|auto(Mode::Auto),{tr("自動進行")}}
                button {id:format!("live-manual"),class:if manual() {"primary"},aria_pressed:manual(),
                    disabled:waiting() || manual() || (!active() && manual_invalid),onclick:move |_|start(Mode::Manual),{tr("手動進行")}}
                if manual() {
                    button {id:format!("live-step"),disabled:waiting() || (active() && !paused),
                        onclick:move |_|send(Command::Advance(Mode::Manual)),{tr("進む")}}
                } else {
                    button {id:format!("live-pause"),disabled:waiting() || !active() || paused,onclick:move |_|send(Command::Pause),{tr("停止")}}
                }
                if waiting() { span {id:"live-waiting",class:"muted",role:"status",{tr(if delegating() {"監督に委任中…"} else {"処理中…"})}} }
                else if paused {
                    button {id:format!("live-exit"),onclick:move |_|confirm.set(true),{tr("中断")}}
                    button {id:format!("live-delegate"),disabled:confirm(),
                        title:tr("監督に任せて試合終了まで進めます。"),
                        onclick:move |_|send(Command::Delegate),{tr("委任")}}
                }
                else if active() {span {class:"muted",{tr("自動進行中（3秒間隔）")}}}
            }
        }
        if !active() && finished().is_none() {
            {selection::panel(&preview, &selected, &missing_manual, edits)}
            p {class:"muted",{tr("自動進行は3秒ごとに1カウント進みます。手動進行は「進む」で1球ずつ進みます。停止中は担当チームの選手を交代できます。")}}
            p {class:"muted",{tr("当日までの他の試合は自動で処理します。試合結果は終了時に保存されます。")}}
        }
        if let Some(message)=error() { ErrorPanel {message} }
        if let Some(f)=frame.as_deref() {
            if active() && f.paused && !delegating() {
                if confirm() {
                    section {class:"live-bar",role:"alert",
                        span {{tr("この試合の途中経過を破棄しますか？")}}
                        button {onclick:move |_|confirm.set(false),{tr("戻る")}}
                        button {id:format!("live-discard"),onclick:move |_|send(Command::Discard),{tr("破棄する")}}
                    }
                } else if reviewing() {
                    p {class:"muted",{bilingual("振り返り中です。選手交代は最新のカウントで行えます。進行すると停止位置から再開します。".into(),"Reviewing earlier pitches. Return to the latest count to substitute. Play resumes from the pause point.".into())}}
                } else {
                    {substitutions(f,team,outgoing,incoming,waiting(),move |out,id|send(Command::Replace(out,id)))}
                }
            }
            div { id:format!("live-count"), "data-pitches":"{pitch_count}", "data-count":f.game.innings.iter().map(|i|i.counts.len()).sum::<usize>().to_string(),
                if f.paused && pitch_count > 0 {
                    Review { key:"{pitch_count}", current, reviewing }
                } else {
                    {replay_body(SharedGame(f.game.clone()),viewing::final_game_cursor((*f.game).clone()),None,Some(Ok(&f.stats)),Some(f))}
                }
            }
        }
    }
}

fn target(c: &OptionForSlot) -> String {
    let role = match c.role {
        Role::Hitter => tr("代打"),
        Role::Runner(i) => format!("{} · {}", tr("代走"), tr(["一塁", "二塁", "三塁"][i])),
        Role::Defense(Position::P) => tr("投手交代"),
        Role::Defense(pos) => format!("{} · {pos}", tr("守備交代")),
    };
    format!("{role}　{}", c.outgoing.full_name())
}

fn substitutions(
    f: &Frame,
    team: u16,
    mut outgoing: Signal<Option<i64>>,
    mut incoming: Signal<Option<i64>>,
    waiting: bool,
    mut replace: impl FnMut(i64, i64) + 'static,
) -> Element {
    let offense = (f.game.away_team.id == team) == (f.next.1 == TB::Top);
    let half = crate::I18nManager::global().inning(f.next.0, f.next.1);
    let side = if offense { tr("攻撃") } else { tr("守備") };
    let fielding = if f.next.1 == TB::Top {
        f.game.home_team.id
    } else {
        f.game.away_team.id
    };
    let mut active = f.game.player_entries.iter().filter(|e| {
        e.end_count_seq
            == f.game
                .innings
                .last()
                .and_then(|i| i.counts.last())
                .map_or(1, |count| count.seq + 1)
    });
    let pitcher = active
        .clone()
        .find(|e| e.team_id == fielding && e.position == Position::P);
    let batter = active.find(|e| Some(e.player.id) == f.batter);
    let mut seen = std::collections::HashSet::new();
    let targets = f.choices.iter().filter(|c| seen.insert(c.outgoing.id));
    let choices = f
        .choices
        .iter()
        .filter(|c| Some(c.outgoing.id) == outgoing());
    let selected = choices.clone().find(|c| Some(c.incoming.id) == incoming());
    let pair = selected.map(|c| (c.outgoing.id, c.incoming.id));
    rsx! {
        section {class:"live-bar live-subs",
            strong {"{half} · {side}"}
            if let (Some(p), Some(b)) = (pitcher, batter) {
                span {class:"live-matchup", {format!("{}  {} vs {}",tr("次の対戦"),p.player.full_name(),b.player.full_name())}}
            }
            if f.game.innings.is_empty() {
                span {{bilingual("初球前".into(), "Before first pitch".into())}}
            } else if f.choices.is_empty() {
                span {{tr("交代できる選手がいません。")}}
            } else {
                select {id:format!("live-out"),aria_label:tr("交代する選手"),disabled:waiting,
                    value:outgoing().map(|id|id.to_string()).unwrap_or_default(),
                    onchange:move |e|{outgoing.set(e.value().parse().ok());incoming.set(None);},
                    option {value:"",selected:outgoing().is_none(),{tr("交代する選手")}}
                    for c in targets {
                        option {value:c.outgoing.id.to_string(),selected:Some(c.outgoing.id)==outgoing(),{target(c)}}
                    }
                }
                select {id:format!("live-in"),aria_label:tr("控え選手"),disabled:waiting || outgoing().is_none(),
                    value:incoming().map(|id|id.to_string()).unwrap_or_default(),
                    onchange:move |e|incoming.set(e.value().parse().ok()),
                    option {value:"",selected:incoming().is_none(),{tr("控え選手")}}
                    for c in choices {
                        option {value:c.incoming.id.to_string(),selected:Some(c.incoming.id)==incoming(),
                            {format!("{}  #{}  {}",c.primary,c.incoming.uniform_number,c.incoming.full_name())}
                        }
                    }
                }
                button {class:"primary",id:format!("live-replace"),disabled:waiting || pair.is_none(),
                    onclick:move |_|if let Some((out,id))=pair{replace(out,id);},{tr("選手交代")}}
                if let Some(c)=selected {
                    if !matches!(c.role, Role::Defense(_)) {
                        span {{format!("{} · {} {}",tr("次の守備"),c.position,c.cover.as_ref().unwrap_or(&c.incoming).full_name())}}
                    }
                }
            }
            if let Some(message)=&f.notice {span {role:"alert","{message}"}}
        }
    }
}

#[component]
fn Review(current: Signal<Option<Arc<Frame>>>, mut reviewing: Signal<bool>) -> Element {
    let frame = current().expect("paused frame");
    let cursor = use_signal(|| viewing::final_game_cursor((*frame.game).clone()));
    let end = frame
        .game
        .innings
        .last()
        .and_then(|i| i.counts.last())
        .map(|c| c.seq);
    use_effect(move || reviewing.set(Some(cursor.read().count_seq) != end));
    replay_body(
        SharedGame(frame.game.clone()),
        cursor.read().clone(),
        Some(cursor),
        Some(Ok(&frame.stats)),
        Some(&frame),
    )
}
