use super::*;

pub(super) fn panel(
    preview: &live::Preview,
    selected: &BTreeSet<i64>,
    missing: &[Position],
    mut edits: Signal<Option<BTreeSet<i64>>>,
) -> Element {
    let groups = [
        ("投手", &[Position::P][..]),
        ("捕手", &[Position::C][..]),
        (
            "内野手",
            &[
                Position::FB,
                Position::SB,
                Position::TB,
                Position::SS,
                Position::DH,
            ][..],
        ),
        ("外野手", &[Position::LF, Position::CF, Position::RF][..]),
    ];
    rsx! {
        section { class:"game-bench",
            div { class:"bench-heading",
                h3 { {tr("ベンチ入り")} }
                strong { id:"bench-count", aria_live:"polite", "{selected.len()} / {LIMIT}" }
                button { id:format!("bench-reset"), disabled: edits.read().is_none(), onclick:move |_| edits.set(None), {tr("自動選出に戻す")} }
            }
            p { class:"muted", {tr("手動進行はチェックした選手で開始します。自動進行は能力・実績・疲労度から選び直します。投手は疲労度を優先します。")} }
            if !missing.is_empty() {
                p {role:"alert", {tr("手動進行に必要な守備位置")} for pos in missing { "　" {pos.long().to_string()} } }
            }
            div { class:"bench-groups",
                for (label,positions) in groups {
                    {
                        let rows:Vec<_> = preview.players.iter().filter(|p|positions.contains(&p.position)).collect();
                        let count = rows.iter().filter(|p|selected.contains(&p.id)).count();
                        rsx! {
                            section { key:"{label}",
                                h4 { {tr(label)} "　{count} / {rows.len()}" span { {tr("疲労度")} } }
                                for p in rows {
                                    {
                                        let id = p.id;
                                        let checked = selected.contains(&id);
                                        let fatigue = format!("{:.0}%",p.fatigue * 100.);
                                        let positions = Position::ALL.into_iter()
                                            .filter(|&pos| p.roles.allows(pos))
                                            .map(|pos| pos.long().to_string()).collect::<Vec<_>>().join(" / ");
                                        let recommended = preview.recommended.clone();
                                        rsx! {
                                            label { key:"{id}", title:positions, class: if checked {"bench-row chosen"} else {"bench-row"},
                                                input { id:format!("bench-player-{id}"), r#type:"checkbox", checked,
                                                    disabled: !p.available || (!checked && selected.len()>=LIMIT),
                                                    onchange:move |evt| {
                                                        let mut next = edits().unwrap_or_else(||recommended.clone());
                                                        if evt.checked() {
                                                            if next.len()<LIMIT {next.insert(id);}
                                                        } else {next.remove(&id);}
                                                        edits.set(Some(next));
                                                    }
                                                }
                                                span { class:"muted", {p.position.to_string()} }
                                                span { "{p.name}" if let Some(role) = p.role { "　" {crate::adapters::gui::locale::pitcher_role(role)}
                                                    if p.streak>0 { " " {bilingual(format!("直近{}日登板",p.streak),format!("{} straight",p.streak))} } } }
                                                small { if p.available { "{fatigue}" } else { {tr("出場不可")} } }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
