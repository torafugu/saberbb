use super::{Change, blocking, manager_office, selection_value, tr};
use crate::adapters::gui::locale::bilingual;
use crate::domain::strategy::{
    bullpen::{Policy, Settings},
    manager_office::{OtherPitcher, ROTATION_SIZE, Rotation, SETUP_SLOTS},
};
use dioxus::prelude::*;
use std::collections::HashSet;

const SETUP_END: usize = ROTATION_SIZE + SETUP_SLOTS;
const SLOTS: usize = SETUP_END + 1;
type Edit = Callback<Box<dyn FnOnce(&mut Draft)>>;

#[derive(Clone)]
pub(super) struct Draft {
    slots: [Option<i64>; SLOTS],
    others: Vec<Option<OtherPitcher>>,
    settings: Settings,
    invalid: HashSet<String>,
}

impl Draft {
    fn new(rotation: Rotation, settings: Settings) -> Self {
        let mut slots = [None; SLOTS];
        for (slot, id) in slots[..ROTATION_SIZE].iter_mut().zip(rotation.starters) {
            *slot = Some(id);
        }
        for (slot, id) in slots[ROTATION_SIZE..SETUP_END]
            .iter_mut()
            .zip(rotation.setups)
        {
            *slot = Some(id);
        }
        slots[SETUP_END] = rotation.closer;
        Self {
            slots,
            others: rotation.others,
            settings,
            invalid: HashSet::new(),
        }
    }
}

#[component]
pub(super) fn Editor(
    team: u16,
    draft: Signal<Option<Draft>>,
    disabled: bool,
    roster: Vec<(i64, String)>,
    rotation: Rotation,
    settings: Settings,
    on_save: EventHandler<Change>,
    on_edit: EventHandler<()>,
) -> Element {
    let mut filling = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let initial = Draft::new(rotation, settings);
    let mut current = draft().unwrap_or_else(|| initial.clone());
    let mut used = HashSet::new();
    for slot in &mut current.slots {
        *slot = slot.filter(|id| roster.iter().any(|(p, _)| p == id) && used.insert(*id));
    }
    let disabled = disabled || filling();
    let filled = used.len() == SLOTS;
    let valid_policy = current.invalid.is_empty() && current.settings.params.valid();
    let slots = current.slots;
    for slot in &mut current.others {
        *slot = slot.filter(|pitcher| {
            roster.iter().any(|(id, _)| *id == pitcher.id) && used.insert(pitcher.id)
        });
    }
    let last_occupied = current.others.iter().rposition(Option::is_some);
    let other_slots = roster
        .len()
        .saturating_sub(SLOTS)
        .max(last_occupied.map_or(0, |index| index + 1));
    current.others.resize(other_slots, None);
    let edit = use_callback(move |change: Box<dyn FnOnce(&mut Draft)>| {
        let mut next = draft.peek().clone().unwrap_or_else(|| initial.clone());
        change(&mut next);
        draft.set(Some(next));
        on_edit.call(());
    });
    let others = current.others.clone();
    rsx! {
        section { class:"panel",
            p { {bilingual("先発6人、セットアッパー2人、抑え1人を指定してください。先発予定の投手が登板できないときは、登板可能なロングリリーフを上の枠から優先します。".into(), "Select six starters, two setup pitchers, and one closer. If the scheduled starter is unavailable, eligible long relievers are considered in slot order.".into())} }
            div { class:"manager-office-actions",
                button { id:format!("office-auto-rotation"), disabled, onclick:move |_| {
                    filling.set(true);
                    error.set(None);
                    spawn(async move {
                        match blocking(move || manager_office::recommend_rotation(team)).await {
                            Ok(rotation) => edit.call(Box::new(move |next| {
                                let recommended = Draft::new(rotation, next.settings);
                                next.slots = recommended.slots;
                                next.others = recommended.others;
                            })),
                            Err(message) => error.set(Some(message)),
                        }
                        filling.set(false);
                    });
                }, {tr("自動設定")} }
            }
            if filling() { p { class:"loading", {tr("選手を読み込み中…")} } }
            if let Some(message) = error() { p { role:"alert", "{message}" } }
            div { class:"manager-office-rotation",
                for (title, range) in [("先発ローテーション", 0..ROTATION_SIZE), ("セットアッパー", ROTATION_SIZE..SETUP_END), ("抑え", SETUP_END..SLOTS)] {
                    fieldset {
                        legend { {tr(title)} }
                        for index in range.clone() {
                            label { class:"manager-office-pick", key:"{index}",
                                span { "{index - range.start + 1}" }
                                select { id:"office-pitcher-{index}", disabled, value:selection_value(slots[index]),
                                    onchange:move |event| {
                                        let value = event.value().parse().ok();
                                        edit.call(Box::new(move |next| {
                                            next.slots[index] = value;
                                            for slot in &mut next.others {
                                                if slot.is_some_and(|p| Some(p.id) == value) {
                                                    *slot = None;
                                                }
                                            }
                                        }));
                                    },
                                    option { value:"", selected:slots[index].is_none(), {tr("未指定")} }
                                    for (id, name) in roster.iter().filter(|(id, _)| slots[index] == Some(*id) || !slots.contains(&Some(*id))) {
                                        option { key:"{id}", value:"{id}", selected:slots[index] == Some(*id), "{name}" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if !others.is_empty() { fieldset { class:"manager-office-other",
                legend { {tr("その他")} }
                for (index, slot) in others.iter().copied().enumerate() {
                    {
                        let selected = slot.map(|p| p.id);
                        rsx! {
                            div { class:"manager-office-other-row", key:"{index}",
                                label { class:"manager-office-pick",
                                    span { "{index + 1}" }
                                    select { id:"office-other-{index}", disabled, value:selection_value(selected),
                                        onchange:move |event| {
                                            let id = event.value().parse().ok();
                                            edit.call(Box::new(move |next| {
                                                next.others.resize(next.others.len().max(index + 1), None);
                                                next.others[index] = id.map(|id| OtherPitcher { id, long:false, mop_up:false });
                                            }));
                                        },
                                        option { value:"", selected:selected.is_none(), {tr("未指定")} }
                                        for (id, name) in roster.iter().filter(|(id, _)| selected == Some(*id) || !used.contains(id)) {
                                            option { key:"{id}", value:"{id}", selected:selected == Some(*id), "{name}" }
                                        }
                                    }
                                }
                                label {
                                    {tr("ロングリリーフ")}
                                    input { id:"office-long-{index}", r#type:"checkbox", disabled:disabled || slot.is_none(),
                                        checked:slot.is_some_and(|p| p.long), onchange:move |event| {
                                            let checked = event.checked();
                                            edit.call(Box::new(move |next| {
                                                if let Some(Some(pitcher)) = next.others.get_mut(index) { pitcher.long = checked; }
                                            }));
                                        },
                                    }
                                }
                                label {
                                    {tr("敗戦処理")}
                                    input { id:"office-mop-up-{index}", r#type:"checkbox", disabled:disabled || slot.is_none(),
                                        checked:slot.is_some_and(|p| p.mop_up), onchange:move |event| {
                                            let checked = event.checked();
                                            edit.call(Box::new(move |next| {
                                                if let Some(Some(pitcher)) = next.others.get_mut(index) { pitcher.mop_up = checked; }
                                            }));
                                        },
                                    }
                                }
                            }
                        }
                    }
                }
            } }
        }
        {parameters(&current, disabled, edit)}
        div { class:"manager-office-actions",
            button { id:format!("office-save-rotation"), disabled:disabled || !filled || !valid_policy,
                onclick:move |_| {
                    let rotation = Rotation {
                        starters: slots[..ROTATION_SIZE].iter().flatten().copied().collect(),
                        setups: slots[ROTATION_SIZE..SETUP_END].iter().flatten().copied().collect(),
                        closer: slots[SETUP_END],
                        others: current.others.clone(),
                    };
                    on_save.call(Change::Pitching { rotation, policy: current.settings });
                }, {tr("保存")} }
            if !valid_policy {
                p { role:"alert", {bilingual("数値の範囲と閾値の順序を確認してください。".into(), "Check the ranges and order of the thresholds.".into())} }
            }
        }
    }
}

fn field(
    id: String,
    label: String,
    value: String,
    step: &'static str,
    disabled: bool,
    invalid: bool,
    mut changed: impl FnMut(String) + 'static,
) -> Element {
    rsx! {
        label { class:"bullpen-field",
            "{label}"
            input { id, r#type:"number", value, step, disabled, aria_invalid:invalid,
                oninput: move |event| changed(event.value()),
            }
        }
    }
}

fn parameters(current: &Draft, disabled: bool, edit: Edit) -> Element {
    let settings = current.settings;
    let selected = current.invalid.is_empty() && settings == settings.preset.settings();
    let params = settings.params;
    let preset_value = if selected {
        settings.preset.as_ref().to_owned()
    } else {
        String::new()
    };
    macro_rules! input {
        ($ja:literal, $en:literal, $key:ident $([$idx:literal])?, $step:literal, $scale:literal) => {{
            let id = format!("policy-{}", stringify!($key $(_ $idx)?)).replace(' ', "");
            let invalid = current.invalid.contains(&id);
            let value = (f64::from(params.$key $([$idx])?) * $scale * 10_000.).round() / 10_000.;
            field(id.clone(), bilingual($ja.into(), $en.into()), value.to_string(), $step, disabled, invalid,
                move |text| {
                    let id = id.clone();
                    edit.call(Box::new(move |next| {
                    let read = text.parse::<f64>().ok().filter(|value| value.is_finite());
                    let valid = read.is_some_and(|value| {
                        let normalized = value / $scale;
                        let typed = normalized as _;
                        if (f64::from(typed) - normalized).abs() <= f64::EPSILON {
                            next.settings.params.$key $([$idx])? = typed;
                            true
                        } else { false }
                    });
                    if valid { next.invalid.remove(&id); } else { next.invalid.insert(id); }
                    }));
                })
        }};
    }
    macro_rules! flag {
        ($ja:literal, $en:literal, $key:ident) => {{
            let id = concat!("policy-", stringify!($key)).to_owned();
            rsx! { label {
                input { id, r#type:"checkbox", disabled, checked:params.$key,
                    onchange:move |event| {
                        let checked = event.checked();
                        edit.call(Box::new(move |next| next.settings.params.$key = checked));
                    } }
                {bilingual($ja.into(), $en.into())}
            } }
        }};
    }
    rsx! {
        section { class:"panel bullpen-settings",
            h2 { {tr("継投方針")} }
            p { class:"muted", {bilingual("救援の役割と継投方針は、投手の役割別起用を有効にした試合で適用します。".into(), "Relief roles and bullpen settings apply when pitching roles are enabled.".into())} }
            label {
                {bilingual("既定の方針".into(), "Policy preset".into())}
                select { id:format!("bullpen-policy"), disabled, value:preset_value,
                    onchange:move |event| if let Ok(preset) = event.value().parse::<Policy>() {
                        edit.call(Box::new(move |next| { next.settings = preset.settings(); next.invalid.clear(); }));
                    },
                    option { value:"", disabled:true, selected:!selected, {bilingual("手動設定".into(), "Custom".into())} }
                    for (preset, ja, en) in [(Policy::WinNow, "勝利優先", "Win now"), (Policy::Balanced, "バランス", "Balanced"), (Policy::Protect, "体調優先", "Protect arms")] {
                        option { value:preset.as_ref().to_owned(), selected:selected && settings.preset == preset, {bilingual(ja.into(), en.into())} }
                    }
                }
            }
            fieldset { legend { {bilingual("降板・続投の条件".into(), "Removal and handoff".into())} }
                div { class:"bullpen-fields",
                    {input!("通常時の交代疲労度 (%)", "Removal fatigue (%)", fatigue_limit, "0.1", 100.)}
                    {input!("接戦時の交代疲労度 (%)", "Close-game removal fatigue (%)", close_fatigue_limit, "0.1", 100.)}
                    {input!("通常の救援の球数上限", "Short relief pitch limit", short_relief_pitches, "0.25", 1.)}
                    {input!("ロング・敗戦処理の球数上限", "Long and mop-up pitch limit", long_relief_pitches, "0.25", 1.)}
                    {input!("ロング・敗戦処理の回頭交代球数", "Long and mop-up handoff pitches", long_handoff_pitches, "0.25", 1.)}
                    {input!("先発の球数による交代開始回", "Starter pitch-limit inning", starter_bulk_inning, "1", 1.)}
                    {input!("先発の回頭交代球数", "Starter handoff pitches", starter_bulk_pitches, "0.25", 1.)}
                    {input!("接戦時の先発交代開始回", "Close-game starter handoff inning", starter_close_inning, "1", 1.)}
                    {input!("接戦時の先発交代球数", "Close-game starter handoff pitches", starter_close_pitches, "0.25", 1.)}
                    {input!("終盤の先発交代開始回", "Late starter handoff inning", starter_late_inning, "1", 1.)}
                    {input!("終盤の先発交代点差（絶対値）", "Late starter handoff margin", starter_late_margin, "1", 1.)}
                    {flag!("接戦の回頭は球数にかかわらず先発交代を検討", "Consider a starter handoff at the start of a close inning regardless of pitches", hook_in_close_game)}
                }
            }
            fieldset { legend { {bilingual("接戦と連投の判定".into(), "Close games and consecutive outings".into())} }
                div { class:"bullpen-fields",
                    {input!("接戦の開始回", "Close-game first inning", close_inning, "1", 1.)}
                    {input!("接戦とみなす点差の下限", "Close-game minimum lead", close_min_lead, "1", 1.)}
                    {input!("接戦とみなす点差の上限", "Close-game maximum lead", close_max_lead, "1", 1.)}
                    {input!("3連投の例外となる点差の下限", "Minimum lead for third straight outing exception", streak_min_lead, "1", 1.)}
                    {input!("3連投の例外となる点差の上限", "Maximum lead for third straight outing exception", streak_max_lead, "1", 1.)}
                    {input!("2連投目の疲労段階", "Tier for second straight outing", streak_bands[0], "1", 1.)}
                    {input!("3連投目の疲労段階", "Tier for third straight outing", streak_bands[1], "1", 1.)}
                    {input!("例外条件での3連投目の疲労段階", "Tier for third straight outing in an exception", streak_bands[2], "1", 1.)}
                    {input!("4連投目以降の疲労段階", "Tier for fourth or later straight outing", streak_bands[3], "1", 1.)}
                }
            }
            fieldset { legend { {bilingual("救援候補の疲労評価".into(), "Reliever fatigue assessment".into())} }
                div { class:"bullpen-fields",
                    {input!("通常時の疲労倍率", "Normal fatigue multiplier", fatigue_scale, "0.01", 1.)}
                    {input!("接戦時の疲労倍率", "Close-game fatigue multiplier", close_fatigue_scale, "0.01", 1.)}
                    {input!("段階1の境界 (%)", "Tier 1 boundary (%)", fatigue_bands[0], "0.1", 100.)}
                    {input!("段階2の境界 (%)", "Tier 2 boundary (%)", fatigue_bands[1], "0.1", 100.)}
                    {input!("段階3の境界 (%)", "Tier 3 boundary (%)", fatigue_bands[2], "0.1", 100.)}
                    {input!("段階4の境界 (%)", "Tier 4 boundary (%)", fatigue_bands[3], "0.1", 100.)}
                    {input!("救援候補から外す疲労度 (%)", "Reliever exclusion fatigue (%)", candidate_limit, "0.1", 100.)}
                    {input!("緊急登板を認める登板中投手の疲労度 (%)", "Active-pitcher fatigue for emergency relief (%)", emergency_limit, "0.1", 100.)}
                    {input!("交代が必要なときだけ起用する段階", "Tier for necessary changes only", rest_tier, "1", 1.)}
                    {input!("緊急時のみ起用する段階", "Emergency-only tier", emergency_tier, "1", 1.)}
                    {input!("段階0の評価減点", "Tier 0 rating penalty", tier_penalties[0], "0.005", 1.)}
                    {input!("段階1の評価減点", "Tier 1 rating penalty", tier_penalties[1], "0.005", 1.)}
                    {input!("段階2の評価減点", "Tier 2 rating penalty", tier_penalties[2], "0.005", 1.)}
                    {input!("段階3の評価減点", "Tier 3 rating penalty", tier_penalties[3], "0.005", 1.)}
                    {input!("段階4の評価減点", "Tier 4 rating penalty", tier_penalties[4], "0.005", 1.)}
                }
            }
            fieldset { legend { {bilingual("場面別の救援起用".into(), "Situational relief roles".into())} }
                div { class:"bullpen-fields",
                    {input!("セットアッパー起用の開始回", "First setup inning", setup_inning, "1", 1.)}
                    {input!("抑え起用の開始回", "First closer inning", closer_inning, "1", 1.)}
                    {input!("セットアッパー・抑えを優先するリードの下限", "Minimum specialist lead", specialist_lead[0], "1", 1.)}
                    {input!("セットアッパー・抑えを優先するリードの上限", "Maximum specialist lead", specialist_lead[1], "1", 1.)}
                    {input!("敗戦処理を優先するビハインド", "Deficit for mop-up relief", mop_up_deficit, "1", 1.)}
                    {input!("ロングリリーフを優先する最終回", "Last inning favoring long relief", long_through_inning, "1", 1.)}
                    {input!("若手救援を優先する開始回", "First development relief inning", development_inning, "1", 1.)}
                    {input!("若手救援を優先する点差（絶対値）", "Development relief margin", development_margin, "1", 1.)}
                    {input!("若手救援の年齢上限", "Development reliever age limit", development_age, "1", 1.)}
                    {input!("若手救援を優先する疲労段階の上限", "Maximum development reliever tier", development_tier, "1", 1.)}
                    {flag!("同点でも抑えを優先", "Prefer the closer when tied", closer_when_tied)}
                    {flag!("1点ビハインドでもセットアッパーを優先", "Prefer setup when trailing by one", setup_when_one_behind)}
                }
            }
        }
    }
}
