//! Headless integration checks dispatch real Dioxus DOM events, then snapshot the renderer.
use dioxus::prelude::*;
use dioxus::dioxus_core::{Mutation,Mutations,AttributeValue,ElementId};
use dioxus::html::{EventData,SerializedMouseData,SerializedFormData,SerializedHtmlEventConverter};
use dioxus::html::SerializedKeyboardData;
use dioxus::html::input_data::keyboard_types::Location;
use std::{collections::HashMap,path::Path};
use chrono::Datelike;
use crate::application::viewing;
use crate::domain::shared::{game::TB, player::{FieldingPosition, Position}};

struct Harness { dom:VirtualDom, ids:HashMap<String,ElementId> }
impl Harness {
    fn apply(&mut self, mutations:Mutations) {
        for edit in mutations.edits {
            if let Mutation::SetAttribute {name:"id",value:AttributeValue::Text(name),id,..}=edit {self.ids.insert(name,id);}
        }
    }
    async fn settle(&mut self) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(600);
        let mut idle = false;
        loop {
            assert!(std::time::Instant::now() < deadline, "GUI did not settle within 600 seconds");
            // Dioxus 0.7.10 can spin in wait_for_work when a cancelled task
            // leaves an empty scope queue. Rendering a dirty scope clears it.
            self.dom.mark_dirty(ScopeId::ROOT);
            let edits = self.dom.render_immediate_to_vec();
            self.apply(edits);
            let html = self.html();
            let busy = html.contains("class=\"loading\"")
                || html.contains("id=\"live-waiting\"")
                || html.contains("class=\"job-banner\"")
                || html.contains("id=\"mode-saving\"")
                || html.contains("id=\"lab-running\"");
            if !busy && idle {
                break;
            }
            idle = !busy;
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }
    fn event(&self,id:&str,name:&str,data:EventData)->anyhow::Result<()> {
        let id=*self.ids.get(id).ok_or_else(||anyhow::anyhow!("missing GUI control: {id}"))?;
        self.dom.runtime().handle_event(name,Event::new(data.into_any(),true),id);Ok(())
    }
    async fn click(&mut self,id:&str)->anyhow::Result<()> {
        self.event(id,"click",EventData::Mouse(SerializedMouseData::default()))?;self.settle().await;Ok(())
    }
    async fn input(&mut self,id:&str,event:&str,value:&str)->anyhow::Result<()> {
        self.event(id,event,EventData::Form(SerializedFormData::new(value.into(),vec![])))?;self.settle().await;Ok(())
    }
    async fn key(&mut self, id: &str, key: Key, code: Code) -> anyhow::Result<()> {
        let data = SerializedKeyboardData::new(key, code, Location::Standard, false, Modifiers::empty(), false);
        self.event(id, "keydown", EventData::Keyboard(data))?;
        self.settle().await;
        Ok(())
    }
    /// The language switch renders on the Management screen only, so switch from
    /// there and return to the tab that must be checked.
    async fn language(&mut self,code:&str,tab:&str)->anyhow::Result<()> {
        self.click("nav-6").await?;
        self.click(&format!("language-{code}")).await?;
        anyhow::ensure!(!self.html().contains("class=\"loading\""),"management screen did not load");
        self.click(tab).await
    }
    fn html(&self)->String {dioxus_ssr::render(&self.dom)}
    fn save(&self,output:&Path,name:&str)->anyhow::Result<()> {
        std::fs::write(output.join(format!("{name}.html")),format!("<!doctype html><html lang=\"ja\"><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><body>{}</body></html>",self.html()))?;Ok(())
    }
}

fn replay_index_is(html: &str, index: usize) -> bool {
    html.split("<input ").skip(1).filter_map(|input| input.split_once('>'))
        .any(|(attrs, _)| attrs.contains("type=\"range\"") && attrs.contains(&format!("value=\"{index}\"")))
}

#[tokio::test]
async fn ranks_follow_sort_search_and_pagination() -> anyhow::Result<()> {
    fn fixture() -> Element {
        let rows = (1..=105)
            .map(|number| vec![format!("Player {number:03}"), number.to_string()])
            .collect();
        rsx! {
            super::tables::DataTable {
                data: viewing::TableData::new("打撃成績", &["選手名", "本塁打"], rows),
                show_rank: true,
                initial_sort: Some((1, true)),
            }
        }
    }

    dioxus::html::set_event_converter(Box::new(SerializedHtmlEventConverter));
    let mut h = Harness {
        dom: VirtualDom::new(fixture),
        ids: HashMap::new(),
    };
    let edits = h.dom.rebuild_to_vec();
    h.apply(edits);
    let ranked_as = |h: &Harness, rank, player| {
        h.html().contains(&format!(
            "<td class=\"row-rank\">{rank}</td><td title=\"Player {player:03}\">"
        ))
    };
    assert!(ranked_as(&h, 1, 105));
    h.click("table-page-next").await?;
    assert!(ranked_as(&h, 101, 5));
    h.input("table-search", "input", "Player 042").await?;
    assert!(ranked_as(&h, 1, 42));
    h.input("table-search", "input", "").await?;
    h.click("sort-2").await?;
    assert!(ranked_as(&h, 1, 1));
    Ok(())
}

pub async fn snapshot_database(output:&Path)->anyhow::Result<()> {
    std::fs::create_dir_all(output)?;
    dioxus::html::set_event_converter(Box::new(SerializedHtmlEventConverter));
    let catalog=viewing::catalog()?;
    let team=catalog.teams.first().ok_or_else(||anyhow::anyhow!("test DB needs teams"))?.id;
    let mut h=Harness {dom:VirtualDom::new(super::App),ids:HashMap::new()};
    let edits=h.dom.rebuild_to_vec();h.apply(edits);h.settle().await;
    let first=h.ids.keys().filter(|k|k.starts_with("game-card-")).min().cloned().ok_or_else(||anyhow::anyhow!("test DB needs processed games: {}",h.html()))?;
    let results = h.html();
    anyhow::ensure!(results.matches(r#"class="result-day""#).count() == 7, "results must span Monday through Sunday");
    h.save(output,"games")?;
    anyhow::ensure!(results.find("nav-4") < results.find("nav-10") && results.find("nav-10") < results.find("nav-5"));
    h.click("nav-10").await?;
    anyhow::ensure!(h.html().contains("registration-notices"), "transactions did not load");
    let notices = h.html();
    let filter_order: Option<Vec<_>> = ["notice-season", "notice-league", "notice-team", "notice-kind"]
        .map(|id| notices.find(&format!("id=\"{id}\"")))
        .into_iter()
        .collect();
    anyhow::ensure!(
        filter_order.is_some_and(|order| order.windows(2).all(|pair| pair[0] < pair[1]))
            && !notices.contains("id=\"notice-month\""),
        "transactions must offer season, league, team and type in that order",
    );
    if notices.contains("class=\"notice-table\"") {
        anyhow::ensure!(
            notices.contains(">チーム名</th>")
                && ((notices.contains(">登録選手</th>") && notices.contains(">抹消選手</th>"))
                    || (notices.contains(">入団</th>") && notices.contains(">退団</th>"))),
            "missing transactions headers",
        );
        anyhow::ensure!(notices.contains("scope=\"rowgroup\""), "missing team groups");
        anyhow::ensure!(!notices.contains("9999-12-31"), "retirement date must not be displayed");
    }
    h.save(output,"notices")?;
    let rows = viewing::notices()?;
    let latest_notice_season = catalog.seasons.iter().copied().map(i32::from)
        .chain(rows.iter().map(|row| row.season))
        .max().unwrap();
    let club = &catalog.teams[0];
    let year = rows.iter()
        .find(|row| row.team_id == club.id)
        .map_or_else(|| i32::from(*catalog.seasons.last().unwrap()), |row| row.season);
    let notice_count = |h: &Harness| {
        let html = h.html();
        html.matches("class=\"notice-up\"").count() + html.matches("class=\"notice-down\"").count()
    };
    anyhow::ensure!(
        !notices.contains("全シーズン")
            && notices.contains(&format!("value=\"{latest_notice_season}\" selected=true"))
            && notice_count(&h) == rows.iter().filter(|row| row.season == latest_notice_season).count(),
        "transactions must open on the latest season",
    );
    h.input("notice-season", "change", &year.to_string()).await?;
    anyhow::ensure!(notice_count(&h) == rows.iter().filter(|row| row.season == year).count());
    h.input("notice-league", "change", &club.league.to_string()).await?;
    anyhow::ensure!(
        notice_count(&h) == rows.iter()
            .filter(|row| row.season == year && catalog.includes_team(row.team_id, club.league, 0))
            .count(),
        "transactions did not apply the league and season filters together",
    );
    let html = h.html();
    let team_options = html.split_once("id=\"notice-team\"")
        .and_then(|(_, tail)| tail.split_once("</select>"))
        .map_or("", |(options, _)| options);
    for choice in &catalog.teams {
        anyhow::ensure!(
            team_options.contains(&format!("value=\"{}\"", choice.id)) == (choice.league == club.league),
            "transactions team options did not match the chosen league",
        );
    }
    h.input("notice-team", "change", &club.id.to_string()).await?;
    anyhow::ensure!(
        notice_count(&h) == rows.iter().filter(|row| row.season == year && row.team_id == club.id).count(),
        "transactions did not apply the team and season filters together",
    );
    h.input("notice-kind","change","down").await?;
    anyhow::ensure!(!h.html().contains("notice-up\""), "promotion in deregistration filter");
    h.input("notice-league", "change", "0").await?;
    anyhow::ensure!(
        h.html().split_once("id=\"notice-team\"")
            .and_then(|(_, tail)| tail.split_once("</select>"))
            .is_some_and(|(options, _)| options.contains("value=\"0\" selected=true")),
        "transactions must reset the team when the league changes",
    );
    h.click("nav-0").await?;
    h.click(&first).await?;
    h.click("back-to-games").await?;
    anyhow::ensure!(h.html().contains(&first), "returning from a game lost its week");
    h.click(&first).await?;
    anyhow::ensure!(h.html().contains("試合概要"),"game selection did not open detail");
    h.click("game-tab-1").await?;
    anyhow::ensure!(replay_index_is(&h.html(), 0),"replay did not start at first pitch");
    anyhow::ensure!(
        h.html().contains(r#"id="stadium-boundary""#)
            && h.html().contains(r#"id="fence""#)
            && h.html().contains(r#"id="base-1""#),
        "the replay must render the shared stadium SVG",
    );
    h.click("replay-next").await?;
    anyhow::ensure!(replay_index_is(&h.html(), 1),"next pitch did not advance");
    h.click("replay-prev").await?;
    anyhow::ensure!(replay_index_is(&h.html(), 0),"previous pitch did not return");
    let game_id = first.trim_start_matches("game-card-").parse()?;
    let game = viewing::game(game_id)?;
    let mut counts: Vec<_> = game.innings.iter()
        .flat_map(|inning| inning.counts.iter().map(move |count| (count.seq, inning.seq, inning.tb)))
        .collect();
    counts.sort_unstable_by_key(|count| count.0);
    if let Some((index, &(_, inning, _))) = counts.iter().enumerate().find(|(_, count)| count.1 != counts[0].1) {
        let first_inning = counts[0].1;
        let bottom_cell = format!("table-cell-action-1-{first_inning}");
        anyhow::ensure!(!h.html().contains(&bottom_cell), "unplayed half-inning has a score button");
        h.click(&format!("table-header-action-{inning}")).await?;
        anyhow::ensure!(replay_index_is(&h.html(), index), "inning jump did not reach the first count");
        if let Some(bottom) = counts.iter().position(|&(_, inning, half)| inning == first_inning && half == TB::Bottom) {
            h.click(&bottom_cell).await?;
            anyhow::ensure!(replay_index_is(&h.html(), bottom), "home score did not jump to the first count of the bottom half");
            h.click(&format!("table-cell-action-0-{first_inning}")).await?;
            anyhow::ensure!(replay_index_is(&h.html(), 0), "away score did not jump to the first count of the top half");
            h.click(&format!("table-header-action-{inning}")).await?;
        }
        h.click(&format!("table-header-action-{}", counts[0].1)).await?;
        anyhow::ensure!(replay_index_is(&h.html(), 0), "inning jump did not return to the first count");
    }
    h.save(output,"replay")?;
    h.click("game-tab-2").await?;
    let batting = h.html();
    anyhow::ensure!(batting.matches("class=\"panel game-batting-box\"").count() == 2, "both batting boxes must render");
    for label in ["位置", "選手名", "打率", "打数", "得点", "安打", "打点", "四球", "死球", "犠打", "盗塁", "失策", "本塁打"] {
        anyhow::ensure!(batting.contains(&format!(">{label}</span>")), "missing batting column: {label}");
    }
    anyhow::ensure!(batting.contains(">1回</th>"), "missing inning results");
    h.save(output, "game-batting")?;
    h.click("game-tab-3").await?;
    let pitching = h.html();
    for label in ["選手名", "防御率", "投球回", "投球数", "打者", "被安打", "被本塁打", "奪三振", "与四球", "ボーク", "失点", "自責点"] {
        anyhow::ensure!(
            pitching.contains(&format!(">{label}</th>")),
            "missing game pitching column: {label}"
        );
    }
    h.save(output, "game-pitching")?;
    h.click("nav-2").await?;
    h.save(output,"batting")?;anyhow::ensure!(h.html().contains("打点"),"batting statistics failed; inspect batting.html");
    anyhow::ensure!(h.html().contains("<th class=\"row-rank\" scope=\"col\">順位</th>")
        && !h.html().contains(">位置</button>"), "batting must show rank in place of position");
    for label in ["選手名","チーム","打席","犠飛","盗塁死","ＯＰＳ","得点圏打率","失策"] {
        anyhow::ensure!(h.html().contains(&format!(">{label}</button>")), "missing batting column: {label}");
    }
    h.input("table-search","input","__no_such_player__").await?;
    anyhow::ensure!(h.html().contains("表示できるデータがありません"),"table search did not filter rows");
    h.input("table-search","input","").await?;
    h.click("sort-9").await?;
    anyhow::ensure!(h.html().contains("aria-sort=\"ascending\""),"ascending sort did not update");
    h.click("sort-9").await?;
    anyhow::ensure!(h.html().contains("aria-sort=\"descending\""),"descending sort did not update");
    h.save(output,"batting")?;
    h.click("nav-1").await?;anyhow::ensure!(h.html().contains("ゲーム差"),"standings failed");
    for label in ["残試合","得点","失点","本塁打","盗塁","打率","防御率","失策"] {anyhow::ensure!(h.html().contains(label),"missing standings column: {label}");}
    anyhow::ensure!(!h.html().contains("id=\"table-page-next\"") && !h.html().contains("class=\"pagination\""),"standings must omit pagination and row counts");
    anyhow::ensure!(!h.html().contains("class=\"scope-note\""),"standings must omit the scope note");
    anyhow::ensure!(!catalog.seasons.is_empty(),"test DB needs a processed season");
    let stats_season=*catalog.seasons.last().unwrap();
    let standings_league = catalog.leagues[0].id;
    let expected_standings=|h:&Harness,year:u16,league:u16|->anyhow::Result<()> {
        let expected=viewing::season_standings(year,league,&catalog)?;
        for row in &expected.rows {
            let cells=row[2..].iter().map(|cell|format!("<td title=\"{cell}\">{cell}</td>")).collect::<String>();
            anyhow::ensure!(h.html().contains(&cells),"displayed standings for season {year} differ from the expected rows");
        }
        Ok(())
    };
    // Every statistics screen opens on the latest processed season, so standings must
    // render that season before any selector change.
    let standings = h.html();
    anyhow::ensure!(!standings.contains("全シーズン") && !standings.contains("全リーグ"));
    anyhow::ensure!(standings.contains(&format!("value=\"{standings_league}\" selected=true")));
    expected_standings(&h,stats_season,standings_league)?;
    for year in &catalog.seasons {
        h.input("standings-season-filter","change",&year.to_string()).await?;
        anyhow::ensure!(!h.html().contains("class=\"scope-note\""),"season selection must not add a scope note");
        expected_standings(&h,*year,standings_league)?;
        h.save(output,&format!("standings-{year}"))?;
    }
    h.click("sort-6").await?;
    anyhow::ensure!(h.html().contains("aria-sort=\"ascending\""),"standings sorting must remain interactive");
    h.save(output,"standings")?;
    anyhow::ensure!(!h.html().contains("id=\"language-en-US\""),"language switch must not render outside Management");
    h.language("en-US","nav-1").await?;
    anyhow::ensure!(h.html().contains("Remaining") && h.html().contains("Runs allowed"),"standings English labels missing");
    anyhow::ensure!(!h.html().contains("All seasons") && !h.html().contains("All leagues"));
    h.save(output,"standings-english")?;
    h.language("ja-JP","nav-3").await?;
    anyhow::ensure!(h.html().contains("<th class=\"row-rank\" scope=\"col\">順位</th>"), "pitching must show rank first");
    for (index, label) in [(1, "選手名"), (2, "チーム"), (3, "防御率"), (15, "投球回"), (29, "ＷＨＩＰ")] {
        anyhow::ensure!(h.html().contains(&format!("id=\"sort-{index}\">{label}</button>")), "missing pitching column: {label}");
    }
    h.language("en-US","nav-3").await?;
    anyhow::ensure!(h.html().contains(">ERA</button>") && h.html().contains(">WHIP</button>"), "pitching English labels missing");
    anyhow::ensure!(h.html().contains("Qualified pitchers only"), "pitching checkbox English label missing");
    h.language("ja-JP","nav-3").await?;
    // Batting and pitching no longer annotate a statistics scope, so the qualification
    // filter state is verified through the reported row counts. Qualification is measured
    // in the season selected in the filter row, which opens on the latest processed year.
    let qualification_tabs = [
        ("nav-2", 2, "qualified-batting-filter"),
        ("nav-3", 3, "qualified-pitching-filter"),
    ];
    for (tab, kind, id) in qualification_tabs {
        h.click(tab).await?;
        anyhow::ensure!(!h.html().contains("class=\"scope-note\""), "{id} must not render a scope note");
        h.input(id, "change", "true").await?;
        let expected = viewing::statistics_with_filter(kind, 0, 0, &catalog, true, stats_season, None)?;
        let html = h.html();
        anyhow::ensure!(!html.contains("class=\"scope-note\""), "{id} must not render a scope note");
        anyhow::ensure!(
            html.contains(&format!("<span>{} 件</span>", expected.rows.len())),
            "{id} did not update the table row count",
        );
    }
    for (tab, kind, id) in qualification_tabs {
        h.click(tab).await?;
        let filtered = viewing::statistics_with_filter(kind, 0, 0, &catalog, true, stats_season, None)?;
        anyhow::ensure!(!h.html().contains("class=\"scope-note\""), "{id} must not render a scope note");
        anyhow::ensure!(
            h.html().contains(&format!("<span>{} 件</span>", filtered.rows.len())),
            "{id} did not retain its qualification filter",
        );
        h.input(id, "change", "false").await?;
        let unfiltered = viewing::statistics_with_filter(kind, 0, 0, &catalog, false, stats_season, None)?;
        anyhow::ensure!(
            h.html().contains(&format!("<span>{} 件</span>", unfiltered.rows.len())),
            "{id} did not restore the unfiltered rows",
        );
    }
    // Each statistics screen opens on the latest processed season.
    for (tab, kind, id) in [("nav-2", 2, "batting-season-filter"), ("nav-3", 3, "pitching-season-filter")] {
        h.click(tab).await?;
        anyhow::ensure!(h.html().contains(&format!("id=\"{id}\"")), "missing season selector: {id}");
        anyhow::ensure!(!h.html().contains("全シーズン"), "{id} offered a career scope");
        let opening = viewing::statistics_with_filter(kind, 0, 0, &catalog, false, stats_season, None)?;
        anyhow::ensure!(
            h.html().contains(&format!("<span>{} 件</span>", opening.rows.len())),
            "{id} did not open on the latest processed season",
        );
        for year in &catalog.seasons {
            h.input(id, "change", &year.to_string()).await?;
            let season = viewing::statistics_with_filter(kind, 0, 0, &catalog, false, *year, None)?;
            anyhow::ensure!(
                h.html().contains(&format!("<span>{} 件</span>", season.rows.len())),
                "{id} did not scope the rows to {year}",
            );
        }
    }
    h.click("nav-2").await?;
    let batting = h.html();
    anyhow::ensure!(
        matches!((batting.find("id=\"team-filter\""), batting.find("id=\"batting-position-filter\"")),
            (Some(team), Some(position)) if team < position),
        "the batting position filter must follow the team filter",
    );
    for code in ["C", "Outfielder"] {
        h.input("batting-position-filter", "change", code).await?;
        let position = Some(code.parse::<FieldingPosition>()?);
        let count = viewing::statistics_with_filter(2, 0, 0, &catalog, false, stats_season, position)?
            .rows.len();
        anyhow::ensure!(
            h.html().contains(&format!("<span>{count} 件</span>")),
            "batting position filter did not scope rows to {code}",
        );
    }
    h.input("batting-position-filter", "change", "").await?;
    h.click("nav-4").await?;
    let fielding = h.html();
    anyhow::ensure!(!fielding.contains("全シーズン"));
    anyhow::ensure!(
        fielding.contains("規定試合数") && fielding.contains("id=\"qualified-fielding-filter\"")
    );
    for (index, label) in [
        "選手名", "守備位置", "チーム", "守備率", "試合", "刺殺", "補殺", "失策", "併殺",
    ]
    .into_iter()
    .enumerate()
    {
        anyhow::ensure!(
            fielding.contains(&format!("id=\"sort-{index}\">{label}</button>")),
            "misplaced or missing fielding column: {label}",
        );
    }
    anyhow::ensure!(
        fielding.contains("aria-sort=\"descending\"><button id=\"sort-3\">守備率</button>"),
        "fielding should initially sort by fielding percentage",
    );
    anyhow::ensure!(!fielding.contains(">捕逸</button>"), "passed balls appeared with all positions selected");
    let fielding_count = |h: &Harness, league, team, position, qualified| -> anyhow::Result<()> {
        let expected =
            viewing::fielding_statistics(stats_season, league, team, position, qualified)?;
        anyhow::ensure!(
            h.html().contains(&format!("<span>{} 件</span>", expected.rows.len())),
            "fielding filters returned a different row count",
        );
        Ok(())
    };
    fielding_count(&h, 0, 0, None, false)?;
    let league = catalog.teams[0].league;
    h.input("league-filter", "change", &league.to_string()).await?;
    fielding_count(&h, league, 0, None, false)?;
    h.input("team-filter", "change", &team.to_string()).await?;
    fielding_count(&h, league, team, None, false)?;
    let fielding_filters = h.html();
    anyhow::ensure!(
        fielding_filters.contains("value=\"Outfielder\""),
        "outfielder group option is missing",
    );
    for code in ["LF", "CF", "RF"] {
        anyhow::ensure!(
            !fielding_filters.contains(&format!("value=\"{code}\"")),
            "outfield position option {code} should be grouped into Outfielder",
        );
    }
    h.input("fielding-position-filter", "change", "C").await?;
    let catcher = Some(FieldingPosition::Position(Position::C));
    fielding_count(&h, league, team, catcher, false)?;
    let catchers = h.html();
    anyhow::ensure!(catchers.contains(">捕逸</button>"), "catcher passed balls column is missing");
    anyhow::ensure!(catchers.contains("<td title=\"捕\">捕</td>"), "catcher position cell is missing");
    h.save(output, "fielding-catchers")?;
    h.input("qualified-fielding-filter", "change", "true").await?;
    fielding_count(&h, league, team, catcher, true)?;
    h.input("fielding-position-filter", "change", "P").await?;
    fielding_count(
        &h,
        league,
        team,
        Some(FieldingPosition::Position(Position::P)),
        true,
    )?;
    h.input("qualified-fielding-filter", "change", "false").await?;
    h.input("fielding-position-filter", "change", "SS").await?;
    fielding_count(
        &h,
        league,
        team,
        Some(FieldingPosition::Position(Position::SS)),
        false,
    )?;
    anyhow::ensure!(!h.html().contains(">捕逸</button>"), "passed balls appeared for shortstops");
    h.input("fielding-position-filter", "change", "Outfielder").await?;
    fielding_count(&h, league, team, Some(FieldingPosition::Outfielder), false)?;
    anyhow::ensure!(!h.html().contains(">捕逸</button>"), "passed balls appeared for outfielders");
    h.save(output, "fielding")?;
    h.input("league-filter", "change", "0").await?;
    h.input("team-filter", "change", &team.to_string()).await?;
    h.click("nav-3").await?;
    h.click("nav-1").await?;
    anyhow::ensure!(!h.html().contains("id=\"team-filter\"") && !h.html().contains("id=\"table-search\""),"standings must omit team selection and search");
    for entry in &catalog.leagues {
        h.input("league-filter", "change", &entry.id.to_string()).await?;
        expected_standings(&h, stats_season, entry.id)?;
        let standings = h.html();
        for club in &catalog.teams {
            anyhow::ensure!(
                standings.contains(&club.name) == (club.league == entry.id),
                "wrong league for {}",
                club.name
            );
        }
    }
    h.save(output,"standings")?;
    h.click("nav-3").await?;
    anyhow::ensure!(h.html().contains("id=\"team-filter\"") && h.html().contains("id=\"table-search\""),"other statistics must retain their controls");
    h.input("league-filter", "change", "0").await?;
    h.input("team-filter", "change", "0").await?;
    h.click("nav-5").await?;
    anyhow::ensure!(!h.html().contains("同じローカルDBから表示") && !h.html().contains("Using the same local database"),"teams screen must omit the local-database note");
    let default_team = h.html();
    let team_league = catalog.teams[0].league;
    anyhow::ensure!(
        default_team.contains("schedule-season")
            && !default_team.contains("全リーグ")
            && !default_team.contains("全チーム")
            && default_team.contains(&format!("value=\"{team}\" selected=true")),
        "the team screen must open on a selected team's schedule",
    );
    if let Some(club) = catalog.teams.iter().find(|club| club.league != team_league) {
        h.input("league-filter", "change", &club.league.to_string()).await?;
        let html = h.html();
        let options = html.split_once("id=\"team-filter\"")
            .and_then(|(_, tail)| tail.split_once("</select>"))
            .map_or("", |(options, _)| options);
        anyhow::ensure!(
            options.contains(&format!("value=\"{}\" selected=true", club.id))
                && !options.contains(&format!("value=\"{team}\"")),
            "a league change must select its first team and omit teams from other leagues",
        );
        h.input("league-filter", "change", &team_league.to_string()).await?;
    }
    h.input("team-filter", "change", &team.to_string()).await?;
    h.click("team-tab-head-to-head").await?;
    let blank = h.html();
    anyhow::ensure!(!blank.contains("schedule-season") && !blank.contains("<table") && !blank.contains("table-search"), "head-to-head tab must be blank");
    let roster = viewing::players(team)?;
    for (tab, kind) in [("team-tab-batting", 2), ("team-tab-pitching", 3)] {
        h.click(tab).await?;
        let expected = viewing::statistics_with_filter(kind, 0, team, &catalog, false, stats_season, None)?;
        let html = h.html();
        anyhow::ensure!(
            html.contains("table-search") && html.contains(&format!("<span>{} 件</span>", expected.rows.len())),
            "{tab} did not show the selected team's statistics",
        );
        let (_, header) = html.split_once("<thead>").ok_or_else(|| anyhow::anyhow!("missing {tab} table"))?;
        let (header, _) = header.split_once("</thead>").unwrap();
        anyhow::ensure!(
            !header.contains(">順位</th>") && !header.contains(">チーム</button>"),
            "{tab} must omit rank and team columns",
        );
        if kind == 2 {
            anyhow::ensure!(header.contains("id=\"sort-0\">守備位置</button>"));
            for player in &roster {
                let name = player.info.full_name();
                if expected.rows.iter().any(|row| row[0] == name) {
                    let position = player.defense_skills.position;
                    anyhow::ensure!(
                        html.contains(&format!("<td title=\"{position}\">{position}</td><td title=\"{name}\">")),
                        "team batting must show {name}'s fielding position",
                    );
                    break;
                }
            }
        } else {
            anyhow::ensure!(header.contains("id=\"sort-0\">選手名</button>"));
        }
    }
    h.click("team-tab-roster").await?;
    let roster_html = h.html();
    anyhow::ensure!(
        !roster_html.contains(">登録</th>") && !roster_html.contains(">守備位置</th>"),
        "the team roster must omit registration and position columns",
    );
    let active = viewing::registration(team, &roster)?.active;
    for (tab, positions) in [
        ("pitchers", &[Position::P][..]),
        ("catchers", &[Position::C][..]),
        ("infielders", &[Position::FB, Position::SB, Position::TB, Position::SS, Position::DH][..]),
        ("outfielders", &[Position::LF, Position::CF, Position::RF][..]),
    ] {
        if tab != "pitchers" {
            h.click(&format!("position-tab-{tab}")).await?;
        }
        for first in [true, false] {
            let html = h.html();
            for p in &roster {
                let expected = positions.contains(&p.defense_skills.position) && active.contains(&p.info.id) == first;
                anyhow::ensure!(
                    html.contains(&format!("id=\"roster-{}\"", p.info.id)) == expected,
                    "wrong roster membership for {} on {tab}, first team = {first}", p.info.id
                );
            }
            h.click(if first { "tier-tab-farm" } else { "tier-tab-first" }).await?;
        }
        let html = h.html();
        anyhow::ensure!(!html.contains("class=\"manager\"") && !html.contains("class=\"panel player-detail\""), "stale detail on {tab}");
        if let Some(player) = roster.iter().find(|p| positions.contains(&p.defense_skills.position) && active.contains(&p.info.id)) {
            let id = format!("roster-{}", player.info.id);
            h.click(&id).await?;
            let detail = h.html();
            anyhow::ensure!(
                !detail.contains("<h3>守備能力</h3>") && detail.contains("戻る") && detail.contains("選手の能力")
                    && detail.contains(">守備位置</th>") && !detail.contains(">守備区分</th>")
                    && detail.contains(">守備範囲</th>") == Position::ALL.into_iter().any(|pos| player.fielder_at(pos).is_ok())
                    && detail.contains("<h3>走塁能力</h3>") == (tab != "pitchers")
                    && detail.contains("<h3>投球基本能力</h3>") == (tab == "pitchers")
                    && detail.contains("<h3>球種</h3>") == (tab == "pitchers")
                    && !detail.contains("class=\"roster-button\"") && !detail.contains("position-tab-"),
                "expected a separate player detail screen on {tab}"
            );
            if tab == "pitchers" {
                h.save(output, "player-detail")?;
            }
            anyhow::ensure!(detail.contains("初期能力") && detail.contains("潜在資質"), "missing initial abilities or traits");
            h.click("player-tab-growth").await?;
            let growth = h.html();
            anyhow::ensure!(growth.contains("前年からの変化") && growth.contains("走塁速度") && !growth.contains("初期能力"), "missing annual growth table");
            h.click("player-tab-season").await?;
            let season = h.html();
            anyhow::ensure!(
                !season.contains("class=\"error\"") && !season.contains("<h3>球種</h3>")
                    && (season.contains("記録なし") || if tab == "pitchers" {
                        season.contains("<h3>投手成績</h3>") && season.contains("投球データ")
                            && season.contains("交代完了") && !season.contains("グラフは投球割合")
                    } else { season.contains("打者成績") && season.contains("打率") }),
                "missing season data on {tab}"
            );
            h.save(output, &format!("player-season-{tab}"))?;
            if tab != "pitchers" && season.contains("打者成績") {
                for label in ["打者成績", "対左投手", "対右投手", "打球方向データ", "得点圏成績"] {
                    anyhow::ensure!(season.contains(label), "missing {label} on {tab}");
                }
                anyhow::ensure!(season.matches("class=\"zone-cells\"").count() == 2);
                h.click("zones-total").await?;
                anyhow::ensure!(h.html().matches("class=\"zone-cells\"").count() == 1);
                h.save(output, &format!("player-total-{tab}"))?;
                h.click("zones-split").await?;
                anyhow::ensure!(h.html() == season, "zone split not restored on {tab}");
            }
            h.click("player-tab-career").await?;
            let career = h.html();
            anyhow::ensure!(
                !career.contains("class=\"error\"") && ((season.contains("記録なし") && career.contains("記録なし"))
                    || (career.contains("<tfoot") && career.contains("年度") && career.contains("チーム名")
                        && if tab == "pitchers" {
                            career.contains("交代完了") && career.contains("WHIP") && !career.contains("出塁率")
                        } else {
                            career.contains("出塁率") && career.contains("OPS") && !career.contains("WHIP")
                        })),
                "missing career data on {tab}"
            );
            h.save(output, &format!("player-career-{tab}"))?;
            h.click("player-tab-abilities").await?;
            anyhow::ensure!(h.html() == detail, "abilities were not restored");
            h.click("player-back").await?;
            anyhow::ensure!(h.html() == html, "back did not restore the {tab} roster");
        }
        if tab == "pitchers" {
            h.save(output, "players")?;
        }
    }
    h.click("position-tab-staff").await?;
    anyhow::ensure!(h.html().contains("class=\"manager\"") && !h.html().contains("class=\"roster-button\""), "staff tab must show only staff");
    h.click("team-tab-schedule").await?;
    let month = h.ids.keys().filter(|key| key.starts_with("schedule-month-")).max().cloned().unwrap();
    h.click(&month).await?;
    anyhow::ensure!(h.html().contains("calendar-game"),"team schedule missing");h.save(output,"schedule")?;
    h.click("refresh").await?;
    anyhow::ensure!(!h.html().contains("読み込みできませんでした"),"refresh failed");
    // Name rows must be reformatted as well as translating chrome and headings.
    h.click("nav-2").await?;
    use crate::repositories::statistics_repository::StatRepository;
    let names=crate::app_context().statistics_repository.load_team_batting_stats(team)?;
    let player=&names.first().ok_or_else(||anyhow::anyhow!("test DB needs team batting stats"))?.batter.info;
    let ja=format!("{} {}",player.last_name,player.first_name);
    let en=format!("{} {}",player.first_name,player.last_name);
    anyhow::ensure!(h.html().contains(&ja),"Japanese names must be family-first");
    h.language("en-US","nav-2").await?;
    anyhow::ensure!(h.html().contains("<h1>Batting</h1>"),"English heading did not update");
    anyhow::ensure!(h.html().contains(&en),"English names must be given-first");
    anyhow::ensure!(crate::config::load_app_config()?.language=="en-US","English preference was not persisted");
    h.save(output,"batting-english")?;
    h.language("ja-JP","nav-2").await?;
    anyhow::ensure!(h.html().contains(&ja),"switching back must restore family-first names");
    anyhow::ensure!(crate::config::load_app_config()?.language=="ja-JP","Japanese preference was not persisted");
    if let Some(team) = crate::repositories::game_mode::load()? {
        use super::teams::RosterTab;
        use crate::application::management::manager_office;
        let office = manager_office::load(team, true)?;
        let records = office.records.unwrap();
        h.click("nav-7").await?;
        h.click("office-registration").await?;
        for (group, id, _) in RosterTab::PLAYERS {
            h.click(&format!("office-position-{id}")).await?;
            for first in [true, false] {
                h.click(if first { "office-first" } else { "office-farm" }).await?;
                let html = h.html();
                anyhow::ensure!(html.contains(&format!("今季の一軍成績 ({})", records.season)));
                anyhow::ensure!(html.contains("<th>二軍成績</th>") != first);
                for p in &office.players {
                    let id = p.info.id;
                    let row = html.split_once(&format!("id=\"office-player-{id}\""))
                        .and_then(|(_, tail)| tail.split_once("</tr>")).map(|(row, _)| row);
                    if let Some(row) = row {
                        anyhow::ensure!(group.includes(p.defense_skills.position) && office.board.active.contains(&id) == first);
                        if p.defense_skills.position == Position::P {
                            if records.pitching.contains_key(&id) { anyhow::ensure!(row.contains("防御率")); }
                        } else if records.batting.contains_key(&id) {
                            anyhow::ensure!(row.contains("打率"));
                        }
                        if !first && records.farm.contains_key(&id) { anyhow::ensure!(row.contains("二軍推計（28日）")); }
                    }
                }
            }
        }
        h.save(output, "office-registration-stats")?;
    }
    std::fs::write(output.join("index.html"),std::fs::read(output.join("games.html"))?)?;
    println!("GUI event checks passed: game selection, next/previous pitch, box scores, standings, batting, pitching, fielding, search, team filter, roster, player details, monthly schedule.");
    Ok(())
}

/// Mutating GUI checks. Run only against an isolated, freshly initialized test DB.
pub async fn snapshot_management(output: &Path) -> anyhow::Result<()> {
    use crate::repositories::db::DbClient;
    std::fs::create_dir_all(output)?;
    dioxus::html::set_event_converter(Box::new(SerializedHtmlEventConverter));
    let db = DbClient::new()?;
    let count = |table: &str| -> anyhow::Result<i64> {
        Ok(db.get_conn()?.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r|r.get(0))?)
    };
    anyhow::ensure!(count("player_info")? == 0 && count("game")? == 0, "management harness requires a fresh test database");
    // Keep full-season processing cheap while still exercising the season boundary.
    db.get_conn()?.execute("UPDATE league SET number_of_games = 6", [])?;
    let mut h=Harness {dom:VirtualDom::new(super::App),ids:HashMap::new()};
    let edits=h.dom.rebuild_to_vec();h.apply(edits);h.settle().await;
    h.click("nav-6").await?;
    h.save(output,"management")?;
    h.click("language-en-US").await?;
    h.save(output,"management-english")?;
    let html = h.html();
    anyhow::ensure!(
        html.contains("Administrator mode") && html.contains("Manager mode")
            && html.contains("id=\"nav-8\"") && !html.contains("id=\"nav-9\""),
        "administrator mode must expose only the laboratory of the two mode-specific views",
    );
    anyhow::ensure!(html.contains("Game progress"));
    // A catalog with no team belonging to a league must keep manager mode disabled.
    db.get_conn()?.execute("UPDATE team SET league_id = -league_id", [])?;
    h.click("refresh").await?;
    h.click("nav-6").await?;
    let empty = h.html();
    db.get_conn()?.execute("UPDATE team SET league_id = -league_id", [])?;
    anyhow::ensure!(
        empty.split_once("id=\"mode-manager\"").and_then(|(_, tail)| tail.split_once('>'))
            .is_some_and(|(attrs, _)| attrs.contains("disabled"))
            && empty.contains("Create a league and a team first")
            && !empty.contains("id=\"managed-team\"")
    );
    h.click("refresh").await?;
    h.click("nav-6").await?;
    h.input("mode-manager", "change", "true").await?;
    anyhow::ensure!(h.html().contains("id=\"managed-team\"") && !h.html().contains("id=\"nav-9\""));
    let team = viewing::catalog()?.teams.last().unwrap().clone();
    h.input("managed-team", "change", &team.id.to_string()).await?;
    anyhow::ensure!(crate::repositories::game_mode::load()? == Some(team.id));
    h.save(output, "manager-mode")?;
    // Recreate the entire App so an in-memory mode signal cannot satisfy this check.
    h = Harness { dom: VirtualDom::new(super::App), ids: HashMap::new() };
    let edits = h.dom.rebuild_to_vec();
    h.apply(edits);
    h.settle().await;
    anyhow::ensure!(h.html().contains("id=\"nav-9\"") && !h.html().contains("id=\"nav-8\""));
    h.click("nav-9").await?;
    let html = h.html();
    anyhow::ensure!(
        html.contains("<h1>Game progress</h1>") && html.contains("No upcoming games") && !html.contains("id=\"league-filter\"")
            && !html.contains("id=\"refresh\"") && !html.contains("id=\"management-process\""),
        "manager game progress must show the empty schedule",
    );
    h.click("nav-6").await?;
    h.click("refresh").await?;
    h.click("nav-6").await?;
    anyhow::ensure!(h.html().contains("id=\"nav-9\"") && !h.html().contains("id=\"nav-8\""));
    anyhow::ensure!(h.html().contains(&format!("value=\"{}\" selected=true", team.id)));
    h.input("mode-administrator", "change", "true").await?;
    anyhow::ensure!(crate::repositories::game_mode::load()?.is_none());
    anyhow::ensure!(h.html().contains("id=\"nav-8\"") && !h.html().contains("id=\"nav-9\""));
    use crate::application::management::{load_balance_settings, save_balance_settings};
    use crate::domain::shared::batter_pitch_history::PitchAdaptationMode;

    h.click("nav-8").await?;
    anyhow::ensure!(
        h.html().contains("<h1>Laboratory</h1>")
            && h.html().contains("Generate players in Management")
            && !h.html().contains("team-filter"),
        "empty laboratory must explain how to populate the matchup selectors",
    );
    h.click("nav-6").await?;
    h.click("management-balance").await?;
    anyhow::ensure!(
        h.html().contains("Batter pitch adaptation"),
        "balance settings did not load",
    );
    let original = load_balance_settings()?;
    h.input("balance-swing_speed_cap_ms", "input", "0").await?;
    h.click("balance-save").await?;
    anyhow::ensure!(
        h.html().contains("simulation.swing_speed_cap_ms must be finite and positive")
            && load_balance_settings()? == original,
        "invalid balance settings must be rejected without saving",
    );
    h.input("balance-swing_speed_cap_ms", "input", "32.5").await?;
    h.input("balance-batter_pitch_adaptation", "change", "both").await?;
    h.input("balance-pitch_execution_fatigue", "change", "true").await?;
    h.input("balance-scheduled_game_seed", "input", "18446744073709551615").await?;
    h.click("balance-save").await?;
    let saved = load_balance_settings()?;
    anyhow::ensure!(
        saved.batter_pitch_adaptation == PitchAdaptationMode::Both
            && saved.swing_speed_cap_ms == Some(32.5)
            && saved.pitch_execution_fatigue
            && saved.scheduled_game_seed == Some(u64::MAX)
            && h.html().contains("Settings saved."),
        "balance settings were not stored",
    );
    h.click("management-schedule").await?;
    h.click("management-balance").await?;
    anyhow::ensure!(
        h.html().contains("18446744073709551615"),
        "balance settings did not reload"
    );
    h.click("balance-reset-defaults").await?;
    anyhow::ensure!(
        load_balance_settings()? == saved,
        "reset must stay in the draft until saved"
    );
    h.click("balance-save").await?;
    anyhow::ensure!(
        load_balance_settings()? == crate::config::SimulationConfig::default(),
        "saved reset did not restore the complete default profile",
    );
    h.save(output, "management-balance")?;
    save_balance_settings(&original)?;
    h.click("management-generate").await?;
    anyhow::ensure!(
        h.html().contains("Generate players")
            && h.html().contains("id=\"manage-generate-amount\"")
            && h.html().contains("id=\"manage-generate-delete-players\"")
            && h.html().contains("Delete existing players and managers")
            && !h.html().contains("id=\"manage-schedule-amount\"")
            && !h.html().contains("id=\"management-analyze\""),
        "management English translation or one-function-per-tab layout missing"
    );
    h.save(output,"management-generate-english")?;
    h.click("management-schedule").await?;
    anyhow::ensure!(
        h.html().contains("id=\"manage-schedule-delete-games\"")
            && h.html().contains("id=\"manage-schedule-delete-games\" type=\"checkbox\" checked=true")
            && h.html().contains("id=\"manage-schedule-process-games\"")
            && h.html().contains("id=\"manage-schedule-process-games\" type=\"checkbox\" checked=true")
            && h.html().contains("Delete games")
            && h.html().contains("rebuild the schedule from the current year")
            && !h.html().contains("id=\"manage-generate-amount\""),
        "schedule tab must offer the delete games and process games options checked by default in English"
    );
    let old_workers = crate::config::load_app_config()?.game_workers;
    h.input("manage-game-workers","change","2").await?;
    anyhow::ensure!(crate::config::load_app_config()?.game_workers.map(|n| n.get()) == Some(2));
    h.click("management-process").await?;
    anyhow::ensure!(h.html().contains("Concurrent games") && h.html().contains(r#"id="manage-game-workers" value="2""#));
    h.input("manage-game-workers","change","0").await?;
    anyhow::ensure!(crate::config::load_app_config()?.game_workers.is_none());
    crate::config::save_game_workers(old_workers)?;
    h.click("management-schedule").await?;
    h.click("nav-7").await?;
    let batting = h.html();
    anyhow::ensure!(
        batting.contains("<h1>Tactics</h1>")
            && batting.contains("Manager batting policies")
            && batting.contains("Batter tendencies")
            && batting.contains("<code>Situational</code>")
            && batting.contains("<code>LineDriveOriented</code>")
            && batting.matches("scope=\"row\"").count() == 8
            && !batting.contains("team-filter")
            && !batting.contains("league-filter"),
        "Tactics must show the batting catalog in English before rosters are created"
    );
    h.save(output, "tactics-batting-english")?;
    h.click("tactics-pitching").await?;
    let pitching = h.html();
    anyhow::ensure!(
        pitching.contains("Manager-level pitching strategies")
            && pitching.contains("Player-level preferences (pitchers)")
            && pitching.contains("Player-level calling styles (catchers)")
            && pitching.contains("<code>PitchAround</code>")
            && pitching.contains("<code>Flexible</code>")
            && pitching.contains("<code>Adaptive</code>")
            && pitching.matches("scope=\"row\"").count() == 13
            && !pitching.contains("Manager batting policies"),
        "The pitching tab must show team strategies and both battery roles"
    );
    let tab_positions = [
        "tactics-pitching",
        "tactics-defense",
        "tactics-baserunning",
        "tactics-player-usage",
    ]
    .map(|id| pitching.find(&format!("id=\"{id}\"")));
    anyhow::ensure!(
        matches!(tab_positions, [Some(pitching), Some(defense), Some(running), Some(usage)]
            if pitching < defense && defense < running && running < usage),
        "Defense must appear between Pitching and Baserunning"
    );
    h.click("tactics-player-usage").await?;
    let usage = h.html();
    h.save(output, "tactics-player-usage-english")?;
    anyhow::ensure!(usage.contains("Use pitching roles for all teams") && usage.contains("Batter and fielder usage criteria")
        && !usage.contains("id=\"bullpen-policy\"") && !usage.contains("Managed team's active pitchers"));
    h.click("tactics-defense").await?;
    let defense = h.html();
    anyhow::ensure!(
        defense.contains(">Defense</button>")
            && defense.contains("Manager-level defensive positioning")
            && defense.contains("Hold the runner at first")
            && defense.contains("available in diagnostic comparisons")
            && defense.contains("Manager runner awareness policies")
            && defense.contains("No pitchouts")
            && defense.contains("Player-level catch decisions")
            && defense.contains("<code>Conservative</code>")
            && defense.contains("0.075 seconds")
            && defense.contains("Player-level throw decisions")
            && !defense.contains("Manager-level pitching strategies"),
        "Defense must show the positioning trials, catch thresholds and throw rules in English"
    );
    h.click("tactics-baserunning").await?;
    anyhow::ensure!(
        h.html().contains("Manager steal policies")
            && h.html().contains("Double steal from first and third")
            && h.html().contains("<code>Aggressive</code>")
            && h.html().contains("Manager extra-base policies")
            && h.html().contains("Player extra-base tendencies")
            && h.html().contains("Selective hit and run")
            && h.html().matches("scope=\"row\"").count() == 16,
        "Baserunning must show steal and extra-base policies in English"
    );
    h.language("ja-JP", "nav-7").await?;
    h.click("tactics-pitching").await?;
    anyhow::ensure!(
        h.html().contains("監督レベルの投球方針")
            && h.html().contains("選手レベルの配球傾向（捕手）"),
        "Japanese pitching tactics must be available after a language switch"
    );
    h.save(output, "tactics-pitching-japanese")?;
    h.click("tactics-defense").await?;
    let defense = h.html();
    anyhow::ensure!(
        defense.contains(">守備</button>")
            && defense.contains("監督レベルの守備配置")
            && defense.contains("監督の走塁警戒方針")
            && defense.contains("ウエストなし")
            && defense.contains("選手レベルの捕球判断")
            && defense.contains("選手レベルの送球判断")
            && defense.contains("0.075秒")
            && !defense.contains("Manager-level defensive positioning"),
        "Defense must show its Japanese label and rules after a language switch"
    );
    h.click("tactics-baserunning").await?;
    anyhow::ensure!(
        h.html().contains(">走塁<") && h.html().contains("監督の盗塁方針")
            && h.html().contains("一・二塁の重盗")
            && h.html().contains("ヒットエンドラン")
            && h.html().contains("監督の追加進塁方針")
            && h.html().contains("選手の追加進塁傾向")
            && h.html().contains("一・三塁の重盗"),
        "Baserunning must show its Japanese label and policies after a language switch"
    );
    h.click("tactics-batting").await?;
    anyhow::ensure!(
        h.html().contains("選手レベルの打撃傾向")
            && !h.html().contains("監督レベルの投球方針")
            && !h.html().contains("監督レベルの守備配置"),
        "Switching back must restore the batting catalog"
    );
    h.click("nav-6").await?;
    h.click("management-schedule").await?;
    h.input("manage-schedule-amount","input","0").await?;
    anyhow::ensure!(h.html().contains("1〜255の整数"),"invalid season count was not rejected");
    h.input("manage-schedule-amount","input","1").await?;
    // Before any schedule exists, Process offers no season and cannot run.
    h.click("management-process").await?;
    anyhow::ensure!(
        h.html().contains("id=\"manage-process-season\"")
            && !h.html().contains("id=\"manage-process-amount\"")
            && h.html().contains("スケジュール済みの試合がありません"),
        "process tab defaults to season mode even without schedules"
    );
    anyhow::ensure!(h.html().contains("並列数"));
    h.save(output,"management-error")?;
    h.click("management-generate").await?;
    h.input("manage-generate-amount","input","0").await?;
    h.click("manage-generate-run").await?;
    anyhow::ensure!(count("player_info")? == count("team_manager")? && count("team_manager")? > 0,"generate 0 did not fill only manager vacancies");
    let managers=count("manager")?;
    let old_person_max: i64 = db.get_conn()?.query_row("SELECT MAX(player_info_id) FROM manager", [], |r| r.get(0))?;
    h.input("manage-generate-amount","input","600").await?;
    h.click("manage-generate-run").await?;
    anyhow::ensure!(count("player_info")? == 600 + managers && count("manager")? == managers,"generation duplicated managers or lost players");
    // Replacing players must clear every player-owned table, not leave the old
    // rows behind under new player IDs.
    h.input("manage-generate-delete-players","change","true").await?;
    h.input("manage-generate-amount","input","600").await?;
    h.click("manage-generate-run").await?;
    anyhow::ensure!(count("player_info")? == 600 + managers,"delete players did not clear existing players");
    let old_managers: i64 = db.get_conn()?.query_row("SELECT COUNT(*) FROM manager WHERE player_info_id<=?1", [old_person_max], |r| r.get(0))?;
    anyhow::ensure!(old_managers == 0 && count("manager")? == managers && count("team_manager")? == managers, "replacement must generate a new manager for every team");
    for table in ["player_batting_character","batter_info","running_skills","defense_skills","fielder_info","pitcher_info","pitch_skill"] {
        let orphans:i64=db.get_conn()?.query_row(&format!("SELECT COUNT(*) FROM {table} WHERE player_id NOT IN (SELECT id FROM player_info)"),[],|r|r.get(0))?;
        anyhow::ensure!(orphans==0,"{table} retained rows for deleted players");
    }
    // The seed has one league. Move one team temporarily to exercise independent
    // league filters with players in both leagues.
    let catalog = viewing::catalog()?;
    let home = &catalog.teams[0];
    let rival = &catalog.teams[1];
    let alternate_league: u16 = db.get_conn()?.query_row(
        "INSERT INTO league (name, number_of_games, max_inning, base_four_seam_speed)
         VALUES ('Laboratory test league', 6, 12, 40.833) RETURNING id",
        [],
        |row| row.get(0),
    )?;
    db.get_conn()?.execute(
        "UPDATE team SET league_id = ?1 WHERE id = ?2",
        rusqlite::params![alternate_league, rival.id],
    )?;
    h.click("refresh").await?;
    h.click("nav-8").await?;
    let laboratory = h.html();
    anyhow::ensure!(
        laboratory.contains("平均投手（右投げ）")
            && laboratory.contains("平均打者（右打ち）"),
        "laboratory must offer averaged participants",
    );
    h.input("lab-appearances", "input", "40").await?;
    h.input("balance-swing_speed_cap_ms", "input", "8").await?;
    h.click("lab-run").await?;
    anyhow::ensure!(
        h.html().contains("id=\"lab-results\"") && h.html().contains("フェア打球の平均速度"),
        "average matchup must display a before-and-after report",
    );
    h.input("lab-pitcher", "change", "0").await?;
    h.input("lab-batter", "change", "0").await?;
    anyhow::ensure!(
        !h.html().contains("id=\"lab-results\""),
        "changing the matchup must hide stale results",
    );
    h.click("lab-run").await?;
    anyhow::ensure!(
        h.html().contains("id=\"lab-results\"")
            && load_balance_settings()? == original
            && count("game")? == 0,
        "selected matchup must finish without saving settings or game results",
    );
    let options = |html: &str, id: &str| -> anyhow::Result<String> {
        let (_, markup) = html.split_once(&format!("id=\"{id}\""))
            .ok_or_else(|| anyhow::anyhow!("missing select {id}"))?;
        Ok(markup.split_once("</select>").unwrap_or_default().0.to_owned())
    };
    h.input("lab-pitcher-team", "change", &home.id.to_string()).await?;
    h.input("lab-batter-league", "change", &alternate_league.to_string()).await?;
    let filtered = h.html();
    let pitchers = options(&filtered, "lab-pitcher")?;
    let batters = options(&filtered, "lab-batter")?;
    let batter_teams = options(&filtered, "lab-batter-team")?;
    anyhow::ensure!(
        pitchers.contains(&home.name) && !pitchers.contains(&rival.name)
            && batters.contains(&rival.name) && !batters.contains(&home.name)
            && batter_teams.contains(&rival.name) && !batter_teams.contains(&home.name)
            && batters.contains("平均打者（右打ち）・全登録選手"),
        "the pitcher team and batter league filters must operate independently",
    );
    h.click("lab-run").await?;
    anyhow::ensure!(h.html().contains("id=\"lab-results\""), "filtered matchup must remain runnable");
    h.input("lab-pitcher-league", "change", &alternate_league.to_string()).await?;
    let switched = h.html();
    let pitchers = options(&switched, "lab-pitcher")?;
    anyhow::ensure!(
        pitchers.contains(&rival.name)
            && !pitchers.contains(&home.name)
            && !switched.contains("id=\"lab-results\""),
        "the league change must reset the team filter and invalidate an excluded participant",
    );
    h.click("lab-run").await?;
    anyhow::ensure!(h.html().contains("id=\"lab-results\""), "filtered matchup must remain runnable");
    h.save(output, "laboratory")?;
    db.get_conn()?.execute(
        "UPDATE team SET league_id = ?1 WHERE id = ?2",
        rusqlite::params![rival.league, rival.id],
    )?;
    db.get_conn()?.execute("DELETE FROM league WHERE id = ?1", [alternate_league])?;
    h.click("refresh").await?;
    h.click("nav-6").await?;
    h.click("management-schedule").await?;
    h.input("manage-schedule-process-games","change","false").await?;
    h.input("manage-schedule-amount","input","2").await?;
    h.click("manage-schedule-run").await?;
    anyhow::ensure!(count("game")? > 0,"GUI scheduling did not save games");
    // Dispatch a second click and navigate before the worker completes. The root
    // controller must reject duplicates and keep working after the form unmounts.
    h.click("management-process").await?;
    anyhow::ensure!(
        h.html().contains("id=\"manage-process-season\"")
            && !h.html().contains("id=\"manage-process-amount\""),
        "process tab must default to a season selector"
    );
    let selected_season:i64=db.get_conn()?.query_row("SELECT MIN(season) FROM game WHERE actual_date IS NULL AND weather IS NOT 'Rain'",[],|r|r.get(0))?;
    h.input("manage-process-unit","change","round").await?;
    for invalid in ["0", "65535"] {
        h.input("manage-process-amount","input",invalid).await?;
        anyhow::ensure!(h.html().contains("の整数を入力してください。"));
    }
    h.input("manage-process-amount","input","1").await?;
    h.save(output,"management-round")?;
    h.click("manage-process-run").await?;
    let processed:i64=db.get_conn()?.query_row(
        "SELECT COUNT(DISTINCT round_seq) FROM game WHERE season=?1 AND (actual_date IS NOT NULL OR weather='Rain')",
        [selected_season],|r|r.get(0))?;
    anyhow::ensure!(processed==1,"one round requested, processed {processed}");
    h.input("manage-process-unit","change","season").await?;
    h.event("manage-process-run","click",EventData::Mouse(SerializedMouseData::default()))?;
    h.event("manage-process-run","click",EventData::Mouse(SerializedMouseData::default()))?;
    let edits=h.dom.render_immediate_to_vec();h.apply(edits);
    anyhow::ensure!(h.html().contains("class=\"job-banner\""),"busy status missing");
    h.save(output,"management-running")?;
    h.event("nav-0","click",EventData::Mouse(SerializedMouseData::default()))?;
    h.settle().await;
    h.click("nav-6").await?;
    h.save(output,"management-process-result")?;
    h.click("nav-0").await?;
    let pending:i64=db.get_conn()?.query_row("SELECT COUNT(*) FROM game WHERE season=?1 AND actual_date IS NULL AND weather IS NOT 'Rain'",[selected_season],|r|r.get(0))?;
    let round:i64=db.get_conn()?.query_row("SELECT current_round_seq FROM game_season",[],|r|r.get(0))?;
    anyhow::ensure!(pending==0 && round>1,"the selected season must be processed to completion, pending={pending}, current_round_seq={round}; inspect management-process-result.html");
    anyhow::ensure!(count("player_game_batting")? > 0 && count("player_game_contact_state")? == 0,"normal GUI processing recorded contact diagnostics or saved no games");
    anyhow::ensure!(h.html().contains("game-card"),"completed games did not appear after automatic refresh");
    h.click("nav-6").await?;
    anyhow::ensure!(h.html().contains("完了しました"),"task result did not survive navigation");
    h.click("management-schedule").await?;
    anyhow::ensure!(!h.html().contains("完了しました"),"completed-job banner remained after switching tabs");
    h.click("management-process").await?;
    h.input("manage-process-diagnostics","change","true").await?;
    h.click("manage-process-run").await?;
    anyhow::ensure!(count("player_game_contact_state")? > 0,"processing with diagnostics did not record contact diagnostics");
    h.save(output,"management-complete")?;
    h.click("nav-2").await?;
    anyhow::ensure!(h.html().contains("打点") && !h.html().contains("読み込みできませんでした"),"batting stats not available after GUI processing");
    h.click("nav-3").await?;
    anyhow::ensure!(h.html().contains(">防御率</button>") && !h.html().contains("読み込みできませんでした"),"pitching stats not available after GUI processing");
    // Enabling Delete games must clear results before rebuilding the schedule.
    h.click("nav-6").await?;
    h.click("management-schedule").await?;
    h.input("manage-schedule-delete-games","change","true").await?;
    h.input("manage-schedule-process-games","change","false").await?;
    h.input("manage-schedule-amount","input","1").await?;
    h.click("manage-schedule-run").await?;
    anyhow::ensure!(count("game")? > 0 && count("player_game_batting")? == 0,"delete games did not clear game results before scheduling");
    let year=chrono::Local::now().year() as i64;
    let season:(i64,i64,i64)=db.get_conn()?.query_row("SELECT current_season,scheduled_season,current_round_seq FROM game_season",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    anyhow::ensure!(season==(year,year,1),"delete games did not reset the season cursor: {season:?}");
    // Process games must run the created schedule without contact diagnostics.
    h.input("manage-schedule-delete-games","change","true").await?;
    h.input("manage-schedule-process-games","change","true").await?;
    h.input("manage-schedule-amount", "input", "2").await?;
    h.click("manage-schedule-run").await?;
    anyhow::ensure!(count("player_game_batting")? > 0 && count("player_game_contact_state")? == 0,"scheduling with process games did not simulate the created schedule without diagnostics");
    let catalog = viewing::catalog()?;
    anyhow::ensure!(
        catalog.seasons.len() == 2,
        "both seasons must be available after the batch"
    );
    let latest = catalog.seasons[1];
    for (tab, id) in [
        ("nav-1", "standings-season-filter"),
        ("nav-2", "batting-season-filter"),
        ("nav-3", "pitching-season-filter"),
        ("nav-4", "fielding-season-filter"),
    ] {
        h.click(tab).await?;
        let html = h.html();
        anyhow::ensure!(
            options(&html, id)?.contains(&format!("value=\"{latest}\" selected=true"))
                && html.contains("<tbody><tr"),
            "{id} must show the latest season with rows after the batch",
        );
    }
    h.click("nav-5").await?;
    h.input("team-filter", "change", &catalog.teams[0].id.to_string())
        .await?;
    anyhow::ensure!(
        options(&h.html(), "schedule-season")?
            .contains(&format!("value=\"{latest}\" selected=true"))
            && h.html().contains("calendar-game"),
        "team schedule must show the latest games after the batch",
    );
    h.click("team-tab-roster").await?;
    h.click("refresh").await?;
    anyhow::ensure!(
        h.html().contains("class=\"roster-button\""),
        "team roster must load after refresh"
    );
    h.click("nav-2").await?;
    let first = catalog.seasons[0];
    h.input("batting-season-filter", "change", &first.to_string())
        .await?;
    h.click("refresh").await?;
    anyhow::ensure!(
        options(&h.html(), "batting-season-filter")?
            .contains(&format!("value=\"{first}\" selected=true")),
        "refresh must keep a valid explicit season selection",
    );
    h.click("nav-6").await?;
    h.click("management-leagues").await?;
    h.input("manage-teams-0", "change", "10").await?;
    h.input("manage-league-count", "change", "2").await?;
    h.input("manage-teams-1", "change", "5").await?;
    h.click("manage-leagues-run").await?;
    anyhow::ensure!(count("game")? > 0, "unconfirmed setup deleted games");
    h.input("manage-leagues-confirm", "change", "true").await?;
    h.click("manage-leagues-run").await?;
    anyhow::ensure!(count("league")? == 2 && count("team")? == 11, "expected 6 + 5 teams");
    for table in ["player_info", "manager", "team_manager", "game", "player_game_batting"] {
        anyhow::ensure!(count(table)? == 0, "league setup left rows in {table}");
    }
    for team in crate::application::management::league_teams()? {
        anyhow::ensure!(h.html().contains(&team.name) && team.city.is_some() && h.html().contains(&team.stadium.name), "missing team or home city");
    }
    h.save(output, "management-leagues")?;
    println!("GUI management checks passed: validation, languages, error recovery, manager-only and player generation, delete players, scheduling, delete games, schedule processing, processing, diagnostics, duplicate suppression, navigation survival, automatic refresh and statistics.");
    Ok(())
}

/// Mutating check for an isolated database with rosters and a fresh schedule.
pub async fn snapshot_live(output: &Path) -> anyhow::Result<()> {
    snapshot_live_inner(output, false).await
}

pub async fn snapshot_office(output: &Path) -> anyhow::Result<()> {
    snapshot_live_inner(output, true).await
}

async fn snapshot_live_inner(output: &Path, office_only: bool) -> anyhow::Result<()> {
    use crate::application::management::live::{self, Command, Finish, Mode};
    use crate::domain::strategy::manager_office::BenchRole;
    use crate::repositories::{db::DbClient, game_mode};
    use std::time::Duration;
    let db = DbClient::new()?;
    let conn = db.get_conn()?;
    anyhow::ensure!(!conn.query_row("SELECT EXISTS(SELECT 1 FROM game WHERE actual_date IS NOT NULL)", [], |r| r.get::<_,bool>(0))?,
        "live harness requires a fresh test schedule");
    let (game, team): (u32,u16) = conn.query_row(
        "SELECT id,home_team_id FROM game ORDER BY season,round_seq,planned_date,seq,id LIMIT 1", [],
        |r| Ok((r.get(0)?,r.get(1)?)))?;
    conn.execute("UPDATE game SET weather='Sunny' WHERE id=?1", [game])?;
    drop(conn);
    game_mode::save(Some(team))?;
    let fixture = live::next_game(team)?.unwrap();
    anyhow::ensure!(fixture.id == game);
    std::fs::create_dir_all(output)?;
    dioxus::html::set_event_converter(Box::new(SerializedHtmlEventConverter));
    let windows = super::teams::window::WindowCapture::default();
    let mut h = Harness { dom: VirtualDom::new(super::App).with_root_context(windows.clone()), ids: HashMap::new() };
    let edits = h.dom.rebuild_to_vec();
    h.apply(edits);
    h.settle().await;
    if !office_only {
        h.click("nav-5").await?;
        h.input("team-filter", "change", &team.to_string()).await?;
        h.click("team-tab-roster").await?;
        anyhow::ensure!(!h.html().contains("id=\"roster-move-") && h.html().contains("id=\"tier-tab-farm\""));
    }
    h.click("nav-7").await?;
    let office = h.html();
    anyhow::ensure!(office.contains("<h1>監督室</h1>") && !office.contains("tactics-batting")
        && office.contains("投手起用") && office.contains("野手起用")
        && office.contains("id=\"bullpen-policy\"") && !office.contains("担当チームの一軍投手")
        && !office.contains("打者・野手の起用基準"));
    h.save(output, "office-pitching")?;
    h.click("office-registration").await?;
    let players = viewing::players(team)?;
    let board = viewing::registration(team, &players)?;
    let pitcher = |active: bool| players.iter().find(|p| p.defense_skills.position == Position::P
        && board.active.contains(&p.info.id) == active).map(|p| p.info.id);
    if let (Some(out), Some(incoming)) = (pitcher(true), pitcher(false)) {
        let disabled = |html: &str, id: i64| {
            html.split_once(&format!("id=\"roster-move-{id}\""))
                .is_some_and(|(_, attrs)| attrs.split('>').next().unwrap().contains("disabled"))
        };
        let first = h.html();
        anyhow::ensure!(first.contains(&format!("id=\"roster-move-{out}\"")) && !first.contains(&format!("id=\"office-player-{incoming}\"")));
        h.click("office-farm").await?;
        anyhow::ensure!(disabled(&h.html(), incoming));
        h.click("office-position-catchers").await?;
        let catchers = h.html();
        anyhow::ensure!(catchers.contains("二軍成績") && catchers.contains("今季の一軍成績")
            && !catchers.contains(&format!("id=\"office-player-{incoming}\"")));
        h.click("office-position-pitchers").await?;
        anyhow::ensure!(disabled(&h.html(), incoming));
        h.click("office-first").await?;
        h.click(&format!("roster-move-{out}")).await?;
        anyhow::ensure!(!h.html().contains(&format!("id=\"office-player-{out}\"")));
        h.click("office-farm").await?;
        h.save(output, "live-registration")?;
        anyhow::ensure!(disabled(&h.html(), out) && !disabled(&h.html(), incoming));
        let farm = h.html();
        let row = farm.split_once(&format!("id=\"office-player-{out}\"")).unwrap().1.split("</tr>").next().unwrap();
        anyhow::ensure!(
            row.contains("再登録可能日") && row.contains(&(board.date + chrono::Days::new(10)).to_string()),
            "the registration board must show the eligibility date",
        );
        h.click(&format!("roster-move-{incoming}")).await?;
        anyhow::ensure!(!h.html().contains(&format!("id=\"office-player-{incoming}\"")));
        h.click("office-first").await?;
        anyhow::ensure!(h.html().contains(&format!("id=\"office-player-{incoming}\"")));
        let updated = viewing::registration(team, &players)?;
        anyhow::ensure!(updated.active.contains(&incoming) && !updated.active.contains(&out));
    }
    let registered = viewing::registration(team, &players)?.active;
    let registered_pitchers: std::collections::HashSet<_> = players
        .iter()
        .filter(|p| p.can_play(Position::P) && registered.contains(&p.info.id))
        .map(|p| p.info.id)
        .collect();
    h.click("office-rotation").await?;
    let other_select = "id=\"office-other-";
    let pitching = h.html();
    let fixed_slots = pitching.matches("id=\"office-pitcher-").count();
    anyhow::ensure!(fixed_slots == 9);
    let other_slots = registered_pitchers.len().saturating_sub(fixed_slots);
    anyhow::ensure!(pitching.matches(other_select).count() == other_slots);
    let auto_button = pitching.find("id=\"office-auto-rotation\"").unwrap();
    anyhow::ensure!(
        pitching.find("先発6人、").unwrap() < auto_button
            && auto_button < pitching.find("id=\"office-pitcher-0\"").unwrap(),
        "the auto-fill button must appear between the instructions and the pitching slots"
    );
    let button_disabled = |html: &str, id: &str| {
        html.split_once(&format!("id=\"{id}\""))
            .is_some_and(|(_, attrs)| attrs.split('>').next().unwrap().contains("disabled"))
    };
    anyhow::ensure!(
        button_disabled(&h.html(), "office-save-rotation"),
        "an incomplete pitching staff must not be saved"
    );
    let picker_has_value = |html: &str, id: &str, value: &str| {
        html.split_once(&format!("id=\"{id}\""))
            .and_then(|(_, tail)| tail.split_once("</button>"))
            .is_some_and(|(button, _)| button.contains(&format!(">{value}</span>")))
    };
    let mut pitcher_candidates = players.iter().filter(|p| registered_pitchers.contains(&p.info.id));
    let first_pitcher = pitcher_candidates.next().unwrap();
    let inspected_pitcher = pitcher_candidates.next().unwrap();
    let picker = "office-pitcher-0";
    h.key(picker, Key::ArrowDown, Code::ArrowDown).await?;
    h.key(picker, Key::Home, Code::Home).await?;
    h.key(picker, Key::ArrowDown, Code::ArrowDown).await?;
    h.key(picker, Key::Enter, Code::Enter).await?;
    anyhow::ensure!(picker_has_value(&h.html(), picker, &first_pitcher.info.full_name()));
    h.click(picker).await?;
    h.event(
        &format!("choice-{picker}-{}", inspected_pitcher.info.id),
        "contextmenu",
        EventData::Mouse(SerializedMouseData::default()),
    )?;
    h.settle().await;
    anyhow::ensure!(picker_has_value(&h.html(), picker, &first_pitcher.info.full_name()));
    let mut inspected = Harness {
        dom: windows.0.borrow_mut().take().ok_or_else(|| anyhow::anyhow!("missing pitcher detail window"))?,
        ids: HashMap::new(),
    };
    let edits = inspected.dom.rebuild_to_vec();
    inspected.apply(edits);
    inspected.settle().await;
    anyhow::ensure!(inspected.html().contains(&format!("<h2>{}</h2>", inspected_pitcher.info.full_name())));
    h.click("office-auto-rotation").await?;
    anyhow::ensure!(!button_disabled(&h.html(), "office-save-rotation"));
    let filled_pitching = h.html();
    anyhow::ensure!(filled_pitching.matches(other_select).count() == other_slots);
    for index in 0..other_slots {
        anyhow::ensure!(
            !picker_has_value(&filled_pitching, &format!("office-other-{index}"), "未指定"),
            "auto-fill must select a pitcher in every Other slot"
        );
    }
    h.input("policy-close_fatigue_limit", "input", "77").await?;
    h.input("bullpen-policy", "change", "WinNow").await?;
    let reset = h.html();
    anyhow::ensure!(reset.split_once("id=\"policy-close_fatigue_limit\"")
        .is_some_and(|(_, attrs)| attrs.split('>').next().unwrap().contains("value=\"85\"")));
    h.input("policy-close_fatigue_limit", "input", "81").await?;
    h.click("office-save-rotation").await?;
    let conn = db.get_conn()?;
    let auto = crate::repositories::manager_office::load(&conn, team)?.unwrap().rotation;
    let manager = conn.query_row("SELECT manager_id FROM team_manager WHERE team_id=?1", [team], |r| r.get(0))?;
    let policy = crate::repositories::bullpen::settings(&conn, team, manager)?;
    anyhow::ensure!(auto.complete() && policy.params.close_fatigue_limit == 0.81);
    let assigned: std::collections::HashSet<_> = auto
        .required()
        .chain(auto.others.iter().flatten().map(|pitcher| pitcher.id))
        .collect();
    anyhow::ensure!(auto.others.len() == other_slots && assigned == registered_pitchers);
    let starter = players.iter().find(|p| p.info.id == auto.starters[0]).unwrap();
    drop(conn);
    if let Some(&Some(other)) = auto.others.last() {
        let index = auto.others.len() - 1;
        if index > 0 {
            h.click("office-other-0").await?;
            h.click("choice-office-other-0-empty").await?;
        }
        h.input(&format!("office-long-{index}"), "change", "true")
            .await?;
        h.input(&format!("office-mop-up-{index}"), "change", "true")
            .await?;
        h.click(&format!("office-other-{index}")).await?;
        h.click(&format!("choice-office-other-{index}-{}", other.id)).await?;
        h.click("office-save-rotation").await?;
        let conn = db.get_conn()?;
        let plan = crate::repositories::manager_office::load(&conn, team)?.unwrap();
        anyhow::ensure!(index == 0 || plan.rotation.others[0].is_none());
        anyhow::ensure!(
            plan.rotation.others[index].is_some_and(|p| p.id == other.id && p.long && p.mop_up)
        );
        anyhow::ensure!(
            plan.rotation.role(other.id)
                == crate::domain::strategy::pitching_usage::PitcherRole::LongMopUp
        );
    }
    anyhow::ensure!(h.html().contains("設定を保存しました"));
    h.save(output, "office-rotation")?;
    h.click("office-batting-order").await?;
    let fielders = h.html();
    let order_table = "id=\"office-order-table\"";
    anyhow::ensure!(fielders.matches("id=\"office-fielder-").count() == 9);
    anyhow::ensure!(!fielders.contains("id=\"office-fielder-P\"") && !fielders.contains("予想オーダー"));
    let (before_table, table) = fielders.split_once(order_table).unwrap();
    anyhow::ensure!(before_table.contains("id=\"office-fielder-C\""));
    let table = table.split_once("</table>").unwrap().0;
    anyhow::ensure!(!table.contains("<select") && table.matches("scope=\"row\"").count() == 9);
    let catcher_weight = "fielder-policy-lineup-catcher_defense";
    let input_has_value = |html: &str, id: &str, value: &str| {
        html.split_once(&format!("id=\"{id}\"")).is_some_and(|(_, element)| {
            element.split('>').next().unwrap().contains(&format!("value=\"{value}\""))
        })
    };
    h.input(catcher_weight, "input", "101").await?;
    anyhow::ensure!(button_disabled(&h.html(), "office-save-order"));
    h.input("fielder-policy-preset", "change", "2").await?;
    anyhow::ensure!(input_has_value(&h.html(), catcher_weight, "70"));
    h.input(catcher_weight, "input", "67").await?;
    h.input("fielder-policy-defense-first_inning", "input", "5").await?;
    h.input("fielder-policy-pinch_hit-first_inning", "input", "8").await?;
    h.click("office-auto-order").await?;
    h.click("office-save-order").await?;
    let conn = db.get_conn()?;
    let auto = crate::repositories::manager_office::load(&conn, team)?.unwrap().order.unwrap();
    drop(conn);
    anyhow::ensure!(auto.0.iter().all(|slot| slot.player.is_some()));
    h.click("office-reset-order").await?;
    anyhow::ensure!(input_has_value(&h.html(), catcher_weight, "67"));
    let catcher = players.iter().find(|p| registered.contains(&p.info.id) && p.can_play(Position::C)).unwrap();
    let hand = BenchRole::hitter(catcher.info.batting_side);
    let pinch = players
        .iter()
        .rev()
        .find(|p| {
            p.info.id != catcher.info.id && registered.contains(&p.info.id) && hand.eligible(p)
        })
        .unwrap();
    let pinch_picker = if hand == BenchRole::LeftHitter {
        "office-pinch-left-0"
    } else {
        "office-pinch-right-0"
    };
    let reserve_catcher = players
        .iter()
        .find(|p| {
            p.info.id != catcher.info.id
                && registered.contains(&p.info.id)
                && p.can_play(Position::C)
        })
        .unwrap();
    let catcher_choice = format!("choice-office-fielder-C-{}", catcher.info.id);
    h.click("office-fielder-C").await?;
    h.event(&catcher_choice, "contextmenu", EventData::Mouse(SerializedMouseData::default()))?;
    h.settle().await;
    inspected.settle().await;
    anyhow::ensure!(windows.0.borrow().is_none(), "player detail window must be reused");
    anyhow::ensure!(inspected.html().contains(&format!("<h2>{}</h2>", catcher.info.full_name())));
    anyhow::ensure!(picker_has_value(&h.html(), "office-fielder-C", "自動"));
    drop(inspected);
    h.click("office-fielder-C").await?;
    h.click(&catcher_choice).await?;
    h.click("office-batting-down-0").await?;
    let reordered = h.html();
    let (field, table) = reordered.split_once(order_table).unwrap();
    anyhow::ensure!(picker_has_value(field, "office-fielder-C", &catcher.info.full_name()));
    let second = table.split_once("scope=\"row\">2</th>").unwrap().1.split_once("</tr>").unwrap().0;
    anyhow::ensure!(second.contains(&format!("<td>{}</td>", catcher.info.full_name())));
    for (group, limit) in [
        ("pinch-left", 2),
        ("pinch-right", 2),
        ("runner", 2),
        ("catcher", 1),
        ("infield", 2),
        ("outfield", 2),
    ] {
        anyhow::ensure!(reordered.matches(&format!("id=\"office-{group}-")).count() == limit);
    }
    h.click(pinch_picker).await?;
    let open = h.html();
    anyhow::ensure!(!open.contains(&format!("id=\"choice-{pinch_picker}-{}\"", catcher.info.id)));
    for p in players
        .iter()
        .filter(|p| p.info.batting_side != pinch.info.batting_side)
    {
        anyhow::ensure!(!open.contains(&format!("id=\"choice-{pinch_picker}-{}\"", p.info.id)));
    }
    h.click(&format!("choice-{pinch_picker}-{}", pinch.info.id))
        .await?;
    h.click("office-runner-1").await?;
    h.click(&format!("choice-office-runner-1-{}", pinch.info.id))
        .await?;
    h.click("office-catcher-0").await?;
    h.click(&format!(
        "choice-office-catcher-0-{}",
        reserve_catcher.info.id
    ))
    .await?;
    h.click("office-save-order").await?;
    anyhow::ensure!(h.html().contains("設定を保存しました"));
    h.save(output, "office-batting-order")?;
    let conn = db.get_conn()?;
    let plan = crate::repositories::manager_office::load(&conn, team)?.unwrap();
    drop(conn);
    anyhow::ensure!(plan.rotation.complete() && plan.rotation.starters[0] == starter.info.id);
    anyhow::ensure!(plan.order.unwrap().0[1].player == Some(catcher.info.id));
    anyhow::ensure!(plan.bench_roles.slots(hand) == [Some(pinch.info.id), None]);
    anyhow::ensure!(plan.bench_roles.slots(BenchRole::Runner) == [None, Some(pinch.info.id)]);
    anyhow::ensure!(plan.bench_roles.slots(BenchRole::Catcher) == [Some(reserve_catcher.info.id)]);
    let fielders = plan.fielder_policy.unwrap();
    anyhow::ensure!(fielders.lineup.catcher_defense == 0.67);
    anyhow::ensure!(fielders.defense.first_inning == 5 && fielders.pinch_hit.first_inning == 8);
    let verify_opening = |html: &str| -> anyhow::Result<()> {
        anyhow::ensure!(html.contains("data-count=\"1\"") && !html.contains("id=\"replay-next\""), "no first pitch");
        let lineup = html.split_once("class=\"replay-lineup lineup-home\"")
            .and_then(|(_, table)| table.split_once("</table>")).map(|(table, _)| table)
            .ok_or_else(|| anyhow::anyhow!("the managed team's opening lineup did not render"))?;
        for (player, slot, position) in [(starter, "—", Position::P), (catcher, "2", Position::C)] {
            anyhow::ensure!(lineup.contains(&format!("<td>{slot}</td><td>{position}</td><td><button id=\"live-player-{team}-{}\"", player.info.id)),
                "automatic play did not use the office selection for {position}");
        }
        Ok(())
    };
    h.click("nav-9").await?;
    h.save(output,"live-schedule")?;
    anyhow::ensure!(h.html().contains("id=\"live-pause\"") && !h.html().contains("id=\"live-step\""));
    let preview = live::preview(team)?.unwrap();
    anyhow::ensure!(preview.recommended.contains(&starter.info.id) && preview.recommended.contains(&catcher.info.id));
    if office_only {
        anyhow::ensure!(
            preview.recommended.contains(&pinch.info.id),
            "the nominated pinch hitter must be in the recommended bench"
        );
        anyhow::ensure!(
            preview.recommended.contains(&reserve_catcher.info.id),
            "the nominated catcher must be in the recommended bench"
        );
        println!(
            "Manager office GUI checks passed: auto-fill, saved plans, promotion and demotion, and the recommended bench."
        );
        return Ok(());
    }
    let schedule = h.html();
    anyhow::ensure!(schedule.matches("id=\"bench-player-").count() == registered.len());
    for id in &registered {
        anyhow::ensure!(schedule.contains(&format!("id=\"bench-player-{id}\"")));
    }
    let arms = preview.players.iter().filter(|p|p.available && p.position == Position::P);
    let alternate = arms.clone().find(|p|!preview.recommended.contains(&p.id));
    if let Some(arm) = alternate {
        anyhow::ensure!(schedule.contains("26 / 26"));
        for p in arms.filter(|p|preview.recommended.contains(&p.id)) {
            h.input(&format!("bench-player-{}",p.id),"change","false").await?;
        }
        anyhow::ensure!(h.html().split_once("id=\"live-manual\"").unwrap().1.split('>').next().unwrap().contains("disabled"));
        h.input(&format!("bench-player-{}",arm.id),"change","true").await?;
        h.save(output,"live-bench-manual")?;
    }
    h.click("live-manual").await?;
    h.save(output,"live-opening")?;
    let opening = h.html();
    if let Some(arm) = alternate {
        anyhow::ensure!(opening.split_once("class=\"live-matchup\"").unwrap().1.split("</span>").next().unwrap().contains(&arm.name),
            "manual play did not start the only selected pitcher");
    }
    for marker in [
        "id=\"live-delegate\"", "data-count=\"0\"", "data-pitches=\"0\"", "id=\"live-step\"", "id=\"live-exit\"",
        "class=\"replay-field-diagram\"", "class=\"pitch-zone\"", "class=\"replay-history\"",
        "class=\"replay-lineup lineup-away\"", "class=\"replay-lineup lineup-home\"",
        "class=\"live-matchup\"", "class=\"matchup-pitching\"", "class=\"matchup-average\"",
        "BALL 0", "STRIKE 0", "OUT 0",
    ] {
        anyhow::ensure!(opening.contains(marker), "missing opening screen element {marker}");
    }
    for marker in ["id=\"live-pause\"", "id=\"replay-next\"", "data-play=", "class=\"live-result"] {
        anyhow::ensure!(!opening.contains(marker), "unexpected opening element {marker}");
    }
    anyhow::ensure!(opening.matches("class=\"replay-reserves\"").count() == 2);
    for p in &preview.players {
        let starter = opening.contains(&format!("id=\"live-player-{team}-{}\"",p.id));
        let reserve = opening.contains(&format!("id=\"reserve-player-{team}-{}\"",p.id));
        let selected = if p.position == Position::P && alternate.is_some() {
            alternate.is_some_and(|arm| arm.id == p.id)
        } else {
            preview.recommended.contains(&p.id)
        };
        anyhow::ensure!(!(starter && reserve) && (starter || reserve) == selected);
    }
    // Exercise the real child DOM across opening, reuse and close/reopen.
    let mut window = None::<Harness>;
    for side in ["away", "home", "away"] {
        let lineup = opening.split_once(&format!("replay-lineup lineup-{side}")).unwrap().1.split("</table>").next().unwrap();
        let buttons = lineup.split("id=\"live-player-").skip(1).collect::<Vec<_>>();
        anyhow::ensure!(buttons.len() >= 9, "missing {side} lineup links");
        anyhow::ensure!(lineup.matches("<td class=\"lineup-hand\">").count() == buttons.len());
        anyhow::ensure!(lineup.matches("<td class=\"lineup-avg\">—</td>").count() == buttons.len());
        let button = if side == "away" { buttons[0] } else { buttons[buttons.len()-1] };
        let (key, rest) = button.split_once('"').unwrap();
        let name = rest.split_once('>').unwrap().1.split("</button>").next().unwrap();
        h.click(&format!("live-player-{key}")).await?;
        if window.is_none() {
            let dom = windows.0.borrow_mut().take().ok_or_else(||anyhow::anyhow!("no player window"))?;
            // Second click while the OS is still creating the first WebView.
            h.click(&format!("live-player-{key}")).await?;
            let mut child = Harness {dom, ids: HashMap::new()};
            let edits = child.dom.rebuild_to_vec();
            child.apply(edits);
            window = Some(child);
        }
        anyhow::ensure!(windows.0.borrow().is_none(), "duplicate player window");
        let child = window.as_mut().unwrap();
        child.settle().await;
        let profile = child.html();
        anyhow::ensure!(profile.contains(&format!("<h2>{name}</h2>")) && !profile.contains("id=\"player-back\""), "wrong player window for {name}");
        child.save(output, &format!("live-player-{side}"))?;
        anyhow::ensure!(profile.contains("id=\"player-tab-abilities\" class=\"active\""), "stale tab for {name}");
        for tab in ["career", "abilities", "growth", "season"] {
            child.click(&format!("player-tab-{tab}")).await?;
            anyhow::ensure!(!child.html().contains("class=\"error\""), "player window failed on {tab}");
        }
        anyhow::ensure!(h.html().contains("data-pitches=\"0\""), "player window advanced the game");
    }
    drop(window);
    let link = h.ids.keys().find(|key| key.starts_with("live-player-")).unwrap().clone();
    h.click(&link).await?;
    anyhow::ensure!(windows.0.borrow_mut().take().is_some(), "closed window did not reopen");
    h.click("live-step").await?;
    tokio::time::sleep(Duration::from_millis(3100)).await;
    h.settle().await;
    anyhow::ensure!(h.html().contains("data-pitches=\"1\""), "manual play did not wait after pitch one");
    h.click("live-step").await?;
    h.save(output,"live-manual")?;
    anyhow::ensure!(h.html().contains("data-pitches=\"2\"") && h.html().contains("id=\"replay-next\" disabled"), "manual cursor did not advance");
    h.click("replay-prev").await?;
    h.click("live-step").await?;
    anyhow::ensure!(h.html().contains("data-pitches=\"3\"") && h.html().contains("id=\"live-out\""), "step from review failed");
    h.click("live-play").await?;
    anyhow::ensure!(!h.html().contains("id=\"live-step\"") && h.html().contains("id=\"live-pause\""));
    h.click("live-manual").await?;
    let stopped = h.html();
    anyhow::ensure!(stopped.contains("id=\"live-step\"") && stopped.contains("id=\"live-exit\""));
    h.click("live-exit").await?;
    h.click("live-discard").await?;
    h.click("live-next").await?;
    h.click("live-play").await?;
    h.save(output,"live-first")?;
    verify_opening(&h.html())?;
    tokio::time::sleep(Duration::from_millis(3100)).await;
    h.settle().await;
    h.click("live-pause").await?;
    h.save(output,"live-paused")?;
    anyhow::ensure!(h.html().contains("id=\"live-delegate\""));
    anyhow::ensure!(h.html().contains("data-count=\"2\""));
    anyhow::ensure!(h.html().contains("id=\"replay-prev\"") && h.html().contains(">9</") && h.html().contains("—"));
    h.click("replay-prev").await?;
    anyhow::ensure!(replay_index_is(&h.html(),0) && h.html().contains("data-count=\"2\"") && !h.html().contains("id=\"live-out\""));
    h.click("replay-next").await?;
    anyhow::ensure!(replay_index_is(&h.html(),1));
    let option = |html:String, id:&str| -> anyhow::Result<String> {
        let (_,rest) = html.split_once(&format!("id=\"{id}\"")).ok_or_else(||anyhow::anyhow!("missing {id}"))?;
        let options = rest.split("</select>").next().unwrap();
        Ok(options.split("<option value=\"").skip(1).filter_map(|s|s.split('"').next())
            .find(|s|!s.is_empty()).ok_or_else(||anyhow::anyhow!("no options for {id}"))?.to_owned())
    };
    let out = option(h.html(),"live-out")?;
    h.input("live-out","change",&out).await?;
    let id = option(h.html(),"live-in")?;
    h.input("live-in","change",&id).await?;
    h.save(output,"live-substitution")?;
    anyhow::ensure!(h.html().contains(&format!("id=\"reserve-player-{team}-{id}\"")));
    h.click("live-replace").await?;
    for used in [&out, &id] {
        anyhow::ensure!(!h.html().contains(&format!("id=\"reserve-player-{team}-{used}\"")));
    }
    anyhow::ensure!(h.html().contains(&format!("id=\"live-player-{team}-{id}\"")) && !h.html().contains(&format!("id=\"live-player-{team}-{out}\"")), "lineup link did not follow substitution");
    tokio::time::sleep(Duration::from_millis(3100)).await;
    h.settle().await;
    anyhow::ensure!(h.html().contains("data-count=\"2\""));
    h.click("live-play").await?;
    anyhow::ensure!(h.html().contains("data-count=\"3\""));
    h.click("live-pause").await?;
    h.click("live-exit").await?;
    h.click("live-discard").await?;
    anyhow::ensure!(live::next_game(team)? == Some(fixture.clone()));
    // Exercise the same worker on a short clock and reload the saved game.
    use crate::domain::game_service::live::personnel::Role;
    use rusqlite::OptionalExtension;
    let next_id:Option<u32> = db.get_conn()?.query_row(
        "SELECT id FROM game WHERE id<>?1 AND ?2 IN (home_team_id,away_team_id)
         AND weather IS NOT 'Rain' ORDER BY season,round_seq,planned_date,seq,id LIMIT 1",
        [game as i64,team as i64],|r|r.get(0)).optional()?;
    let (tx,rx) = std::sync::mpsc::channel();
    let (updates,mut frames) = tokio::sync::mpsc::unbounded_channel();
    tx.send(Command::Pause)?;
    let worker = tokio::task::spawn_blocking(move || live::play(fixture,Mode::Auto,None,rx,updates,Duration::from_millis(5)));
    let mut replacements = HashMap::new();
    let mut delegated = false;
    while let Some(frame) = frames.recv().await {
        anyhow::ensure!(!delegated, "intermediate update after delegation");
        if !frame.paused { continue; }
        anyhow::ensure!(frame.game.home_team.players.len() <= 26 && frame.game.away_team.players.len() <= 26);
        anyhow::ensure!(frame.choices.iter().all(|c|preview.recommended.contains(&c.incoming.id)));
        anyhow::ensure!(frame.notice.is_none(), "substitution failed: {:?}",frame.notice);
        let mut requests = Vec::new();
        for choice in &frame.choices {
            let pos = match choice.role {
                Role::Defense(pos) => pos,
                Role::Runner(_) => Position::PR,
                Role::Hitter => Position::PH,
            };
            if (matches!(pos, Position::P | Position::PH | Position::PR)
                || !replacements.keys().any(|p| !matches!(p, Position::P | Position::PH | Position::PR)))
                && !replacements.contains_key(&pos)
            {
                requests.push((pos,choice.outgoing.id,choice.incoming.id));
            }
        }
        if let Some((pos,out,id))=requests.first().copied() {
            replacements.insert(pos,id);
            tx.send(Command::Replace(out,id))?;
        } else if replacements.len() >= 4 {
            delegated = true;
            tx.send(Command::Delegate)?;
        } else {
            tx.send(Command::Advance(Mode::Auto))?;
            tx.send(Command::Pause)?;
        }
    }
    let Finish::Played(last) = worker.await?? else {anyhow::bail!("game not saved")};
    anyhow::ensure!(last.game.player_entries.iter().filter(|e| e.team_id == team)
        .all(|e| registered.contains(&e.player.id)), "unregistered player appeared in a game");
    anyhow::ensure!(last.game.player_pitchings.iter().any(|p|Some(&p.pitcher_id)==replacements.get(&Position::P)));
    for (pos,id) in &replacements {
        anyhow::ensure!(last.game.player_entries.iter().any(|e|e.player.id==*id && e.position==*pos));
    }
    for (&id, figures) in &last.stats.batters {
        anyhow::ensure!(last.stats.season_average(&last.game, id, 0).is_none(), "future at-bats leaked into opening lineup");
        anyhow::ensure!(last.stats.season_average(&last.game, id, u16::MAX) == figures.season_average, "incorrect final AVG for {id}");
    }
    for p in &preview.players {
        anyhow::ensure!(last.stats.game_roster.contains_key(&p.id) == preview.recommended.contains(&p.id));
    }
    println!("Saved live substitutions: {replacements:?}");
    anyhow::ensure!(live::next_game(team)?.map(|next| next.id) == next_id, "skipped a managed fixture");
    if let Some(next) = next_id {
        db.get_conn()?.execute("UPDATE game SET weather='Sunny' WHERE id=?1", [next])?;
        h.click("live-next").await?;
        h.click("live-manual").await?;
        h.save(output,"live-next-opening")?;
        let next_opening = h.html();
        for entry in &last.game.player_entries {
            let id = entry.player.id;
            let link = format!("id=\"live-player-{}-{id}\"", entry.team_id);
            if let Some((_, row)) = next_opening.split_once(&link) {
                let row = row.split("</tr>").next().unwrap();
                let avg = last.stats.season_average(&last.game, id, u16::MAX).map(viewing::decimal_rate).unwrap_or_else(|| "—".into());
                anyhow::ensure!(row.contains(&format!("<td class=\"lineup-avg\">{avg}</td>")), "missing prior AVG for {id}");
                let hand = h.dom.in_scope(ScopeId::ROOT, || super::teams::side_label(entry.player.batting_side));
                anyhow::ensure!(row.contains(&format!("<td class=\"lineup-hand\">{hand}</td>")), "wrong batting side for {id}");
            }
        }
        h.click("live-step").await?;
        anyhow::ensure!(h.html().contains("data-pitches=\"1\""));
        let first_html = h.html();
        h.click("live-delegate").await?;
        let final_html = h.html();
        h.save(output,"live-delegated")?;
        let saved = viewing::game(next)?;
        let pitches = saved.player_pitchings.len();
        anyhow::ensure!(pitches > 1 && final_html.contains(&format!("data-pitches=\"{pitches}\"")));
        anyhow::ensure!(final_html.contains("id=\"live-next\"") && !final_html.contains("id=\"live-delegate\""));
        // Compare the saved replay against both live screens, including a rewind.
        fn panel(id: u32) -> Element {
            super::teams::window::provide_player_window();
            rsx! {super::game::GamePanel {id, refresh:0, onclose:move |_| {}}}
        }
        fn lineup_rows(html: &str) -> Vec<&str> {
            html.split("id=\"live-player-").skip(1)
                .filter_map(|row| row.split_once("</tr>").map(|(cells, _)| cells))
                .collect()
        }
        fn reserve_rows(html: &str) -> Vec<&str> {
            html.split("id=\"reserve-player-").skip(1)
                .filter_map(|row|row.split_once("</tr>").map(|(cells,_)|cells)).collect()
        }
        let dom = VirtualDom::new_with_props(panel, next).with_root_context(windows.clone());
        let mut replay = Harness {dom, ids: HashMap::new()};
        let edits = replay.dom.rebuild_to_vec();
        replay.apply(edits);
        replay.settle().await;
        replay.click("game-tab-1").await?;
        replay.save(output,"replay-first")?;
        anyhow::ensure!(lineup_rows(&first_html).len() >= 18);
        anyhow::ensure!(!reserve_rows(&first_html).is_empty());
        anyhow::ensure!(reserve_rows(&replay.html()) == reserve_rows(&first_html), "opening reserves differ");
        anyhow::ensure!(lineup_rows(&replay.html()) == lineup_rows(&first_html), "first pitch lineup differs from live");
        let end = saved.innings.iter().map(|i| i.counts.len()).sum::<usize>() - 1;
        replay.input("replay-slider","input",&end.to_string()).await?;
        replay.save(output,"replay-final")?;
        anyhow::ensure!(reserve_rows(&replay.html()) == reserve_rows(&final_html), "final reserves differ");
        for e in &saved.player_entries {
            anyhow::ensure!(!replay.html().contains(&format!("id=\"reserve-player-{}-{}\"",e.team_id,e.player.id)));
        }
        anyhow::ensure!(lineup_rows(&replay.html()) == lineup_rows(&final_html), "final lineup differs from live");
        replay.input("replay-slider","input","0").await?;
        anyhow::ensure!(lineup_rows(&replay.html()) == lineup_rows(&first_html), "rewind retained later stats");
        anyhow::ensure!(reserve_rows(&replay.html()) == reserve_rows(&first_html), "rewind lost reserves");
        let reserve = reserve_rows(&first_html)[0].split('"').next().unwrap();
        replay.click(&format!("reserve-player-{reserve}")).await?;
        anyhow::ensure!(windows.0.borrow_mut().take().is_some(), "reserve profile did not open");
        let name = lineup_rows(&first_html)[0].split('"').next().unwrap();
        replay.click(&format!("live-player-{name}")).await?;
        anyhow::ensure!(windows.0.borrow_mut().take().is_some(), "replay profile did not open");
        anyhow::ensure!(live::next_game(team)?.is_none_or(|f| f.id != next));
    }
    println!("Live game checks passed for game {game}");
    Ok(())
}
