//! Main window: server list on the left, details and tools on the right.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{
    ActiveTheme as _, IconName, Sizable as _, Theme, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::*;
use rmcp::model::Tool;
use uuid::Uuid;

use super::form::{FormEvent, ServerForm};
use crate::config::{Auth, Paths, Registry, ServerConfig};
use crate::mcp::{self, Connection, ServerDetails};
use crate::runtime;

#[derive(Debug, Clone, Default)]
enum Status {
    #[default]
    Disconnected,
    Connecting,
    /// Waiting for the user to finish signing in at this URL.
    Authorizing(String),
    Connected,
    Failed(String),
}

#[derive(Default)]
struct ServerState {
    status: Status,
    /// Bumped on every connect/disconnect so stale async results are ignored.
    generation: u64,
    connection: Option<Arc<Connection>>,
    details: Option<ServerDetails>,
    tools: Vec<Tool>,
    tools_error: Option<String>,
    refreshing: bool,
}

enum Pane {
    Details,
    Form {
        form: Entity<ServerForm>,
        _subscription: Subscription,
    },
}

pub struct McpxApp {
    paths: Paths,
    registry: Registry,
    load_error: Option<String>,
    states: HashMap<Uuid, ServerState>,
    selected: Option<Uuid>,
    pane: Pane,
    filter: Entity<InputState>,
    expanded: HashSet<(Uuid, String)>,
    show_log: bool,
    _subscriptions: Vec<Subscription>,
}

impl McpxApp {
    pub fn new(paths: Paths, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (registry, load_error) = match Registry::load(paths.servers_file()) {
            Ok(r) => (r, None),
            // Never overwrite a file we could not parse; save changes beside it.
            Err(e) => {
                let registry = Registry::empty(paths.config_dir.join("servers.recovered.json"));
                let msg = format!(
                    "{e:#}. Changes will be saved to {}.",
                    registry.path().display()
                );
                (registry, Some(msg))
            }
        };
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter tools"));
        let subscriptions = vec![
            cx.observe_window_appearance(window, |_, window, cx| {
                Theme::sync_system_appearance(Some(window), cx);
            }),
            cx.subscribe(&filter, |_, _, _: &InputEvent, cx| cx.notify()),
        ];
        Theme::sync_system_appearance(Some(window), cx);
        let selected = registry.servers().first().map(|s| s.id);
        Self {
            paths,
            registry,
            load_error,
            states: HashMap::new(),
            selected,
            pane: Pane::Details,
            filter,
            expanded: HashSet::new(),
            show_log: false,
            _subscriptions: subscriptions,
        }
    }

    fn state(&mut self, id: Uuid) -> &mut ServerState {
        self.states.entry(id).or_default()
    }

    // ---- Server registry -------------------------------------------------

    fn open_form(&mut self, existing: Option<Uuid>, window: &mut Window, cx: &mut Context<Self>) {
        let config = existing.and_then(|id| self.registry.get(id)).cloned();
        let form = cx.new(|cx| ServerForm::new(config.as_ref(), window, cx));
        let sub = cx.subscribe_in(&form, window, |this, _, event, window, cx| match event {
            FormEvent::Save(config) => this.save_server((**config).clone(), window, cx),
            FormEvent::Cancel => {
                this.pane = Pane::Details;
                cx.notify();
            }
        });
        self.pane = Pane::Form {
            form,
            _subscription: sub,
        };
        cx.notify();
    }

    fn save_server(&mut self, config: ServerConfig, window: &mut Window, cx: &mut Context<Self>) {
        let id = config.id;
        let changed = self.registry.get(id).is_some_and(|old| *old != config);
        if let Err(e) = self.registry.upsert(config) {
            window.push_notification(
                gpui_kit::component::notification::Notification::error(format!(
                    "Could not save: {e:#}"
                )),
                cx,
            );
            return;
        }
        if changed {
            // Settings changed; the live connection no longer matches them.
            self.disconnect(id, cx);
        }
        self.selected = Some(id);
        self.pane = Pane::Details;
        cx.notify();
    }

    fn confirm_delete(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.registry.get(id).map(|s| s.name.clone()) else {
            return;
        };
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let this = this.clone();
            alert
                .title(format!("Delete “{name}”?"))
                .description("The server and any stored sign-in tokens will be removed.")
                .show_cancel(true)
                .ok_text("Delete")
                .ok_variant(gpui_kit::component::button::ButtonVariant::Danger)
                .on_ok(move |_, _, cx| {
                    this.update(cx, |this, cx| this.delete_server(id, cx)).ok();
                    true
                })
        });
    }

    fn delete_server(&mut self, id: Uuid, cx: &mut Context<Self>) {
        self.disconnect(id, cx);
        match self.registry.remove(id) {
            Ok(Some(server)) => {
                let paths = self.paths.clone();
                runtime::runtime().spawn(async move {
                    let _ = mcp::forget_credentials(&paths, &server).await;
                });
            }
            Ok(None) => {}
            Err(e) => self.load_error = Some(format!("Could not save: {e:#}")),
        }
        self.states.remove(&id);
        if self.selected == Some(id) {
            self.selected = self.registry.servers().first().map(|s| s.id);
        }
        cx.notify();
    }

    // ---- Connections -----------------------------------------------------

    fn connect(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let Some(server) = self.registry.get(id).cloned() else {
            return;
        };
        let paths = self.paths.clone();
        let state = self.state(id);
        state.generation += 1;
        let generation = state.generation;
        state.status = Status::Connecting;
        state.tools_error = None;
        cx.notify();

        let (url_tx, url_rx) = tokio::sync::oneshot::channel::<String>();
        let task = runtime::run(async move {
            let conn = mcp::connect(&server, &paths, move |url| {
                let _ = open::that_detached(url);
                let _ = url_tx.send(url.to_string());
            })
            .await?;
            let tools = if conn.supports_tools() {
                conn.list_tools().await?
            } else {
                Vec::new()
            };
            Ok((conn, tools))
        });

        // Surface the sign-in URL while the connect task waits for the browser.
        cx.spawn(async move |this, cx| {
            if let Ok(url) = url_rx.await {
                this.update(cx, |this, cx| {
                    let state = this.state(id);
                    if state.generation == generation && matches!(state.status, Status::Connecting)
                    {
                        state.status = Status::Authorizing(url);
                        cx.notify();
                    }
                })
                .ok();
            }
        })
        .detach();

        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                let state = this.state(id);
                if state.generation != generation {
                    if let Ok((conn, _)) = result {
                        close_in_background(Arc::new(conn));
                    }
                    return;
                }
                match result {
                    Ok((conn, tools)) => {
                        state.details = Some(conn.details.clone());
                        state.connection = Some(Arc::new(conn));
                        state.tools = tools;
                        state.status = Status::Connected;
                    }
                    Err(e) => state.status = Status::Failed(format!("{e:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn disconnect(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let state = self.state(id);
        state.generation += 1;
        state.status = Status::Disconnected;
        state.refreshing = false;
        if let Some(conn) = state.connection.take() {
            close_in_background(conn);
        }
        cx.notify();
    }

    fn refresh_tools(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let state = self.state(id);
        let Some(conn) = state.connection.clone() else {
            return;
        };
        let generation = state.generation;
        state.refreshing = true;
        state.tools_error = None;
        cx.notify();
        let task = runtime::run(async move { conn.list_tools().await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                let state = this.state(id);
                if state.generation != generation {
                    return;
                }
                state.refreshing = false;
                match result {
                    Ok(tools) => state.tools = tools,
                    Err(e) => state.tools_error = Some(format!("{e:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn sign_out(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let Some(server) = self.registry.get(id).cloned() else {
            return;
        };
        self.disconnect(id, cx);
        let paths = self.paths.clone();
        runtime::runtime().spawn(async move {
            let _ = mcp::forget_credentials(&paths, &server).await;
        });
    }

    // ---- Rendering -------------------------------------------------------

    fn render_sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let rows = self.registry.servers().iter().map(|server| {
            let id = server.id;
            let selected = self.selected == Some(id);
            let status = self.states.get(&id).map(|s| &s.status);
            let dot = match status {
                Some(Status::Connected) => theme.success,
                Some(Status::Failed(_)) => theme.danger,
                Some(Status::Connecting | Status::Authorizing(_)) => theme.warning,
                _ => theme.muted_foreground.opacity(0.4),
            };
            h_flex()
                .id(SharedString::from(format!("server-{id}")))
                .gap_2()
                .px_3()
                .py_2()
                .rounded(theme.radius)
                .when(selected, |this| this.bg(theme.list_active))
                .when(!selected, |this| {
                    this.hover(|this| this.bg(theme.list_hover))
                })
                .child(div().size_2().flex_none().rounded_full().bg(dot))
                .child(
                    v_flex()
                        .min_w_0()
                        .child(div().text_sm().truncate().child(server.name.clone()))
                        .child(
                            div()
                                .text_xs()
                                .truncate()
                                .text_color(theme.muted_foreground)
                                .child(server.summary()),
                        ),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.selected = Some(id);
                    this.pane = Pane::Details;
                    cx.notify();
                }))
        });

        v_flex()
            .w(px(260.))
            .flex_none()
            .h_full()
            .border_r_1()
            .border_color(theme.border)
            .bg(theme.sidebar)
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .px_3()
                    .py_2()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Servers"),
                    )
                    .child(
                        Button::new("add-server")
                            .ghost()
                            .small()
                            .icon(IconName::Plus)
                            .tooltip("Add server")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_form(None, window, cx)),
                            ),
                    ),
            )
            .child(
                div()
                    .id("server-list")
                    .flex_1()
                    .px_2()
                    .overflow_y_scrollbar()
                    .child(v_flex().gap_1().children(rows)),
            )
            .into_any_element()
    }

    fn render_empty(&self, cx: &mut Context<Self>) -> AnyElement {
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .text_color(cx.theme().muted_foreground)
            .child("No server selected")
            .child(
                Button::new("add-first")
                    .label("Add server")
                    .icon(IconName::Plus)
                    .on_click(cx.listener(|this, _, window, cx| this.open_form(None, window, cx))),
            )
            .into_any_element()
    }

    fn render_details(&self, id: Uuid, cx: &mut Context<Self>) -> AnyElement {
        let Some(server) = self.registry.get(id) else {
            return self.render_empty(cx);
        };
        let default_state = ServerState::default();
        let state = self.states.get(&id).unwrap_or(&default_state);
        let theme = cx.theme();
        let busy = matches!(state.status, Status::Connecting | Status::Authorizing(_));
        let connected = matches!(state.status, Status::Connected);
        let has_oauth = matches!(server.auth, Auth::OAuth { .. });

        let actions =
            h_flex()
                .gap_2()
                .child(if connected {
                    Button::new("disconnect")
                        .label("Disconnect")
                        .icon(IconName::CircleX)
                        .on_click(cx.listener(move |this, _, _, cx| this.disconnect(id, cx)))
                } else if busy {
                    Button::new("cancel-connect")
                        .label("Cancel")
                        .on_click(cx.listener(move |this, _, _, cx| this.disconnect(id, cx)))
                } else {
                    Button::new("connect")
                        .primary()
                        .label("Connect")
                        .icon(IconName::Play)
                        .on_click(cx.listener(move |this, _, _, cx| this.connect(id, cx)))
                })
                .when(has_oauth, |this| {
                    this.child(
                        Button::new("sign-out")
                            .ghost()
                            .icon(IconName::CircleUser)
                            .tooltip("Forget stored sign-in")
                            .on_click(cx.listener(move |this, _, _, cx| this.sign_out(id, cx))),
                    )
                })
                .child(
                    Button::new("edit")
                        .ghost()
                        .icon(IconName::Settings)
                        .tooltip("Edit")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_form(Some(id), window, cx)
                        })),
                )
                .child(
                    Button::new("delete")
                        .ghost()
                        .icon(IconName::Delete)
                        .tooltip("Delete")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.confirm_delete(id, window, cx)
                        })),
                );

        let header = h_flex()
            .justify_between()
            .items_start()
            .gap_4()
            .child(
                v_flex()
                    .min_w_0()
                    .gap_1()
                    .child(
                        div()
                            .text_xl()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(server.name.clone()),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(format!(
                                "{} · auth: {}",
                                server.summary(),
                                server.auth.label()
                            )),
                    ),
            )
            .child(actions);

        let status = self.render_status(state, cx);
        let log = self.render_log(state, cx);
        let tools = connected.then(|| self.render_tools(id, state, cx));

        v_flex()
            .id("details")
            .size_full()
            .p_4()
            .gap_4()
            .overflow_y_scrollbar()
            .child(header)
            .child(status)
            .children(log)
            .children(tools)
            .into_any_element()
    }

    fn render_status(&self, state: &ServerState, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        match &state.status {
            Status::Disconnected => div()
                .text_sm()
                .text_color(muted)
                .child("Not connected.")
                .into_any_element(),
            Status::Connecting => div()
                .text_sm()
                .text_color(muted)
                .child("Connecting…")
                .into_any_element(),
            Status::Authorizing(url) => {
                let url = url.clone();
                v_flex()
                    .gap_2()
                    .text_sm()
                    .child("Waiting for sign-in in your browser…")
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("reopen-browser")
                                    .small()
                                    .label("Open again")
                                    .on_click({
                                        let url = url.clone();
                                        move |_, _, _| {
                                            let _ = open::that_detached(&url);
                                        }
                                    }),
                            )
                            .child(Button::new("copy-url").small().label("Copy link").on_click(
                                move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(url.clone()))
                                },
                            )),
                    )
                    .into_any_element()
            }
            Status::Connected => {
                let d = state.details.clone().unwrap_or_default();
                let server = match (d.name, d.version) {
                    (Some(n), Some(v)) => format!("{n} {v}"),
                    (Some(n), None) => n,
                    _ => "unknown server".into(),
                };
                v_flex()
                    .gap_2()
                    .child(div().text_sm().text_color(muted).child(format!(
                        "Connected to {server} · protocol {}",
                        d.protocol_version
                    )))
                    .when_some(d.instructions, |this, text| {
                        this.child(
                            div()
                                .text_sm()
                                .p_3()
                                .rounded(theme.radius)
                                .bg(theme.muted)
                                .child(text),
                        )
                    })
                    .into_any_element()
            }
            Status::Failed(err) => {
                let err = err.clone();
                v_flex()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.danger)
                            .child("Connection failed"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_family(theme.mono_font_family.clone())
                            .p_3()
                            .rounded(theme.radius)
                            .bg(theme.muted)
                            .child(err.clone()),
                    )
                    .child(h_flex().child(
                        Button::new("copy-error").small().label("Copy").on_click(
                            move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(err.clone()))
                            },
                        ),
                    ))
                    .into_any_element()
            }
        }
    }

    /// Recent stderr of a stdio server, behind a disclosure button.
    fn render_log(&self, state: &ServerState, cx: &mut Context<Self>) -> Option<AnyElement> {
        let lines = state.connection.as_ref()?.stderr.lock().unwrap().clone();
        if lines.is_empty() {
            return None;
        }
        let theme = cx.theme();
        let label = format!(
            "{} server log ({} line{})",
            if self.show_log { "Hide" } else { "Show" },
            lines.len(),
            if lines.len() == 1 { "" } else { "s" }
        );
        Some(
            v_flex()
                .gap_2()
                .child(
                    h_flex().child(
                        Button::new("toggle-log")
                            .ghost()
                            .small()
                            .label(label)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_log = !this.show_log;
                                cx.notify();
                            })),
                    ),
                )
                .when(self.show_log, |this| {
                    this.child(
                        div()
                            .text_xs()
                            .font_family(theme.mono_font_family.clone())
                            .p_3()
                            .rounded(theme.radius)
                            .bg(theme.muted)
                            .child(lines.join("\n")),
                    )
                })
                .into_any_element(),
        )
    }

    fn render_tools(&self, id: Uuid, state: &ServerState, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let query = self.filter.read(cx).value().to_lowercase();
        let tools: Vec<&Tool> = state
            .tools
            .iter()
            .filter(|t| {
                query.is_empty()
                    || t.name.to_lowercase().contains(&query)
                    || t.description
                        .as_deref()
                        .is_some_and(|d| d.to_lowercase().contains(&query))
            })
            .collect();

        let cards = tools.into_iter().map(|tool| {
            let key = (id, tool.name.to_string());
            let expanded = self.expanded.contains(&key);
            let schema = expanded
                .then(|| serde_json::to_string_pretty(&*tool.input_schema).unwrap_or_default());
            v_flex()
                .id(SharedString::from(format!("tool-{}", tool.name)))
                .gap_1()
                .p_3()
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.border)
                .hover(|this| this.bg(theme.list_hover))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !this.expanded.remove(&key) {
                        this.expanded.insert(key.clone());
                    }
                    cx.notify();
                }))
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .font_family(theme.mono_font_family.clone())
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(tool.name.to_string()),
                        )
                        .when_some(tool.title.clone(), |this, title| {
                            this.child(
                                div()
                                    .text_sm()
                                    .text_color(theme.muted_foreground)
                                    .child(title),
                            )
                        }),
                )
                .when_some(tool.description.clone(), |this, desc| {
                    this.child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(desc.to_string()),
                    )
                })
                .when_some(schema, |this, schema| {
                    this.child(
                        v_flex()
                            .gap_1()
                            .mt_2()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("Input schema"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_family(theme.mono_font_family.clone())
                                    .p_2()
                                    .rounded(theme.radius)
                                    .bg(theme.muted)
                                    .child(schema),
                            ),
                    )
                })
        });

        v_flex()
            .gap_3()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("Tools ({})", state.tools.len())),
                    )
                    .child(
                        Button::new("refresh-tools")
                            .ghost()
                            .small()
                            .icon(IconName::RefreshCw)
                            .tooltip("Refresh tools")
                            .loading(state.refreshing)
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.refresh_tools(id, cx)),
                            ),
                    )
                    .child(div().flex_1())
                    .child(div().w(px(240.)).child(Input::new(&self.filter).small())),
            )
            .when_some(state.tools_error.clone(), |this, err| {
                this.child(div().text_sm().text_color(theme.danger).child(err))
            })
            .when(state.tools.is_empty(), |this| {
                this.child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child("This server offers no tools."),
                )
            })
            .children(cards)
            .into_any_element()
    }
}

/// Close a connection on the tokio runtime (dropping a stdio transport must
/// happen there, since it reaps the child process).
fn close_in_background(conn: Arc<Connection>) {
    runtime::runtime().spawn(async move {
        if let Ok(conn) = Arc::try_unwrap(conn) {
            conn.close().await;
        }
    });
}

impl Render for McpxApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let main = match (&self.pane, self.selected) {
            (Pane::Form { form, .. }, _) => div()
                .id("form")
                .size_full()
                .overflow_y_scrollbar()
                .child(form.clone())
                .into_any_element(),
            (Pane::Details, Some(id)) => self.render_details(id, cx),
            (Pane::Details, None) => self.render_empty(cx),
        };
        let theme = cx.theme();
        v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .when_some(self.load_error.clone(), |this, err| {
                this.child(
                    div()
                        .px_4()
                        .py_2()
                        .text_sm()
                        .bg(theme.danger.opacity(0.15))
                        .child(format!("Could not read the server list: {err}")),
                )
            })
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.render_sidebar(cx))
                    .child(div().flex_1().min_w_0().h_full().child(main)),
            )
    }
}
