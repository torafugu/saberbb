use super::{blocking, locale::tr, tables::ErrorPanel};
use crate::{I18nManager, application::viewing};
use dioxus::prelude::*;

fn reason(code: &str) -> String {
    tr(match code {
        "coverage" => "守備位置の補充",
        "injury" => "負傷による入れ替え",
        "performance" => "成績による入れ替え",
        "fatigue" => "疲労による入れ替え",
        "vacancy" => "空き枠の補充",
        "manual" => "手動操作",
        other => other,
    })
}

#[component]
pub(super) fn Notices() -> Element {
    let notices = use_resource(|| async { blocking(viewing::notices).await });
    let mut month = use_signal(String::new);
    let mut kind = use_signal(String::new);
    let data = notices.read();
    let rows = match data.as_ref() {
        None => return rsx! { p {class:"loading", {tr("公示を読み込み中…")}} },
        Some(Err(e)) => return rsx! { ErrorPanel {message:e.clone()} },
        Some(Ok(rows)) => rows,
    };
    let mut months: Vec<_> = rows
        .iter()
        .map(|r| r.date.format("%Y-%m").to_string())
        .collect();
    months.dedup();
    let selected = month();
    let filter = kind();
    let visible: Vec<_> = rows
        .iter()
        .filter(|r| {
            (selected.is_empty() || r.date.format("%Y-%m").to_string() == selected)
                && (filter.is_empty() || r.active == (filter == "up"))
        })
        .collect();
    rsx! {
        div { class:"filters",
            label { {tr("公示月")}
                select {id:format!("notice-month"),value:month(),onchange:move |e|month.set(e.value()),
                    option {value:"",{tr("全期間")}}
                    for m in months { option {value:m.clone(),"{m}"} }
                }
            }
            label { {tr("区分")}
                select {id:format!("notice-kind"),value:kind(),onchange:move |e|kind.set(e.value()),
                    option {value:"",{tr("すべて")}}
                    option {value:"up",{tr("出場選手登録")}}
                    option {value:"down",{tr("登録抹消")}}
                }
            }
        }
        section {class:"panel", id:"registration-notices",
            if visible.is_empty() {
                p {class:"notice-empty",{tr("該当する公示はありません。")}}
            } else {
                div {class:"table-scroll",
                    table {class:"notice-table",
                        thead {tr {
                            for label in ["公示日","区分","チーム","守備位置","選手名","入れ替え理由","再登録可能日"] {
                                th { {tr(label)} }
                            }
                        }}
                        tbody {
                            for row in visible {
                                tr {key:"{row.id}",
                                    td {"{row.date}"}
                                    td {class:if row.active {"notice-up"} else {"notice-down"},
                                        {tr(if row.active {"出場選手登録"} else {"登録抹消"})}
                                    }
                                    td {"{row.team}"}
                                    td { {row.position.map(|p| p.long().to_string()).unwrap_or_default()} }
                                    td { {I18nManager::global().full_name(&row.first,&row.last)} }
                                    td { {reason(&row.reason)} }
                                    td { {row.eligible.map(|d|d.to_string()).unwrap_or_else(||"—".into())} }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
