//! One journal component for the notification center and object pages.
use crate::{
    browser::{HUB, Method, now, send_json, write_path},
    dashboard::Ctx,
    hardware::Route,
    i18n::{coded, t},
    manage::{Live, encode},
    plot::duration_label,
};
use leptos::{prelude::*, task::spawn_local};
use serde_json::{Value, json};

fn live(ctx: Ctx, path: &'static str) -> Live<Value> {
    Live::new(ctx, Signal::derive(move || path.to_owned()))
}
fn text<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or_default()
}
fn rows(v: &Value) -> Vec<Value> {
    v.as_array().cloned().unwrap_or_default()
}
/// A Hub time in the zone the dashboard shows every other time in.
fn date(ctx: Ctx, v: &Value) -> String {
    v.as_i64()
        .map_or_else(|| "-".into(), |ms| ctx.zone.get().full(ms))
}
fn object(ctx: Ctx, v: &Value) -> impl Fn() -> String + use<> {
    let label = ["node_id", "plant_id", "component_id", "metric", "object"]
        .iter()
        .map(|k| text(v, k))
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" / ");
    let has_node = !text(v, "node_id").is_empty() || !text(v, "object").is_empty();
    move || {
        if has_node {
            crate::model::notice_label(&label, |id| ctx.node_name(id))
        } else {
            label.clone()
        }
    }
}
fn title(v: &Value) -> String {
    let k = text(v, "kind");
    let name = coded("notice", k);
    if name == k
        && let Some((rule, stage)) = k.rsplit_once('.')
        && coded("notice", rule) != rule
    {
        return format!("{} · {}", coded("notice", rule), coded("notice", stage));
    }
    if name == crate::measurements::bounded(k) {
        format!("{} · {}", t("notice_unknown"), name)
    } else {
        name
    }
}
fn action(path: String, data: Value, l: Live<Value>, status: RwSignal<String>) {
    spawn_local(async move {
        let result = write_path(Method::POST, &path, Some(data)).await;
        status.set(result.err().unwrap_or_else(|| t("notice_done").into()));
        l.reload();
    });
}

#[component]
pub fn Bell(ctx: Ctx) -> impl IntoView {
    let l = live(ctx, "/notifications");
    view! {<a href="#/notifications" title=move||l.data.get().map(|v|rows(&v["items"]).iter().take(3).map(title).collect::<Vec<_>>().join("\n"))>
    {crate::nav_icons::nav_icon(crate::nav_icons::NavIcon::Bell)}{t("notice_center")}<span class="count">{move||l.data.get().map(|v|v["unread"].to_string())}</span></a>}
}

#[component]
pub fn Summary(ctx: Ctx) -> impl IntoView {
    let l = live(ctx, "/alerts");
    move || {
        let alerts = rows(&l.data.get()?);
        let active: Vec<_> = alerts.iter().filter(|v| v["resolved"].is_null()).collect();
        if active.is_empty() {
            return None;
        }
        let critical = active
            .iter()
            .filter(|v| v["severity"] == "critical")
            .count();
        let offline = active
            .iter()
            .filter(|v| v["kind"] == "node.offline")
            .count();
        Some(
            view! {<p class="banner"><a href="#/notifications">{t("notice_critical")}" "{critical}" · "{t("notice_warning")}" "{active.len()-critical}" · "{t("notice_node.offline")}" "{offline}" · "{title(active[0])}" "{object(ctx, active[0])}</a></p>},
        )
    }
}

pub fn context(ctx: Ctx, route: Route) -> AnyView {
    let query = match route {
        Route::Node(n) | Route::NodeSetup(n) | Route::NodeConfig(n) | Route::NodeDiagnostics(n) => {
            format!("node_id={n}")
        }
        // A feature page about a Node says which of its ids names it.
        Route::Feature(key, ids)
            if crate::features::page(key)
                .and_then(|p| p.node_id)
                .and_then(|i| ids.get(i))
                .is_some() =>
        {
            let i = crate::features::page(key)
                .and_then(|p| p.node_id)
                .unwrap_or(0);
            format!("node_id={}", ids[i])
        }
        Route::Component(n, c) | Route::Calibration(n, c) => {
            format!("node_id={n}&component_id={c}")
        }
        Route::Plant(p) => format!("plant_id={p}"),
        Route::Wiring(_) => "category=bench".into(),
        Route::Diagram(n) => format!("node_id={n}"),
        Route::Firmware => "category=ota".into(),
        _ => return ().into_any(),
    };
    let filter = RwSignal::new(query);
    view!{<details class="panel block"><summary>{t("notice_journal")}</summary><Journal ctx filter compact=true/></details>}.into_any()
}

#[component]
pub fn Center(ctx: Ctx) -> impl IntoView {
    let alerts = live(ctx, "/alerts");
    let inbox = live(ctx, "/notifications");
    let filter = RwSignal::new(String::new());
    let status = RwSignal::new(String::new());
    let tab = RwSignal::new("notice_alerts");
    let related = move |id: String| {
        filter.set(format!("correlation_id={}", encode(&id)));
        tab.set("notice_journal")
    };
    let entries = Memo::new(move |_| alerts.data.get().unwrap_or_default());
    let messages = Memo::new(move |_| inbox.data.get().unwrap_or_default());
    // The sections, under the main menu as the pages of Devices are.
    let sections = [
        "notice_alerts",
        "notice_inbox",
        "notice_journal",
        "notice_rules",
    ]
    .into_iter()
    .map(|k| {
        let current = Signal::derive(move || tab.get() == k);
        let select = Callback::new(move |()| {
            filter.set(String::new());
            tab.set(k);
            status.set(String::new());
        });
        view! { <crate::subnav::SubTab current name=k select/> }
    })
    .collect_view();
    view! {
    <crate::subnav::SubNav label="notice_center">{sections}</crate::subnav::SubNav>
    // The page title is the main menu's (and the header's hidden h1).
    <small role="status" class="sub-status">{status}</small>
    <Show when=move||tab.get()=="notice_alerts">
    <section class="panel block">{alerts.notice()}
    {move||{
    let all=rows(&entries.get());
    let empty=all.is_empty();
    view!{
    {empty.then(||t("a_none"))}
    {all.into_iter().map(|v|{
    let id=text(&v,"id").to_owned();
    let path=format!("/alerts/{id}/ack");
    let node=text(&v,"node_id").to_owned();
    let advice=match text(&v,"kind"){
    "safety.leak"|"safety.lockout"=>Some(t("notice_advice_leak")),
    "node.offline"|"hub.broker"=>Some(t("notice_advice_node")),
    "component.fault"|"plant.threshold"|"tank.empty"=>Some(t("notice_advice_sensor")),
    _=>None};
    let elapsed=v["resolved"].as_i64().unwrap_or_else(now)-v["first_at"].as_i64().unwrap_or_default();
    view!{<article class="notice-row">
    <b class:alert=v["severity"]=="critical">{coded("notice",text(&v,"severity"))}" · "{title(&v)}</b>
    <span>{if v["simulated"]==1{"[SIM] "}else{""}}{object(ctx, &v)}</span>
    <small>{date(ctx, &v["first_at"])}" · "{duration_label(elapsed.max(0)/1000)}" · "{coded("notice",text(&v,"state"))}</small>
    {(v["state"]!="resolved").then(||view!{<small>{advice}</small>})}
    {(!node.is_empty()).then(||view!{<a href=Route::NodeDiagnostics(node).href()>{t("notice_check")}</a>})}
    <button on:click=move |_|related(id.clone())>{t("notice_journal")}</button>
    {(v["state"]=="active").then(||view!{<button on:click=move |_|action(path.clone(),json!({}),alerts,status)>{t("notice_ack")}</button>})}
    </article>}
    }).collect_view()}
    }
    }}
    </section></Show>
    <Show when=move||tab.get()=="notice_inbox">
    <section class="panel block">{inbox.notice()}
    <button on:click=move |_|action("/notifications/read".into(),json!({"all":true}),inbox,status)>{t("notice_all")}</button>
    {move||rows(&messages.get()["items"]).into_iter().map(|v|{
    let id=v["id"].clone();
    view!{<article class="notice-row"><small>{date(ctx, &v["created"])}</small><b>{title(&v)}" · "{coded("notice",text(&v,"stage"))}</b>{object(ctx, &v)}
    {v["seen"].is_null().then(||view!{<button on:click=move |_|action("/notifications/read".into(),json!({"id":id}),inbox,status)>{t("notice_read")}</button>})}</article>}
    }).collect_view()}
    </section></Show>
    <Show when=move||tab.get()=="notice_journal"><Journal ctx filter compact=false/><Unprocessed ctx status/></Show>
    <Show when=move||tab.get()=="notice_rules"><Rules ctx status/></Show>
    }
}

#[component]
fn Journal(ctx: Ctx, filter: RwSignal<String>, compact: bool) -> impl IntoView {
    let cursor = RwSignal::new(String::new());
    let path = Signal::derive(move || {
        format!(
            "/journal?limit={}&{}{}",
            if compact { 6 } else { 50 },
            filter.get(),
            cursor.get()
        )
    });
    let journal = Live::<Value>::new(ctx, path);
    let value = Memo::new(move |_| journal.data.get().unwrap_or_default());
    let fields = RwSignal::new(std::collections::BTreeMap::<&str, String>::new());
    let reset = move |query: String| {
        filter.set(query);
        cursor.set(String::new())
    };
    view! {<section class="panel block changes">
    {(!compact).then(||view!{
    <div class="notice-fields">{["q","severity","category","kind","source","node_id","plant_id","component_id","from","to"].into_iter().map(|k|view!{
    <label>{coded("notice",k)}<input prop:value=move || fields.get().get(k).cloned().unwrap_or_default() on:input=move|e|fields.update(|m|{m.insert(k,event_target_value(&e));})/></label>
    }).collect_view()}</div>
    <div class="notice-row">
    <button on:click=move |_|reset(fields.get().iter().filter(|(_,v)|!v.is_empty()).map(|(k,v)|format!("{k}={}",encode(v))).collect::<Vec<_>>().join("&"))>{t("notice_q")}</button>
    <button on:click=move |_|{fields.update(|m|m.clear());reset(String::new())}>{t("notice_reset")}</button>
    <a download="journal.json" href=move||format!("{HUB}/api/v1{}",path.get())>"JSON"</a>
    <a download="journal.csv" href=move||format!("{HUB}/api/v1{}&format=csv",path.get())>"CSV"</a>
    <small>{filter}</small></div>})}
    {journal.notice()}
    {move||{
    let v=value.get();
    let items=rows(&v["items"]);
    let next=items.last().map(|last|format!("&before={}&cursor={}",last["occurred_at"],encode(text(last,"id")))).unwrap_or_default();
    view!{
    {items.is_empty().then(||t("a_none"))}
    {items.into_iter().map(|e|{
    let correlation=text(&e,"correlation_id").to_string();
    view!{<details class="notice-entry"><summary><small>{date(ctx, &e["occurred_at"])}</small>" · "<b>{coded("notice",text(&e,"severity"))}" · "{title(&e)}</b>" "{if e["simulated"]==true{"[SIM] "}else{""}}{object(ctx, &e)}</summary>
    {(!correlation.is_empty() && !compact).then(||view!{<button on:click=move |_|reset(format!("correlation_id={}",encode(&correlation)))>{t("notice_related")}</button>})}
    <pre>{serde_json::to_string_pretty(&e).unwrap_or_default()}</pre></details>}
    }).collect_view()}
    {(!cursor.get().is_empty()).then(||view!{<button on:click=move |_|cursor.set(String::new())>{t("notice_first")}</button>})}
    {(v["more"]==true).then(||view!{<button on:click=move |_|cursor.set(next.clone())>{t("h_next")}</button>})}
    }
    }}
    </section>}
}

/// An acknowledgement only clears the exact edit it saved. Keep a counter
/// instead of a second copy of the submitted secret while waiting for the Hub.
#[derive(Clone, Copy)]
struct SecretDraft {
    value: RwSignal<String>,
    edits: StoredValue<u64>,
}

impl SecretDraft {
    fn new() -> Self {
        Self {
            value: RwSignal::new(String::new()),
            edits: StoredValue::new(0),
        }
    }

    fn input(self, value: String) {
        self.edits.update_value(|n| *n += 1);
        self.value.set(value);
    }
}

fn secret_status(saved: Live<Value>, key: &str) -> &'static str {
    let v = saved.data.get().unwrap_or_default();
    if v["unusable_secrets"]
        .as_array()
        .is_some_and(|fields| fields.iter().any(|f| f == key))
    {
        return t("notice_secret_unusable");
    }
    if key == "token" {
        if v["configured"] == true {
            t("notice_configured")
        } else {
            t("notice_missing")
        }
    } else if v[key] == true {
        t("notice_secret_saved")
    } else {
        t("notice_secret_missing")
    }
}

#[component]
fn Rules(ctx: Ctx, status: RwSignal<String>) -> impl IntoView {
    let saved = live(ctx, "/notifications/settings");
    let deliveries = live(ctx, "/notifications/deliveries");
    let form = RwSignal::new(Value::Null);
    let token = SecretDraft::new();
    let smtp_password = SecretDraft::new();
    let webhook_secret = SecretDraft::new();
    Effect::new(move |_| {
        if let Some(v) = saved.data.get()
            && form.get_untracked().is_null()
        {
            form.set(v["settings"].clone());
        }
    });
    let saving = RwSignal::new(false);
    let save = move |_| {
        if saving.get_untracked() {
            return;
        }
        let submitted =
            [token, smtp_password, webhook_secret].map(|draft| (draft, draft.edits.get_value()));
        let body = json!({"settings":form.get_untracked(),"token":token.value.get_untracked(),
            "smtp_password":smtp_password.value.get_untracked(),"webhook_secret":webhook_secret.value.get_untracked()});
        saving.set(true);
        spawn_local(async move {
            let result = send_json(Method::POST, "/notifications/settings", Some(body)).await;
            if let Ok(answer) = &result {
                for (draft, sent) in submitted {
                    if draft.edits.try_get_value() == Some(sent) {
                        let _ = draft.value.try_set(String::new());
                    }
                }
                if let Some(revision) = answer["revision"].as_u64() {
                    // Keep later edits based on our own save, never a background refresh.
                    let _ = form.try_update(|v| v["revision"] = json!(revision));
                }
            }
            let _ = status.try_set(result.err().unwrap_or_else(|| t("notice_done").into()));
            if saving.try_set(false).is_none() {
                saved.reload();
            }
        });
    };
    let ready = Memo::new(move |_| !form.get().is_null());
    view! {<section class="panel block">
    {saved.notice()}
    <Show when=move||ready.get()>
    <h2>"Telegram · "{move||secret_status(saved, "token")}</h2>
    <div class="notice-row">{["telegram","critical_only","no_recovery"].into_iter().map(|k|view!{
    <label><input type="checkbox" prop:checked=form.get_untracked()[k]==true on:change=move|e|form.update(|v|v[k]=json!(event_target_checked(&e)))/>{coded("notice",k)}</label>}).collect_view()}</div>
    <div class="notice-fields">
    <label>{t("notice_token")}<input type="password" autocomplete="new-password" prop:value=token.value on:input=move|e|token.input(event_target_value(&e))/></label>
    {["recipients","categories","objects","zone","hub_url","language","delay_s","cooldown_s","repeat_s","escalate_s","quiet_start","quiet_end","retention_days"].into_iter().map(|k|{
    let field=form.get_untracked()[k].clone();
    let number=k.ends_with("_s")||k.starts_with("quiet")||k=="retention_days";
    let value=if field.is_array(){rows(&field).iter().filter_map(Value::as_str).collect::<Vec<_>>().join(",")}else if number{field.as_u64().unwrap_or(match k{"delay_s"=>60,"cooldown_s"=>300,"retention_days"=>90,_=>0}).to_string()}else{field.as_str().unwrap_or_default().into()};
    view!{<label>{coded("notice",k)}<input type=if number{"number"}else{"text"} prop:value=value on:input=move |e|{
    let x=event_target_value(&e);
    form.update(|v|v[k]=if field.is_array(){json!(x.split(',').map(str::trim).filter(|s|!s.is_empty()).collect::<Vec<_>>())}else if number{json!(x.parse::<u32>().ok())}else{json!(x)});
    }/></label>}
    }).collect_view()}
    </div>
    <p class="muted">{t("notice_hint")}</p>
    <Channel form key="email" title="notice_email_title" hint="notice_email_hint" secret=smtp_password secret_key="smtp_password" saved
        fields=&[("host",""),("port","number"),("security","tls|starttls"),("username",""),("from",""),("to","list")]/>
    <Channel form key="webhook" title="notice_webhook_title" hint="notice_webhook_hint" secret=webhook_secret secret_key="webhook_secret" saved
        fields=&[("url",""),("scope","local|external"),("auth","hmac|bearer|none")]/>
    <Channel form key="home_assistant" title="notice_ha_title" hint="notice_ha_hint" secret=SecretDraft::new() secret_key="" saved
        fields=&[("prefix","")]/>
    <RouteEditor form ctx saved/>
    <div class="notice-row">
    <button on:click=save disabled=saving>{t("save")}</button>
    // One test button per channel the Hub registers (MOD-17), labelled
    // `notice_test_<channel>`; an older Hub's list is the three of before.
    {move||{let mut channels:Vec<String>=saved.data.get().unwrap_or_default()["channels"].as_array().map(|l|l.iter().filter_map(|c|c.as_str().map(str::to_owned)).collect()).unwrap_or_default();
        if channels.is_empty(){channels=vec!["telegram".into(),"email".into(),"webhook".into()];}
        channels.into_iter().map(|c|{let label=coded("notice_test",&c);view!{<button on:click=move |_|action("/notifications/test".into(),json!({"channel":c.clone()}),deliveries,status)>{label}</button>}}).collect_view()}}
    </div>
    </Show>
    {deliveries.notice()}
    {move||rows(&deliveries.data.get().unwrap_or_default()).into_iter().map(|v|view!{<details><summary>{coded("notice_channel",text(&v,"channel"))}" · "{title(&v)}" · "{coded("notice",text(&v,"status"))}</summary><pre>{serde_json::to_string_pretty(&v).unwrap_or_default()}</pre></details>}).collect_view()}
    </section>}
}

/// One provider's settings under `form[key]`. Kinds: "" text, "number",
/// "list" (comma separated), "a|b" a choice. The secret is write-only.
#[component]
fn Channel(
    form: RwSignal<Value>,
    key: &'static str,
    title: &'static str,
    hint: &'static str,
    secret: SecretDraft,
    secret_key: &'static str,
    saved: Live<Value>,
    fields: &'static [(&'static str, &'static str)],
) -> impl IntoView {
    let get = move |k: &str| form.get_untracked()[key][k].clone();
    view! {
    <h3>{t(title)}{(!secret_key.is_empty()).then(||view!{" · "{move||secret_status(saved, secret_key)}})}</h3>
    <div class="notice-row"><label><input type="checkbox" prop:checked=get("enabled")==true on:change=move|e|form.update(|v|v[key]["enabled"]=json!(event_target_checked(&e)))/>{t("notice_enabled")}</label></div>
    <div class="notice-fields">
    {fields.iter().map(|&(k,kind)|{
    let label=coded("notice",&format!("{key}_{k}"));
    if kind.contains('|'){
    let current=get(k).as_str().unwrap_or_default().to_owned();
    view!{<label>{label}<select on:change=move|e|form.update(|v|v[key][k]=json!(event_target_value(&e)))>
    {kind.split('|').map(|o|view!{<option value=o selected=current==o>{coded("notice",&format!("{key}_{o}"))}</option>}).collect_view()}</select></label>}.into_any()
    }else{
    let field=get(k);
    let value=if kind=="list"{rows(&field).iter().filter_map(Value::as_str).collect::<Vec<_>>().join(",")}else if kind=="number"{field.as_u64().map(|n|n.to_string()).unwrap_or_default()}else{field.as_str().unwrap_or_default().to_owned()};
    view!{<label>{label}<input type=if kind=="number"{"number"}else{"text"} prop:value=value on:input=move|e|{
    let x=event_target_value(&e);
    form.update(|v|v[key][k]=match kind{"list"=>json!(x.split(',').map(str::trim).filter(|s|!s.is_empty()).collect::<Vec<_>>()),"number"=>json!(x.parse::<u16>().unwrap_or_default()),_=>json!(x.trim())});
    }/></label>}.into_any()
    }
    }).collect_view()}
    {(!secret_key.is_empty()).then(||view!{<label>{coded("notice",secret_key)}<input type="password" autocomplete="new-password" prop:value=secret.value on:input=move|e|secret.input(event_target_value(&e))/></label>})}
    </div>
    <p class="muted">{t(hint)}</p>
    }
}

/// Records the observer kept instead of processing: retry or dismiss.
#[component]
fn Unprocessed(ctx: Ctx, status: RwSignal<String>) -> impl IntoView {
    let l = live(ctx, "/journal/unprocessed");
    view! {<section class="panel block">
    <h3>{t("notice_unprocessed")}</h3>
    {l.notice()}
    {move||{
    let all=rows(&l.data.get().unwrap_or_default());
    let empty=all.is_empty();
    view!{{empty.then(||t("a_none"))}
    {all.into_iter().map(|v|{
    let id=v["id"].to_string();
    let parked=v["state"]=="parked";
    view!{<details class="notice-entry"><summary><small>{date(ctx, &v["detected_at"])}</small>" · "<b class:alert=v["safety"]==true>{text(&v,"source").to_owned()}" · "{text(&v,"kind").to_owned()}</b>" · "{coded("notice",text(&v,"reason"))}" · "{coded("notice",text(&v,"state"))}</summary>
    {parked.then(||{let (r,d)=(id.clone(),id.clone());view!{<div class="notice-row">
    <button on:click=move |_|action(format!("/journal/unprocessed/{r}/retry"),json!({}),l,status)>{t("notice_retry")}</button>
    <button on:click=move |_|action(format!("/journal/unprocessed/{d}/dismiss"),json!({}),l,status)>{t("notice_dismiss")}</button></div>}})}
    <pre>{text(&v,"record").to_owned()}</pre></details>}
    }).collect_view()}}
    }}
    </section>}
}

#[component]
fn RouteEditor(form: RwSignal<Value>, ctx: Ctx, saved: Live<Value>) -> impl IntoView {
    let count = Memo::new(move |_| form.with(|v| v["rules"].as_array().map_or(0, Vec::len)));
    let probe = RwSignal::new(
        json!({"kind":"node.offline","object":"","severity":"warning","stage":"active"}),
    );
    let preview: Live<Value> = Live::new(
        ctx,
        Signal::derive(move || {
            let q = probe.get();
            format!(
                "/notifications/preview?kind={}&object={}&severity={}&stage={}",
                encode(text(&q, "kind")),
                encode(text(&q, "object")),
                text(&q, "severity"),
                text(&q, "stage")
            )
        }),
    );
    view! {
        <h3>{t("notice_routes")}</h3>
        <p class="muted">{t("notice_route_hint")}</p>
        <For each=move||{let n=count.get();(0..n).map(move|i|(n,i))} key=|v|*v children=move|(_,i)|view!{
            <fieldset class="notice-rule">
            <div class="notice-fields">
            <label>{t("notice_channel")}<select on:change=move|e|form.update(|v|v["rules"][i]["channel"]=json!(event_target_value(&e)))>
            {{let current=text(&form.get_untracked()["rules"][i],"channel").to_owned();
            // The channels the Hub has (MOD-17), its default first; from an older Hub
            // only the default and the route's own.
            let mut channels:Vec<String>=saved.data.get_untracked().unwrap_or_default()["channels"].as_array().map(|l|l.iter().filter_map(|c|c.as_str().map(str::to_owned)).collect()).unwrap_or_default();
            if channels.is_empty(){channels.push("telegram".into());if !current.is_empty()&&current!="telegram"{channels.push(current.clone());}}
            let default=channels[0].clone();
            channels.into_iter().map(move|c|{let on=current==c||(current.is_empty()&&c==default);view!{<option value=c.clone() selected=on>{coded("notice_channel",&c)}</option>}}).collect_view()}}
            </select></label>
            {["recipient","priority","category","object"].into_iter().map(|k|view!{
                <label>{coded("notice",k)}<input type=if k=="priority"{"number"}else{"text"}
                prop:value={let row=&form.get_untracked()["rules"][i];if k=="priority"{row[k].to_string()}else{text(row,k).to_string()}}
                on:input=move|e|{let input=event_target_value(&e);form.update(|v|v["rules"][i][k]=if k=="priority"{json!(input.parse::<u16>().unwrap_or_default())}else{json!(input.trim())});}/></label>
            }).collect_view()}</div>
            <div class="notice-row">{["enabled","critical_only","escalation_only","mute"].into_iter().map(|k|view!{
                <label><input type="checkbox" prop:checked=form.get_untracked()["rules"][i][k]==true on:change=move|e|form.update(|v|v["rules"][i][k]=json!(event_target_checked(&e)))/>{coded("notice",k)}</label>
            }).collect_view()}
            <button on:click=move|_|form.update(|v|{if let Some(rules)=v["rules"].as_array_mut(){rules.remove(i);}})>{t("notice_remove_rule")}</button></div>
            </fieldset>
        }/>
        <button disabled=move||{count.get()>=64} on:click=move|_|form.update(|v|{
            let chat=v["recipients"][0].as_str().unwrap_or_default().to_owned();
            if let Some(rules)=v["rules"].as_array_mut(){rules.push(json!({"enabled":true,"recipient":chat,"priority":1}));}
        })>{t("notice_add_rule")}</button>
        <details><summary>{t("notice_preview")}</summary><div class="notice-fields">
        {["kind","object"].into_iter().map(|k|view!{<label>{coded("notice",k)}<input prop:value=text(&probe.get_untracked(),k).to_owned() on:change=move|e|probe.update(|q|q[k]=json!(event_target_value(&e)))/></label>}).collect_view()}
        {["severity","stage"].into_iter().map(|k|view!{<label>{coded("notice",k)}<select on:change=move|e|probe.update(|q|q[k]=json!(event_target_value(&e)))>
        {if k=="severity"{vec!["warning","critical"]}else{vec!["active","escalated","resolved","reminder"]}.into_iter().map(|code|view!{<option value=code>{coded("notice",code)}</option>}).collect_view()}</select></label>}).collect_view()}
        </div><button on:click=move|_|preview.reload()>{t("refresh")}</button>
        {preview.notice()}<p>{t("notice_recipients")}" · "{move||preview.data.get().map(|v|v["matches"].to_string())}</p></details>
    }
}
