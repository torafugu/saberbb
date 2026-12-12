use super::{Outcomes, avg, pct, silhouette, summary_table, tr, zone_cells};
use crate::{application::viewing::player_season::BatterBreakdown, domain::shared::player::RL};
use dioxus::prelude::*;

pub(super) fn render(
    summary: &[(&str, String)],
    data: &BatterBreakdown,
    mut combined: Signal<bool>,
) -> Element {
    let left = data.bats == RL::Left;
    let r = &data.risp;
    let risp = [
        ("打率", avg(&r.outcomes)),
        ("打席", r.pa.to_string()),
        ("打数", r.outcomes.ab.to_string()),
        ("安打", r.outcomes.hits.to_string()),
        ("本塁打", r.outcomes.hr.to_string()),
        ("打点", r.rbi.to_string()),
        ("三振", r.outcomes.k.to_string()),
        ("四球", r.walks.to_string()),
        ("死球", r.hbp.to_string()),
        ("犠打", r.sh.to_string()),
        ("犠飛", r.sf.to_string()),
    ];
    rsx! {
        section {class:"panel player-season batter-season",
            h3 {{tr("打者成績")}}
            {summary_table(summary,12)}
            h3 {{tr("ゾーン別データ")}}
            div {class:"zone-switch",
                button {id:format!("zones-split"),aria_pressed:!combined(),onclick:move |_|combined.set(false),{tr("対左投手・対右投手")}}
                button {id:format!("zones-total"),aria_pressed:combined(),onclick:move |_|combined.set(true),{tr("合計")}}
            }
            div {class:if combined() {"season-zones combined"}else{"season-zones"},
                if combined() {
                    {grid(&data.combined,left,"合計")}
                } else {
                    {grid(&data.vs_left,left,"対左投手")}
                }
                div {class:"zone-legend",
                    div {{tr("打数 - 安打")} br {} strong {{tr("打率")}} br {} {tr("本塁打")} " " {tr("三振")}}
                    span {class:"high-avg",{tr(".300以上")}}
                    span {class:"low-avg",{tr(".200未満")}}
                }
                if !combined() {
                    {grid(&data.vs_right,left,"対右投手")}
                }
            }
            h3 {{tr("打球方向データ")}}
            {spray(data)}
            h3 {{tr("得点圏成績")}}
            {summary_table(&risp,11)}
        }
    }
}

fn grid(cells: &[Outcomes; 9], left: bool, label: &str) -> Element {
    rsx! {
        figure {class:"season-side batter-side",
            {silhouette(!left)}
            {zone_cells(cells)}
            {silhouette(left)}
            figcaption {{tr(label)}}
        }
    }
}

// In SVG coordinates the plate is at the bottom, with centre field straight up.
fn point(angle: f64, r: f64) -> (f64, f64) {
    let (sin, cos) = angle.to_radians().sin_cos();
    (200. + r * sin, 280. - r * cos)
}

fn sector(start: f64, inner: f64, outer: f64) -> String {
    let (x1, y1) = point(start, outer);
    let (x2, y2) = point(start + 18., outer);
    let (x3, y3) = point(start + 18., inner);
    let (x4, y4) = point(start, inner);
    format!(
        "M{x1} {y1} A{outer} {outer} 0 0 1 {x2} {y2} L{x3} {y3} A{inner} {inner} 0 0 0 {x4} {y4} Z"
    )
}

fn spray(data: &BatterBreakdown) -> Element {
    let total: u32 = data.directions.iter().map(|d| d.balls).sum();
    if total == 0 {
        return rsx! {p{class:"empty",{tr("記録なし")}}};
    }
    rsx! {
        figure {class:"spray",
            svg {view_box:"0 0 400 288",role:"img","aria-label":tr("打球方向データ"),text_anchor:"middle",
                for (i,d) in data.directions.iter().enumerate() {
                    {
                        let start=18.*i as f64-45.;
                        let (x,y)=point(start+9.,if i%2==0 {187.}else{156.});
                        let (hx,hy)=point(start+9.,237.);
                        let color=if d.balls*4>=total {"#ffb4c6"}else if d.balls*100<total*15 {"#abd3e1"}else{"#f1f2f2"};
                        rsx!{
                            g {
                                path {d:sector(start,212.,266.),fill:"#e7eae9"}
                                path {d:sector(start,0.,212.),fill:color,stroke:"white",stroke_width:"2"}
                                text {x:"{x}",y:"{y}",{pct(d.balls,total)}}
                                text {x:"{hx}",y:"{hy}","{d.homers}"}
                            }
                        }
                    }
                }
                text {x:"200",y:"18","HR"}
            }
            figcaption {
                span {{tr("25%以上")}}
                span {{tr("15%未満")}}
            }
        }
    }
}
