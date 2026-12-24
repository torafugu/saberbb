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
                if let Some((origin, pick, year)) = &data.draft {
                    p { {draft_label(origin, *pick, *year)} }
                }
                if !data.pitches.is_empty() {
                    h3 { {bilingual("球種の習得状況".into(), "Pitch development".into())} }
                    for pitch in &data.pitches {
                        div { "{pitch.kind}　", {stage(pitch.mastery, pitch.learned)} }
                    }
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

fn draft_label(origin: &str, pick: u16, year: Option<u16>) -> String {
    let (ja, en) = match origin {
        "HighSchool" => ("高卒", "High school"),
        "University" => ("大卒", "University"),
        _ => ("社会人", "Corporate league"),
    };
    if let Some(y) = year {
        return bilingual(
            format!("{y}年ドラフト 全体第{pick}位 ・ {ja}"),
            format!("{y} draft #{pick} · {en}"),
        );
    }
    bilingual(
        format!("創設ドラフト 全体第{pick}位 ・ {ja}"),
        format!("Founding draft #{pick} · {en}"),
    )
}

fn stage(mastery: f64, learned: bool) -> String {
    let (ja, en) = if mastery < 20. {
        ("練習中", "Training")
    } else if mastery < 40. {
        ("試投中", "Testing")
    } else if learned && mastery < 60. {
        ("限定起用", "Limited use")
    } else if mastery >= 80. {
        ("得意球", "Plus pitch")
    } else {
        ("実戦使用", "Active")
    };
    bilingual(ja.into(), en.into())
}
