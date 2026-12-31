use super::locale::{extra_base_tendency_name, steal_policy_name, tr};
use crate::domain::shared::{
    batting_personnel::{BatterCharacter, ManagerBattingPolicy},
    player::{CatcherCallingStyle, PitcherCharacter},
};
use crate::domain::strategy::{
    baserunning_strategy::{ExtraBaseTendency, ManagerStealPolicy},
    pitching_strategy::PitchingStrategy,
};
use dioxus::prelude::*;
use strum::IntoEnumIterator;

mod defense;
mod usage;
pub(super) mod roles;

#[derive(Clone, Copy, PartialEq, Eq)]
enum TacticsTab {
    Batting,
    Pitching,
    Defense,
    Baserunning,
    PlayerUsage,
}

#[component]
pub(super) fn Tactics() -> Element {
    use TacticsTab::*;
    let mut tab = use_signal(|| Batting);
    let tabs = [
        (Batting, "tactics-batting", "打撃"),
        (Pitching, "tactics-pitching", "投球"),
        (Defense, "tactics-defense", "守備"),
        (Baserunning, "tactics-baserunning", "走塁"),
        (PlayerUsage, "tactics-player-usage", "選手起用"),
    ];
    rsx! {
        div { class: "tabs", role: "group", aria_label: tr("戦術の種別"),
            for (choice, id, label) in tabs {
                button {
                    id: id.to_owned(),
                    class: if tab() == choice { "active" } else { "" },
                    aria_pressed: tab() == choice,
                    onclick: move |_| tab.set(choice),
                    {tr(label)}
                }
            }
        }
        match tab() {
            PlayerUsage => rsx! { usage::PlayerUsage {} },
            Pitching => rsx! {
                TacticTable {
                    title: "監督レベルの投球方針",
                    note: "走者・アウト数や投手・打者の能力に応じて、試合中に方針が選ばれます。",
                    rows: PitchingStrategy::ALL.into_iter().map(pitching_strategy).collect::<Vec<_>>(),
                }
                TacticTable {
                    title: "選手レベルの投球傾向（投手）",
                    note: "重みは配球候補の評価に使われます。カウントなどに応じて配球の選好が変わります。",
                    weight_labels: Some(["四球回避", "強い打球の回避", "球種の多様性"]),
                    rows: PitcherCharacter::iter().map(pitcher_character).collect::<Vec<_>>(),
                }
                TacticTable {
                    title: "選手レベルの配球傾向（捕手）",
                    rows: CatcherCallingStyle::iter().map(catcher_style).collect::<Vec<_>>(),
                }
            },
            Batting => rsx! {
                TacticTable {
                    title: "監督レベルの打撃方針",
                    rows: ManagerBattingPolicy::iter().map(batting_policy).collect::<Vec<_>>(),
                }
                TacticTable {
                    title: "選手レベルの打撃傾向",
                    note: "基礎の重みに、カウント・アウト数・走者に応じた補正が加わります。",
                    weight_labels: Some(["コンタクト優先度", "ライナー優先度", "状況への適応度"]),
                    rows: BatterCharacter::iter().map(batter_character).collect::<Vec<_>>(),
                }
            },
            Defense => rsx! { defense::Defense {} },
            Baserunning => rsx! {
                TacticTable {
                    title: "監督の盗塁方針",
                    note: "アウト数と塁状況に応じて、二盗・三盗・重盗の得点期待値を比較します。走者の走速・リード・スタート反応と、投手のクイック・捕手の送球から成功の見込みを求めます。二塁ではリードを大きく取り、左投手に対して二盗する一塁走者はリードを短く取ります。",
                    rows: ManagerStealPolicy::ALL.into_iter().map(steal_policy).collect::<Vec<_>>(),
                }
                TacticTable {
                    title: "監督の追加進塁方針",
                    note: "外野への安打で一塁から三塁、二塁から本塁などを狙うとき、走者の到達見込みを外野からの返球と比較します。",
                    rows: ExtraBaseTendency::ALL.into_iter().map(extra_base_tendency).collect::<Vec<_>>(),
                }
                TacticTable {
                    title: "選手の追加進塁傾向",
                    note: "選手の傾向は監督の方針と組み合わさり、進塁に必要な時間の余裕を変えます。",
                    rows: ExtraBaseTendency::ALL.into_iter().map(extra_base_tendency).collect::<Vec<_>>(),
                }
                RuleTable {
                    title: "ヒットエンドラン",
                    column_labels: ["場面", "内容"],
                    rows: [
                        ("ヒットエンドランを適宜使う", "一塁走者のみで二死未満のとき、1–0・1–1・2–0・2–1で打者のミート能力に応じて指示します。"),
                        ("ヒットエンドラン", "走者は投球とともにスタートし、打者は当てにいきます。空振りや見送りで捕手が捕れば二盗の判定になり、捕球された打球では帰塁が必要です。"),
                    ].into_iter().map(|(name, description)| (name, tr(description))).collect::<Vec<_>>(),
                }
                RuleTable {
                    title: "盗塁の種類",
                    column_labels: ["場面", "内容"],
                    rows: [
                        ("二盗", "二塁が空いているとき、一塁走者が二塁を狙います。"),
                        ("三盗", "三塁が空いているとき、二塁走者が三塁を狙います。"),
                        ("一・二塁の重盗", "二塁走者が三塁へ、一塁走者が二塁へ同じ投球でスタートします。"),
                        ("一・三塁の重盗", "一塁走者が二塁へスタートし、三塁走者は捕手の送球動作に合わせて本塁を狙います。"),
                    ].into_iter().map(|(label, description)| (label, tr(description))).collect::<Vec<_>>(),
                }
            },
        }
    }
}

#[derive(Clone, PartialEq)]
struct Tactic {
    code: String,
    name: &'static str,
    description: String,
    weights: Option<[f64; 3]>,
}

impl Tactic {
    fn new(code: impl std::fmt::Debug, name: &'static str, description: &'static str) -> Self {
        Self {
            code: format!("{code:?}"),
            name,
            description: tr(description),
            weights: None,
        }
    }
}

#[component]
fn TacticTable(
    title: &'static str,
    rows: Vec<Tactic>,
    #[props(optional)] note: Option<&'static str>,
    #[props(optional)] weight_labels: Option<[&'static str; 3]>,
) -> Element {
    rsx! {
        section { class: "panel",
            div { class: "tactics-heading",
                h2 { {tr(title)} }
                if let Some(note) = note {
                    p { {tr(note)} }
                }
            }
            div { class: "table-scroll",
                table { class: "tactics-table", aria_label: tr(title),
                    thead {
                        tr {
                            th { scope: "col", {tr("設定")} }
                            th { scope: "col", {tr("内容")} }
                            if let Some(labels) = weight_labels {
                                for label in labels {
                                    th { class: "tactics-weight", scope: "col", {tr(label)} }
                                }
                            }
                        }
                    }
                    tbody {
                        for row in &rows {
                            tr { key: "{row.code}",
                                th { scope: "row",
                                    {tr(row.name)}
                                    code { "{row.code}" }
                                }
                                td { "{row.description}" }
                                if let Some(weights) = row.weights {
                                    for weight in weights {
                                        td { class: "tactics-weight", "{weight:.2}" }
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

#[component]
fn RuleTable(
    title: &'static str,
    column_labels: [&'static str; 2],
    rows: Vec<(&'static str, String)>,
    #[props(optional)] note: Option<&'static str>,
) -> Element {
    rsx! {
        section { class: "panel",
            div { class: "tactics-heading",
                h2 { {tr(title)} }
                if let Some(note) = note {
                    p { {tr(note)} }
                }
            }
            div { class: "table-scroll",
                table { class: "tactics-table", aria_label: tr(title),
                    thead {
                        tr {
                            for label in column_labels {
                                th { scope: "col", {tr(label)} }
                            }
                        }
                    }
                    tbody {
                        for (label, description) in &rows {
                            tr { key: "{label}",
                                th { scope: "row", {tr(label)} }
                                td { "{description}" }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn batting_policy(policy: ManagerBattingPolicy) -> Tactic {
    use ManagerBattingPolicy::*;
    let (name, description) = match policy {
        LetBatterDecide => (
            "打者に任せる",
            "打者がその場の傾向に沿ってコンタクトかライナーを選びます。",
        ),
        PutBallInPlay => (
            "コンタクト優先",
            "打者の傾向にかかわらず、まずバットに当てることを優先します。",
        ),
        SeekLineDrive => (
            "ライナー狙い",
            "打者の傾向にかかわらず、ライナー性の打球を狙います。",
        ),
        Situational => (
            "状況に応じて指示",
            "2ストライクか、2アウト未満で三塁に走者がいればコンタクトを優先します。それ以外では、2ボール以上で0ストライクか、2アウトで得点圏に走者がいればライナーを狙います。ほかの場面では打者に任せます。",
        ),
    };
    Tactic::new(policy, name, description)
}

fn batter_character(character: BatterCharacter) -> Tactic {
    use BatterCharacter::*;
    let (name, description) = match character {
        ContactOriented => ("コンタクト型", "バットに当てることを優先する打者です。"),
        LineDriveOriented => ("ライナー型", "ライナー性の打球を優先する打者です。"),
        Adaptive => (
            "状況対応型",
            "カウントや走者に応じて打撃の狙いを大きく変えます。",
        ),
        Balanced => ("バランス型", "コンタクトとライナーの基礎の重みが同じです。"),
    };
    let tendencies = character.tendencies();
    Tactic {
        weights: Some([
            tendencies.contact_priority,
            tendencies.line_drive_priority,
            tendencies.adaptability,
        ]),
        ..Tactic::new(character, name, description)
    }
}

fn pitching_strategy(strategy: PitchingStrategy) -> Tactic {
    use PitchingStrategy::*;
    let (name, description) = match strategy {
        AttackZone => (
            "ゾーンで勝負",
            "制球しやすい球種を使い、四球のリスクを抑えます。",
        ),
        HuntStrikeout => (
            "三振狙い",
            "空振りを取りやすい球種とゾーンの際を重視します。",
        ),
        InduceGroundBall => (
            "ゴロを打たせる",
            "低めを使い、ゴロを打たせやすい球種を優先します。",
        ),
        AvoidExtraBases => (
            "長打を防ぐ",
            "強い打球につながりにくい球種やコースを重視します。",
        ),
        PitchAround => (
            "慎重に攻める",
            "強い打球を避けるため、ゾーンを外す球も候補として重視します。",
        ),
    };
    Tactic::new(strategy, name, description)
}

fn pitcher_character(character: PitcherCharacter) -> Tactic {
    use PitcherCharacter::*;
    let (name, description) = match character {
        Aggressive => (
            "積極型",
            "四球を避ける意識が強く、得意球と高低の変化を重視します。",
        ),
        Cautious => (
            "慎重型",
            "強い打球を避ける意識が強く、得意球と内外角の変化を重視します。",
        ),
        Flexible => (
            "柔軟型",
            "球種を織り交ぜ、前の球のコースに応じて配球を変えます。",
        ),
        Balanced => (
            "バランス型",
            "四球と強い打球を同程度に警戒し、球速差を使います。",
        ),
    };
    let tendencies = character.tendencies();
    Tactic {
        weights: Some([
            tendencies.walk_aversion,
            tendencies.hard_contact_aversion,
            tendencies.pitch_variety,
        ]),
        ..Tactic::new(character, name, description)
    }
}

fn catcher_style(style: CatcherCallingStyle) -> Tactic {
    use CatcherCallingStyle::*;
    let (name, description) = match style {
        Balanced => (
            "バランス型",
            "ゾーンの際を使い、球種と球速を適度に変えます。",
        ),
        Aggressive => (
            "積極型",
            "ストライクを取りやすいコースで投手の得意球を使い、高低を変えます。",
        ),
        Cautious => ("慎重型", "ゾーンの際を重視し、球種と内外角を変えます。"),
        Adaptive => (
            "状況対応型",
            "球種を織り交ぜ、前の球に応じて高低・内外角・球速の変化を使い分けます。",
        ),
    };
    Tactic::new(style, name, description)
}

fn steal_policy(policy: ManagerStealPolicy) -> Tactic {
    let description = match policy {
        ManagerStealPolicy::Hold => "盗塁を仕掛けません。",
        ManagerStealPolicy::Conservative => {
            "有利な場面をより厳しく選び、際どい場面では企図を控えます。"
        }
        ManagerStealPolicy::Balanced => {
            "損益分岐点を基準に、成功の見込みが高いほど仕掛けやすくなります。"
        }
        ManagerStealPolicy::Aggressive => {
            "僅差の見込みでも走者に任せ、十分に有利なときは盗塁を促します。"
        }
    };
    Tactic::new(policy, steal_policy_name(policy), description)
}

fn extra_base_tendency(tendency: ExtraBaseTendency) -> Tactic {
    let description = match tendency {
        ExtraBaseTendency::Conservative => "返球より先に着ける余裕を多く求めます。",
        ExtraBaseTendency::Balanced => "標準の余裕で追加進塁を判断します。",
        ExtraBaseTendency::Aggressive => "返球と走者の到達が僅差でも追加進塁を狙います。",
    };
    Tactic::new(tendency, extra_base_tendency_name(tendency), description)
}
