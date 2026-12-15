use super::super::{
    blocking,
    locale::{bilingual, pitcher_role},
};
use crate::{application::management::pitching, domain::strategy::pitching_usage::PitcherRole};
use dioxus::prelude::*;

#[component]
pub(super) fn Roles(mut enabled: Signal<bool>) -> Element {
    use crate::domain::strategy::bullpen::Policy;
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
                p { {bilingual("一軍投手14人なら先発6・ロング1・中継ぎ3・セットアッパー2・抑え1・敗戦処理1が基本です。自動の役割は週ごとに見直し、欠員は随時補充します。手動指定を優先します。".into(),"A 14-man staff normally has six starters, one long reliever, three middle relievers, two setup pitchers, a closer and a mop-up pitcher. Auto reviews roles weekly and fills vacancies immediately. Manual assignments take priority.".into())} }
                p { {bilingual("接戦の7〜8回はセットアッパー、1〜3点リードの9回以降は抑えを優先します。救援の準備負荷は登板時10球分、準備のみなら6球分です。連投は疲労回復を遅らせ、怪我が有効な場合は発生リスクも高めます。".into(),"Use setup pitchers in close games in the 7th and 8th and a closer up 1–3 from the 9th. Relief warm-ups cost 10 pitch equivalents, or six if unused. Consecutive outings slow recovery and raise injury risk when injuries are enabled.".into())} }
                if let Some(team)=settings.team {
                    label {
                        {bilingual("担当チームの継投方針　".into(),"Bullpen policy　".into())}
                        select { id:"bullpen-policy", disabled:saving(), value:settings.policy.as_ref().to_owned(),
                            onchange:move |evt|{
                                let Ok(policy)=evt.value().parse::<Policy>() else {return};
                                saving.set(true);
                                spawn(async move {
                                    match blocking(move||pitching::set_policy(team,policy)).await {
                                        Ok(())=>{error.set(String::new());data.restart();}
                                        Err(msg)=>error.set(msg),
                                    }
                                    saving.set(false);
                                });
                            },
                            option {value:"WinNow",{bilingual("勝利優先".into(),"Win now".into())}}
                            option {value:"Balanced",{bilingual("バランス".into(),"Balanced".into())}}
                            option {value:"Protect",{bilingual("体調優先".into(),"Protect arms".into())}}
                        }
                    }
                    p {class:"muted",{bilingual("勝利優先は接戦で疲労が残る主力も起用します。バランスは接戦のみ3連投を許容し、体調優先は早めに交代して3連投を原則避けます。".into(),"Win now tolerates more fatigue in close games. Balanced allows a third straight day in close games. Protect arms hooks earlier and normally avoids three straight days.".into())}}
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
                                    for choice in [Starter,Long,Middle,Setup,Closer,MopUp] {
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
