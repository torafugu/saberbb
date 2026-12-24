use crate::adapters::gui::locale::{bilingual, tr};
use crate::application::management;
use crate::config::SimulationConfig;
use crate::domain::resolver::batting_resolver::SCHEDULED_BAT_TRANSFER_SCALE;
use anyhow::{Context, Result, ensure};
use dioxus::prelude::*;
use serde_json::{Value, json};
use std::collections::HashMap;

#[component]
pub(super) fn BalanceSettings(busy: bool) -> Element {
    let settings = use_resource(|| async {
        crate::adapters::gui::blocking(management::load_balance_settings).await
    });
    match settings.read().as_ref() {
        Some(Ok(settings)) => rsx! { SettingsForm {initial: settings.clone(), busy} },
        Some(Err(error)) => rsx! { p { class: "error", role: "alert", "{error}" } },
        None => {
            rsx! { p { class: "loading", {bilingual("設定を読み込み中…".into(), "Loading settings…".into())} } }
        }
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Number,
    OptionalNumber,
    Seed,
    Toggle,
    Select(&'static [(&'static str, &'static str, &'static str)]),
}

#[derive(Clone, Copy)]
struct Field {
    key: &'static str,
    ja: &'static str,
    en: &'static str,
    kind: Kind,
}

impl Field {
    fn label(self) -> String {
        bilingual(self.ja.into(), self.en.into())
    }

    fn value(self, input: &str) -> Result<Value> {
        let input = input.trim();
        Ok(match self.kind {
            Kind::Toggle => json!(input == "true"),
            Kind::Select(_) => json!(input),
            Kind::OptionalNumber | Kind::Seed if input.is_empty() => Value::Null,
            Kind::Seed => json!(input.parse::<u64>().with_context(|| self.key)?),
            Kind::Number | Kind::OptionalNumber => {
                let value: f64 = input.parse().with_context(|| self.key)?;
                ensure!(value.is_finite(), "{} must be finite", self.key);
                json!(value)
            }
        })
    }
}

use Kind::{Number, OptionalNumber, Seed, Select, Toggle};

const BATTING_MODEL: &[Field] = &[
    Field {
        key: "batter_pitch_adaptation",
        ja: "打者の配球への適応",
        en: "Batter pitch adaptation",
        kind: Select(&[
            ("off", "なし", "Off"),
            ("prediction", "配球予測", "Prediction"),
            ("familiarity", "球種への慣れ", "Familiarity"),
            (
                "both",
                "配球予測と球種への慣れ",
                "Prediction and familiarity",
            ),
        ]),
    },
    Field {
        key: "swing_execution",
        ja: "スイング誤差モデル",
        en: "Swing error model",
        kind: Select(&[
            ("legacy", "従来モデル", "Legacy"),
            ("gaussian", "正規分布", "Gaussian"),
            ("mixture", "混合分布", "Mixture"),
        ]),
    },
    Field {
        key: "observe_pitch_timing",
        ja: "投球を見て到達時刻を更新",
        en: "Update timing from pitch observation",
        kind: Toggle,
    },
    Field {
        key: "batting_timing_or_correction",
        ja: "選球眼・スイングタイミングの上位補正（OR）",
        en: "Upper-tail batting-eye or swing-timing correction",
        kind: Toggle,
    },
];

const fn attribute_fields(keys: [&'static str; 4]) -> [Field; 4] {
    let [cap, multiplier, offset, upper] = keys;
    [
        Field {
            key: cap,
            ja: "上限（空欄で上限なし）",
            en: "Cap (blank for no cap)",
            kind: OptionalNumber,
        },
        Field {
            key: multiplier,
            ja: "倍率",
            en: "Multiplier",
            kind: Number,
        },
        Field {
            key: offset,
            ja: "固定加算値",
            en: "Offset",
            kind: Number,
        },
        Field {
            key: upper,
            ja: "上位補正",
            en: "Upper-tail correction",
            kind: Toggle,
        },
    ]
}

const SPEED_DETAIL: &[Field] = &[Field {
    key: "bat_transfer_scale",
    ja: "打球へのバット速度寄与の倍率",
    en: "Bat contribution to exit speed",
    kind: Number,
}];

const EYE_DETAIL: &[Field] = &[Field {
    key: "batting_eye_timing_compression_scale",
    ja: "投球到達時刻の推定に使う選球眼の圧縮尺度（空欄で無効）",
    en: "Pitch timing batting-eye compression scale (blank to disable)",
    kind: OptionalNumber,
}];

const TIMING_DETAIL: &[Field] = &[Field {
    key: "swing_timing_execution_compression_scale",
    ja: "振り出し時刻のばらつきに使う能力値の圧縮尺度（空欄で無効）",
    en: "Swing timing jitter rating compression scale (blank to disable)",
    kind: OptionalNumber,
}];

const CONTROL_DETAIL: &[Field] = &[
    Field {
        key: "bat_control_upper_spatial_retention",
        ja: "高いバットコントロールの位置補正の残存割合",
        en: "Upper bat-control spatial retention",
        kind: Number,
    },
    Field {
        key: "bat_control_upper_timing_retention",
        ja: "高いバットコントロールのタイミング補正の残存割合",
        en: "Upper bat-control timing retention",
        kind: Number,
    },
];

struct BattingAttributeFields {
    ja: &'static str,
    en: &'static str,
    fields: [Field; 4],
    details: &'static [Field],
}

const ATTRIBUTES: &[BattingAttributeFields] = &[
    BattingAttributeFields {
        ja: "スイング速度（m/s）",
        en: "Swing speed (m/s)",
        fields: attribute_fields([
            "swing_speed_cap_ms",
            "swing_speed_multiplier",
            "swing_speed_bonus_ms",
            "swing_speed_upper_correction",
        ]),
        details: SPEED_DETAIL,
    },
    BattingAttributeFields {
        ja: "スイングパワー",
        en: "Swing power",
        fields: attribute_fields([
            "swing_power.cap",
            "swing_power.multiplier",
            "swing_power.offset",
            "swing_power.upper_correction",
        ]),
        details: &[],
    },
    BattingAttributeFields {
        ja: "選球眼",
        en: "Batting eye",
        fields: attribute_fields([
            "batting_eye.cap",
            "batting_eye.multiplier",
            "batting_eye.offset",
            "batting_eye.upper_correction",
        ]),
        details: EYE_DETAIL,
    },
    BattingAttributeFields {
        ja: "スイングタイミング",
        en: "Swing timing",
        fields: attribute_fields([
            "swing_timing.cap",
            "swing_timing.multiplier",
            "swing_timing.offset",
            "swing_timing.upper_correction",
        ]),
        details: TIMING_DETAIL,
    },
    BattingAttributeFields {
        ja: "バットコントロール",
        en: "Bat control",
        fields: attribute_fields([
            "bat_control.cap",
            "bat_control.multiplier",
            "bat_control.offset",
            "bat_control.upper_correction",
        ]),
        details: CONTROL_DETAIL,
    },
    BattingAttributeFields {
        ja: "アタックアングル（°）",
        en: "Attack angle (°)",
        fields: attribute_fields([
            "attack_angle.cap",
            "attack_angle.multiplier",
            "attack_angle.offset",
            "attack_angle.upper_correction",
        ]),
        details: &[],
    },
];

const PITCHING: &[Field] = &[
    Field {
        key: "pitch_execution_fatigue",
        ja: "疲労による投球精度低下",
        en: "Pitch execution fatigue",
        kind: Toggle,
    },
    Field {
        key: "catcher_blocking",
        ja: "捕手のブロッキング",
        en: "Catcher blocking",
        kind: Toggle,
    },
    Field {
        key: "pitch_border_1_2",
        ja: "1–2でゾーンの縁を狙う",
        en: "Target the strike-zone border at 1–2",
        kind: Toggle,
    },
    Field {
        key: "pitch_third_base_risk_weight",
        ja: "三塁走者がいるときの暴投リスクの重み",
        en: "Wild-pitch risk weight with a runner on third",
        kind: Number,
    },
    Field {
        key: "pitch_location_error_floor",
        ja: "投球位置誤差の下限",
        en: "Pitch location error floor",
        kind: Number,
    },
    Field {
        key: "pitch_location_irreducible_error",
        ja: "投球位置の不可避誤差",
        en: "Irreducible pitch location error",
        kind: Number,
    },
    Field {
        key: "pitch_control_cap",
        ja: "制球力の上限（空欄で上限なし）",
        en: "Pitch control cap (blank for no cap)",
        kind: OptionalNumber,
    },
    Field {
        key: "pitch_control_above_cap_scale",
        ja: "制球力が上限を超えた分の倍率",
        en: "Pitch control scale above the cap",
        kind: Number,
    },
    Field {
        key: "pitch_around_0_2_edge_scale",
        ja: "0–2でボール球を交えるときに縁を狙う確率の倍率",
        en: "Pitch-around edge probability scale at 0–2",
        kind: Number,
    },
];

const WEAR: &[Field] = &[
    Field {
        key: "career_wear.retention",
        ja: "翌年への残存率（0以上1未満）",
        en: "Annual retention [0, 1)",
        kind: Number,
    },
    Field {
        key: "career_wear.normal",
        ja: "通常負荷係数（0〜1）",
        en: "Base strain [0, 1]",
        kind: Number,
    },
    Field {
        key: "career_wear.overload",
        ja: "過負荷係数（0〜1）",
        en: "Overload [0, 1]",
        kind: Number,
    },
    Field {
        key: "career_wear.permanent",
        ja: "過負荷による永久損耗係数（0〜1）",
        en: "Permanent overload damage [0, 1]",
        kind: Number,
    },
];

const SCHEDULED: &[Field] = &[
    Field {
        key: "pitcher_roles",
        ja: "投手の役割別起用",
        en: "Use pitching roles",
        kind: Toggle,
    },
    Field {
        key: "outfield_turn_max_sec",
        ja: "外野手の最大反転時間（秒、0〜1.2、0で無効）",
        en: "Maximum outfield turn time (seconds, 0–1.2, 0 disables)",
        kind: Number,
    },
    Field {
        key: "position_player_execution_fatigue",
        ja: "野手の疲労による能力低下",
        en: "Position-player execution fatigue",
        kind: Toggle,
    },
    Field {
        key: "player_form",
        ja: "選手の好不調",
        en: "Player form",
        kind: Toggle,
    },
    Field {
        key: "player_injuries",
        ja: "選手のケガ",
        en: "Player injuries",
        kind: Toggle,
    },
    Field {
        key: "scheduled_game_seed",
        ja: "試合進行の乱数シード（空欄でランダム）",
        en: "Scheduled game seed (blank for random)",
        kind: Seed,
    },
];

fn fields() -> impl Iterator<Item = &'static Field> {
    [BATTING_MODEL, PITCHING, SCHEDULED, WEAR]
        .into_iter()
        .flatten()
        .chain(
            ATTRIBUTES
                .iter()
                .flat_map(|attribute| attribute.fields.iter().chain(attribute.details)),
        )
}

pub(super) type Draft = HashMap<&'static str, String>;

pub(super) fn to_draft(settings: &SimulationConfig) -> Draft {
    let values = serde_json::to_value(settings).expect("valid simulation settings");
    fields()
        .map(|field| {
            let value = if let Some((attribute, key)) = field.key.split_once('.') {
                &values[attribute][key]
            } else {
                &values[field.key]
            };
            // DB profiles and replay diagnostics use the absolute physical coefficient.
            // Both the editor and the lab present it relative to the calibrated baseline.
            let input = match value {
                Value::Number(n) if field.key == "bat_transfer_scale" => {
                    json!(n.as_f64().unwrap() / SCHEDULED_BAT_TRANSFER_SCALE).to_string()
                }
                Value::Null => String::new(),
                Value::String(value) => value.clone(),
                value => value.to_string(),
            };
            (field.key, input)
        })
        .collect()
}

pub(super) fn parse_draft(draft: &Draft) -> Result<SimulationConfig> {
    let mut values = json!({});
    for field in fields() {
        let mut value = field.value(&draft[field.key])?;
        if field.key == "bat_transfer_scale" {
            let factor = value.as_f64().unwrap();
            ensure!(
                factor > 0.0 && factor <= 1.0 / SCHEDULED_BAT_TRANSFER_SCALE,
                "bat_transfer_scale: 0 < multiplier <= {}",
                1.0 / SCHEDULED_BAT_TRANSFER_SCALE
            );
            // Avoid a one-ULP drift when a historical hundredth (e.g. 0.99)
            // is divided by the baseline and saved again.
            let raw = factor * SCHEDULED_BAT_TRANSFER_SCALE;
            let hundredth = (raw * 100.0).round() / 100.0;
            value = json!(if (hundredth - raw).abs() <= f64::EPSILON * raw {
                hundredth
            } else {
                raw
            });
        }
        if let Some((attribute, key)) = field.key.split_once('.') {
            values[attribute][key] = value;
        } else {
            values[field.key] = value;
        }
    }
    let settings: SimulationConfig = serde_json::from_value(values)?;
    settings.validate()?;
    Ok(settings)
}

#[component]
fn SettingsForm(initial: SimulationConfig, busy: bool) -> Element {
    let mut saved = use_signal(|| to_draft(&initial));
    let mut draft = use_signal(|| saved.peek().clone());
    let mut saving = use_signal(|| false);
    let mut outcome = use_signal(|| None::<Result<(), String>>);
    let disabled = busy || saving();
    let save_id = "balance-save";
    let reset_id = "balance-reset-defaults";
    let dirty = *draft.read() != *saved.read();
    let defaults = use_hook(|| to_draft(&SimulationConfig::default()));
    let at_defaults = *draft.read() == defaults;
    rsx! {
        section { class: "panel management-card balance-settings",
            h2 { {tr("バランス設定")} }
            p { {bilingual(
                "設定は現在のデータベースに保存され、次に処理する試合から適用されます。".into(),
                "Settings are stored in the current database and apply to games processed next.".into()
            )} }
            BalanceFields { draft, disabled, laboratory: false }
            div { class: "toolbar",
                button { id: save_id, class: "primary", disabled: disabled || !dirty,
                    onclick: move |_| {
                        let submitted = draft.peek().clone();
                        match parse_draft(&submitted) {
                            Ok(settings) => {
                                saving.set(true);
                                outcome.set(None);
                                spawn(async move {
                                    let result = crate::adapters::gui::blocking(move || management::save_balance_settings(&settings)).await;
                                    if result.is_ok() {
                                        saved.set(submitted);
                                    }
                                    outcome.set(Some(result));
                                    saving.set(false);
                                });
                            }
                            Err(error) => outcome.set(Some(Err(format!("{error:#}")))),
                        }
                    },
                    {bilingual("保存".into(), "Save".into())}
                }
                button { id: reset_id, disabled: disabled || at_defaults,
                    onclick: move |_| {
                        draft.set(defaults.clone());
                        outcome.set(None);
                    },
                    {bilingual("デフォルトに戻す".into(), "Restore defaults".into())}
                }
                button { disabled: disabled || !dirty, onclick: move |_| {
                        draft.set(saved.peek().clone());
                        outcome.set(None);
                    },
                    {bilingual("変更を取り消す".into(), "Discard changes".into())}
                }
            }
            if let Some(result) = outcome.read().as_ref() {
                match result {
                    Ok(()) => rsx! { p {role: "status", {bilingual("保存しました。".into(), "Settings saved.".into())}} },
                    Err(error) => rsx! { p {class: "validation", role: "alert", "{error}"} },
                }
            }
        }
    }
}

#[component]
pub(super) fn BalanceFields(draft: Signal<Draft>, disabled: bool, laboratory: bool) -> Element {
    rsx! {
            fieldset { class: "balance-group balance-batting", disabled,
                legend { {bilingual("打撃".into(), "Batting".into())} }
                div { class: "balance-fields",
                    for field in BATTING_MODEL {
                        SettingField {key: "{field.key}", field: *field, draft}
                    }
                }
                p { class: "balance-attribute-help", {bilingual(
                    "試合で使う能力値は、倍率、固定加算、上限、上位補正の順に調整します。".into(),
                    "Game ratings are adjusted in this order: multiplier, offset, cap, upper-tail correction.".into()
                )} }
                div { class: "balance-attributes",
                    for attribute in ATTRIBUTES {
                        fieldset { class: "balance-attribute", key: "{attribute.en}",
                            legend { {bilingual(attribute.ja.into(), attribute.en.into())} }
                            div { class: "balance-fields",
                                for field in attribute.fields {
                                    SettingField {key: "{field.key}", field, draft}
                                }
                            }
                            if !attribute.details.is_empty() {
                                details {
                                    summary {
                                        {bilingual("詳細設定".into(), "Advanced settings".into())}
                                        if attribute.details[0].key == "bat_transfer_scale" {
                                            {bilingual(
                                                format!("（打球への寄与倍率 {}）", draft.read()["bat_transfer_scale"]),
                                                format!(" (bat contribution {})", draft.read()["bat_transfer_scale"]),
                                            )}
                                        }
                                    }
                                    div { class: "balance-fields",
                                        for field in attribute.details {
                                            SettingField {key: "{field.key}", field: *field, draft}
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            for (ja, en, group) in [("投球・捕球", "Pitching and catching", PITCHING), ("試合進行", "Game processing", SCHEDULED), ("勤続疲労（年度更新時）", "Career wear at rollover", WEAR)] {
                if !laboratory || group[0].key == PITCHING[0].key {
                fieldset { class: "balance-group", disabled,
                    legend { {bilingual(ja.into(), en.into())} }
                    for field in group {
                        if !laboratory || !matches!(field.key, "pitcher_roles" | "pitch_execution_fatigue" | "pitch_third_base_risk_weight") {
                            SettingField {key: "{field.key}", field: *field, draft}
                        }
                    }
                }
                }
            }
    }
}

impl PartialEq for Field {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
    }
}

#[component]
fn SettingField(field: Field, mut draft: Signal<Draft>) -> Element {
    let value = draft.read()[field.key].clone();
    let id = format!("balance-{}", field.key);
    let label = field.label();
    match field.kind {
        Toggle => rsx! {
            label { class: "diagnostics-option", r#for: id.clone(),
                input { id, r#type: "checkbox", checked: value == "true",
                    onchange: move |event| { draft.write().insert(field.key, event.checked().to_string()); }
                }
                "{label}"
            }
        },
        Select(options) => rsx! {
            div {
                label { r#for: id.clone(), "{label}" }
                select { id, value: value.clone(),
                    onchange: move |event| { draft.write().insert(field.key, event.value()); },
                    for (key, ja, en) in options {
                        option { value: *key, selected: *key == value, {bilingual((*ja).into(), (*en).into())} }
                    }
                }
            }
        },
        _ => rsx! {
            div {
                label { r#for: id.clone(), "{label}" }
                input { id, r#type: if matches!(field.kind, Seed) { "text" } else { "number" },
                    inputmode: if matches!(field.kind, Seed) { "numeric" } else { "decimal" }, step: "any", value,
                    oninput: move |event| { draft.write().insert(field.key, event.value()); }
                }
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::shared::batter_pitch_history::PitchAdaptationMode;

    #[test]
    fn wear_settings_round_trip_and_validate() {
        let mut draft = to_draft(&SimulationConfig::default());
        draft.insert("career_wear.normal", "0.025".into());
        assert_eq!(parse_draft(&draft).unwrap().career_wear.normal, 0.025);
        draft.insert("career_wear.retention", "1".into());
        assert!(parse_draft(&draft).is_err());
    }

    #[test]
    fn normalized_bat_transfer_keeps_previous_profiles() {
        let mut draft = to_draft(&SimulationConfig::default());
        assert_eq!(draft["bat_transfer_scale"], "1.0");
        assert_eq!(parse_draft(&draft).unwrap().bat_transfer_scale, 0.98);
        for raw in [0.97, 0.98, 0.99, 1.0] {
            let saved = SimulationConfig {
                bat_transfer_scale: raw,
                ..Default::default()
            };
            assert_eq!(parse_draft(&to_draft(&saved)).unwrap(), saved);
        }
        draft.insert("bat_transfer_scale", "0.9".into());
        assert_eq!(parse_draft(&draft).unwrap().bat_transfer_scale, 0.9 * 0.98);
    }

    #[test]
    fn form_round_trips_every_setting_and_retains_integer_seed_precision() {
        let settings = SimulationConfig {
            batter_pitch_adaptation: PitchAdaptationMode::Familiarity,
            outfield_turn_max_sec: 0.9,
            swing_timing_execution_compression_scale: Some(0.5),
            batting_eye_timing_compression_scale: Some(0.5),
            batting_timing_or_correction: true,
            position_player_execution_fatigue: false,
            pitcher_roles: true,
            player_injuries: false,
            player_form: false,
            scheduled_game_seed: Some(u64::MAX),
            ..Default::default()
        };
        let mut draft = to_draft(&settings);
        assert_eq!(parse_draft(&draft).unwrap(), settings);
        draft.insert("swing_power.multiplier", "1.25".into());
        draft.insert("swing_speed_cap_ms", String::new());
        let custom = parse_draft(&draft).unwrap();
        assert_eq!(custom.swing_power.multiplier, 1.25);
        assert_eq!(custom.swing_speed_cap_ms, None);
        draft.insert("scheduled_game_seed", String::new());
        assert_eq!(parse_draft(&draft).unwrap().scheduled_game_seed, None);
    }
}
