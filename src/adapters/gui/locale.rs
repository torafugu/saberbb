use crate::I18nManager;
use crate::domain::strategy::baserunning_strategy::ExtraBaseTendency;
use dioxus::prelude::*;
use crate::domain::strategy::position_player_usage::ManagerLineupStrategy;
use crate::domain::strategy::baserunning_strategy::ManagerStealPolicy;
use crate::domain::strategy::pitching_strategy::pitchout::PitchoutPolicy;

pub(super) fn pitchout_policy_name(policy: PitchoutPolicy) -> &'static str {
    match policy {
        PitchoutPolicy::Off => "ウエストなし",
        PitchoutPolicy::Balanced => "標準",
        PitchoutPolicy::Aggressive => "積極",
    }
}

pub(super) fn extra_base_tendency_name(tendency: ExtraBaseTendency) -> &'static str {
    match tendency {
        ExtraBaseTendency::Conservative => "慎重型",
        ExtraBaseTendency::Balanced => "バランス型",
        ExtraBaseTendency::Aggressive => "積極型",
    }
}

pub(super) fn steal_policy_name(policy: ManagerStealPolicy) -> &'static str {
    match policy {
        ManagerStealPolicy::Hold => "盗塁禁止",
        ManagerStealPolicy::Conservative => "慎重",
        ManagerStealPolicy::Balanced => "標準",
        ManagerStealPolicy::Aggressive => "積極",
    }
}


pub(super) fn lineup_strategy_name(strategy: ManagerLineupStrategy) -> &'static str {
    match strategy {
        ManagerLineupStrategy::Balanced => "標準",
        ManagerLineupStrategy::BattingFirst => "打撃重視",
        ManagerLineupStrategy::DefenseFirst => "守備重視",
        ManagerLineupStrategy::ConditionFirst => "コンディション重視",
    }
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Language { Japanese, English }
impl Language {
    pub fn code(self)->&'static str {if self==Self::Japanese {"ja-JP"}else{"en-US"}}
    pub fn current()->Self {if I18nManager::global().is_japanese(){Self::Japanese}else{Self::English}}
}
pub fn language()->Language {
    try_consume_context::<Signal<Language>>().map(|s|*s.read()).unwrap_or_else(Language::current)
}
pub fn bilingual(ja:String,en:String)->String {if language()==Language::Japanese{ja}else{en}}
pub(super) fn weather_label(weather: crate::domain::shared::game::Weather) -> String {
    use crate::domain::shared::game::Weather;
    tr(match weather {
        Weather::Sunny => "晴れ",
        Weather::Cloudy => "曇り",
        Weather::Rain => "雨天中止",
        Weather::Indoor => "ドーム",
    })
}

pub fn tr(source:&str)->String { translate(source,language()) }
pub fn translate(source:&str,language:Language)->String {
    if language==Language::Japanese{return source.into();}
    let translated=match source {
        "一軍復帰見込み"=>"Estimated first-team return",
        "入退団"=>"Roster turnover", "入団"=>"Arrivals", "退団"=>"Departures",
        "新人入団"=>"Rookie signing", "戦力外"=>"Released", "現役引退"=>"Retirement",
        "負傷引退"=>"Injury retirement",
        "重症・長期離脱"=>"Severe (long-term)",
        "年度"=>"Year", "チーム名"=>"Team",
        "抹消選手"=>"Deregistered players",
        "登録選手"=>"Registered players",
        "公示"=>"Transactions", "公示日"=>"Date", "区分"=>"Type",
        "シーズンなし"=>"No seasons", "すべて"=>"All", "出場選手登録"=>"Registered", "登録抹消"=>"Deregistered",
        "入れ替え理由"=>"Reason", "守備位置の補充"=>"Position coverage", "空き枠の補充"=>"Vacancy",
        "手動操作"=>"Manual", "負傷による入れ替え"=>"Injury", "成績による入れ替え"=>"Performance",
        "疲労による入れ替え"=>"Fatigue", "公示を読み込み中…"=>"Loading transactions…",
        "該当する公示はありません。"=>"No matching transactions.",
        "選手の能力"=>"Player abilities", "成長記録"=>"Growth history", "今シーズンの成績"=>"This season", "通算成績"=>"Career",
        "QS率"=>"QS%", "無四球"=>"No-walk CG", "交代完了"=>"GF", "投球データ"=>"Pitch data",
        "球速(km/h)"=>"Speed (km/h)", "最高"=>"Max", "平均"=>"Avg", "投球割合"=>"Pitch mix",
        "全体"=>"Overall", "対左"=>"vs L", "対右"=>"vs R", "奪三振内訳"=>"K share", "空振り率"=>"SwStr%",
        "打者成績"=>"Batting", "打球方向データ"=>"Spray chart", "得点圏成績"=>"With runners in scoring position",
        "得点圏"=>"RISP", "対左投手・対右投手"=>"By pitcher handedness", "合計"=>"Total",
        "対左投手"=>"vs LHP", "対右投手"=>"vs RHP", "打数 - 安打"=>"AB - H",
        "25%以上"=>"25% or higher", "15%未満"=>"Below 15%",
        "ゾーン別データ"=>"By zone", "対左打者"=>"vs LHB", "対右打者"=>"vs RHB",
        "被打数 - 被安打"=>"AB - H",
        ".300以上"=>".300 or higher", ".200未満"=>"Below .200",
        "身長"=>"Height", "体重"=>"Weight", "投"=>"Throws", "打"=>"Bats",
        "交代要員なし"=>"No eligible replacement",
        "試合に必要な選手を一軍に登録してください"=>"Register players for the following positions before playing",
        "ベンチ入り"=>"Game roster", "自動選出に戻す"=>"Reset to recommended roster",
        "疲労" | "疲労度"=>"Fatigue", "出場不可"=>"Unavailable", "手動進行に必要な守備位置"=>"Required positions for manual play",
        "手動進行はチェックした選手で開始します。自動進行は能力・実績・疲労度から選び直します。投手は疲労度を優先します。"=>"Manual play uses the checked players. Auto play selects by ability, results and fatigue, prioritizing rested pitchers.",
        "本職"=>"Primary", "登録"=>"Roster", "一軍"=>"First team", "二軍"=>"Farm team",
        "一軍へ"=>"Promote", "二軍へ"=>"Demote", "再登録可能日"=>"Eligible from",
        "一軍の登録枠が満員です"=>"First team is full",
        "右"=>"R", "左"=>"L", "調子"=>"Form", "怪我"=>"Injury", "備考"=>"Notes",
        "普通 → 好調"=>"Neutral → Hot", "好調 → 普通"=>"Hot → Neutral",
        "普通 → 不調"=>"Neutral → Cold", "不調 → 普通"=>"Cold → Neutral",
        "肩"=>"Shoulder", "肘"=>"Elbow", "手首・手"=>"Wrist/hand", "背中・腰"=>"Back",
        "膝"=>"Knee", "ハムストリング"=>"Hamstring", "足首・足"=>"Ankle/foot",
        "軽症"=>"Mild", "中等症"=>"Moderate", "重症"=>"Severe", "回復予定"=>"Expected recovery",
        "表"=>"Top", "裏"=>"Bottom", "件"=>"rows", "一塁"=>"First base", "二塁"=>"Second base", "三塁"=>"Third base", "監督"=>"Manager",
        "試合結果"=>"Games", "順位表"=>"Standings", "打撃成績"=>"Batting", "投手成績"=>"Pitching",
        "守備成績"=>"Fielding", "全守備位置"=>"All fielding positions", "守備成績を読み込み中…"=>"Loading fielding statistics…",
        "戦術" => "Tactics",
        "監督室" => "Manager's office",
        "スタメン打順" => "Starting batting order",
        "投手起用" => "Pitcher usage",
        "野手起用" => "Position-player usage",
        "自動設定" => "Auto-fill",
        "設定を読み込み中…" => "Loading settings…",
        "控え選手の優先順位" => "Bench priorities",
        "代打（左打ち）" => "Left-handed pinch hitters",
        "代打（右打ち）" => "Right-handed pinch hitters",
        "守備固め（捕手）" => "Defensive replacements (catcher)",
        "守備固め（内野手）" => "Defensive replacements (infield)",
        "守備固め（外野手）" => "Defensive replacements (outfield)",
        "今季の一軍成績" => "First-team stats this season",
        "二軍成績" => "Farm stats",
        "投手の役割別起用は戦術の「選手起用」で有効にできます。" => "Pitching roles can be enabled under Tactics and Player usage.",
        "一軍・二軍の入れ替え" => "Roster moves",
        "補欠（谷間の先発）" => "Spot starters",
        "未指定" => "Unassigned",
        "並べ替え" => "Reorder",
        "上へ" => "Move up",
        "下へ" => "Move down",
        "保存" => "Save",
        "設定を保存しました" => "Settings saved",
        "デフォルトに戻す" => "Restore defaults",
        "先発は登録順に回します。順番の投手が出場できないか、前回先発から中4日未満の場合は補欠を上から確認します。" => "The rotation follows the listed order. If the next starter is unavailable or has had fewer than four full days off since starting, spot starters are considered in order.",
        "選手を指定しない枠や指定選手が欠場する枠には、守備位置に合う選手を自動で起用します。" => "Eligible players are picked automatically for unassigned positions and unavailable starters.",
        "候補リストで選手名を右クリックすると、選手の詳細情報が別ウィンドウに表示されます。" => "Right-click a player in the list to open their details in a separate window.",
        "ゲームモード" => "Game mode",
        "管理者モード" => "Administrator mode",
        "監督モード" => "Manager mode",
        "実験室" => "Laboratory",
        "戦術の種別" => "Tactic type",
        "バランス設定" => "Balance Settings",
        "管理処理の種別" => "Management task type",
        "打撃" => "Batting",
        "投球" => "Pitching",
        "走塁" => "Baserunning",
        "守備" => "Defense",
        "配置" => "Alignment",
        "走塁警戒" => "Runner awareness",
        "監督の走塁警戒方針" => "Manager runner awareness policies",
        "捕手は走者の走速・リード・スタート反応とカウントから盗塁の気配を読みます。投手有利や五分のカウントでウエストを選びやすく、3ボールではウエストしません。" => "The catcher reads the count and the runner’s speed, lead, and reaction. Pitchouts are more likely in pitcher-friendly or even counts and are skipped with three balls.",
        "ウエストなし" => "No pitchouts",
        "盗塁警戒のために意図的に外す球を指示しません。" => "Does not call an intentional pitchout to guard against steals.",
        "走者とカウントが揃った場面でウエストを検討します。" => "Considers a pitchout when the runner and count present a credible steal threat.",
        "同じ場面で、標準より高い確率でウエストを指示します。" => "Calls pitchouts more often than the balanced policy in the same situation.",
        "牽制球" => "Pickoff throw",
        "牽制球・帰塁" => "Pickoff throw · runner back safely",
        "牽制アウト" => "Picked off",
        "牽制悪送球" => "Pickoff throwing error",
        "リードが大きいほど投手が牽制しやすくなります。帰塁した走者は次の数球でリードを縮めます。牽制アウトや悪送球が起こることがあり、疲労は1回につき通常の投球0.25球分です。" => "Longer leads draw more pickoff throws. Runners who get back safely shorten their lead for the next few pitches. Pickoffs can retire a runner or result in a throwing error, and each throw costs a quarter pitch of fatigue.",
        "ウエスト" => "Pitchout",
        "打者から離れる側へ外します。狙いどおりなら捕手は早く送球に移れ、打者が見送ればボールになります。" => "Aims outside, away from the batter. An accurate pitch lets the catcher start the throw sooner on a steal. A taken pitchout outside the zone counts as a ball.",
        "監督レベルの守備配置" => "Manager-level defensive positioning",
        "通常試合では一塁走者を押さえる配置を自動で使います。ほかの配置は比較実験で試せます。" => "Regular games automatically use the hold-at-first alignment. Other alignments are available in diagnostic comparisons.",
        "一塁走者を押さえる" => "Hold the runner at first",
        "一塁に走者がいて二塁が空いていると、一塁手は一塁ベースの近くに寄ります。一塁手と二塁手の間が広がります。" => "When there is a runner on first and second is open, the first baseman stays close to the bag, widening the gap between first and second base.",
        "二遊間を二塁寄りに" => "Middle infield toward second",
        "打者に応じて外野を後退" => "Deeper outfield by batter",
        "外野を引っ張り方向に" => "Outfield shading toward the pull side",
        "打者に応じて中堅手を前進" => "Shallower center fielder by batter",
        "選手レベルの捕球判断" => "Player-level catch decisions",
        "ノーバウンドで捕球するには、野手が打球に先回りできる時間に一定の余裕が必要です。試合開始時は守備側の全野手にバランス型が適用されます。" => "An airborne catch requires the fielder to reach the catch point with enough time to spare. Both teams start the game with the Balanced approach for all fielders.",
        "到達に余裕がない打球もノーバウンド捕球を試みます。必要な余裕は{margin}秒です。" => "Attempts airborne catches even on tight plays. The required margin is {margin} seconds.",
        "ノーバウンド捕球に{margin}秒以上の余裕を求めます。" => "Requires at least {margin} seconds of margin for an airborne catch.",
        "ノーバウンド捕球に{margin}秒以上の余裕を求め、余裕が足りなければバウンド後の捕球点を探します。" => "Requires at least {margin} seconds of margin for an airborne catch and looks for a play after the bounce when the margin is too small.",
        "選手レベルの送球判断" => "Player-level throw decisions",
        "内野ゴロの送球と併殺" => "Infield grounders and double plays",
        "塁状況と捕球位置に応じて送球先を決めます。2アウト未満で一塁に走者がいる場合は、送球・ベースカバーと走者の到達時間を比較して併殺やフォースアウトを狙います。" => "Chooses a target based on the runners and fielding location. With a runner on first and fewer than two outs, compares throw and base coverage times with runner arrival times to pursue a double play or a force out.",
        "ライナー捕球後の帰塁アウト" => "Doubling off runners on line drives",
        "内野ライナーを捕球した後、飛び出した走者の帰塁時間と、送球やベースカバーにかかる時間を比較し、アウトを取れる塁を狙います。" => "After an infield line-drive catch, compares how long runners need to return with the throw and base coverage times, then targets a base where an out is possible.",
        "外野からの返球と中継" => "Outfield throws and relays",
        "走者の位置と打球の深さなどに応じて、返球先と中継の要否を決めます。" => "Uses factors such as runner positions and how deep the ball was hit to choose a target and decide whether to use a relay.",
        "ヒットエンドラン" => "Hit and run",
        "ヒットエンドランなし" => "No hit and run",
        "ヒットエンドランを適宜使う" => "Selective hit and run",
        "一塁走者のみで二死未満のとき、1–0・1–1・2–0・2–1で打者のミート能力に応じて指示します。" => "With only a runner on first and fewer than two outs, calls the play at 1–0, 1–1, 2–0, or 2–1 based on the batter's contact ability.",
        "走者は投球とともにスタートし、打者は当てにいきます。空振りや見送りで捕手が捕れば二盗の判定になり、捕球された打球では帰塁が必要です。" => "The runner breaks with the pitch and the batter tries to make contact. A caught pitch on a miss or take is resolved as a steal of second. A caught batted ball requires a return to first.",
        "盗塁方針" => "Steal policy",
        "追加進塁方針" => "Extra-base policy",
        "追加進塁傾向" => "Extra-base tendency",
        "監督の追加進塁方針" => "Manager extra-base policies",
        "選手の追加進塁傾向" => "Player extra-base tendencies",
        "外野への安打で一塁から三塁、二塁から本塁などを狙うとき、走者の到達見込みを外野からの返球と比較します。" => {
            "On outfield hits, compares runner arrival with the return throw for plays such as first to third or second to home."
        }
        "選手の傾向は監督の方針と組み合わさり、進塁に必要な時間の余裕を変えます。" => {
            "The player's tendency combines with the manager's policy to change how much time the runner wants to have in hand."
        }
        "返球より先に着ける余裕を多く求めます。" => {
            "Requires more time in hand before the return throw."
        }
        "標準の余裕で追加進塁を判断します。" => {
            "Uses the standard margin when deciding to take an extra base."
        }
        "返球と走者の到達が僅差でも追加進塁を狙います。" => {
            "Attempts extra bases even in close races against the throw."
        }
        "監督の盗塁方針" => "Manager steal policies",
        "アウト数と塁状況に応じて、二盗・三盗・重盗の得点期待値を比較します。走者の走速・リード・スタート反応と、投手のクイック・捕手の送球から成功の見込みを求めます。二塁ではリードを大きく取り、左投手に対して二盗する一塁走者はリードを短く取ります。" => "Uses the outs and occupied bases to compare expected runs for steals of second, steals of third, and double steals. The estimate accounts for runner speed, lead and reaction, the pitcher's delivery, and the catcher's throw. Runners take a larger lead off second. A runner stealing second takes a shorter lead against a left-handed pitcher.",
        "盗塁の種類" => "Steal attempts",
        "本塁" => "Home",
        "盗塁成功" => "Stolen base",
        "盗塁アウト" => "Caught stealing",
        "盗塁で進塁" => "Advanced on steal attempt",
        "二盗" => "Steal of second",
        "二塁が空いているとき、一塁走者が二塁を狙います。" => "The runner on first breaks for an open second base.",
        "三盗" => "Steal of third",
        "三塁が空いているとき、二塁走者が三塁を狙います。" => "The runner on second breaks for an open third base.",
        "一・二塁の重盗" => "Double steal from first and second",
        "二塁走者が三塁へ、一塁走者が二塁へ同じ投球でスタートします。" => "On the same pitch, the runner on second breaks for third and the runner on first breaks for second.",
        "一・三塁の重盗" => "Double steal from first and third",
        "一塁走者が二塁へスタートし、三塁走者は捕手の送球動作に合わせて本塁を狙います。" => "The runner on first breaks for second, and the runner on third breaks for home as the catcher starts the throw.",
        "盗塁禁止" => "Hold",
        "慎重" => "Conservative",
        "積極" => "Aggressive",
        "盗塁を仕掛けません。" => "Skips steal attempts.",
        "有利な場面をより厳しく選び、際どい場面では企図を控えます。" => "Selects favorable opportunities more strictly and attempts fewer borderline steals.",
        "損益分岐点を基準に、成功の見込みが高いほど仕掛けやすくなります。" => "Uses break-even as a reference. Attempts become more likely as the estimated chance increases.",
        "僅差の見込みでも走者に任せ、十分に有利なときは盗塁を促します。" => "Delegates borderline opportunities and calls the steal when the matchup is favorable.",
        "選手起用" => "Player usage",
        "投手の起用基準" => "Pitcher usage criteria",
        "打者・野手の起用基準" => "Batter and fielder usage criteria",
        "監督の先発起用方針" => "Manager opening lineup strategies",
        "場面" => "Decision",
        "起用の基準" => "Selection criteria",
        "先発ローテーション" => "Starting rotation",
        "セットアッパー" => "Setup pitchers",
        "抑え" => "Closer",
        "その他" => "Other pitchers",
        "ロングリリーフ" => "Long relief",
        "敗戦処理" => "Mop-up",
        "継投方針" => "Bullpen policy",
        "当日の先発" => "Starting pitcher",
        "疲労度の計算" => "Pitcher fatigue",
        "継投" => "Relief pitching",
        "先発野手" => "Starting fielders",
        "指名打者と打順" => "Designated hitter and batting order",
        "守備交代" => "Defensive substitutions",
        "代打" => "Pinch hitting",
        "ローテーションの中で、試合前の疲労度が最も低い投手が先発します。" => "The pitcher with the lowest pregame fatigue in the rotation starts.",
        "登録守備位置ごとに、打撃・守備能力、試合前の疲労、直近の出塁率と長打率を評価します。監督の方針で各要素の重みが変わります。" => "Ranks players at their registered fielding positions by batting and fielding ability, pregame fatigue, and recent on-base and slugging rates. The manager's strategy sets the emphasis.",
        "DHは先発守備に選ばれなかった打撃能力を持つ野手から、打撃・疲労・直近成績で選びます。打順は先発打者をスイング速度の高い順に並べます。" => "Chooses a DH from the remaining eligible hitters based on batting ability, fatigue, and recent form. Orders the starting hitters by swing speed, fastest first.",
        "野手の疲労度は過去の試合からの残存負荷と、当日の守備・走塁・打撃の負荷の合計です。" => "Position-player fatigue combines the workload remaining from past games with today's fielding, baserunning, and batting workload.",
        "数値は守備能力の重みです。打撃能力には残りの重みを使い、疲労と直近成績を別に加味します。" => "The values are the fielding weights. Batting ability uses the remaining weight, with fatigue and recent form factored in separately.",
        "守備位置ごとの標準の重みを使います。監督が未配置のチームもこの方針を使います。" => "Uses the standard weights for each position. This is also the default for teams without a manager.",
        "守備位置ごとの標準から、重みを打撃寄りに調整します。" => "Shifts the standard weights toward batting ability.",
        "守備位置ごとの標準から、重みを守備寄りに調整します。" => "Shifts the standard weights toward fielding ability.",
        "能力の重みは標準で、疲労と直近の打撃成績をより重く見ます。DHにも適用します。" => "Uses the standard ability weights and puts more weight on fatigue and recent batting form. This also applies to the DH.",
        "設定" => "Tactic",
        "内容" => "Description",
        "監督レベルの投球方針" => "Manager-level pitching strategies",
        "選手レベルの投球傾向（投手）" => "Player-level preferences (pitchers)",
        "選手レベルの配球傾向（捕手）" => "Player-level calling styles (catchers)",
        "監督レベルの打撃方針" => "Manager batting policies",
        "選手レベルの打撃傾向" => "Batter tendencies",
        "四球回避" => "Walk aversion",
        "強い打球の回避" => "Hard-contact aversion",
        "球種の多様性" => "Pitch variety",
        "コンタクト優先度" => "Contact priority",
        "ライナー優先度" => "Line-drive priority",
        "状況への適応度" => "Adaptability",
        "走者・アウト数や投手・打者の能力に応じて、試合中に方針が選ばれます。" => "The game selects a strategy based on the runners, outs, and pitcher and batter abilities.",
        "重みは配球候補の評価に使われます。カウントなどに応じて配球の選好が変わります。" => "The model uses these weights to score pitch calls. Preferences also adjust to the count and pitch sequence.",
        "基礎の重みに、カウント・アウト数・走者に応じた補正が加わります。" => "These are base weights. The count, outs, and runners modify the batter's preference.",
        "打者に任せる" => "Let batter decide",
        "打者がその場の傾向に沿ってコンタクトかライナーを選びます。" => "The batter chooses between making contact and aiming for a line drive based on their situational preference.",
        "コンタクト優先" => "Put ball in play",
        "打者の傾向にかかわらず、まずバットに当てることを優先します。" => "Instructs the batter to prioritize making contact.",
        "ライナー狙い" => "Seek line drive",
        "打者の傾向にかかわらず、ライナー性の打球を狙います。" => "Instructs the batter to aim for a line drive.",
        "状況に応じて指示" => "Situational",
        "2ストライクか、2アウト未満で三塁に走者がいればコンタクトを優先します。それ以外では、2ボール以上で0ストライクか、2アウトで得点圏に走者がいればライナーを狙います。ほかの場面では打者に任せます。" => "Prioritizes contact with two strikes or with a runner on third and fewer than two outs. Otherwise, seeks a line drive with at least two balls and no strikes or with two outs and a runner in scoring position. In other situations, the batter decides.",
        "コンタクト型" => "Contact-oriented",
        "バットに当てることを優先する打者です。" => "Prioritizes making contact.",
        "ライナー型" => "Line-drive-oriented",
        "ライナー性の打球を優先する打者です。" => "Prioritizes hitting a line drive.",
        "状況対応型" => "Adaptive",
        "カウントや走者に応じて打撃の狙いを大きく変えます。" => "Adjusts the batting approach more strongly to the count and runners.",
        "バランス型" => "Balanced",
        "コンタクトとライナーの基礎の重みが同じです。" => "Starts with equal weights for contact and line drives.",
        "ゾーンで勝負" => "Attack the zone",
        "制球しやすい球種を使い、四球のリスクを抑えます。" => "Favors pitches with good command and reduces walk risk.",
        "三振狙い" => "Hunt strikeouts",
        "空振りを取りやすい球種とゾーンの際を重視します。" => "Favors pitches that generate whiffs and targets near the edge of the zone.",
        "ゴロを打たせる" => "Induce ground balls",
        "低めを使い、ゴロを打たせやすい球種を優先します。" => "Favors low locations and pitches that tend to induce ground balls.",
        "長打を防ぐ" => "Avoid extra-base hits",
        "強い打球につながりにくい球種やコースを重視します。" => "Favors pitches and locations that lower the risk of hard contact.",
        "慎重に攻める" => "Pitch around",
        "強い打球を避けるため、ゾーンを外す球も候補として重視します。" => "Favors pitches outside the zone as a way to avoid hard contact.",
        "積極型" => "Aggressive",
        "四球を避ける意識が強く、得意球と高低の変化を重視します。" => "Emphasizes avoiding walks, using the best pitch, and changing eye level.",
        "慎重型" => "Cautious",
        "強い打球を避ける意識が強く、得意球と内外角の変化を重視します。" => "Emphasizes avoiding hard contact, using the best pitch, and changing sides of the plate.",
        "柔軟型" => "Flexible",
        "球種を織り交ぜ、前の球のコースに応じて配球を変えます。" => "Mixes pitches and adjusts the sequence to the location of the previous pitch.",
        "四球と強い打球を同程度に警戒し、球速差を使います。" => "Weighs walks and hard contact equally and varies pitch speed.",
        "ゾーンの際を使い、球種と球速を適度に変えます。" => "Uses the edge of the zone and moderately varies pitch type and speed.",
        "ストライクを取りやすいコースで投手の得意球を使い、高低を変えます。" => "Calls the pitcher's best pitch at strike-friendly locations and changes eye level.",
        "ゾーンの際を重視し、球種と内外角を変えます。" => "Favors the edge of the zone and varies pitch types and sides of the plate.",
        "球種を織り交ぜ、前の球に応じて高低・内外角・球速の変化を使い分けます。" => "Mixes pitch types and varies height, side, or speed based on the previous pitch.",
        "再読み込み"=>"Refresh", "↻ 再読み込み"=>"↻ Refresh", "リーグ"=>"League", "チーム"=>"Team", "全リーグ"=>"All leagues", "全チーム"=>"All teams",
        "規定打席以上のみ"=>"Qualified batters only", "規定投球回以上のみ"=>"Qualified pitchers only",
        "規定試合数"=>"Qualified fielders only", "リーグなし"=>"No leagues",
        "規定に達した選手はいません。"=>"No players meet the qualification minimum.",
        "データベースを読み込み中…"=>"Loading database…", "成績を読み込み中…（初回のみ集計します）"=>"Loading statistics… (one-time backfill on first use)",
        "別の処理がDBを使用中です。集計・試合保存の完了を待ち、DB編集ツールのトランザクションを終了して再読み込みしてください。"=>"The database is in use. Wait for statistics or game saves to finish, end transactions in database editing tools, then refresh.",
        "読み込みできませんでした"=>"Unable to load data", "DB設定と初期化を確認し、再読み込みしてください。"=>"Check your database settings and setup, then refresh.",
        "選手・チームを検索…"=>"Search players or teams…", "表を検索"=>"Search table", "前へ"=>"Previous", "次へ"=>"Next",

        "試合なし"=>"No game", "試合終了"=>"Final", "試合前"=>"Scheduled",
        "日程がありません。"=>"No games scheduled.",
        "シーズン"=>"Season", "完了試合なし"=>"No completed games", "日付・チームを検索…"=>"Search date or team…", "試合を検索"=>"Search games",
        "前の週"=>"Previous week",
        "次の週"=>"Next week",
        "晴れ"=>"Sunny",
        "曇り"=>"Cloudy",
        "雨天中止"=>"Rainout",
        "振替"=>"Makeup",
        "試合はありません"=>"No games",
        "試合月"=>"Game month",
        "試合を読み込み中…"=>"Loading games…", "条件に一致する完了試合はありません。"=>"No completed games match the filters.",
        "戻る"=>"Back", "← 一覧へ"=>"← Back to list", "詳細 →"=>"Details →", "試合詳細を読み込み中…"=>"Loading game details…", "スコアボード"=>"Scoreboard", "試合概要"=>"Summary", "一球速報"=>"Pitch by pitch",
        "計" => "T", "安" => "R", "失" => "E",
        "投球数" => "Pitches", "打者" => "BF",
        "投手結果"=>"Pitching decisions", "本塁打"=>"Home runs", "バッテリー"=>"Batteries", "この試合の一球記録はありません。"=>"No pitch records for this game.",
        "← 前の球"=>"← Previous pitch", "次の球 →"=>"Next pitch →", "投球を選択"=>"Select pitch", "記録なし"=>"No record", "走者状況"=>"Baserunners",
        "塁上の走者"=>"Runners on base", "投球コース（捕手視点）"=>"Pitch location (catcher view)",
        "チームなし"=>"No teams",
        "日程・結果"=>"Schedule & results", "対戦成績"=>"Head-to-head", "選手一覧"=>"Roster", "選手を読み込み中…"=>"Loading players…",

        "先発起用"=>"Opening lineup", "標準"=>"Balanced", "打撃重視"=>"Batting first",
        "守備重視"=>"Defense first", "コンディション重視"=>"Condition first",

        "内野手"=>"Infielders", "外野手"=>"Outfielders", "監督・コーチ"=>"Manager & coaches",
        "ポジション"=>"Position", "全選手"=>"All players", "投手"=>"Pitcher", "捕手"=>"Catcher", "内野・DH"=>"Infield & DH", "外野"=>"Outfield",
        "選手"=>"Player", "背番号"=>"Number", "年齢"=>"Age", "守備位置"=>"Position", "打撃傾向"=>"Batting character",
        "打撃能力"=>"Batting abilities", "走塁能力"=>"Running abilities", "守備能力"=>"Fielding abilities",
        "投球基本能力"=>"Pitching fundamentals", "球種"=>"Pitch repertoire", "球種名"=>"Pitch type",
        "球速係数"=>"Velocity factor", "制球力"=>"Control", "スタミナ"=>"Stamina",
        "故障しやすさ"=>"Injury proneness", "回転数係数"=>"Spin rate factor",
        "回転角補正"=>"Spin angle offset", "回転効率"=>"Spin efficiency", "使用頻度スコア"=>"Usage score", "パラメータ"=>"Parameter", "値"=>"Value",
        "月"=>"Month", "日程を読み込み中…"=>"Loading schedule…", "この月の日程はありません。"=>"No games scheduled for this month.", "結果を見る"=>"View result", "未実施"=>"Scheduled",
        "試合"=>"G", "勝"=>"W", "敗"=>"L", "分"=>"T", "勝率"=>"PCT", "ゲーム差"=>"GB", "登板"=>"G", "回"=>"IP", "打順"=>"Order", "位置"=>"Pos", "球数"=>"Pitches",
        "登板前疲労"=>"Fatigue before", "登板後疲労"=>"Fatigue after",
        "管理"=>"Management",
        "管理処理を実行中…"=>"Management task running…",
        "リーグ・チーム作成"=>"Create leagues and teams",
        "リーグ名・チーム名と本拠地を抽選します。東京23区と大阪市は各2チームまで、その他の都市は各1チームまでです。"=>"League names, team names and home cities are drawn at random. Tokyo and Osaka can each host two teams. Other cities can host one.",
        "リーグ数"=>"Leagues",
        "既存のリーグ・チーム、選手・監督、全日程と試合データを削除することを確認しました。"=>"I confirm deletion of all existing leagues, teams, players, managers, schedules and game data.",
        "本拠地"=>"Home city",
        "ホーム球場"=>"Home stadium",
        "球場種別"=>"Type",
        "ドーム"=>"Dome",
        "屋外"=>"Open air",
        "両翼 (m)"=>"Poles (m)",
        "左中間 (m)"=>"Left center (m)",
        "中堅 (m)"=>"Center (m)",
        "右中間 (m)"=>"Right center (m)",
        "フェンス高 (m)"=>"Fence height (m)",
        "スケジュール作成"=>"Create schedule",
        "選手・監督作成"=>"Generate players & managers",
        "自動進行" => "Auto play",
        "手動進行" => "Manual play",
        "進む" => "Next pitch",
        "停止" => "Pause",
        "担当チームの試合予定がありません。管理画面でスケジュールを作成してください。" => "No upcoming games for your team. Create a schedule in Management.",
        "試合予定を読み込み中…" => "Loading schedule…",
        "試合を破棄しました。" => "Game discarded.",
        "試合進行に失敗しました。" => "Game processing failed.",
        "試合予定を確認" => "Check schedule",
        "処理中…" => "Processing…",
        "中断" => "Exit",
        "委任" => "Delegate",
        "監督に委任中…" => "Manager is finishing the game…",
        "監督に任せて試合終了まで進めます。" => "Let the manager finish this game.",
        "自動進行中（3秒間隔）" => "Playing every 3 seconds",
        "自動進行は3秒ごとに1カウント進みます。手動進行は「進む」で1球ずつ進みます。停止中は担当チームの選手を交代できます。" => "Auto play advances one count every 3 seconds. In manual play, press Next pitch to advance one pitch. Pause to substitute players on your team.",
        "当日までの他の試合は自動で処理します。試合結果は終了時に保存されます。" => "Other games through this date run automatically. This game is saved when it ends.",
        "この試合の途中経過を破棄しますか？" => "Discard progress in this game?",
        "破棄する" => "Discard",
        "代走" => "Pinch runner",
        "投手交代" => "Pitching change",
        "交代する選手" => "Player to replace",
        "控え選手" => "Reserves", "ベンチ入り記録なし" => "Game roster unavailable",
        "選手交代" => "Substitute",
        "次の対戦" => "Up next",
        "次の守備" => "Next defense",
        "交代できる選手がいません。" => "No substitutions available.",
        "攻撃" => "Offense",
        "試合進行"=>"Game progress",
        "シーズン進行"=>"Advance season",
        "進行単位"=>"Advance by",
        "シーズン単位"=>"Season",
        "節単位"=>"Round",
        "保存中…"=>"Saving…",
        "担当チーム"=>"Managed team",
        "チームを選択してください"=>"Select a team",
        "監督モードを使うには、先にリーグとチームを作成してください。"=>"Create a league and a team first to enable manager mode.",
        "ゲームモードを保存できませんでした。"=>"Could not save game mode.",
        "診断付き"=>"With diagnostics",
        "既存選手と監督を削除"=>"Delete existing players and managers",
        "既存試合を削除"=>"Delete games",
        "指定年数分のシーズン日程を追加します。「既存試合を削除」を選ぶと、既存の試合データを削除して現在年から作り直します。「シーズン進行」を選ぶと、作成した日程の試合を診断なしで進めます。"=>"Add season schedules for the requested number of years. Select \"Delete games\" to remove existing game data and rebuild the schedule from the current year. Select \"Advance season\" to simulate the created schedule without diagnostics.",
        "選手を作成してチームに分配し、監督がいないチームに監督を配置します。0人で監督のみ補充できます。"=>"Generate and distribute players, then assign managers to vacant teams. Use 0 to fill manager vacancies only.",
        "シーズン単位では残り全試合を、節単位では次の未処理節から指定した節数だけ進めます。「診断付き」は詳細な接触診断データを記録するため、データ容量が増えます。"=>"Play all remaining games in the season or a specified number of rounds starting with the next pending round. Select \"With diagnostics\" to record detailed contact diagnostics. This increases database size.",
        "スケジュール済みの試合がありません"=>"No scheduled games",
        "スケジュール済みの試合がありません。先にスケジュールを作成してください。"=>"No scheduled games remain. Create a schedule first.",
        "シーズン数"=>"Seasons",
        "選手数"=>"Players",
        "試合節数"=>"Rounds",
        "実行"=>"Run",
        "処理の進捗"=>"Task progress",
        "実行中…"=>"Running…",
        "処理に失敗しました"=>"Task failed",
        "完了しました"=>"Completed",
        "リーグ全体が対象です。各処理の完了後に試合結果・成績・選手一覧を自動更新します。"=>"Operations apply across the leagues. Results, statistics and rosters refresh automatically after each task.",
        "実行中はアプリを閉じないでください。別の画面を閲覧しても処理は継続します。"=>"Keep the app open while running. Tasks continue when you browse another page.",
        "途中まで保存された結果は保持されます。進捗を確認してから再実行してください。"=>"Previously saved work is retained. Check progress before retrying.",
        "表示できるデータがありません。管理画面で作成・進行できます。"=>"No data available. Create characters, schedule or process games from Management.",
        "監督未配置（管理画面の選手・監督作成で補充できます）"=>"No manager assigned. Generate players & managers in Management to fill vacancies.",
        "順位"=>"Rank", "残試合"=>"Remaining", "得点"=>"Runs", "失点"=>"Runs allowed", "盗塁"=>"SB", "打率"=>"AVG", "防御率"=>"ERA", "失策"=>"Errors",
        "守備率"=>"FPCT", "刺殺"=>"PO", "補殺"=>"A", "併殺"=>"DP", "捕逸"=>"PB",
        "選手名"=>"Player", "打席"=>"PA", "打数"=>"AB", "安打"=>"H", "二塁打"=>"2B", "三塁打"=>"3B",
        "塁打"=>"TB", "打点"=>"RBI", "三振"=>"SO", "四球"=>"BB", "死球"=>"HBP", "犠打"=>"SH", "犠飛"=>"SF",
        "盗塁死"=>"CS", "併殺打"=>"GIDP", "出塁率"=>"OBP", "長打率"=>"SLG", "ＯＰＳ"=>"OPS", "得点圏打率"=>"AVG w/ RISP",
        "先発"=>"GS", "完投"=>"CG", "完封"=>"SHO", "ＱＳ"=>"QS", "勝利"=>"W", "敗戦"=>"L",
        "ホールド"=>"HLD", "ＨＰ"=>"HP", "セーブ"=>"SV", "投球回"=>"IP", "被安打"=>"H", "被本塁打"=>"HR",
        "奪三振"=>"SO", "奪三振率"=>"K/9", "与四球"=>"BB", "与死球"=>"HBP", "暴投"=>"WP", "ボーク"=>"BK",
        "自責点"=>"ER", "被打率"=>"BAA", "Ｋ／ＢＢ"=>"K/BB", "ＱＳ率"=>"QS%", "ＷＨＩＰ"=>"WHIP",
        _=>source,
    };
    translated.into()
}

#[component]
pub fn LanguageSwitch(#[props(default)] disabled:bool)->Element {
    let mut selected=use_context::<Signal<Language>>();
    let mut error=use_signal(||None::<String>);
    rsx!{div {class:"language-controls",
        for (choice,label) in [(Language::Japanese,"日本語"),(Language::English,"English")] {
            button {disabled,id:format!("language-{}",choice.code()),aria_pressed: selected()==choice,
                class:if selected()==choice {"active"}else{""},onclick:move |_| {
                    I18nManager::init(choice.code());selected.set(choice);
                    error.set(crate::config::save_language(choice.code()).err().map(|e|e.to_string()));
                },"{label}"}
        }
        if let Some(message)=error(){span {role:"alert","{message}"}}
    }}
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn translations_switch_labels_without_altering_names() {
        assert_eq!(translate("打撃成績",Language::English),"Batting");
        assert_eq!(translate("打撃成績",Language::Japanese),"打撃成績");
        assert_eq!(translate("大谷 翔平",Language::English),"大谷 翔平");
        assert_eq!(translate("詳細 →",Language::English),"Details →");
        assert_eq!(translate("詳細 →",Language::Japanese),"詳細 →");
        for (ja, en) in [("計", "T"), ("安", "R"), ("失", "E")] {
            assert_eq!(translate(ja, Language::Japanese), ja);
            assert_eq!(translate(ja, Language::English), en);
        }
    }
}

pub(super) fn pitcher_role(role: crate::domain::strategy::pitching_usage::PitcherRole) -> String {
    use crate::domain::strategy::pitching_usage::PitcherRole::*;
    let (ja, en) = match role {
        Starter => ("先発", "Starter"),
        Long => ("ロングリリーフ", "Long relief"),
        Middle => ("中継ぎ", "Middle relief"),
        Setup => ("セットアッパー", "Setup"),
        Closer => ("抑え", "Closer"),
        MopUp => ("敗戦処理", "Mop-up"),
        LongMopUp => ("ロングリリーフ・敗戦処理", "Long relief and mop-up"),
    };
    bilingual(ja.into(), en.into())
}
