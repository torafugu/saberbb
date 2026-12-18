use super::{ErrorPanel, blocking, tr};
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
        },
    }
}
