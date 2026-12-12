mod batting;
use super::{ErrorPanel, blocking, tr};
use crate::application::viewing::{
    decimal_rate,
    player_season::{self, Breakdown, Outcomes, SeasonData},
};
use dioxus::prelude::*;

#[component]
pub(super) fn Season(id: i64, year: u16, pitcher: bool) -> Element {
    let combined = use_signal(|| false);
    let result = use_resource(move || async move {
        blocking(move || player_season::load(year, id, pitcher)).await
    });
    match result.read().as_ref() {
        None => rsx! {p {class:"loading","…"}},
        Some(Err(e)) => rsx! {ErrorPanel{message:e.clone()}},
        Some(Ok(None)) => rsx! {p{class:"empty","{year} · " {tr("記録なし")}}},
        Some(Ok(Some(SeasonData::Batting(summary, data)))) => {
            batting::render(summary, data, combined)
        }
        Some(Ok(Some(SeasonData::Pitching(summary, data)))) => rsx! {
            section {class:"panel player-season",
                h3 {{tr("投手成績")}}
                {summary_table(summary,15)}
                h3 {{tr("投球データ")}}
                if data.pitches.is_empty() {
                    p {class:"empty",{tr("記録なし")}}
                } else {
                    {pitch_mix(data)}
                    h3 {{tr("ゾーン別データ")}}
                    div {class:"season-zones",
                        {zone_grid(&data.zones[0],true)}
                        div {class:"zone-legend",
                            div {{tr("被打数 - 被安打")} br {} strong {{tr("被打率")}} br {} {tr("被本塁打")} " " {tr("奪三振")}}
                            span {class:"high-avg",{tr(".300以上")}}
                            span {class:"low-avg",{tr(".200未満")}}
                        }
                        {zone_grid(&data.zones[1],false)}
                    }
                }
            }
        },
    }
}

fn pct(n: u32, d: u32) -> String {
    if d == 0 {
        "—".into()
    } else {
        format!("{:.1}%", 100. * f64::from(n) / f64::from(d))
    }
}

fn avg(o: &Outcomes) -> String {
    if o.ab == 0 {
        "—".into()
    } else {
        decimal_rate(f64::from(o.hits) / f64::from(o.ab))
    }
}

const COLORS: [&str; 6] = [
    "#ffd400", "#0769bc", "#51c652", "#ffd4a5", "#bcdfff", "#a57dce",
];

fn pitch_mix(data: &Breakdown) -> Element {
    let pitches = &data.pitches;
    let total = pitches.iter().map(|(_, c)| c.total).sum();
    let strikeouts = pitches.iter().map(|(_, c)| c.outcomes.k).sum();
    let sides = [0, 1].map(|side| pitches.iter().map(|(_, c)| c.by_side[side]).sum());
    let mut end = 0;
    let stops = pitches
        .iter()
        .enumerate()
        .map(|(i, (_, c))| {
            let start = end;
            end += c.total;
            let scale = 100. / f64::from(total);
            format!(
                "{} {}% {}%",
                COLORS[i],
                f64::from(start) * scale,
                f64::from(end) * scale
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    rsx! {
        div {class:"season-mix",
            div {class:"table-scroll",table {
                thead {
                    tr {
                        th {rowspan:"2",{tr("球種")}}
                        th {colspan:"2",{tr("球速(km/h)")}}
                        th {colspan:"3",{tr("投球割合")}}
                        th {rowspan:"2",{tr("奪三振内訳")} br {} "("{tr("奪三振")}")"}
                        th {rowspan:"2",{tr("空振り率")}}
                        th {rowspan:"2",{tr("被打率")} br {} "("{tr("被本塁打")}")"}
                    }
                    tr {for label in ["最高","平均","全体","対左","対右"] {th {{tr(label)}}}}
                }
                tbody {
                    for (i,(kind,c)) in pitches.iter().enumerate() {
                        tr {
                            td {style:"box-shadow:inset 4px 0 {COLORS[i]}","{kind}"}
                            td {"{c.fastest:.0}"}
                            td {"{c.speed_sum / f64::from(c.total):.1}"}
                            td {{pct(c.total,total)}}
                            for side in 0..2 {td {{pct(c.by_side[side],sides[side])}}}
                            td {{pct(c.outcomes.k,strikeouts)} " ({c.outcomes.k})"}
                            td {{pct(c.whiffs,c.total)}}
                            td {{avg(&c.outcomes)} " ({c.outcomes.hr})"}
                        }
                    }
                }
            }}
            figure {
                div {class:"mix-ring",style:"background:conic-gradient({stops})","aria-hidden":"true"}
                div {for (i,(kind,_)) in pitches.iter().enumerate() {
                    div {class:"mix-key",span {style:"background:{COLORS[i]}"} "{kind}"}
                }}
            }
        }
    }
}

fn zone_grid(zones: &[Outcomes; 9], left: bool) -> Element {
    rsx! {
        figure {class:if left {"season-side"} else {"season-side right-handed"},
            {silhouette(false)}
            {zone_cells(zones)}
            figcaption {{tr(if left {"対左打者"}else{"対右打者"})}}
        }
    }
}

fn summary_table(summary: &[(&str, String)], width: usize) -> Element {
    rsx! {
                div {class:"table-scroll", table {
                    for line in summary.chunks(width) {
                        tbody {
                            tr {for (name,_) in line {th {scope:"col",{tr(name)}}}}
                            tr {for (_,value) in line {td {"{value}"}}}
                        }
                    }
                }}
    }
}

fn silhouette(outline: bool) -> Element {
    rsx! {
            svg {view_box:"0 0 84 232","aria-hidden":"true",class:if outline {"outline"} else {"solid"},fill:"#e4e8e7",
                path {d:"M40 44 L13 5 Q9 -2 5 2 Q1 5 7 12 L36 48Z M46 40 Q48 22 63 27 Q73 29 73 42 L81 46 L73 46 Q70 62 61 59 L61 68 Q83 82 76 101 Q70 111 62 96 L51 90 L47 113 Q71 124 79 145 L66 186 L57 210 L73 224 Q72 231 49 223 L40 214 L48 184 L55 155 L36 145 L30 177 L22 217 Q45 226 37 231 L6 230 L8 211 L9 167 L5 137 Q3 118 20 108 L26 78 Q28 64 47 61 L48 55 L37 48Z"}
            }
    }
}

fn zone_cells(zones: &[Outcomes; 9]) -> Element {
    rsx! {
            div {class:"zone-cells",
                for o in zones {
                    div {class:if o.ab==0 {""} else if o.hits*10>=o.ab*3 {"high-avg"} else if o.hits*5<o.ab {"low-avg"} else {""},
                        span {"{o.ab} - {o.hits}"}
                        strong {{avg(o)}}
                        small {"HR{o.hr} K{o.k}"}
                    }
                }
            }
    }
}
