use super::super::{
    blocking,
    locale::{bilingual, pitcher_role},
};
use crate::{application::management::pitching, domain::strategy::pitching_usage::PitcherRole};
use dioxus::prelude::*;

#[component]
pub(super) fn Roles(mut enabled: Signal<bool>) -> Element {
    use PitcherRole::*;
    let mut data = use_resource(move || async move {
        let loaded = blocking(pitching::load).await?;
        enabled.set(loaded.enabled);
        Ok::<_, String>(loaded)
    });
    let mut saving = use_signal(|| false);
    let mut error = use_signal(String::new);
    let state = data.read();
    let Some(result) = state.as_ref() else {
        return rsx! {};
    };
    let settings = match result {
        Ok(value) => value,
        Err(msg) => return rsx! {p{role:"alert","{msg}"}},
    };
    rsx! {
        section {
            label {
                input { r#type:"checkbox", checked:settings.enabled, disabled:saving(),
                    onchange:move |event|{
                        let on=event.checked();
                        saving.set(true);
                        spawn(async move {
                            match blocking(move||pitching::enable(on)).await {
                                Ok(())=>{error.set(String::new());data.restart();}
                                Err(msg)=>error.set(msg),
                            }
                            saving.set(false);
                        });
                    }
                }
                {bilingual("全チームで投手の役割別起用を有効にする".into(),"Use pitching roles for all teams".into())}
            }
            if !error().is_empty(){p{role:"alert","{error}"}}
            if enabled(){
                p { {bilingual("自動では先発候補を最大6人選び、当日の先発と救援8人を基本にベンチ入りさせます。8回は同点または3点以内のリードでセットアッパー、9回以降は1〜3点リードで抑えを優先します。4点以上のビハインドでは交代時に敗戦処理を優先します。".into(),"Auto picks up to six starters and normally dresses one starter and eight relievers. Prefer setup in a tied eighth or up by 1–3, a closer up by 1–3 from the ninth, and mop-up relief down by four or more.".into())} }
                if let Some(team)=settings.team {
                    h3 { {bilingual("担当チームの一軍投手".into(),"Managed team's active pitchers".into())} }
                    div {style:"display:grid; grid-template-columns:repeat(auto-fit,minmax(18rem,1fr)); gap:0.6rem 1.5rem",
                        for &(id,ref name,role) in &settings.pitchers {
                            label { key:"{id}", style:"display:flex;justify-content:space-between;align-items:center",
                                "{name}"
                                select { value:role.map(|r|r.as_ref().to_owned()).unwrap_or_default(), disabled:saving(),
                                    onchange:move |evt|{
                                        let choice=evt.value().parse::<PitcherRole>().ok();
                                        saving.set(true);
                                        spawn(async move {
                                            match blocking(move||pitching::assign(team,id,choice)).await {
                                                Ok(())=>{error.set(String::new());data.restart();}
                                                Err(msg)=>error.set(msg),
                                            }
                                            saving.set(false);
                                        });
                                    },
                                    option { value:"", {bilingual("自動".into(),"Auto".into())} }
                                    for choice in [Starter,Middle,Setup,Closer,MopUp] {
                                        option { value:choice.as_ref().to_owned(), {pitcher_role(choice)} }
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
