use super::locale::tr;
use dioxus::prelude::*;
use crate::application::viewing::TableData;

pub(super) fn compare_cells(a: &str, b: &str) -> std::cmp::Ordering {
    match (a.parse::<f64>(), b.parse::<f64>()) {
        (Ok(a), Ok(b)) => a.total_cmp(&b),
        _ => a.to_lowercase().cmp(&b.to_lowercase()),
    }
}

#[component]
pub(super) fn DataTable(
    data: TableData,
    #[props(default = true)] interactive: bool,
    #[props(default = true)] searchable: bool,
    #[props(default = true)] paginated: bool,
    #[props(default = true)] show_heading: bool,
    #[props(default)] show_rank: bool,
    #[props(default)] initial_sort: Option<(usize, bool)>,
    #[props(default)] empty_message: Option<&'static str>,
    #[props(default)] action_columns: Vec<usize>,
    #[props(default)] on_header_click: Option<EventHandler<usize>>,
    #[props(default)] action_cells: Vec<(usize, usize)>,
    #[props(default)] on_cell_click: Option<EventHandler<(usize, usize)>>,
) -> Element {
    let mut search = use_signal(String::new);
    let mut sort = use_signal(|| initial_sort);
    let mut page = use_signal(|| 0usize);
    let query = if searchable {search().to_lowercase()} else {String::new()};
    let mut rows: Vec<_> = data.rows.iter().filter(|r| query.is_empty() || r.iter().any(|c| c.to_lowercase().contains(&query))).cloned().collect();
    if let Some((column, descending)) = sort() {
        rows.sort_by(|a,b| {
            let a = a.get(column).map(String::as_str).unwrap_or("");
            let b = b.get(column).map(String::as_str).unwrap_or("");
            (a == "—").cmp(&(b == "—")).then_with(|| {
                let order = compare_cells(a, b);
                if descending { order.reverse() } else { order }
            })
        });
    }
    let pages = rows.len().div_ceil(100).max(1);
    let current = page().min(pages - 1);
    let start = if interactive && paginated { current * 100 } else { 0 };
    let visible = rows
        .iter()
        .skip(start)
        .take(if interactive && paginated { 100 } else { usize::MAX });
    rsx! {
        section { class: if data.title=="順位表" {"panel data-panel standings-panel"}else{"panel data-panel"},
            if show_heading {
                div { class: "section-heading",
                    h3 { {tr(&data.title)} }
                    if interactive && searchable {
                        input { id:format!("table-search"), r#type: "search", aria_label: tr("表を検索"), placeholder: tr("選手・チームを検索…"), value: search,
                            oninput: move |e| { search.set(e.value()); page.set(0); } }
                    }
                }
            }
            if rows.is_empty() {
                p { class: "empty",
                    {tr(empty_message.unwrap_or("表示できるデータがありません。管理画面で作成・進行できます。"))}
                }
            }
            div { class: "table-scroll",
                table { class:match data.title.as_str() {"順位表"=>"standings-table","打撃成績"=>"batting-table","投手成績"=>"pitching-table","守備成績"=>"fielding-table","投球基本能力" | "打撃能力"=>"two-column-abilities",_=>""},
                    thead { tr {
                        if show_rank { th { class: "row-rank", scope: "col", {tr("順位")} } }
                        for (i, column) in data.columns.iter().enumerate() {
                            th { aria_sort: if sort().is_some_and(|(c,_)|c==i) { if sort().unwrap().1 { "descending" } else { "ascending" } } else { "none" },
                                if interactive {
                                    button {
                                        id: format!("sort-{}", i + usize::from(show_rank)),
                                        onclick: move |_| {
                                            let descending = sort().is_some_and(|(c, d)| c == i && !d);
                                            sort.set(Some((i, descending)));
                                            page.set(0);
                                        },
                                        {tr(column)}
                                    }
                                } else if let Some(on_click) = on_header_click.filter(|_| action_columns.contains(&i)) {
                                    button {
                                        id: "table-header-action-{i}",
                                        class: "table-header-action",
                                        onclick: move |_| on_click.call(i),
                                        {tr(column)}
                                    }
                                } else { {tr(column)} }
                            }
                        }
                    } }
                    tbody {
                        for (index, row) in visible.enumerate() {
                            tr { key: "{index}",
                                if show_rank { td { class: "row-rank", "{start + index + 1}" } }
                                for (column, cell) in row.iter().enumerate() {
                                    td { title: cell.clone(),
                                        if let Some(on_click) = on_cell_click.filter(|_| !interactive && action_cells.contains(&(index, column))) {
                                            button {
                                                id: "table-cell-action-{index}-{column}",
                                                class: "table-cell-action",
                                                onclick: move |_| on_click.call((index, column)),
                                                "{cell}"
                                            }
                                        } else {
                                            "{cell}"
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if interactive && paginated {
                div { class: "pagination",
                    span { {format!("{} {}",rows.len(),tr("件"))} }
                    button { id:format!("table-page-prev"), disabled: current==0, onclick: move |_| page.set(current.saturating_sub(1)), {tr("前へ")} }
                    span { "{current+1} / {pages}" }
                    button { id:format!("table-page-next"), disabled: current+1>=pages, onclick: move |_| page.set((current+1).min(pages-1)), {tr("次へ")} }
                }
            }
        }
    }
}

fn error_help(message: &str) -> &'static str {
    if message.contains("database is locked") || message.contains("database is busy") {
        "別の処理がDBを使用中です。集計・試合保存の完了を待ち、DB編集ツールのトランザクションを終了して再読み込みしてください。"
    } else {
        "DB設定と初期化を確認し、再読み込みしてください。"
    }
}

#[component]
pub(super) fn ErrorPanel(message: String) -> Element {
    rsx! { div { class: "error", role: "alert", h3 { {tr("読み込みできませんでした")} } p { "{message}" } p { {tr(error_help(&message))} } } }
}

#[cfg(all(test, feature="gui-tests"))]
mod tests {
    use super::*;
    #[test]
    fn numeric_columns_sort_numerically() {
        assert!(compare_cells("12", "3").is_gt());
        assert!(compare_cells(".250", ".310").is_lt());
    }
    #[test]
    fn standings_without_pagination_render_every_team_and_keep_sorting() {
        fn fixture()->Element {
            rsx! {DataTable {data:TableData::new("順位表", &["チーム"],(0..110).map(|i|vec![format!("Team{i}")]).collect()),searchable:false,paginated:false}}
        }
        let mut dom=VirtualDom::new(fixture);dom.rebuild_in_place();
        let html=dioxus_ssr::render(&dom);
        assert_eq!(html.matches("<tbody>").count(),1);
        assert!(html.contains("Team109"));assert!(html.contains("id=\"sort-0\""));
        assert!(!html.contains("pagination"));assert!(!html.contains("table-search"));
    }
    #[test]
    fn ssr_table_escapes_names_and_preserves_table_structure() {
        fn fixture() -> Element {
            rsx! { DataTable { data: TableData::new("打撃成績", &["選手","HR"],vec![vec!["<script>alert(1)</script>".into(),"12".into()]]), interactive:false } }
        }
        let mut dom = VirtualDom::new(fixture); dom.rebuild_in_place();
        let html = dioxus_ssr::render(&dom);
        assert!(html.contains("<table")); assert!(html.contains("&#60;script&#62;")); assert!(!html.contains("<script>alert"));
    }
}

#[cfg(test)]
mod lock_error_tests {
    #[test]
    fn locked_database_does_not_suggest_initializing_the_database() {
        let help = super::error_help("Internal error: database is locked: Error code 5");
        assert!(help.contains("完了を待ち"));
        assert!(!help.contains("初期化"));
    }
}
