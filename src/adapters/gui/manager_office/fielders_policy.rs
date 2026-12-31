use super::{policy_field, tr};
use crate::adapters::gui::locale::{bilingual, lineup_strategy_name};
use crate::domain::strategy::position_player_usage::{FielderPolicy, ManagerLineupStrategy};
use dioxus::prelude::*;
use std::collections::{HashMap, HashSet};

pub(super) type Change = Box<dyn FnOnce(&mut Draft)>;

#[derive(Clone)]
pub(super) struct Draft {
    pub policy: FielderPolicy,
    inputs: HashMap<&'static str, String>,
    invalid: HashSet<&'static str>,
}

impl Draft {
    pub(super) fn new(policy: FielderPolicy) -> Self {
        Self {
            policy,
            inputs: HashMap::new(),
            invalid: HashSet::new(),
        }
    }

    pub(super) fn valid(&self) -> bool {
        self.invalid.is_empty() && self.policy.valid()
    }
}

pub(super) fn parameters(current: &Draft, disabled: bool, edit: Callback<Change>) -> Element {
    let preset_index = ManagerLineupStrategy::ALL
        .iter()
        .position(|&preset| current.valid() && current.policy == preset.settings());
    let preset_value = preset_index.map_or_else(String::new, |index| index.to_string());
    macro_rules! input {
        ($group:ident.$field:ident, $ja:literal, $en:literal, $step:literal, $scale:literal, $ty:ty) => {{
            let id = concat!(
                "fielder-policy-",
                stringify!($group),
                "-",
                stringify!($field)
            );
            let value = current.inputs.get(id).cloned().unwrap_or_else(|| {
                let scaled = f64::from(current.policy.$group.$field) * $scale;
                ((scaled * 10_000.).round() / 10_000.).to_string()
            });
            policy_field(
                id.into(),
                bilingual($ja.into(), $en.into()),
                value,
                $step,
                disabled,
                current.invalid.contains(id),
                move |text| {
                    edit.call(Box::new(move |next| {
                        let parsed = text.parse::<f64>().ok().filter(|value| value.is_finite());
                        next.inputs.insert(id, text);
                        let valid = parsed.is_some_and(|value| {
                            let normalized = value / $scale;
                            let typed = normalized as $ty;
                            if f64::from(typed) != normalized {
                                return false;
                            }
                            next.policy.$group.$field = typed;
                            true
                        });
                        if valid {
                            next.invalid.remove(id);
                        } else {
                            next.invalid.insert(id);
                        }
                    }));
                },
            )
        }};
    }
    rsx! {
        section { class: "panel fielder-settings",
            h2 { {bilingual("野手の起用方針".into(), "Position-player policy".into())} }
            label {
                {bilingual("既定の方針".into(), "Policy preset".into())}
                select { id: format!("fielder-policy-preset"), disabled, value: preset_value,
                    onchange: move |event| {
                        if let Some(preset) = event.value().parse::<usize>().ok()
                            .and_then(|index| ManagerLineupStrategy::ALL.get(index)).copied() {
                            edit.call(Box::new(move |next| *next = Draft::new(preset.settings())));
                        }
                    },
                    option { value: "", disabled: true, selected: preset_index.is_none(),
                        {bilingual("手動設定".into(), "Custom".into())}
                    }
                    for (index, preset) in ManagerLineupStrategy::ALL.into_iter().enumerate() {
                        option { value: "{index}", selected: preset_index == Some(index), {tr(lineup_strategy_name(preset))} }
                    }
                }
            }
            fieldset {
                legend { {tr("先発野手")} }
                div { class: "fielder-fields",
                    {input!(lineup.corner_defense, "一塁・三塁・両翼の守備の重み (%)", "1B, 3B, LF and RF defense weight (%)", "0.1", 100., f64)}
                    {input!(lineup.middle_defense, "二塁・遊撃・中堅の守備の重み (%)", "2B, SS and CF defense weight (%)", "0.1", 100., f64)}
                    {input!(lineup.catcher_defense, "捕手の守備の重み (%)", "Catcher defense weight (%)", "0.1", 100., f64)}
                    {input!(lineup.fatigue_scale, "疲労の評価倍率", "Fatigue multiplier", "0.01", 1., f64)}
                    {input!(lineup.form_weight, "直近打撃成績の重み", "Recent batting form weight", "0.01", 1., f64)}
                    {input!(lineup.call_up_bonus, "優先起用対象の評価加点", "Bonus for priority players", "0.005", 1., f64)}
                }
            }
            fieldset {
                legend { {tr("守備交代")} }
                div { class: "fielder-fields",
                    {input!(defense.first_inning, "交代を検討する開始回", "First inning for defensive substitutions", "1", 1., u8)}
                    {input!(defense.min_fatigue, "交代を検討する疲労度 (%)", "Minimum outgoing fatigue (%)", "0.1", 100., f64)}
                    {input!(defense.min_fatigue_drop, "交代に必要な疲労度の差 (ポイント)", "Required fatigue reduction (points)", "0.1", 100., f64)}
                    {input!(defense.min_gain, "交代に必要な評価差", "Required improvement in rating", "0.01", 1., f64)}
                    {input!(defense.replacement_max_fatigue, "守備要員の疲労度上限 (%)", "Replacement defender fatigue limit (%)", "0.1", 100., f64)}
                }
            }
            fieldset {
                legend { {tr("代打")} }
                div { class: "fielder-fields",
                    {input!(pinch_hit.first_inning, "代打を検討する開始回", "First inning for pinch hitting", "1", 1., u8)}
                    {input!(pinch_hit.max_margin, "通常の代打を検討する最大点差", "Maximum margin for regular pinch hitting", "1", 1., u8)}
                    {input!(pinch_hit.max_fatigue, "代打候補の疲労度上限 (%)", "Pinch hitter fatigue limit (%)", "0.1", 100., f64)}
                    {input!(pinch_hit.min_gain, "代打に必要な打撃評価差", "Required improvement in batting rating", "0.01", 1., f64)}
                    {input!(pinch_hit.fatigue_penalty, "代打候補の疲労による評価減点", "Fatigue penalty for pinch hitting", "0.01", 1., f64)}
                    {input!(pinch_hit.call_up_bonus, "優先起用対象の代打評価加点", "Pinch-hitting bonus for priority players", "0.005", 1., f64)}
                }
            }
            fieldset {
                legend { {bilingual("育成目的の代打".into(), "Development pinch hitting".into())} }
                div { class: "fielder-fields",
                    {input!(pinch_hit.development_margin, "育成代打を検討する最小点差", "Minimum margin for development pinch hitting", "1", 1., u8)}
                    {input!(pinch_hit.development_age, "若手とみなす年齢の上限", "Maximum age for a young player", "1", 1., u8)}
                    {input!(pinch_hit.development_max_fatigue, "育成代打の疲労度上限 (%)", "Development pinch hitter fatigue limit (%)", "0.1", 100., f64)}
                    {input!(pinch_hit.development_limit, "育成代打を締め切る代打の累計人数", "Total pinch hitters before development pinch hitting stops", "1", 1., u8)}
                }
            }
            if !current.valid() {
                p { role: "alert",
                    {bilingual(
                        "守備の重みは0〜100%、開始回は1以上、その他の数値は0以上で入力してください。育成代打の最小点差は通常の代打の最大点差より大きくしてください。".into(),
                        "Enter defense weights from 0 to 100%, first innings of 1 or later, and other values of zero or more. The minimum development margin must exceed the maximum regular pinch-hitting margin.".into(),
                    )}
                }
            }
        }
    }
}
