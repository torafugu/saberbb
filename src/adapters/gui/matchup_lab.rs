use super::balance_settings::{BalanceFields, Draft, parse_draft, to_draft};
use super::locale::{bilingual, tr};
use super::{blocking, tables::ErrorPanel};
use crate::application::matchup_lab::{self, Comparison, Laboratory, Participant};
use crate::application::viewing::Choice;
use crate::domain::matchup_lab::{MAX_APPEARANCES, MatchupStats};
use anyhow::{Context, Result, ensure};
use dioxus::prelude::*;

fn label(ja: &str, en: &str) -> String {
    bilingual(ja.into(), en.into())
}

#[component]
pub(super) fn MatchupLab(leagues: Vec<Choice>, teams: Vec<Choice>, busy: bool) -> Element {
    let roster_teams = teams.clone();
    let data = use_resource(move || {
        let teams = roster_teams.clone();
        blocking(move || matchup_lab::load(&teams))
    });
    match data.read().as_ref() {
        None => {
            rsx! { p { class: "loading", {label("選手と設定を読み込み中…", "Loading players and settings…")} } }
        }
        Some(Err(error)) => rsx! { ErrorPanel { message: error.clone() } },
        Some(Ok(data)) if data.pitchers().is_empty() || data.batters().is_empty() => rsx! {
            p { class: "panel tactics-heading", {label("管理画面で選手を作成すると実験できます。", "Generate players in Management to run a comparison.")} }
        },
        Some(Ok(data)) => rsx! { LaboratoryForm { data: data.clone(), leagues, teams, busy } },
    }
}

#[derive(Clone, PartialEq)]
struct RunInputs {
    pitcher: Option<usize>,
    batter: Option<usize>,
    appearances: String,
    seed: String,
    draft: Draft,
}

impl RunInputs {
    fn run(self, data: Laboratory) -> Result<Comparison> {
        let appearances = self
            .appearances
            .trim()
            .parse::<u32>()
            .context("Invalid number of plate appearances")?;
        ensure!(
            (1..=MAX_APPEARANCES).contains(&appearances),
            "Plate appearances must be between 1 and {MAX_APPEARANCES}"
        );
        let seed = self
            .seed
            .trim()
            .parse::<u64>()
            .context("Invalid random seed")?;
        let settings = parse_draft(&self.draft)?;
        data.compare(self.pitcher, self.batter, settings, appearances, seed)
    }
}

#[component]
fn LaboratoryForm(
    data: Laboratory,
    leagues: Vec<Choice>,
    teams: Vec<Choice>,
    busy: bool,
) -> Element {
    let baseline = use_hook(|| to_draft(data.baseline()));
    let mut draft = use_signal(|| baseline.clone());
    let pitcher = use_signal(|| None::<usize>);
    let batter = use_signal(|| None::<usize>);
    let mut appearances = use_signal(|| "2000".to_owned());
    let mut seed = use_signal(|| "42".to_owned());
    let mut running = use_signal(|| false);
    let mut outcome = use_signal(|| None::<(RunInputs, Result<Comparison, String>)>);
    let inputs = RunInputs {
        pitcher: pitcher(),
        batter: batter(),
        appearances: appearances(),
        seed: seed(),
        draft: draft(),
    };
    let changed = baseline
        .iter()
        .filter(|(key, value)| inputs.draft.get(*key) != Some(*value))
        .count();
    let disabled = running() || busy;
    let appearances_id = "lab-appearances";
    let run_id = "lab-run";
    let outcome_ref = outcome.read();
    let result = outcome_ref
        .as_ref()
        .filter(|(previous, _)| *previous == inputs);
    rsx! {
        section { class: "panel management-card balance-settings lab-settings",
            h2 { {label("投手と打者の対戦", "Pitcher–batter matchup")} }
            p { {label(
                "標準球場・固定守備で、毎打席を無走者・0アウトから始めます。配球への適応は4打席ごとにリセットします。変更は実験内で使います。",
                "Each plate appearance starts with empty bases and no outs, in a standard park with fixed defense. Pitch adaptation resets every four appearances. Edits apply to the laboratory only.",
            )} }
            fieldset { class: "balance-group lab-matchup-fields", disabled,
                legend { {label("対戦条件", "Matchup setup")} }
                ParticipantPicker {
                    prefix: "lab-pitcher",
                    title: label("投手", "Pitcher"),
                    average: label("平均投手（右投げ）・全登録選手", "Average pitcher (right-handed) · all rosters"),
                    data: data.clone(), leagues: leagues.clone(), teams: teams.clone(),
                    is_pitcher: true, selected: pitcher,
                }
                ParticipantPicker {
                    prefix: "lab-batter",
                    title: label("打者", "Batter"),
                    average: label("平均打者（右打ち）・全登録選手", "Average batter (right-handed) · all rosters"),
                    data: data.clone(), leagues, teams,
                    is_pitcher: false, selected: batter,
                }
                div {
                    label { r#for: appearances_id, {label("打席数（各条件）", "Plate appearances per arm")} }
                    input { id: appearances_id, r#type: "number", min: "1", max: "{MAX_APPEARANCES}",
                        step: "1", value: appearances(), oninput: move |e| appearances.set(e.value()) }
                }
                div {
                    label { r#for: "lab-seed", {label("共通の乱数シード", "Shared random seed")} }
                    input { id: "lab-seed", inputmode: "numeric", value: seed(), oninput: move |e| seed.set(e.value()) }
                }
            }
            details { class: "lab-balance",
                summary { {label(&format!("変更後のバランス設定（{changed}件変更）"), &format!("Trial balance settings ({changed} changed)"))} }
                p { {label(
                    "変更前は管理に保存されている設定です。試合進行・疲労・三塁走者に関する設定は、この対戦条件の対象外です。",
                    "The baseline uses the settings from Management. Schedule, fatigue and runner-on-third settings are outside this matchup.",
                )} }
                BalanceFields { draft, disabled, laboratory: true }
                button { disabled: disabled || changed == 0,
                    onclick: move |_| draft.set(baseline.clone()),
                    {label("変更前の設定に戻す", "Reset to baseline")}
                }
            }
            div { class: "toolbar",
                button { id: run_id, class: "primary", disabled,
                    onclick: move |_| {
                        let data = data.clone();
                        let inputs = inputs.clone();
                        let submitted = inputs.clone();
                        outcome.set(None);
                        running.set(true);
                        spawn(async move {
                            let result = blocking(move || submitted.run(data)).await;
                            outcome.set(Some((inputs, result)));
                            running.set(false);
                        });
                    },
                    {label("比較を実行", "Run comparison")}
                }
                if running() {
                    span { id: "lab-running", role: "status", {label("対戦をシミュレーション中…", "Simulating the matchup…")} }
                }
            }
        }
        if let Some((_, result)) = result {
            match result {
                Ok(comparison) => rsx! { Results { comparison: comparison.clone() } },
                Err(error) => rsx! { ErrorPanel { message: error.clone() } },
            }
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
struct RosterFilter {
    league: u16,
    team: u16,
}

impl RosterFilter {
    fn includes(self, participant: &Participant) -> bool {
        (self.league == 0 || self.league == participant.league_id)
            && (self.team == 0 || self.team == participant.team_id)
    }
}

fn participants(data: &Laboratory, is_pitcher: bool) -> &[Participant] {
    if is_pitcher {
        data.pitchers()
    } else {
        data.batters()
    }
}

#[component]
fn ParticipantPicker(
    prefix: &'static str,
    title: String,
    average: String,
    data: Laboratory,
    leagues: Vec<Choice>,
    teams: Vec<Choice>,
    is_pitcher: bool,
    mut selected: Signal<Option<usize>>,
) -> Element {
    let mut filter = use_signal(RosterFilter::default);
    let current = filter();
    let league_id = format!("{prefix}-league");
    let team_id = format!("{prefix}-team");

    let update_data = data.clone();
    let set_filter = use_callback(move |next: RosterFilter| {
        if selected.peek().is_some_and(|index| {
            participants(&update_data, is_pitcher)
                .get(index)
                .is_none_or(|participant| !next.includes(participant))
        }) {
            selected.set(None);
        }
        filter.set(next);
    });
    let visible_participants = participants(&data, is_pitcher)
        .iter()
        .enumerate()
        .filter(|(_, participant)| current.includes(participant))
        .collect::<Vec<_>>();

    rsx! {
        fieldset { class: "lab-participant",
            legend { "{title}" }
            div { class: "lab-roster-filters",
                div {
                    label { r#for: league_id.clone(), {tr("リーグ")} }
                    select { id: league_id, value: current.league.to_string(),
                        onchange: move |event| {
                            let league = event.value().parse().unwrap_or(0);
                            if league != current.league {
                                set_filter.call(RosterFilter { league, team: 0 });
                            }
                        },
                        option { value: "0", selected: current.league == 0, {tr("全リーグ")} }
                        for league in &leagues {
                            option { key: "{league.id}", value: "{league.id}",
                                selected: current.league == league.id, "{league.name}" }
                        }
                    }
                }
                div {
                    label { r#for: team_id.clone(), {tr("チーム")} }
                    select { id: team_id, value: current.team.to_string(),
                        onchange: move |event| {
                            set_filter.call(RosterFilter {
                                team: event.value().parse().unwrap_or(0), ..current
                            });
                        },
                        option { value: "0", selected: current.team == 0, {tr("全チーム")} }
                        for team in teams.iter().filter(|team| current.league == 0 || current.league == team.league) {
                            option { key: "{team.id}", value: "{team.id}",
                                selected: current.team == team.id, "{team.name}" }
                        }
                    }
                }
            }
            label { r#for: prefix, {label("選手", "Player")} }
            select { id: prefix,
                value: selected().map_or_else(String::new, |index| index.to_string()),
                onchange: move |event| selected.set(event.value().parse().ok()),
                option { value: "", selected: selected().is_none(), "{average}" }
                for (index, participant) in &visible_participants {
                    option { key: "{index}", value: "{index}",
                        selected: selected() == Some(*index), "{participant.name}" }
                }
            }
            if visible_participants.is_empty() {
                small { role: "status", {label("条件に一致する登録選手がいません。", "No roster players match these filters.")} }
            }
        }
    }
}

#[component]
fn Results(comparison: Comparison) -> Element {
    let before = &comparison.before;
    let after = &comparison.after;
    let count = |name, a: u32, b: u32| {
        (
            name,
            a.to_string(),
            b.to_string(),
            format!("{:+}", i64::from(b) - i64::from(a)),
        )
    };
    let rate =
        |name, a: Option<f64>, b: Option<f64>, precision: usize, unit: &str, delta_unit: &str| {
            let format_value = |v: Option<f64>| {
                v.map_or_else(
                    || "—".to_owned(),
                    |value| format!("{value:.precision$}{unit}"),
                )
            };
            let delta = a.zip(b).map_or_else(
                || "—".to_owned(),
                |(a, b)| {
                    let delta = b - a;
                    let delta = if delta.abs() < 0.5 * 10f64.powi(-(precision as i32)) {
                        0.0
                    } else {
                        delta
                    };
                    format!("{delta:+.precision$}{delta_unit}")
                },
            );
            (name, format_value(a), format_value(b), delta)
        };
    let ratio = |n, d: u32| (d != 0).then(|| f64::from(n) / f64::from(d));
    let decimal = |name, n: fn(&MatchupStats) -> u32, d: fn(&MatchupStats) -> u32| {
        rate(
            name,
            ratio(n(before), d(before)),
            ratio(n(after), d(after)),
            3,
            "",
            "",
        )
    };
    let appearances = |stats: &MatchupStats| stats.appearances;
    let rows = [
        count(
            label("打席", "Plate appearances"),
            before.appearances,
            after.appearances,
        ),
        decimal(
            label("打率", "Batting average"),
            MatchupStats::hits,
            MatchupStats::at_bats,
        ),
        decimal(
            label("出塁率", "On-base percentage"),
            |s| s.hits() + s.walks + s.hit_by_pitch,
            appearances,
        ),
        decimal(
            label("長打率", "Slugging percentage"),
            MatchupStats::total_bases,
            MatchupStats::at_bats,
        ),
        count(label("安打", "Hits"), before.hits(), after.hits()),
        count(label("二塁打", "Doubles"), before.doubles, after.doubles),
        count(label("三塁打", "Triples"), before.triples, after.triples),
        count(
            label("本塁打", "Home runs"),
            before.home_runs,
            after.home_runs,
        ),
        count(
            label("三振", "Strikeouts"),
            before.strikeouts,
            after.strikeouts,
        ),
        count(label("四球", "Walks"), before.walks, after.walks),
        count(
            label("死球", "Hit by pitch"),
            before.hit_by_pitch,
            after.hit_by_pitch,
        ),
        count(label("投球数", "Pitches"), before.pitches, after.pitches),
        rate(
            label("空振り率（対スイング）", "Misses per swing"),
            ratio(before.misses * 100, before.swings),
            ratio(after.misses * 100, after.swings),
            1,
            "%",
            " pp",
        ),
        count(
            label("フェア打球数", "Fair batted balls"),
            before.fair_balls,
            after.fair_balls,
        ),
        rate(
            label("フェア打球の平均速度", "Mean fair exit velocity"),
            (before.fair_balls != 0)
                .then(|| before.exit_speed_sum * 3.6 / f64::from(before.fair_balls)),
            (after.fair_balls != 0)
                .then(|| after.exit_speed_sum * 3.6 / f64::from(after.fair_balls)),
            1,
            " km/h",
            " km/h",
        ),
        rate(
            label("フェア打球の平均角度", "Mean fair launch angle"),
            (before.fair_balls != 0)
                .then(|| before.launch_angle_sum / f64::from(before.fair_balls)),
            (after.fair_balls != 0).then(|| after.launch_angle_sum / f64::from(after.fair_balls)),
            1,
            "°",
            "°",
        ),
    ];
    rsx! {
        section { id: "lab-results", class: "panel lab-results", aria_live: "polite",
            div { class: "tactics-heading", h2 { {label("比較結果", "Comparison results")} } }
            div { class: "table-scroll",
                table {
                    thead { tr {
                        th { {label("指標", "Metric")} }
                        th { {label("変更前", "Baseline")} }
                        th { {label("変更後", "Trial")} }
                        th { {label("差（変更後 − 変更前）", "Difference (trial − baseline)")} }
                    } }
                    tbody {
                        for (name, before, after, difference) in rows {
                            tr { key: "{name}",
                                th { scope: "row", "{name}" }
                                td { "{before}" }
                                td { "{after}" }
                                td { "{difference}" }
                            }
                        }
                    }
                }
            }
        }
    }
}
