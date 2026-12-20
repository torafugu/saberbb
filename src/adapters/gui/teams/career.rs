use super::{ErrorPanel, bilingual, blocking, tr};
use crate::application::viewing::career;
use dioxus::prelude::*;

#[component]
pub(super) fn Career(id: i64, pitcher: bool) -> Element {
    let result =
        use_resource(move || async move { blocking(move || career::load(id, pitcher)).await });
    match result.read().as_ref() {
        None => rsx! {p{class:"loading","…"}},
        Some(Err(e)) => rsx! {ErrorPanel{message:e.clone()}},
        Some(Ok(None)) => rsx! {p{class:"empty",{tr("記録なし")}}},
        Some(Ok(Some(data))) => rsx! {
            section { class:"panel",
                if let Some((origin, pick)) = &data.draft {
                    p { {draft_label(origin, *pick)} }
                }
                if data.rows.is_empty() {
                    p {class:"empty",{tr("記録なし")}}
                } else {
                h3 { {tr(if pitcher {"投手成績"}else{"打者成績"})} }
                div { class:"table-scroll",
                    table { class:"career-table", class:if crate::I18nManager::global().is_japanese() {"vertical-labels"},
                        thead { tr {
                            for &label in &data.columns {
                                th { scope:"col", span { {tr(label)} } }
                            }
                        } }
                        tbody {
                            for row in &data.rows {
                                tr {
                                    for cell in row { td { "{cell}" } }
                                }
                            }
                        }
                        tfoot { tr {
                            th { colspan:"2", scope:"row", {tr("通算成績")} }
                            for cell in &data.total { td { "{cell}" } }
                        } }
                    }
                }
                }
            }
        },
    }
}

fn draft_label(origin: &str, pick: u16) -> String {
    let (ja, en) = match origin {
        "HighSchool" => ("高卒", "High school"),
        "University" => ("大卒", "University"),
        _ => ("社会人", "Corporate league"),
    };
    bilingual(
        format!("創設ドラフト 全体第{pick}位 ・ {ja}"),
        format!("Founding draft #{pick} · {en}"),
    )
}
