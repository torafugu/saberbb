use super::app::GameMode;
use super::locale::{bilingual, tr};
use crate::application::{management, viewing::Catalog};
use dioxus::prelude::*;
use futures::StreamExt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Operation { Leagues, Schedule, Generate, Process }

impl Operation {
    const ALL: [Self; 4] = [Self::Leagues, Self::Generate, Self::Schedule, Self::Process];
    fn id(self) -> &'static str {
        match self { Self::Leagues => "leagues", Self::Schedule => "schedule", Self::Generate => "generate", Self::Process => "process" }
    }
    fn title(self) -> &'static str {
        match self { Self::Leagues => "リーグ・チーム作成", Self::Schedule => "スケジュール作成", Self::Generate => "選手・監督作成", Self::Process => "試合進行" }
    }
    fn description(self) -> &'static str {
        match self {
            Self::Leagues => "リーグ名・チーム名と本拠地を抽選します。東京23区と大阪市は各2チームまで、その他の都市は各1チームまでです。",
            Self::Schedule => "指定年数分のシーズン日程を追加します。「既存試合を削除」を選ぶと、既存の試合データを削除して現在年から作り直します。「シーズン進行」を選ぶと、作成した日程の試合を診断なしで進めます。",
            Self::Generate => "選手を作成してチームに分配し、監督がいないチームに監督を配置します。0人で監督のみ補充できます。",
            Self::Process => "シーズン単位では残り全試合を、節単位では次の未処理節から指定した節数だけ進めます。「診断付き」は詳細な接触診断データを記録するため、データ容量が増えます。",
        }
    }
    fn unit(self) -> &'static str {
        match self { Self::Leagues => "リーグ数", Self::Schedule => "シーズン数", Self::Generate => "選手数", _ => "シーズン" }
    }
    fn max(self) -> u16 { match self { Self::Schedule => 255, Self::Leagues => 2, _ => u16::MAX } }
    fn min(self) -> u16 { if self == Self::Generate { 0 } else { 1 } }
    fn parse(self, value: &str) -> Option<u16> {
        value.parse::<u16>().ok().filter(|n| *n >= self.min() && *n <= self.max())
    }
}

impl JobRequest {
    fn execute(self, mut progress: impl FnMut(JobProgress)) -> anyhow::Result<Option<management::GenerationReport>> {
        let Self { operation, amount, season, by_round, diagnostics, founding, delete_players, delete_games, process_games, teams } = self;
        match operation {
            Operation::Leagues => management::create_leagues(teams.get(..amount as usize).unwrap_or_default())?,
            Operation::Schedule => management::schedule_seasons_with_options(amount as u8, delete_games, process_games, |update| {
                let update = match update {
                    management::ScheduleProgress::Scheduled { completed, total } => JobProgress { operation: Operation::Schedule, amount: total, completed, season: None },
                    management::ScheduleProgress::Processing { season, completed, total } => JobProgress { operation: Operation::Process, amount: total, completed, season: Some(season) },
                };
                progress(update);
            })?,
            Operation::Generate if founding => return management::founding_draft(amount, |completed| {
                progress(JobProgress { operation: Operation::Generate, amount, completed, season: None });
            }).map(Some),
            Operation::Generate => return management::generate_characters_with_options(amount, delete_players, |completed| {
                progress(JobProgress { operation: Operation::Generate, amount, completed, season: None });
            }).map(Some),
            Operation::Process => {
                let season = season.ok_or_else(|| anyhow::anyhow!("No season selected."))?;
                management::process_selected_games(season, by_round.then_some(amount), diagnostics, |completed, amount| {
                    progress(JobProgress { operation: Operation::Process, amount, completed, season: Some(season) });
                })?;
            }
        }
        Ok(None)
    }
}

#[derive(Clone, Copy)]
struct JobProgress {
    operation: Operation,
    amount: u16,
    completed: u16,
    season: Option<u16>,
}

#[derive(Clone, Copy)]
struct JobRequest {
    operation: Operation,
    teams: [u8; 2],
    amount: u16,
    season: Option<u16>,
    by_round: bool,
    diagnostics: bool,
    founding: bool,
    delete_players: bool,
    delete_games: bool,
    process_games: bool,
}

#[derive(Clone, Default)]
pub(super) struct JobState {
    pub busy: bool,
    operation: Option<Operation>,
    phase: Option<Operation>,
    amount: u16,
    completed: u16,
    season: Option<u16>,
    outcome: Option<Result<Option<management::GenerationReport>, String>>,
}

impl JobState {
    fn apply_progress(&mut self, update: JobProgress) {
        self.phase = Some(update.operation);
        self.amount = update.amount;
        self.completed = update.completed;
        self.season = update.season;
    }
}

#[derive(Clone, Copy)]
pub(super) struct Controller {
    pub state: Signal<JobState>,
    worker: Coroutine<JobRequest>,
}

impl Controller {
    fn submit(mut self, request: JobRequest) {
        if self.state.peek().busy { return; }
        self.state.set(JobState { busy: true, operation: Some(request.operation), amount: request.amount, season: request.season, ..Default::default() });
        self.worker.send(request);
    }
    /// Dismiss the completed job banner. Running jobs keep their progress visible.
    fn clear_result(mut self) {
        if self.state.peek().busy { return; }
        self.state.set(JobState::default());
    }
}

// Keep the worker at App scope: navigating away from Management must not cancel a
// job, lose its status, or allow a second writer while spawn_blocking continues.
pub(super) fn provide_controller(mut refresh: Signal<u32>) {
    let mut state = use_signal(JobState::default);
    let worker = use_coroutine(move |mut requests: UnboundedReceiver<JobRequest>| async move {
        while let Some(request) = requests.next().await {
            let JobRequest { operation, amount, season, .. } = request;
            let (progress, mut updates) = tokio::sync::mpsc::unbounded_channel();
            let mut work = tokio::task::spawn_blocking(move || {
                request.execute(|n| { let _ = progress.send(n); })
            });
            let result = loop {
                tokio::select! {
                    Some(update) = updates.recv() => state.write().apply_progress(update),
                    result = &mut work => break result,
                }
            };
            // Drain messages that raced with the task completing, including the
            // last successfully saved unit before a later failure.
            while let Ok(update) = updates.try_recv() { state.write().apply_progress(update); }
            let outcome = match result {
                Ok(result) => result.map_err(|e| format!("{e:#}")),
                Err(error) => Err(format!("Worker failed: {error}")),
            };
            if outcome.is_ok() {
                let mut job = state.write();
                job.phase = Some(operation);
                job.amount = if operation == Operation::Process { job.amount.max(amount) } else { amount };
                job.completed = job.amount;
                job.season = season;
            }
            state.write().outcome = Some(outcome);
            state.write().busy = false;
            // A failed batch may also have saved some work. Always reload.
            refresh += 1;
        }
    });
    use_context_provider(|| Controller { state, worker });
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ManagementTab {
    GameMode,
    Job(Operation),
    Balance,
}

#[component]
pub(super) fn Management(refresh: u32, catalog: Catalog) -> Element {
    let controller = use_context::<Controller>();
    let job = controller.state.read().clone();
    let mut tab = use_signal(|| ManagementTab::GameMode);
    let mode = use_context::<GameMode>();
    let worker_cap = catalog.teams.len() / 2;
    let balance_tab_id = "management-balance";
    let diagnostics = use_signal(|| false);
    let delete_players = use_signal(|| false);
    let delete_games = use_signal(|| true);
    let process_games = use_signal(|| true);
    let by_round = use_signal(|| false);
    let rounds = use_signal(|| "1".to_string());
    let process_season = use_signal(|| None::<u16>);
    let scheduled_seasons = use_resource(use_reactive((&refresh,), |(refresh,)| async move {
        let _ = refresh;
        super::blocking(management::scheduled_seasons).await
    }));
    let players = use_signal(|| "400".to_string());
    let years = use_signal(|| "1".to_string());
    let (seasons, seasons_error) = match scheduled_seasons.read().as_ref() {
        Some(Ok(seasons)) => (seasons.clone(), None),
        Some(Err(error)) => (Vec::new(), Some(error.clone())),
        None => (Vec::new(), None),
    };
    let display_operation = job.phase.or(job.operation);
    rsx! {
        if matches!(tab(), ManagementTab::Job(_)) {
            p {class:"muted", {tr("リーグ全体が対象です。各処理の完了後に試合結果・成績・選手一覧を自動更新します。")}}
        }
        if let Some(operation) = display_operation {
            section {class:if job.outcome.as_ref().is_some_and(|r|r.is_err()) {"error"} else {"panel job-status"},
                role:if job.outcome.as_ref().is_some_and(|r|r.is_err()) {"alert"} else {"status"}, aria_live:"polite",
                h3 { {tr(operation.title())} " · " {tr(if job.busy {"実行中…"} else if job.outcome.as_ref().is_some_and(|r|r.is_err()) {"処理に失敗しました"} else {"完了しました"})} }
                if let Some(season) = job.season { p {{bilingual(format!("シーズン {season}"), format!("Season {season}"))}} }
                if job.amount > 0 {
                    p { {bilingual(format!("完了：{} / {}",job.completed,job.amount),format!("Completed: {} / {}",job.completed,job.amount))} }
                    progress {max:job.amount.to_string(),value:job.completed.to_string(),aria_label:tr("処理の進捗")}
                }
                if job.busy {p {{tr("実行中はアプリを閉じないでください。別の画面を閲覧しても処理は継続します。")}}}
                match &job.outcome {
                    Some(Ok(Some(report))) => rsx!{p {{bilingual(format!("選手{}人を作成し、監督{}人を配置しました。",report.players,report.managers),format!("Generated {} players; assigned {} managers.",report.players,report.managers))}}},
                    Some(Err(error)) if operation == Operation::Leagues => rsx!{p {"{error}"}},
                    Some(Err(error)) => rsx!{p {"{error}"} p {{tr("途中まで保存された結果は保持されます。進捗を確認してから再実行してください。")}}},
                    _ => rsx!{},
                }
            }
        }
        div {class:"tabs", role:"group", aria_label:tr("管理処理の種別"),
            button {
                id: format!("management-game-mode"),
                class: if tab() == ManagementTab::GameMode { "active" } else { "" },
                aria_pressed: tab() == ManagementTab::GameMode,
                onclick: move |_| {
                    if tab() != ManagementTab::GameMode {
                        controller.clear_result();
                        tab.set(ManagementTab::GameMode);
                    }
                },
                {tr("ゲームモード")}
            }
            for operation in Operation::ALL {
                button {
                    id: format!("management-{}", operation.id()),
                    disabled: (mode.saving)(),
                    class: if tab() == ManagementTab::Job(operation) { "active" } else { "" },
                    aria_pressed: tab() == ManagementTab::Job(operation),
                    onclick: move |_| {
                        if tab() != ManagementTab::Job(operation) {
                            controller.clear_result();
                            tab.set(ManagementTab::Job(operation));
                        }
                    },
                    {tr(operation.title())}
                }
            }
            button {
                id: balance_tab_id,
                disabled: (mode.saving)(),
                class: if tab() == ManagementTab::Balance { "active" } else { "" },
                aria_pressed: tab() == ManagementTab::Balance,
                onclick: move |_| {
                    if tab() != ManagementTab::Balance {
                        controller.clear_result();
                        tab.set(ManagementTab::Balance);
                    }
                },
                {tr("バランス設定")}
            }
        }
        if tab() == ManagementTab::GameMode {
            GameModeSettings { catalog, busy:job.busy }
        } else if tab() == ManagementTab::Job(Operation::Leagues) {
            LeagueSetup { busy:job.busy, refresh }
        } else if let ManagementTab::Job(operation) = tab() {
            OperationCard {operation, worker_cap, amount:if operation == Operation::Generate { players } else { years },diagnostics,delete_players,delete_games,process_games,
                by_round, rounds, seasons, seasons_error, season:process_season, busy:job.busy}
        } else {
            super::balance_settings::BalanceSettings {busy:job.busy}
        }
    }
}

#[component]
fn GameModeSettings(catalog: Catalog, busy: bool) -> Element {
    let mode = use_context::<GameMode>();
    let mut choosing = use_signal(|| false);
    let selected = (mode.team)();
    let available = !catalog.teams.is_empty() && !catalog.leagues.is_empty();
    let manager = available && (selected.is_some() || choosing());
    let disabled = busy || (mode.saving)();
    rsx! {
        section { class:"panel management-card",
            h2 { {tr("ゲームモード")} }
            label { class:"diagnostics-option",
                input { id:format!("mode-administrator"), r#type:"radio", name:"game-mode",
                    checked:!manager, disabled,
                    onchange:move |_| {
                        choosing.set(false);
                        if selected.is_some() { mode.save(None); }
                    }
                }
                {tr("管理者モード")}
            }
            label { class:"diagnostics-option",
                input { id:format!("mode-manager"), r#type:"radio", name:"game-mode",
                    checked:manager, disabled:disabled || !available,
                    onchange:move |_| choosing.set(available)
                }
                {tr("監督モード")}
            }
            if !available {
                p { class:"muted", {tr("監督モードを使うには、先にリーグとチームを作成してください。")} }
            } else if manager {
                label { r#for:"managed-team", {tr("担当チーム")} }
                select { id:format!("managed-team"), disabled,
                    value:selected.map(|id| id.to_string()).unwrap_or_default(),
                    onchange:move |event| {
                        if let Ok(id) = event.value().parse::<u16>() {
                            mode.save(Some(id));
                        }
                    },
                    option { value:"", disabled:true, selected:selected.is_none(), {tr("チームを選択してください")} }
                    for league in &catalog.leagues {
                        optgroup { label:league.name.clone(),
                            for team in catalog.teams.iter().filter(|team| team.league == league.id) {
                                option { value:team.id.to_string(), selected:selected == Some(team.id), "{team.name}" }
                            }
                        }
                    }
                }
            }
            if (mode.saving)() { p { id:"mode-saving", role:"status", {tr("保存中…")} } }
            if let Some(message) = (mode.error)() {
                p { class:"validation", role:"alert", {tr("ゲームモードを保存できませんでした。")} " {message}" }
            }
        }
    }
}

#[component]
fn GameWorkers(busy: bool, worker_cap: usize) -> Element {
    let mut selected = use_signal(|| crate::config::load_app_config()
        .map(|cfg| cfg.game_workers).map_err(|e| e.to_string()));
    let mut error = use_signal(|| None::<String>);
    let limit = match selected() {
        Ok(limit) => limit.map_or(0, std::num::NonZeroUsize::get),
        Err(message) => return rsx! { p { class:"validation", role:"alert", "{message}" } },
    };
    let limit = limit.min(worker_cap);
    let auto = match std::env::var("SABERBB_GAME_WORKERS") {
        Ok(value) => bilingual(format!("自動（環境変数：{value}）"), format!("Auto (environment: {value})")),
        Err(_) => {
            let cpus = std::thread::available_parallelism().map_or(1, usize::from);
            bilingual(format!("自動（CPU：{cpus}）"), format!("Auto (CPU: {cpus})"))
        }
    };
    let choices = 1..=worker_cap;
    rsx! {
        label { r#for:"manage-game-workers", {bilingual("同時に進める試合数（並列数）".into(), "Concurrent games".into())} }
        select { id:format!("manage-game-workers"), value:limit.to_string(), disabled:busy || worker_cap == 0,
            onchange:move |event| {
                let Ok(number) = event.value().parse::<usize>() else { return };
                if number > worker_cap { return; }
                let next = std::num::NonZeroUsize::new(number);
                match crate::config::save_game_workers(next) {
                    Ok(()) => { selected.set(Ok(next)); error.set(None); }
                    Err(e) => error.set(Some(e.to_string())),
                }
            },
            option { value:"0", selected:limit==0, "{auto}" }
            for n in choices {
                option { value:n.to_string(), selected:limit==n,
                    {if n == 1 { bilingual("1（逐次処理）".into(),"1 (serial)".into()) } else { n.to_string() }}
                }
            }
        }
        p { class:"muted", {bilingual(
            format!("同日開催の独立した試合を最大{worker_cap}試合同時に進めます。設定は自動保存されます。"),
            format!("Up to {worker_cap} independent games on the same day. Saved automatically."))} }
        if let Some(message) = error() { p { class:"validation", role:"alert", "{message}" } }
    }
}

#[component]
fn OperationCard(operation: Operation, worker_cap: usize, mut by_round: Signal<bool>, mut rounds: Signal<String>, mut amount: Signal<String>, mut diagnostics: Signal<bool>, mut delete_players: Signal<bool>, mut delete_games: Signal<bool>, mut process_games: Signal<bool>, seasons: Vec<management::ScheduledSeason>, seasons_error: Option<String>, mut season: Signal<Option<u16>>, busy: bool) -> Element {
    let mut founding = use_signal(|| false);
    let controller = use_context::<Controller>();
    let selected_season = season()
        .and_then(|year| seasons.iter().find(|entry| entry.season == year).copied())
        .or_else(|| seasons.first().copied());
    let remaining = selected_season.map_or(0, |entry| entry.rounds);
    let requested = if by_round() {
        Operation::Process.parse(&rounds()).filter(|&n| n <= remaining)
    } else {
        selected_season.map(|entry| entry.rounds)
    };
    let in_order = selected_season == seasons.first().copied();
    let valid = if operation == Operation::Process {
        requested.is_some() && in_order
    } else {
        operation.parse(&amount()).is_some()
    };
    let id = operation.id();
    rsx! {
        section {class:"panel management-card",
            h2 {{tr(operation.title())}}
            p {{tr(operation.description())}}
            if operation == Operation::Process {
                label {r#for:format!("manage-{id}-season"),{tr("シーズン")}}
                select {id:format!("manage-{id}-season"),value:selected_season.map(|entry|entry.season.to_string()).unwrap_or_default(),disabled:busy,
                    onchange:move |event|season.set(event.value().parse().ok()),
                    if seasons.is_empty() {option {value:"",{tr("スケジュール済みの試合がありません")}}}
                    for entry in &seasons {option {value:entry.season.to_string(),selected:selected_season==Some(*entry),"{entry.season}"}}
                }
                label {r#for:"manage-process-unit",{tr("進行単位")}}
                select {id:format!("manage-{id}-unit"),disabled:busy,value:if by_round() {"round"} else {"season"},
                    onchange:move |event| by_round.set(event.value()=="round"),
                    option {value:"season",selected:!by_round(),{tr("シーズン単位")}}
                    option {value:"round",selected:by_round(),{tr("節単位")}}
                }
                if let Some(entry) = selected_season {
                    if by_round() {
                        label {r#for:"manage-process-amount",
                            {bilingual(format!("進める節数（残り{remaining}節）"),format!("Rounds to play ({remaining} remaining)"))}
                        }
                        input {id:format!("manage-{id}-amount"),r#type:"number",min:"1",max:remaining.to_string(),
                            step:"1",value:rounds,disabled:busy,oninput:move |event|rounds.set(event.value())}
                        if requested.is_none() {
                            p {class:"validation",role:"alert",
                                {bilingual(format!("1〜{remaining}の整数を入力してください。"),format!("Enter a whole number from 1 to {remaining}."))}
                            }
                        }
                    } else {
                        p {class:"muted",{bilingual(format!("残り{remaining}節"), format!("{remaining} rounds remaining"))}}
                    }
                    if !in_order {
                        p {class:"validation",role:"alert",
                            {bilingual(format!("{}年より前のシーズンを先に進めてください。",entry.season),format!("Finish earlier seasons before {}.",entry.season))}
                        }
                    }
                }
                if let Some(error) = seasons_error {p {class:"validation",role:"alert","{error}"}}
                else if seasons.is_empty() {p {class:"validation",role:"alert",{tr("スケジュール済みの試合がありません。先にスケジュールを作成してください。")}}}
            } else {
                label {r#for:format!("manage-{id}-amount"),{tr(operation.unit())}}
                input {id:format!("manage-{id}-amount"),r#type:"number",min:operation.min().to_string(),max:operation.max().to_string(),step:"1",value:amount,disabled:busy,
                    oninput:move |event|amount.set(event.value())}
                if !valid {p {class:"validation",role:"alert",{bilingual(format!("{}〜{}の整数を入力してください。",operation.min(),operation.max()),format!("Enter a whole number from {} to {}.",operation.min(),operation.max()))}}}
            }
            if operation == Operation::Schedule {
                label {class:"diagnostics-option",r#for:format!("manage-{id}-delete-games"),
                    input {id:format!("manage-{id}-delete-games"),r#type:"checkbox",checked:delete_games(),disabled:busy,
                        onchange:move |event| delete_games.set(event.checked())}
                    {tr("既存試合を削除")}
                }
                label {class:"diagnostics-option",r#for:format!("manage-{id}-process-games"),
                    input {id:format!("manage-{id}-process-games"),r#type:"checkbox",checked:process_games(),disabled:busy,
                        onchange:move |event| process_games.set(event.checked())}
                    {tr("シーズン進行")}
                }
            }
            if operation == Operation::Generate {
                label {class:"diagnostics-option",
                    input {r#type:"checkbox",checked:founding(),disabled:busy,
                        onchange:move |event| {founding.set(event.checked());delete_players.set(false);}}
                    {bilingual("創設ドラフト（自動） 高卒・大卒・社会人から指名。選手のいない新リーグで各球団40〜99人分の総人数を指定".into(),"Founding draft (automatic) · Empty league, 40–99 players per team. Enter the league total.".into())}
                }
                label {class:"diagnostics-option",r#for:format!("manage-{id}-delete-players"),
                    input {id:format!("manage-{id}-delete-players"),r#type:"checkbox",checked:delete_players(),disabled:busy || founding(),
                        onchange:move |event| delete_players.set(event.checked())}
                    {tr("既存選手と監督を削除")}
                }
            }
            if operation == Operation::Process {
                label {class:"diagnostics-option",r#for:format!("manage-{id}-diagnostics"),
                    input {id:format!("manage-{id}-diagnostics"),r#type:"checkbox",checked:diagnostics(),disabled:busy,
                        onchange:move |event| diagnostics.set(event.checked())}
                    {tr("診断付き")}
                }
            }
            if operation == Operation::Process || (operation == Operation::Schedule && process_games()) {
                GameWorkers { busy, worker_cap }
            }
            button {id:format!("manage-{id}-run"),class:"primary",disabled:busy || !valid,
                onclick:move |_| {
                    if operation == Operation::Process {
                        if !valid { return; }
                        if let (Some(entry), Some(amount)) = (selected_season, requested) {
                            controller.submit(JobRequest {operation, teams:[0;2], by_round:by_round(), amount, season:Some(entry.season), diagnostics:diagnostics(), founding:founding(), delete_players:delete_players(), delete_games:delete_games(), process_games:process_games()});
                        }
                    } else if let Some(n)=operation.parse(&amount()) {
                        controller.submit(JobRequest {operation, teams:[0;2], by_round:false, amount:n, season:None, diagnostics:diagnostics(), founding:founding(), delete_players:delete_players(), delete_games:delete_games(), process_games:process_games()});
                    }
                },
                {tr("実行")}}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tabs_follow_management_workflow_order() {
        assert_eq!(Operation::ALL.map(Operation::id), ["leagues", "generate", "schedule", "process"]);
    }
    #[test]
    fn counts_match_operation_limits_and_reject_fractional_or_invalid_values() {
        assert_eq!(Operation::Generate.parse("0"), Some(0));
        assert_eq!(Operation::Schedule.parse("255"), Some(255));
        assert_eq!(Operation::Schedule.parse("256"), None);
        for operation in Operation::ALL {
            for invalid in ["", "-1", "1.5", "65536", "abc"] { assert_eq!(operation.parse(invalid), None); }
        }
        for operation in [Operation::Schedule, Operation::Process] {assert_eq!(operation.parse("0"), None);}
    }
    #[test]
    fn schedule_processing_phase_reports_process_games_progress() {
        let mut state = JobState { operation: Some(Operation::Schedule), amount: 1, ..Default::default() };
        state.apply_progress(JobProgress { operation: Operation::Process, amount: 140, completed: 12, season: Some(2026) });
        assert_eq!(state.phase, Some(Operation::Process));
        assert_eq!((state.amount, state.completed, state.season), (140, 12, Some(2026)));
    }
}

#[component]
fn LeagueSetup(busy: bool, refresh: u32) -> Element {
    let controller = use_context::<Controller>();
    let mut count = use_signal(|| 1usize);
    let mut teams = use_signal(|| [6u8; 2]);
    let mut confirmed = use_signal(|| false);
    let current = use_resource(use_reactive((&refresh,), |_| async move {
        super::blocking(management::league_teams).await
    }));
    let operation = Operation::Leagues;
    rsx! {
        section {class:"panel management-card",
            h2 {{tr(operation.title())}}
            p {{tr(operation.description())}}
            label { r#for:"manage-league-count", {tr(operation.unit())} }
            select { id:format!("manage-league-count"), disabled:busy, value:count().to_string(),
                onchange:move |event| {
                    if let Some(n) = operation.parse(&event.value()) {
                        count.set(n as usize);
                        teams.with_mut(|sizes| sizes[0] = sizes[0].min(management::team_limit(n as usize)));
                        confirmed.set(false);
                    }
                },
                for n in 1..=2 { option { value:"{n}", selected:n==count(), "{n}" } }
            }
            for i in 0..count() {
                label { r#for:"manage-teams-{i}", {bilingual(format!("第{}リーグのチーム数",i+1),format!("Teams in league {}",i+1))} }
                select { id:"manage-teams-{i}", disabled:busy, value:teams()[i].to_string(),
                    onchange:move |event| {
                        if let Ok(n) = event.value().parse() {
                            teams.write()[i] = n;
                            confirmed.set(false);
                        }
                    },
                    for n in 4..=management::team_limit(count()) {
                        option { value:"{n}", selected:teams()[i]==n, "{n}" }
                    }
                }
            }
            label {class:"diagnostics-option", r#for:"manage-leagues-confirm",
                input { id:format!("manage-leagues-confirm"), r#type:"checkbox", disabled:busy, checked:confirmed(),
                    onchange:move |event| confirmed.set(event.checked()) }
                {tr("既存のリーグ・チーム、選手・監督、全日程と試合データを削除することを確認しました。")}
            }
            button { id:format!("manage-leagues-run"), class:"primary", disabled:busy || !confirmed(),
                onclick:move |_| {
                    if !confirmed() {return;}
                    confirmed.set(false);
                    controller.submit(JobRequest {operation, by_round:false, amount:count() as u16, teams:teams(), season:None,
                        diagnostics:false, founding:false, delete_players:true, delete_games:true, process_games:false});
                },
                {tr("実行")}
            }
        }
        match current.read().as_ref() {
            Some(Ok(rows)) => rsx! {
                div { class: "table-scroll", table {
                    thead { tr {
                        for label in ["リーグ","チーム","本拠地","ホーム球場","球場種別","両翼 (m)","左中間 (m)","中堅 (m)","右中間 (m)","フェンス高 (m)"] {
                            th {{tr(label)}}
                        }
                    }}
                    tbody {
                        for team in rows {
                            tr {
                                td {"{team.league}"} td {"{team.name}"} td {{team.city.as_deref().unwrap_or("—")}}
                                td {"{team.stadium.name}"}
                                td {{tr(if team.stadium.is_dome { "ドーム" } else { "屋外" })}}
                                td {"{team.stadium.foul_pole_distance}"}
                                for angle in [-22.5, 0.0, 22.5] {
                                    td {{team.stadium.fence_distance_at_angle(angle)
                                        .map(|d| format!("{d:.1}")).unwrap_or_else(|_| "—".into())}}
                                }
                                td {"{team.stadium.fence_height:.1}"}
                            }
                        }
                    }
                }}
            },
            Some(Err(error)) => rsx!{p {class:"error",role:"alert","{error}"}},
            None => rsx!{},
        }
    }
}
