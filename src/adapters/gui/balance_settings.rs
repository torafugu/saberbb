use crate::adapters::gui::locale::{bilingual, tr};
use crate::application::management;
use crate::config::SimulationConfig;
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

const BATTING: &[Field] = &[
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
        key: "swing_timing_execution_compression_scale",
        ja: "振り出し時刻のばらつきに使う能力値の圧縮尺度（空欄で無効）",
        en: "Swing timing jitter rating compression scale (blank to disable)",
        kind: OptionalNumber,
    },
    Field {
        key: "observe_pitch_timing",
        ja: "投球を見て到達時刻を更新",
        en: "Update timing from pitch observation",
        kind: Toggle,
    },
    Field {
        key: "batting_eye_timing_compression_scale",
        ja: "投球到達時刻の推定に使う選球眼の圧縮尺度（空欄で無効）",
        en: "Pitch timing batting-eye compression scale (blank to disable)",
        kind: OptionalNumber,
    },
    Field {
        key: "batting_timing_or_correction",
        ja: "選球眼・スイングタイミングの上位補正（OR）",
        en: "Upper-tail batting-eye or swing-timing correction",
        kind: Toggle,
    },
    Field {
        key: "swing_speed_bonus_ms",
        ja: "スイング速度の加算（m/s）",
        en: "Swing speed bonus (m/s)",
        kind: Number,
    },
    Field {
        key: "swing_speed_cap_ms",
        ja: "スイング速度の上限（m/s）",
        en: "Swing speed cap (m/s)",
        kind: Number,
    },
    Field {
        key: "bat_transfer_scale",
        ja: "打球へのバット速度寄与の倍率",
        en: "Bat contribution to exit speed",
        kind: Number,
    },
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

const SCHEDULED: &[Field] = &[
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
    [BATTING, PITCHING, SCHEDULED].into_iter().flatten()
}

type Draft = HashMap<&'static str, String>;

fn to_draft(settings: &SimulationConfig) -> Draft {
    let values = serde_json::to_value(settings).expect("valid simulation settings");
    fields()
        .map(|field| {
            let value = &values[field.key];
            let input = match value {
                Value::Null => String::new(),
                Value::String(value) => value.clone(),
                value => value.to_string(),
            };
            (field.key, input)
        })
        .collect()
}

fn parse_draft(draft: &Draft) -> Result<SimulationConfig> {
    let values = fields()
        .map(|field| Ok((field.key.into(), field.value(&draft[field.key])?)))
        .collect::<Result<serde_json::Map<String, Value>>>()?;
    let settings: SimulationConfig = serde_json::from_value(Value::Object(values))?;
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
    let dirty = *draft.read() != *saved.read();
    rsx! {
        section { class: "panel management-card balance-settings",
            h2 { {tr("バランス設定")} }
            p { {bilingual(
                "設定は現在のデータベースに保存され、次に処理する試合から適用されます。".into(),
                "Settings are stored in the current database and apply to games processed next.".into()
            )} }
            for (ja, en, group) in [("打撃", "Batting", BATTING), ("投球・捕球", "Pitching and catching", PITCHING), ("試合進行", "Game processing", SCHEDULED)] {
                fieldset { class: "balance-group", disabled,
                    legend { {bilingual(ja.into(), en.into())} }
                    for field in group {
                        SettingField {key: "{field.key}", field: *field, draft}
                    }
                }
            }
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
    fn form_round_trips_every_setting_and_retains_integer_seed_precision() {
        let settings = SimulationConfig {
            batter_pitch_adaptation: PitchAdaptationMode::Familiarity,
            swing_timing_execution_compression_scale: Some(0.5),
            batting_eye_timing_compression_scale: Some(0.5),
            batting_timing_or_correction: true,
            position_player_execution_fatigue: false,
            player_injuries: false,
            player_form: false,
            scheduled_game_seed: Some(u64::MAX),
            ..Default::default()
        };
        let mut draft = to_draft(&settings);
        let serialized = serde_json::to_value(&settings).unwrap();
        assert_eq!(draft.len(), serialized.as_object().unwrap().len());
        assert!(
            serialized
                .as_object()
                .unwrap()
                .keys()
                .all(|key| draft.contains_key(key.as_str()))
        );
        assert_eq!(parse_draft(&draft).unwrap(), settings);
        draft.insert("scheduled_game_seed", String::new());
        assert_eq!(parse_draft(&draft).unwrap().scheduled_game_seed, None);
    }
}
