use super::super::locale::{bilingual, lineup_strategy_name, tr};
use super::{RuleTable, Tactic, TacticTable};
use crate::domain::shared::{pitcher_fatigue::PitcherFatigue, player::Position};
use crate::domain::strategy::{
    pitching_usage::{MAX_ROTATION_SIZE, RELIEF_FATIGUE_THRESHOLD},
    position_player_usage::{
        DEFENSIVE_CHANGE_FIRST_INNING, DEFENSIVE_CHANGE_MIN_FATIGUE,
        DEFENSIVE_CHANGE_MIN_FATIGUE_DROP, DEFENSIVE_CHANGE_MIN_GAIN, ManagerLineupStrategy,
        PINCH_HIT_FIRST_INNING, PINCH_HIT_MAX_FATIGUE, PINCH_HIT_MAX_RUN_DIFFERENCE,
        PINCH_HIT_MIN_GAIN, REPLACEMENT_MAX_FATIGUE,
    },
};
use dioxus::prelude::*;

#[component]
pub(in crate::adapters::gui) fn PlayerUsage() -> Element {
    let enabled = use_signal(|| false);
    let standard_pitches = PitcherFatigue::reference_pitches(0.0);
    let relief_percent = RELIEF_FATIGUE_THRESHOLD * 100.0;
    let pitching = vec![
        (
            "先発ローテーション",
            bilingual(
                format!(
                    "基準球数が{standard_pitches:.0}球以上なら投球能力、それ未満ならスタミナを基に初期評価を決めます。今季の失点と奪ったアウト数を加味し、上位から最大{MAX_ROTATION_SIZE}人を選びます。投球能力は主力球の球威、制球、球種間の球速・変化の差で評価します。"
                ),
                format!(
                    "Uses pitching ability for the initial rating when the reference pitch count is at least {standard_pitches:.0}, and stamina below that. Updates the ranking with season-to-date runs allowed and outs recorded, then selects up to {MAX_ROTATION_SIZE} starters. Pitching ability combines primary-pitch quality, command, and differences in speed and movement across pitches."
                ),
            ),
        ),
        (
            "当日の先発",
            tr("ローテーションの中で、試合前の疲労度が最も低い投手が先発します。"),
        ),
        (
            "疲労度の計算",
            bilingual(
                format!(
                    "登板前の残存負荷に当日の投球数を足し、スタミナに応じた基準球数で割ります。標準のスタミナでは{standard_pitches:.0}球が基準です。過去の負荷は登板からの日数とスタミナに応じて減ります。"
                ),
                format!(
                    "Adds the pitches thrown today to the remaining workload from earlier appearances, then divides by the pitcher's stamina-based reference pitch count. Average stamina gives a reference of {standard_pitches:.0} pitches. Earlier workloads decay with days elapsed and stamina."
                ),
            ),
        ),
        (
            "継投",
            bilingual(
                format!(
                    "疲労度が{relief_percent:.0}％以上になると、打席の間に交代を検討します。ローテーション外の未登板投手で疲労度が{relief_percent:.0}％未満の候補から、投球能力が最も高い投手を選びます。同評価なら疲労度が低い投手を優先し、候補がいなければ続投します。"
                ),
                format!(
                    "Checks for a change between plate appearances once fatigue reaches {relief_percent:.0}%. Among unused pitchers outside the rotation whose fatigue is below {relief_percent:.0}%, picks the highest ability rating and uses lower fatigue as the tiebreaker. The current pitcher stays in if no one qualifies."
                ),
            ),
        ),
    ];
    let batting = vec![
        (
            "先発野手",
            tr(
                "登録守備位置ごとに、打撃・守備能力、試合前の疲労、直近の出塁率と長打率を評価します。監督の方針で各要素の重みが変わります。",
            ),
        ),
        (
            "指名打者と打順",
            tr(
                "DHは先発守備に選ばれなかった打撃能力を持つ野手から、打撃・疲労・直近成績で選びます。打順は先発打者をスイング速度の高い順に並べます。",
            ),
        ),
        (
            "守備交代",
            bilingual(
                format!(
                    "{DEFENSIVE_CHANGE_FIRST_INNING}回以降の守備開始時に、疲労度{DEFENSIVE_CHANGE_MIN_FATIGUE:.2}以上の野手を確認します。同じ守備位置の未出場選手が、疲労度{REPLACEMENT_MAX_FATIGUE:.2}未満で、交代対象より{DEFENSIVE_CHANGE_MIN_FATIGUE_DROP:.2}を超えて疲労が少なく、打撃・守備・疲労を含む評価が{DEFENSIVE_CHANGE_MIN_GAIN:.2}を超えて高い場合に交代します。"
                ),
                format!(
                    "At the start of each defensive half from inning {DEFENSIVE_CHANGE_FIRST_INNING}, checks fielders with fatigue of at least {DEFENSIVE_CHANGE_MIN_FATIGUE:.2}. A replacement must be unused at the same registered position, have fatigue below {REPLACEMENT_MAX_FATIGUE:.2} and more than {DEFENSIVE_CHANGE_MIN_FATIGUE_DROP:.2} lower, and score more than {DEFENSIVE_CHANGE_MIN_GAIN:.2} higher on the batting, fielding, and fatigue evaluation."
                ),
            ),
        ),
        (
            "代打",
            bilingual(
                format!(
                    "{PINCH_HIT_FIRST_INNING}回以降で点差が{PINCH_HIT_MAX_RUN_DIFFERENCE}点以内の打席前に検討します。未出場で疲労度{PINCH_HIT_MAX_FATIGUE:.2}未満、かつ疲労を加味した打撃評価が、打席予定の打者より{PINCH_HIT_MIN_GAIN:.2}を超えて高い選手が候補です。代打が元の守備位置を守れる場合とDHの場合はそのまま出場を続けます。それ以外は守備要員を別に確保します。"
                ),
                format!(
                    "Considers a pinch hitter before a plate appearance from inning {PINCH_HIT_FIRST_INNING} with a score difference of at most {PINCH_HIT_MAX_RUN_DIFFERENCE} runs. Candidates must be unused, have fatigue below {PINCH_HIT_MAX_FATIGUE:.2}, and have a fatigue-adjusted batting score more than {PINCH_HIT_MIN_GAIN:.2} above the scheduled hitter's. A pinch hitter who can fill the original role stays in the game, including at DH. Otherwise a separate defender is required."
                ),
            ),
        ),
    ];
    rsx! {
        super::roles::Roles { enabled }
        if !enabled() {
            RuleTable { title: "投手の起用基準", column_labels: ["場面", "起用の基準"], rows: pitching }
        }
        RuleTable {
            title: "打者・野手の起用基準",
            column_labels: ["場面", "起用の基準"],
            note: "野手の疲労度は過去の試合からの残存負荷と、当日の守備・走塁・打撃の負荷の合計です。",
            rows: batting,
        }
        TacticTable {
            title: "監督の先発起用方針",
            note: "数値は守備能力の重みです。打撃能力には残りの重みを使い、疲労と直近成績を別に加味します。",
            weight_labels: Some(["1B / 3B / LF / RF", "2B / SS / CF", "C"]),
            rows: ManagerLineupStrategy::ALL.into_iter().map(lineup_strategy).collect::<Vec<_>>(),
        }
        p { class:"muted", {bilingual(
            "野手の不振は直近50打席を目安に、直近14日間の成績も加味します。評価に必要な打席数と通常の入れ替え間隔は、打撃重視20打席・7日、コンディション重視24打席・9日、バランス型30打席・10日、守備重視36打席・12日です。成績で抹消した野手の減点は21日ごとに半減します。昇格後10日間は、打席に立った試合が2試合に達するまで起用を優先します。負傷・守備位置の不足・空き枠の補充は間隔の対象外です。負傷で出場できない日が残り7日以上（コンディション重視は5日以上）なら、同じ守備区分の代役を探します。".into(),
            "Managers consider roughly 50 PA and recent 14-day form. Minimum PA and days between elective swaps are 20/7 for batting first, 24/9 for condition first, 30/10 for balanced and 36/12 for defense first. After a performance demotion the batting penalty halves every 21 days. Newly promoted hitters get priority for two games with a PA in their first ten days. Injuries, missing positions and vacancies bypass the interval. Managers seek a same-group replacement with at least seven days unavailable (five for condition first).".into()
        )} }
    }
}

fn lineup_strategy(strategy: ManagerLineupStrategy) -> Tactic {
    use ManagerLineupStrategy::*;
    let description = match strategy {
        Balanced => {
            "守備位置ごとの標準の重みを使います。監督が未配置のチームもこの方針を使います。"
        }
        BattingFirst => "守備位置ごとの標準から、重みを打撃寄りに調整します。",
        DefenseFirst => "守備位置ごとの標準から、重みを守備寄りに調整します。",
        ConditionFirst => {
            "能力の重みは標準で、疲労と直近の打撃成績をより重く見ます。DHにも適用します。"
        }
    };
    Tactic {
        // One representative position from each group shown in the column headers.
        weights: Some(
            [Position::FB, Position::SB, Position::C].map(|p| strategy.defensive_weight(p)),
        ),
        ..Tactic::new(strategy, lineup_strategy_name(strategy), description)
    }
}
