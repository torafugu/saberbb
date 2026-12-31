use super::super::{
    blocking,
    locale::{bilingual, tr},
};
use crate::application::management::pitching;
use dioxus::prelude::*;

#[component]
pub(super) fn Roles(mut enabled: Signal<bool>) -> Element {
    let busy = use_context::<super::super::management::Controller>()
        .state
        .read()
        .busy;
    let mut data = use_resource(move || async move {
        let current = blocking(pitching::enabled).await?;
        enabled.set(current);
        Ok::<_, String>(current)
    });
    let mut saving = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let state = data.read();
    let Some(result) = state.as_ref() else {
        return rsx! { p { class:"loading", {tr("設定を読み込み中…")} } };
    };
    let current = match result {
        Ok(value) => *value,
        Err(message) => return rsx! { p { role:"alert", "{message}" } },
    };
    rsx! {
        section {
            label {
                input { r#type:"checkbox", checked: current, disabled: busy || saving() || data.pending(),
                    onchange: move |event| {
                        let on = event.checked();
                        saving.set(true);
                        spawn(async move {
                            match blocking(move || pitching::enable(on)).await {
                                Ok(()) => { error.set(None); data.restart(); }
                                Err(message) => error.set(Some(message)),
                            }
                            saving.set(false);
                        });
                    }
                }
                {bilingual("全チームで投手の役割別起用を有効にする".into(), "Use pitching roles for all teams".into())}
            }
            if let Some(message) = error() { p { role:"alert", "{message}" } }
            if current {
                p { {bilingual("一軍投手14人なら先発6・ロング1・中継ぎ3・セットアッパー2・抑え1・敗戦処理1が基本です。自動の役割は週ごとに見直し、欠員は随時補充します。手動指定を優先します。".into(),"A 14-man staff normally has six starters, one long reliever, three middle relievers, two setup pitchers, a closer and a mop-up pitcher. Auto reviews roles weekly and fills vacancies immediately. Manual assignments take priority.".into())} }
                p { {bilingual("接戦の7〜8回はセットアッパー、1〜3点リードの9回以降は抑えを優先します。救援の準備負荷は登板時10球分、準備のみなら6球分です。連投は疲労回復を遅らせ、怪我が有効な場合は発生リスクも高めます。".into(),"Use setup pitchers in close games in the 7th and 8th and a closer up 1–3 from the 9th. Relief warm-ups cost 10 pitch equivalents, or six if unused. Consecutive outings slow recovery and raise injury risk when injuries are enabled.".into())} }
                p { class:"muted", {bilingual("勝利優先は接戦で疲労が残る主力も起用します。バランスは接戦のみ3連投を許容し、体調優先は早めに交代して3連投を原則避けます。".into(),"Win now tolerates more fatigue in close games. Balanced allows a third straight day in close games. Protect arms hooks earlier and normally avoids three straight days.".into())} }
            }
        }
    }
}
