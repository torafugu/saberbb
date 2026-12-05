use super::super::locale::{bilingual, pitchout_policy_name, tr};
use super::{RuleTable, Tactic, TacticTable};
use crate::domain::resolver::fielding_physics::FielderRiskTolerance;
use crate::domain::shared::game_state::{
    ALIGNMENT_BASE_DEPTH_M, ALIGNMENT_DEEP_DEPTH_M, ALIGNMENT_PULL_SHADE_DEG,
    CENTER_FIELD_DEPTH_DELTAS_M, INFIELD_SHIFT_ANGLE_DEG,
};
use crate::domain::strategy::pitching_strategy::pitchout::PitchoutPolicy;
use dioxus::prelude::*;

#[component]
pub(super) fn Defense() -> Element {
    let [shallow, shallower] = CENTER_FIELD_DEPTH_DELTAS_M.map(i8::abs);
    let formations = vec![
        (
            "一塁走者を押さえる",
            tr("一塁に走者がいて二塁が空いていると、一塁手は一塁ベースの近くに寄ります。一塁手と二塁手の間が広がります。"),
        ),
        (
            "二遊間を二塁寄りに",
            bilingual(
                format!(
                    "二塁手と遊撃手を、通常の深さのまま二塁方向へ各{INFIELD_SHIFT_ANGLE_DEG}°寄せます。"
                ),
                format!(
                    "Shifts the second baseman and shortstop {INFIELD_SHIFT_ANGLE_DEG}° each toward second base at their usual depth."
                ),
            ),
        ),
        (
            "打者に応じて外野を後退",
            bilingual(
                format!(
                    "外野全体を標準配置から{ALIGNMENT_BASE_DEPTH_M} m後退させ、深い打球の割合が高い打者には{ALIGNMENT_DEEP_DEPTH_M} m後退させます。"
                ),
                format!(
                    "Moves all outfielders {ALIGNMENT_BASE_DEPTH_M} m deeper than standard, or {ALIGNMENT_DEEP_DEPTH_M} m deeper against hitters who hit a high share of deep balls."
                ),
            ),
        ),
        (
            "外野を引っ張り方向に",
            bilingual(
                format!(
                    "引っ張り傾向の強い打者に対し、中堅手を打者の引っ張り方向へ{ALIGNMENT_PULL_SHADE_DEG}°寄せて比較します。"
                ),
                format!(
                    "Tests shading the center fielder {ALIGNMENT_PULL_SHADE_DEG}° toward the pull side against strong pull hitters."
                ),
            ),
        ),
        (
            "打者に応じて中堅手を前進",
            bilingual(
                format!(
                    "対象打者に対し、中堅手だけを基準の守備位置から{shallow} mまたは{shallower} m前進させて比較します。"
                ),
                format!(
                    "Against selected hitters, tests moving only the center fielder {shallow} m or {shallower} m in from the baseline alignment."
                ),
            ),
        ),
    ];
    let throws = vec![
        (
            "牽制球",
            tr(
                "リードが大きいほど投手が牽制しやすくなります。帰塁した走者は次の数球でリードを縮めます。牽制アウトや悪送球が起こることがあり、疲労は1回につき通常の投球0.25球分です。",
            ),
        ),
        (
            "ウエスト",
            tr(
                "打者から離れる側へ外します。狙いどおりなら捕手は早く送球に移れ、打者が見送ればボールになります。",
            ),
        ),
        (
            "内野ゴロの送球と併殺",
            tr(
                "塁状況と捕球位置に応じて送球先を決めます。2アウト未満で一塁に走者がいる場合は、送球・ベースカバーと走者の到達時間を比較して併殺やフォースアウトを狙います。",
            ),
        ),
        (
            "ライナー捕球後の帰塁アウト",
            tr(
                "内野ライナーを捕球した後、飛び出した走者の帰塁時間と、送球やベースカバーにかかる時間を比較し、アウトを取れる塁を狙います。",
            ),
        ),
        (
            "外野からの返球と中継",
            tr("走者の位置と打球の深さなどに応じて、返球先と中継の要否を決めます。"),
        ),
    ];

    rsx! {
        RuleTable {
            title: "監督レベルの守備配置",
            column_labels: ["配置", "内容"],
            note: "通常試合では一塁走者を押さえる配置を自動で使います。ほかの配置は比較実験で試せます。",
            rows: formations,
        }
        TacticTable {
            title: "監督の走塁警戒方針",
            note: "捕手は走者の走速・リード・スタート反応とカウントから盗塁の気配を読みます。投手有利や五分のカウントでウエストを選びやすく、3ボールではウエストしません。",
            rows: PitchoutPolicy::ALL.into_iter().map(pitchout_policy).collect::<Vec<_>>(),
        }
        TacticTable {
            title: "選手レベルの捕球判断",
            note: "ノーバウンドで捕球するには、野手が打球に先回りできる時間に一定の余裕が必要です。試合開始時は守備側の全野手にバランス型が適用されます。",
            rows: [
                FielderRiskTolerance::Aggressive,
                FielderRiskTolerance::Balanced,
                FielderRiskTolerance::Conservative,
            ].into_iter().map(catch_tactic).collect::<Vec<_>>(),
        }
        RuleTable {
            title: "選手レベルの送球判断",
            column_labels: ["場面", "内容"],
            rows: throws,
        }
    }
}

fn catch_tactic(risk: FielderRiskTolerance) -> Tactic {
    use FielderRiskTolerance::*;
    let (name, description) = match risk {
        Aggressive => (
            "積極型",
            "到達に余裕がない打球もノーバウンド捕球を試みます。必要な余裕は{margin}秒です。",
        ),
        Balanced => (
            "バランス型",
            "ノーバウンド捕球に{margin}秒以上の余裕を求めます。",
        ),
        Conservative => (
            "慎重型",
            "ノーバウンド捕球に{margin}秒以上の余裕を求め、余裕が足りなければバウンド後の捕球点を探します。",
        ),
    };
    let mut tactic = Tactic::new(risk, name, description);
    tactic.description = tactic
        .description
        .replace("{margin}", &format!("{:.3}", risk.required_margin_sec()));
    tactic
}

fn pitchout_policy(policy: PitchoutPolicy) -> Tactic {
    let description = match policy {
        PitchoutPolicy::Off => "盗塁警戒のために意図的に外す球を指示しません。",
        PitchoutPolicy::Balanced => "走者とカウントが揃った場面でウエストを検討します。",
        PitchoutPolicy::Aggressive => "同じ場面で、標準より高い確率でウエストを指示します。",
    };
    Tactic::new(policy, pitchout_policy_name(policy), description)
}
