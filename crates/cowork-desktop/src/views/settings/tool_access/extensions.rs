//! Workspace-scoped, short-lived queries for Tool Access dialogs.
//! Only an explicit confirmation can turn an install preview into a write.

use super::*;
use crate::views::base::{filled_text_area, segmented_control};
use crate::ws::WsRpcError;
use rune::ScrollSpec;
use rune_kit::{Checkbox, SegmentedControl, TextArea};
use std::collections::HashSet;

const PLUGIN_PREVIEW: &str = "cowork/plugins/install/preview";
const SKILL_PREVIEW: &str = "cowork/skills/install/preview";
const PLUGIN_CHECK: &str = "cowork/plugins/checkUpdate";
const SKILL_CHECK: &str = "cowork/skills/installation/checkUpdate";
const SKILL_READ: &str = "cowork/skills/read";
const INSTALLATION_READ: &str = "cowork/skills/installation/read";
const MARKETPLACE: &str = "cowork/marketplaces/detail";
const LIST: &str = "cowork/import/list";
const IMPORT_PLUGIN: &str = "cowork/import/plugin";
const IMPORT_SKILL: &str = "cowork/import/skill";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Plugin,
    Skill,
}

impl Kind {
    fn id(self) -> &'static str {
        match self {
            Self::Plugin => "plugin",
            Self::Skill => "skill",
        }
    }

    fn preview(self) -> &'static str {
        match self {
            Self::Plugin => PLUGIN_PREVIEW,
            Self::Skill => SKILL_PREVIEW,
        }
    }

    fn install_params(self, ui: &crate::views::settings::SettingsUiState) -> Value {
        let input = &ui.install_target_edit.text;
        match self {
            Self::Plugin => plugin_install_params(input, &ui.plugin_install_scope),
            Self::Skill => skill_install_params(input, &ui.skill_install_scope),
        }
    }
}

struct Request {
    workspace: String,
    id: u64,
    method: &'static str,
    params: Value,
    reply: Option<Result<Value, String>>,
}

impl Request {
    fn event(&self) -> Option<&Value> {
        self.reply.as_ref()?.as_ref().ok()
    }

    fn feedback(&self, k: &Kit, t: &ThemeTokens) -> El {
        match &self.reply {
            None => text("Loading…").font(t.body).color(t.text_muted),
            Some(Err(msg)) => Banner::new(Tone::Danger, msg.as_str()).build(k, t),
            Some(Ok(_)) => el(),
        }
    }
}

#[derive(Default)]
pub(crate) struct ExtensionUi {
    preview: Option<Request>,
    skill: Option<Request>,
    update: Option<Request>,
    marketplace: Option<Request>,
    items: Option<Request>,
    import: Option<Request>,
    selected: HashSet<String>,
}

impl ExtensionUi {
    pub(super) fn reset_update(&mut self) {
        self.update = None;
    }

    fn slot(&mut self, method: &str) -> Option<&mut Option<Request>> {
        Some(match method {
            PLUGIN_PREVIEW | SKILL_PREVIEW => &mut self.preview,
            SKILL_READ | INSTALLATION_READ => &mut self.skill,
            PLUGIN_CHECK | SKILL_CHECK => &mut self.update,
            MARKETPLACE => &mut self.marketplace,
            LIST => &mut self.items,
            IMPORT_PLUGIN | IMPORT_SKILL => &mut self.import,
            _ => return None,
        })
    }

    fn preview(&self, ws: &str, kind: Kind, params: &Value) -> Option<&Request> {
        self.preview
            .as_ref()
            .filter(|q| q.workspace == ws && q.method == kind.preview() && q.params == *params)
    }
}

fn request(s: &mut AppState, ws: &str, method: &'static str, params: Value) {
    let Some(workspace) = s.workspaces.iter().find(|w| w.id == ws && !w.archived) else {
        return;
    };
    let mut wire = params.clone();
    wire["cwd"] = json!(workspace.path);
    let id = s.send_ws_request(ws, method, wire, false);
    let slot = s
        .settings_ui
        .extensions
        .slot(method)
        .expect("Tool Access method");
    *slot = Some(Request {
        workspace: ws.to_owned(),
        id,
        method,
        params,
        reply: None,
    });
}

fn list(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

fn field<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("").trim()
}

fn valid_candidate(item: &Value, kind: Kind) -> bool {
    let name = if kind == Kind::Skill {
        "name"
    } else {
        "pluginId"
    };
    !field(item, name).is_empty() && list(&item["diagnostics"]).is_empty()
}

pub(crate) fn receive(
    s: &mut AppState,
    workspace: &str,
    id: u64,
    method: &str,
    response: &Result<Value, WsRpcError>,
) -> bool {
    let ui = &mut s.settings_ui.extensions;
    let Some(slot) = ui.slot(method) else {
        return false;
    };
    let Some(q) = slot.as_mut().filter(|q| {
        q.method == method && q.id == id && q.workspace == workspace && q.reply.is_none()
    }) else {
        // A newer request (or dismissing the dialog) invalidates its predecessor.
        return true;
    };
    let imported = matches!(method, IMPORT_SKILL | IMPORT_PLUGIN);
    q.reply = Some(match response {
        Err(err) => Err(err.message.clone()),
        Ok(_) if imported => Ok(Value::Null),
        Ok(payload) => payload
            .get("event")
            .filter(|e| e.is_object())
            .cloned()
            .ok_or_else(|| "Cowork could not read the server response.".to_string()),
    });
    if method == SKILL_PREVIEW {
        let chosen = q
            .event()
            .into_iter()
            .flat_map(|event| list(&event["preview"]["candidates"]))
            .filter(|c| valid_candidate(c, Kind::Skill))
            .map(|c| field(c, "name").to_string())
            .collect();
        ui.selected = chosen;
    } else if imported && response.is_ok() {
        if let Some(items) = ui.items.as_ref().filter(|l| l.workspace == workspace) {
            let params = items.params.clone();
            request(s, workspace, LIST, params);
        }
        s.dispatch(Action::Settings(SettingsAction::RefreshPluginsAndSkills {
            workspace_id: workspace.to_owned(),
        }));
    }
    true
}

fn description(msg: impl Into<String>, t: &ThemeTokens) -> El {
    text(msg.into())
        .font(t.ui_small)
        .color(t.text_muted)
        .wrap_anywhere()
}

fn scrolling(body: El, height: f32, k: &Kit) -> El {
    k.scroll_bar(
        col()
            .w_full()
            .min_w(0.)
            .max_h(height)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .scroll_edge_fade(8.)
            .child(body),
    )
}

fn warnings(mut body: El, item: &Value, k: &Kit, t: &ThemeTokens) -> El {
    for msg in list(&item["warnings"])
        .iter()
        .chain(list(&item["diagnostics"]))
    {
        let reason = msg.as_str().unwrap_or_else(|| field(msg, "message"));
        if !reason.is_empty() {
            body = body.child(Banner::new(Tone::Warning, reason).build(k, t));
        }
    }
    body
}

fn close_install(s: &mut AppState) {
    let ui = &mut s.settings_ui;
    ui.install_plugin_open = false;
    ui.install_skill_open = false;
    ui.extensions.preview = None;
    ui.extensions.selected.clear();
}

pub(super) fn open_install(s: &mut AppState, ws: &str, kind: Kind, source: &str) {
    close_install(s);
    let ui = &mut s.settings_ui;
    ui.extensions.marketplace = None;
    ui.install_target_edit = TextEdit::new(source);
    match kind {
        Kind::Plugin => {
            ui.install_plugin_open = true;
            ui.plugin_install_scope = "user".into();
        }
        Kind::Skill => {
            ui.install_skill_open = true;
            ui.skill_install_scope = "global".into();
        }
    }
    if !source.is_empty() {
        let params = kind.install_params(ui);
        request(s, ws, kind.preview(), params);
    }
}

fn installable(s: &AppState, ws: &str, kind: Kind) -> Option<Value> {
    let mut params = kind.install_params(&s.settings_ui);
    let ui = &s.settings_ui.extensions;
    let event = ui.preview(ws, kind, &params)?.event()?;
    if event["preview"]["targetScope"]
        .as_str()
        .is_some_and(|scope| scope != field(&params, "targetScope"))
    {
        return None;
    }
    let candidates = list(&event["preview"]["candidates"]);
    let valid = candidates.iter().filter(|c| valid_candidate(c, kind));
    if kind == Kind::Skill {
        let names: Vec<_> = valid
            .filter_map(|c| ui.selected.get(field(c, "name")))
            .collect();
        if names.is_empty() {
            return None;
        }
        params["selectedSkillNames"] = json!(names);
    } else if valid.count() != 1 {
        // The plugin RPC has no selection argument. An ambiguous preview needs a more specific source.
        return None;
    }
    Some(params)
}

fn install(s: &mut AppState, ws: &str, kind: Kind) {
    let Some(params) = installable(s, ws, kind) else {
        return;
    };
    let workspace_id = ws.to_string();
    let action = match kind {
        Kind::Plugin => SettingsAction::InstallPlugin {
            workspace_id,
            params,
        },
        Kind::Skill => SettingsAction::InstallSkill {
            workspace_id,
            params,
        },
    };
    close_install(s);
    s.dispatch(Action::Settings(action));
}

fn candidate_rows(preview: &Value, kind: Kind, ui: &ExtensionUi, k: &Kit, t: &ThemeTokens) -> El {
    let mut body = warnings(col().w_full().min_w(0.).gap(10.), preview, k, t);
    let candidates = list(&preview["candidates"]);
    if candidates.is_empty() {
        body = body.child(description("No installable items found in this source.", t));
    } else if kind == Kind::Plugin
        && candidates
            .iter()
            .filter(|c| valid_candidate(c, kind))
            .count()
            > 1
    {
        body = body.child(Banner::new(Tone::Warning, "This source contains several plugins. Enter the path or URL of the plugin you want to install.").build(k, t));
    }
    for item in candidates {
        let name = field(item, "name");
        let label = if kind == Kind::Plugin {
            item["displayName"]
                .as_str()
                .unwrap_or_else(|| field(item, "pluginId"))
        } else {
            name
        };
        let mut block = col().w_full().gap(4.);
        if kind == Kind::Skill {
            let name = name.to_owned();
            block = block.child(
                Checkbox::new(ui.selected.contains(&name))
                    .label(label)
                    .disabled(!valid_candidate(item, kind))
                    .on_toggle(move |s: &mut AppState| {
                        let chosen = &mut s.settings_ui.extensions.selected;
                        if !chosen.remove(&name) {
                            chosen.insert(name.clone());
                        }
                    })
                    .build(k),
            );
        } else {
            block = block.child(text(label).font(t.body).color(t.text_base).wrap_anywhere());
        }
        if let Some(scope) = item["conflictsWithScope"].as_str() {
            block = block.child(
                Banner::new(
                    Tone::Warning,
                    format!("Replaces an existing installation in {scope}."),
                )
                .build(k, t),
            );
        }
        if item["wouldBeEffective"] == false || item["wouldBePrimary"] == false {
            block = block.child(description(
                "A higher-priority installation will remain active.",
                t,
            ));
        }
        for key in ["description", "relativeRootPath"] {
            if !field(item, key).is_empty() {
                block = block.child(description(field(item, key), t));
            }
        }
        body = body.child(warnings(block, item, k, t));
    }
    scrolling(body, 210., k)
}

fn install_dialog(
    s: &AppState,
    ws: &str,
    kind: Kind,
    k: &Kit,
    t: &ThemeTokens,
    overlays: &mut Vec<El>,
) {
    let ui = &s.settings_ui;
    let params = kind.install_params(ui);
    let title = if kind == Kind::Plugin {
        "Install plugin"
    } else {
        "Install skill"
    };
    let draft = ui.extensions.preview(ws, kind, &params);
    let busy = draft.is_some_and(|q| q.reply.is_none());
    let local = matches!(field(&params, "targetScope"), "project" | "workspace");
    let choices = segmented_control(
        SegmentedControl::new(
            &["Library (all projects)", "Workspace only"],
            Some(usize::from(local)),
        )
        .label(format!("{title} scope"))
        .fit()
        .on_pick(move |s: &mut AppState, idx, _| {
            let ui = &mut s.settings_ui;
            ui.extensions.preview = None;
            match kind {
                Kind::Plugin => {
                    ui.plugin_install_scope = if idx == 1 { "workspace" } else { "user" }.to_owned()
                }
                Kind::Skill => {
                    ui.skill_install_scope = if idx == 1 { "project" } else { "global" }.to_owned()
                }
            }
        }),
        k,
    );
    let source = TextArea::new(&ui.install_target_edit)
        .label("Source")
        .placeholder("owner/repo or https://github.com/owner/repo")
        .rows(2)
        .on_edit(|s: &mut AppState| &mut s.settings_ui.install_target_edit)
        .on_change(|s: &mut AppState, _| {
            s.settings_ui.extensions.preview = None;
            s.settings_ui.extensions.selected.clear();
        });
    let mut body = col().w_full().min_w(0.).px(16.).pb(16.).gap(12.)
        .child(description(
            "Enter a GitHub repository, URL or local directory. Review the contents before installing.",
            t,
        ))
        .child(choices)
        .child(filled_text_area(source, &ui.install_target_edit, k, t));
    if let Some(query) = draft {
        body = body.child(if let Some(event) = query.event() {
            candidate_rows(&event["preview"], kind, &ui.extensions, k, t)
        } else {
            query.feedback(k, t)
        });
    }
    let ws_preview = ws.to_string();
    let ws_install = ws.to_string();
    body = body.child(
        row()
            .w_full()
            .flex_wrap()
            .justify_end()
            .gap(8.)
            .child(ghost_button("Cancel").on_press(close_install).build(k))
            .child(
                secondary_button("Preview")
                    .disabled(field(&params, "sourceInput").is_empty() || busy)
                    .on_press(move |s: &mut AppState| {
                        let params = kind.install_params(&s.settings_ui);
                        request(s, &ws_preview, kind.preview(), params);
                    })
                    .build(k)
                    .key("extension-preview"),
            )
            .child(
                primary_button(title)
                    .disabled(installable(s, ws, kind).is_none())
                    .on_press(move |s: &mut AppState| install(s, &ws_install, kind))
                    .build(k)
                    .key("extension-confirm"),
            ),
    );
    Dialog::new(format!("install-{}-dialog", kind.id()), title)
        .open(true)
        .width(536.)
        .fit()
        .on_close(close_install)
        .child(body)
        .build(k, overlays);
}

pub(super) fn skill_reader(ws: &str, sk: &SkillRowEntry) -> impl Fn(&mut AppState) + 'static {
    let ws = ws.to_string();
    let key = sk.key.clone();
    let (method, params) = skill_query(sk);
    move |s| {
        s.settings_ui.selected_skill_id = Some(key.clone());
        s.settings_ui.extensions.update = None;
        request(s, &ws, method, params.clone());
    }
}

fn skill_query(sk: &SkillRowEntry) -> (&'static str, Value) {
    match &sk.installation_id {
        Some(id) => (INSTALLATION_READ, json!({"installationId":id})),
        None => (SKILL_READ, json!({"skillName":sk.name})),
    }
}

pub(super) fn skill_content(
    s: &AppState,
    ws: &str,
    sk: &SkillRowEntry,
    k: &Kit,
    t: &ThemeTokens,
) -> El {
    let (method, params) = skill_query(sk);
    let query = s
        .settings_ui
        .extensions
        .skill
        .as_ref()
        .filter(|q| q.workspace == ws && q.method == method && q.params == params);
    let Some(query) = query else {
        return secondary_button("Load skill documentation")
            .on_press(skill_reader(ws, sk))
            .build(k);
    };
    if let Some(event) = query.event() {
        let content = field(event, "content");
        if content.is_empty() {
            description("This installation has no readable skill documentation.", t)
        } else {
            // Skill text is untrusted. Show it verbatim without running embeds or opening links.
            scrolling(
                text(content)
                    .font(t.code)
                    .color(t.text_base)
                    .w_full()
                    .wrap_anywhere(),
                198.,
                k,
            )
        }
    } else {
        query.feedback(k, t)
    }
}

pub(super) fn check_update(
    s: &AppState,
    ws: &str,
    plugin: Option<&PluginSummary>,
    installation: Option<&str>,
    k: &Kit,
    t: &ThemeTokens,
) -> (El, bool) {
    let (method, params) = if let Some(p) = plugin {
        let mut params = json!({"pluginId":p.id});
        if let Some(scope) = p.scope.as_deref().filter(|v| !v.is_empty()) {
            params["scope"] = json!(scope);
        }
        (PLUGIN_CHECK, params)
    } else if let Some(id) = installation {
        (SKILL_CHECK, json!({"installationId":id}))
    } else {
        return (el(), false);
    };
    let query = s
        .settings_ui
        .extensions
        .update
        .as_ref()
        .filter(|q| q.workspace == ws && q.method == method && q.params == params);
    let busy = query.is_some_and(|q| q.reply.is_none());
    let ws = ws.to_owned();
    let mut block = col().w_full().gap(6.).child(
        secondary_button(if busy {
            "Checking…"
        } else {
            "Check for updates"
        })
        .control_size(ControlSize::Small)
        .disabled(busy)
        .on_press(move |s: &mut AppState| request(s, &ws, method, params.clone()))
        .build(k)
        .key("extension-check-update"),
    );
    let mut available = false;
    if let Some(q) = query {
        if let Some(event) = q.event() {
            let result = &event["result"];
            available = result["canUpdate"] == true;
            let message = if available {
                "An update is available."
            } else if !field(result, "reason").is_empty() {
                field(result, "reason")
            } else {
                "No updates available."
            };
            block = block.child(description(message, t));
        } else if !busy {
            block = block.child(q.feedback(k, t));
        }
    }
    (block, available)
}

pub(super) fn market_button(ws: &str, mkt: &MarketplaceItem, k: &Kit) -> El {
    let ws = ws.to_owned();
    let id = mkt.id.clone();
    secondary_button("Browse")
        .control_size(ControlSize::Small)
        .on_press(move |s: &mut AppState| request(s, &ws, MARKETPLACE, json!({"id":id})))
        .build(k)
}

fn close_market(s: &mut AppState) {
    s.settings_ui.extensions.marketplace = None;
}

fn market_dialog(q: &Request, k: &Kit, t: &ThemeTokens, overlays: &mut Vec<El>) {
    let mut body = col().w_full().min_w(0.).gap(12.);
    if let Some(event) = q.event() {
        let detail = &event["detail"];
        let source = &detail["source"];
        let name = source["displayName"]
            .as_str()
            .or_else(|| source["repo"].as_str())
            .unwrap_or_else(|| field(&q.params, "id"));
        body = body.child(
            text(name)
                .font(t.title_sm)
                .color(t.text_base)
                .wrap_anywhere(),
        );
        let repo = field(source, "repo");
        if !repo.is_empty() && repo != name {
            body = body.child(description(repo, t));
        }
        if let Some(error) = source["fetchError"].as_str() {
            body = body.child(Banner::new(Tone::Warning, error).build(k, t));
        }
        let mut found = false;
        for (key, heading, kind) in [
            ("plugins", "Plugins", Some(Kind::Plugin)),
            ("skills", "Skills", Some(Kind::Skill)),
            ("connectors", "Connectors", None),
        ] {
            let items = list(&detail[key]);
            if items.is_empty() {
                continue;
            }
            found = true;
            body = body.child(text(heading).font(t.body).color(t.text_muted));
            for item in items {
                let label = item["displayName"]
                    .as_str()
                    .unwrap_or_else(|| field(item, "name"));
                let mut info = col()
                    .grow(1.)
                    .min_w(0.)
                    .gap(3.)
                    .child(text(label).font(t.body).color(t.text_base).wrap_anywhere());
                if let Some(subtitle) = item["pluginDisplayName"]
                    .as_str()
                    .or_else(|| item["category"].as_str())
                {
                    info = info.child(description(subtitle, t));
                }
                for (key, title) in [("skills", "Skills"), ("mcpServers", "Connectors")] {
                    let bundled = list(&item[key])
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>();
                    if !bundled.is_empty() {
                        info =
                            info.child(description(format!("{title} · {}", bundled.join(", ")), t));
                    }
                }
                let mut line = row().w_full().gap(8.).items_center().child(info);
                if item["installed"] == true {
                    line = line.child(status_badge(
                        k,
                        t,
                        if item["enabled"] == false {
                            "Disabled"
                        } else {
                            "Installed"
                        },
                        Tone::Neutral,
                    ));
                } else if item["builtIn"] == true {
                    line = line.child(status_badge(k, t, "Built into Cowork", Tone::Neutral));
                } else if let Some(kind) = kind
                    && !field(item, "installSource").is_empty()
                {
                    let source = field(item, "installSource").to_owned();
                    let ws = q.workspace.clone();
                    line = line.child(
                        secondary_button("Preview")
                            .control_size(ControlSize::Small)
                            .on_press(move |s: &mut AppState| open_install(s, &ws, kind, &source))
                            .build(k),
                    );
                }
                body = body.child(line);
            }
        }
        if !found {
            body = body.child(description("This marketplace has no available items.", t));
        }
    } else {
        body = body.child(q.feedback(k, t));
    }
    Dialog::new("marketplace-catalog", "Marketplace details")
        .open(true)
        .width(540.)
        .fit()
        .on_close(close_market)
        .child(
            col()
                .w_full()
                .px(16.)
                .pb(16.)
                .gap(12.)
                .child(scrolling(body, 370., k))
                .child(
                    row()
                        .justify_end()
                        .child(ghost_button("Close").on_press(close_market).build(k)),
                ),
        )
        .build(k, overlays);
}

fn discover(s: &mut AppState, ws: &str, kind: Kind, source: &str) {
    if s.settings_ui
        .extensions
        .import
        .as_ref()
        .is_some_and(|q| q.reply.is_none())
    {
        return;
    }
    s.settings_ui.extensions.import = None;
    request(s, ws, LIST, json!({"kind":kind.id(),"source":source}));
}

pub(super) fn import_button(ws: &str, kind: Kind, k: &Kit) -> El {
    let ws = ws.to_owned();
    secondary_button("Import")
        .on_press(move |s: &mut AppState| discover(s, &ws, kind, "claude"))
        .build(k)
        .key(format!("import-{}", kind.id()))
}

fn close_import(s: &mut AppState) {
    let ui = &mut s.settings_ui.extensions;
    if ui.import.as_ref().is_none_or(|q| q.reply.is_some()) {
        ui.items = None;
        ui.import = None;
    }
}

fn import_dialog(s: &AppState, q: &Request, k: &Kit, t: &ThemeTokens, overlays: &mut Vec<El>) {
    let import = s
        .settings_ui
        .extensions
        .import
        .as_ref()
        .filter(|item| item.workspace == q.workspace);
    let busy = import.is_some_and(|item| item.reply.is_none());
    let kind = if q.params["kind"] == "plugin" {
        Kind::Plugin
    } else {
        Kind::Skill
    };
    let source = if q.params["source"] == "codex" {
        "codex"
    } else {
        "claude"
    };
    let ws = q.workspace.clone();
    let toggle = segmented_control(
        SegmentedControl::new(
            &["Claude Code", "Codex"],
            Some(usize::from(source == "codex")),
        )
        .label("Import from")
        .fit()
        .on_pick(move |s: &mut AppState, idx, _| {
            discover(s, &ws, kind, if idx == 1 { "codex" } else { "claude" });
        }),
        k,
    );
    let mut body = col().w_full().gap(12.);
    if let Some(change) = import {
        body = body.child(if change.event().is_some() {
            Banner::new(
                Tone::Success,
                "Imported into Cowork. The original stays in place.",
            )
            .build(k, t)
        } else if busy {
            description("Importing…", t)
        } else {
            change.feedback(k, t)
        });
    }
    if let Some(event) = q.event() {
        let items = list(&event["items"]);
        if items.is_empty() {
            body = body.child(description(
                if event["homeExists"] == false {
                    "No local installation was found."
                } else {
                    "No matching items were found."
                },
                t,
            ));
        }
        for item in items {
            let label = item["displayName"]
                .as_str()
                .unwrap_or_else(|| field(item, "id"));
            let mut block = col()
                .w_full()
                .gap(5.)
                .child(text(label).font(t.body).color(t.text_base).wrap_anywhere());
            if !field(item, "description").is_empty() {
                block = block.child(description(field(item, "description"), t));
            }
            block = block.child(description(field(item, "sourcePath"), t));
            if item["conversionRequired"] == true {
                block = block.child(description("Cowork will convert a copy of this plugin.", t));
            }
            block = warnings(block, item, k, t);
            let mut controls = row().w_full().flex_wrap().gap(8.);
            for (scope, existing, label, already) in [
                (
                    "user",
                    "alreadyInstalledGlobal",
                    "Import to library",
                    "In library",
                ),
                (
                    "workspace",
                    "alreadyInstalledWorkspace",
                    "Import to workspace",
                    "In workspace",
                ),
            ] {
                let installed = item[existing] == true;
                let ws = q.workspace.clone();
                let mut params =
                    json!({"source":source,"sourcePath":item["sourcePath"],"targetScope":scope});
                let method = if kind == Kind::Plugin {
                    params["conversionRequired"] = json!(item["conversionRequired"] == true);
                    IMPORT_PLUGIN
                } else {
                    IMPORT_SKILL
                };
                controls = controls.child(
                    secondary_button(if installed { already } else { label })
                        .control_size(ControlSize::Small)
                        .disabled(installed || busy || field(item, "sourcePath").is_empty())
                        .on_press(move |s: &mut AppState| request(s, &ws, method, params.clone()))
                        .build(k),
                );
            }
            body = body.child(block.child(controls));
        }
    } else {
        body = body.child(q.feedback(k, t));
    }
    Dialog::new("import-extensions", format!("Import {}s", kind.id()))
        .open(true)
        .width(570.)
        .fit()
        .on_close(close_import)
        .child(
            col()
                .w_full()
                .px(16.)
                .pb(16.)
                .gap(12.)
                .child(toggle)
                .child(scrolling(body, 350., k))
                .child(
                    row().justify_end().child(
                        ghost_button("Close")
                            .disabled(busy)
                            .on_press(close_import)
                            .build(k),
                    ),
                ),
        )
        .build(k, overlays);
}

pub(super) fn overlays(s: &AppState, ws: &str, k: &Kit, t: &ThemeTokens, overlays: &mut Vec<El>) {
    let ui = &s.settings_ui;
    if ui.install_plugin_open {
        install_dialog(s, ws, Kind::Plugin, k, t, overlays);
    } else if ui.install_skill_open {
        install_dialog(s, ws, Kind::Skill, k, t, overlays);
    } else if let Some(q) = ui
        .extensions
        .marketplace
        .as_ref()
        .filter(|q| q.workspace == ws)
    {
        market_dialog(q, k, t, overlays);
    } else if let Some(q) = ui.extensions.items.as_ref().filter(|q| q.workspace == ws) {
        import_dialog(s, q, k, t, overlays);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::StoreEvent;
    use crate::ws::WsCommand;
    use rune::Runtime;

    const WS: &str = "project";

    fn fixture() -> AppState {
        let mut s = AppState {
            scene_mode: true,
            workspaces: vec![WorkspaceRecord::new(WS, "Project", "/project", 1)],
            active_workspace_id: Some(WS.into()),
            ..Default::default()
        };
        s.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
            SettingsPageId::ToolAccess,
        ))));
        s
    }

    fn sent<'a>(s: &'a AppState, rpc: &str) -> Option<&'a Value> {
        s.services
            .emitted_ws_commands
            .iter()
            .rev()
            .find_map(|cmd| match cmd {
                WsCommand::SendRequest {
                    workspace_id,
                    method,
                    params,
                    ..
                } if workspace_id == WS && method == rpc => Some(params),
                _ => None,
            })
    }

    fn respond(s: &mut AppState, id: u64, method: &str, event: Value) {
        s.apply_store_event(StoreEvent::WsResponse {
            workspace_id: WS.to_string(),
            request_id: id,
            method: method.into(),
            result: Ok(json!({"event":event})),
        });
    }

    fn render(s: &AppState, cx: &mut rune::Cx<AppState>) -> El {
        let (kit, _) = crate::theme::build_kit_with_accent(
            false,
            false,
            false,
            s.desktop_settings.accent_palette,
        );
        let out = crate::views::settings::view(s, cx, &kit);
        el().w_full()
            .h_full()
            .child(rune_kit::root(out.content, out.overlays))
    }

    #[test]
    fn install_requires_a_matching_preview_and_selects_only_valid_skills() {
        let mut s = fixture();
        open_install(&mut s, WS, Kind::Skill, "owner/bundle");
        let old = s.settings_ui.extensions.preview.as_ref().unwrap().id;
        open_install(&mut s, WS, Kind::Skill, "owner/new");
        let current = s.settings_ui.extensions.preview.as_ref().unwrap().id;
        let preview = json!({"preview":{"candidates":[
            {"name":"alpha","diagnostics":[]},
            {"name":"invalid","diagnostics":[{"message":"Invalid format"}]},
            {"name":"beta","diagnostics":[]}
        ]}});
        assert_eq!(
            sent(&s, SKILL_PREVIEW).unwrap(),
            &json!({"cwd":"/project","sourceInput":"owner/new","targetScope":"global"})
        );
        respond(&mut s, old, SKILL_PREVIEW, preview.clone());
        assert!(installable(&s, WS, Kind::Skill).is_none());
        respond(&mut s, current, SKILL_PREVIEW, preview);
        assert!(installable(&s, "another", Kind::Skill).is_none());
        assert!(installable(&s, WS, Kind::Plugin).is_none());
        s.settings_ui.skill_install_scope = "project".into();
        assert!(installable(&s, WS, Kind::Skill).is_none());
        s.settings_ui.skill_install_scope = "global".into();
        s.settings_ui.install_target_edit = TextEdit::new("owner/changed");
        assert!(installable(&s, WS, Kind::Skill).is_none());
        s.settings_ui.install_target_edit = TextEdit::new("owner/new");
        let params = installable(&s, WS, Kind::Skill).unwrap();
        assert_eq!(params["selectedSkillNames"], json!(["alpha", "beta"]));
        s.settings_ui.extensions.selected.remove("beta");
        install(&mut s, WS, Kind::Skill);
        assert_eq!(
            sent(&s, "cowork/skills/install").unwrap(),
            &json!({"cwd":"/project","targetScope":"global","sourceInput":"owner/new","selectedSkillNames":["alpha"]})
        );
        assert!(s.settings_ui.extensions.preview.is_none());
        assert!(!s.settings_ui.install_skill_open);
    }

    #[test]
    fn plugin_preview_shows_diagnostics_and_confirms_only_on_click() {
        let mut s = fixture();
        open_install(&mut s, WS, Kind::Plugin, "owner/plugin");
        let id = s.settings_ui.extensions.preview.as_ref().unwrap().id;
        assert!(installable(&s, WS, Kind::Plugin).is_none());
        respond(
            &mut s,
            id,
            PLUGIN_PREVIEW,
            json!({"preview":{
                "warnings":["Review this plugin"],
                "candidates":[{"pluginId":"test","displayName":"Sample plugin","diagnostics":[]}]
            }}),
        );
        let mut rt = Runtime::new(s, render, (1100., 820.), rune::Env::new(true, 1.));
        rt.frame(0.);
        rt.settle_all();
        rt.frame(0.);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("Sample plugin"))
        );
        assert!(sent(&rt.state, "cowork/plugins/install").is_none());
        let (x, y) = rt
            .find("extension-confirm")
            .expect("install confirmation button");
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.);
        assert_eq!(
            sent(&rt.state, "cowork/plugins/install").unwrap(),
            &json!({"cwd":"/project","sourceInput":"owner/plugin","targetScope":"user"})
        );
    }

    #[test]
    fn a_plugin_with_only_built_in_skills_says_so_and_offers_no_update() {
        let skill = |name: &str, replaced: bool| {
            let mut skill = json!({"name":name});
            if replaced {
                skill["replacedBy"] = json!(name);
            }
            skill
        };
        for (skills, built_in) in [
            ([skill("documents", true), skill("pdf", true)], true),
            ([skill("documents", true), skill("charts", false)], false),
        ] {
            let mut s = fixture();
            s.settings_ui.tool_access_tab = ToolAccessTab::Plugins;
            s.settings_ui.selected_plugin_id = Some("workspace-tools".into());
            s.apply_store_event(StoreEvent::WsResponse {
                workspace_id: WS.to_string(),
                request_id: 1,
                method: "cowork/plugins/catalog/read".into(),
                result: Ok(json!({"event":{"type":"plugins_catalog","catalog":{
                    "plugins":[{
                        "id":"workspace-tools", "name":"workspace-tools", "scope":"user",
                        "enabled":true, "updateAvailable":false, "skills":skills, "mcpServers":[]
                    }],
                    "availablePlugins":[], "warnings":[]
                }}})),
            });
            let mut rt = Runtime::new(s, render, (1100., 820.), rune::Env::new(true, 1.));
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
            let shows = |part: &str| {
                rt.elements()
                    .iter()
                    .any(|e| e.text.as_deref().is_some_and(|text| text.contains(part)))
            };
            assert_eq!(shows("Built into Cowork"), built_in);
            assert_eq!(shows("You can remove this plugin"), built_in);
            assert_eq!(shows("instead of 1 of the 2"), !built_in);
            assert_eq!(rt.find("extension-check-update").is_none(), built_in);
        }
    }

    #[test]
    fn skill_details_load_the_exact_installation_and_check_that_copy_for_updates() {
        let mut s = fixture();
        s.settings_ui.tool_access_tab = ToolAccessTab::Skills;
        s.skill_installations.push(json!({
            "name":"writer", "installationId":"project/writer", "writable":true,
            "scope":"project", "enabled":true, "state":"effective"
        }));
        let rows = collect_visible_skill_rows_for_workspace(&s, WS);
        skill_reader(WS, &rows[0])(&mut s);
        let id = s.settings_ui.extensions.skill.as_ref().unwrap().id;
        assert_eq!(
            sent(&s, INSTALLATION_READ).unwrap(),
            &json!({"cwd":"/project", "installationId":"project/writer"})
        );
        respond(
            &mut s,
            id,
            INSTALLATION_READ,
            json!({"content":"Write examples first."}),
        );
        let mut rt = Runtime::new(s, render, (1100., 820.), rune::Env::new(true, 1.));
        rt.frame(0.);
        rt.settle_all();
        rt.frame(0.);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("Write examples first."))
        );
        let (x, y) = rt
            .find("extension-check-update")
            .expect("check update button");
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.);
        let id = rt.state.settings_ui.extensions.update.as_ref().unwrap().id;
        assert_eq!(
            sent(&rt.state, SKILL_CHECK).unwrap(),
            &json!({"cwd":"/project", "installationId":"project/writer"})
        );
        respond(
            &mut rt.state,
            id,
            SKILL_CHECK,
            json!({"result":{"canUpdate":true}}),
        );
        rt.invalidate();
        rt.frame(0.);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.role == "button" && e.label.as_deref() == Some("Update"))
        );
    }

    #[test]
    fn ambiguous_plugin_previews_cannot_install_the_wrong_bundle() {
        let mut s = fixture();
        open_install(&mut s, WS, Kind::Plugin, "owner/collection");
        let id = s.settings_ui.extensions.preview.as_ref().unwrap().id;
        respond(
            &mut s,
            id,
            PLUGIN_PREVIEW,
            json!({"preview":{"targetScope":"user","candidates":[
                {"pluginId":"alpha","diagnostics":[]}, {"pluginId":"beta","diagnostics":[]}
            ]}}),
        );
        install(&mut s, WS, Kind::Plugin);
        assert!(sent(&s, "cowork/plugins/install").is_none());
    }

    #[test]
    fn discovery_ignores_stale_sources_and_refreshes_after_import() {
        let mut s = fixture();
        discover(&mut s, WS, Kind::Skill, "claude");
        let old = s.settings_ui.extensions.items.as_ref().unwrap().id;
        discover(&mut s, WS, Kind::Skill, "codex");
        assert_eq!(
            sent(&s, LIST).unwrap(),
            &json!({"source":"codex","kind":"skill","cwd":"/project"})
        );
        let current = s.settings_ui.extensions.items.as_ref().unwrap().id;
        respond(&mut s, old, LIST, json!({"items":[{"id":"stale"}]}));
        assert!(
            s.settings_ui
                .extensions
                .items
                .as_ref()
                .unwrap()
                .reply
                .is_none()
        );
        respond(
            &mut s,
            current,
            LIST,
            json!({"items":[{"id":"ok","sourcePath":"/example"}]}),
        );
        request(
            &mut s,
            WS,
            IMPORT_SKILL,
            json!({"source":"codex","targetScope":"workspace","sourcePath":"/example"}),
        );
        let pending = s.settings_ui.extensions.import.as_ref().unwrap().id;
        close_import(&mut s);
        assert!(s.settings_ui.extensions.items.is_some());
        respond(
            &mut s,
            pending,
            IMPORT_SKILL,
            json!({"type":"skills_catalog"}),
        );
        assert_ne!(s.settings_ui.extensions.items.as_ref().unwrap().id, current);
        assert_eq!(sent(&s, LIST).unwrap()["source"], "codex");
        close_import(&mut s);
        assert!(s.settings_ui.extensions.items.is_none());
    }
}
