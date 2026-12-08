//! Add/edit form for a server.

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::{Result, bail};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::radio::Radio;
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;
use uuid::Uuid;

use crate::config::{Auth, ServerConfig, Transport};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TransportKind {
    #[default]
    Stdio,
    Http,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AuthKind {
    #[default]
    None,
    Bearer,
    OAuth,
    ClientCredentials,
}

/// The form's contents as plain strings; converts to and from [`ServerConfig`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FormValues {
    pub name: String,
    pub transport: TransportKind,
    pub command: String,
    pub args: String,
    pub env: String,
    pub cwd: String,
    pub url: String,
    pub headers: String,
    pub auth: AuthKind,
    pub token: String,
    pub client_id: String,
    pub client_secret: String,
    pub scopes: String,
}

impl FormValues {
    pub fn from_config(c: &ServerConfig) -> Self {
        let mut v = FormValues {
            name: c.name.clone(),
            ..Default::default()
        };
        match &c.transport {
            Transport::Stdio {
                command,
                args,
                env,
                cwd,
            } => {
                v.transport = TransportKind::Stdio;
                v.command = command.clone();
                v.args = join_args(args);
                v.env = format_pairs(env, "=");
                v.cwd = cwd
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default();
            }
            Transport::Http { url, headers } => {
                v.transport = TransportKind::Http;
                v.url = url.clone();
                v.headers = format_pairs(headers, ": ");
            }
        }
        match &c.auth {
            Auth::None => {}
            Auth::Bearer { token } => {
                v.auth = AuthKind::Bearer;
                v.token = token.clone();
            }
            Auth::OAuth {
                client_id,
                client_secret,
                scopes,
            } => {
                v.auth = AuthKind::OAuth;
                v.client_id = client_id.clone().unwrap_or_default();
                v.client_secret = client_secret.clone().unwrap_or_default();
                v.scopes = scopes.join(" ");
            }
            Auth::ClientCredentials {
                client_id,
                client_secret,
                scopes,
            } => {
                v.auth = AuthKind::ClientCredentials;
                v.client_id = client_id.clone();
                v.client_secret = client_secret.clone();
                v.scopes = scopes.join(" ");
            }
        }
        v
    }

    pub fn to_config(&self, id: Uuid) -> Result<ServerConfig> {
        let name = self.name.trim();
        if name.is_empty() {
            bail!("Name is required");
        }
        let (transport, auth) = match self.transport {
            TransportKind::Stdio => {
                let command = self.command.trim();
                if command.is_empty() {
                    bail!("Command is required");
                }
                let cwd = self.cwd.trim();
                (
                    Transport::Stdio {
                        command: command.to_string(),
                        args: split_args(&self.args)?,
                        env: parse_pairs(&self.env, '=')?,
                        cwd: (!cwd.is_empty()).then(|| PathBuf::from(cwd)),
                    },
                    // Stdio servers authenticate through their environment.
                    Auth::None,
                )
            }
            TransportKind::Http => {
                let url = self.url.trim();
                match url::Url::parse(url) {
                    Ok(u) if u.scheme() == "http" || u.scheme() == "https" => {}
                    _ => bail!("URL must be an http:// or https:// address"),
                }
                let scopes: Vec<String> =
                    self.scopes.split_whitespace().map(str::to_string).collect();
                let opt = |s: &str| Some(s.trim().to_string()).filter(|s| !s.is_empty());
                let auth = match self.auth {
                    AuthKind::None => Auth::None,
                    AuthKind::Bearer => {
                        if self.token.trim().is_empty() {
                            bail!("Token is required");
                        }
                        Auth::Bearer {
                            token: self.token.trim().to_string(),
                        }
                    }
                    AuthKind::OAuth => Auth::OAuth {
                        client_id: opt(&self.client_id),
                        client_secret: opt(&self.client_secret),
                        scopes,
                    },
                    AuthKind::ClientCredentials => {
                        let (Some(client_id), Some(client_secret)) =
                            (opt(&self.client_id), opt(&self.client_secret))
                        else {
                            bail!("Client ID and client secret are required");
                        };
                        Auth::ClientCredentials {
                            client_id,
                            client_secret,
                            scopes,
                        }
                    }
                };
                (
                    Transport::Http {
                        url: url.to_string(),
                        headers: parse_pairs(&self.headers, ':')?,
                    },
                    auth,
                )
            }
        };
        Ok(ServerConfig {
            id,
            name: name.to_string(),
            transport,
            auth,
        })
    }
}

/// Split a command line into arguments, honouring single/double quotes and
/// backslash escapes (POSIX-shell-like, without expansion).
pub fn split_args(s: &str) -> Result<Vec<String>> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_word = false;
    let mut quote: Option<char> = None;
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some('"'), '\\') | (None, '\\') => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
                in_word = true;
            }
            (Some(_), c) => cur.push(c),
            (None, '"' | '\'') => {
                quote = Some(c);
                in_word = true;
            }
            (None, c) if c.is_whitespace() => {
                if in_word {
                    out.push(std::mem::take(&mut cur));
                    in_word = false;
                }
            }
            (None, c) => {
                cur.push(c);
                in_word = true;
            }
        }
    }
    if quote.is_some() {
        bail!("Arguments have an unterminated quote");
    }
    if in_word {
        out.push(cur);
    }
    Ok(out)
}

pub fn join_args(args: &[String]) -> String {
    args.iter()
        .map(|a| {
            if a.is_empty() || a.contains(|c: char| c.is_whitespace() || "'\"\\".contains(c)) {
                format!("'{}'", a.replace('\'', r"'\''"))
            } else {
                a.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Parse `KEY<sep>VALUE` lines; blank lines and `#` comments are skipped.
pub fn parse_pairs(text: &str, sep: char) -> Result<BTreeMap<String, String>> {
    let mut map = BTreeMap::new();
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once(sep) else {
            bail!("Expected `NAME{sep}VALUE`, got `{line}`");
        };
        let k = k.trim();
        if k.is_empty() {
            bail!("Missing name in `{line}`");
        }
        map.insert(k.to_string(), v.trim().to_string());
    }
    Ok(map)
}

fn format_pairs(map: &BTreeMap<String, String>, sep: &str) -> String {
    map.iter()
        .map(|(k, v)| format!("{k}{sep}{v}"))
        .collect::<Vec<_>>()
        .join("\n")
}

pub enum FormEvent {
    Save(Box<ServerConfig>),
    Cancel,
}

pub struct ServerForm {
    id: Uuid,
    is_new: bool,
    transport: TransportKind,
    auth: AuthKind,
    name: Entity<InputState>,
    command: Entity<InputState>,
    args: Entity<InputState>,
    env: Entity<TextareaState>,
    cwd: Entity<InputState>,
    url: Entity<InputState>,
    headers: Entity<TextareaState>,
    token: Entity<InputState>,
    client_id: Entity<InputState>,
    client_secret: Entity<InputState>,
    scopes: Entity<InputState>,
    error: Option<SharedString>,
}

impl EventEmitter<FormEvent> for ServerForm {}

impl ServerForm {
    pub fn new(
        existing: Option<&ServerConfig>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let v = existing.map(FormValues::from_config).unwrap_or_default();
        let mut input = |value: &str, placeholder: &str, masked: bool| {
            let (value, placeholder) = (value.to_string(), placeholder.to_string());
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .default_value(value)
                    .masked(masked)
            })
        };
        let name = input(&v.name, "My server", false);
        let command = input(&v.command, "npx", false);
        let args = input(&v.args, "-y @modelcontextprotocol/server-everything", false);
        let cwd = input(&v.cwd, "Optional", false);
        let url = input(&v.url, "https://example.com/mcp", false);
        let token = input(&v.token, "Token", true);
        let client_id = input(&v.client_id, "", false);
        let client_secret = input(&v.client_secret, "", true);
        let scopes = input(&v.scopes, "Space-separated, optional", false);
        let mut textarea = |value: &str, placeholder: &str| {
            let (value, placeholder) = (value.to_string(), placeholder.to_string());
            cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(2, 8)
                    .placeholder(placeholder)
                    .default_value(value)
            })
        };
        let env = textarea(&v.env, "API_KEY=...  (one per line)");
        let headers = textarea(&v.headers, "X-Api-Key: ...  (one per line)");

        Self {
            id: existing.map(|c| c.id).unwrap_or_else(Uuid::new_v4),
            is_new: existing.is_none(),
            transport: v.transport,
            auth: v.auth,
            name,
            command,
            args,
            env,
            cwd,
            url,
            headers,
            token,
            client_id,
            client_secret,
            scopes,
            error: None,
        }
    }

    fn values(&self, cx: &App) -> FormValues {
        let text = |e: &Entity<InputState>| e.read(cx).value().to_string();
        let area = |e: &Entity<TextareaState>| e.read(cx).value().to_string();
        FormValues {
            name: text(&self.name),
            transport: self.transport,
            command: text(&self.command),
            args: text(&self.args),
            env: area(&self.env),
            cwd: text(&self.cwd),
            url: text(&self.url),
            headers: area(&self.headers),
            auth: self.auth,
            token: text(&self.token),
            client_id: text(&self.client_id),
            client_secret: text(&self.client_secret),
            scopes: text(&self.scopes),
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        match self.values(cx).to_config(self.id) {
            Ok(config) => {
                self.error = None;
                cx.emit(FormEvent::Save(Box::new(config)));
            }
            Err(e) => self.error = Some(e.to_string().into()),
        }
        cx.notify();
    }
}

fn field(label: &'static str, control: impl IntoElement, cx: &App) -> impl IntoElement {
    v_flex()
        .gap_1()
        .child(
            div()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(label),
        )
        .child(control)
}

fn hint(text: &'static str, cx: &App) -> impl IntoElement {
    div()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text)
}

impl Render for ServerForm {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let transport_radio = |id: &'static str, label: &'static str, kind: TransportKind| {
            Radio::new(id)
                .label(label)
                .checked(self.transport == kind)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.transport = kind;
                    cx.notify();
                }))
        };
        let auth_radio = |id: &'static str, label: &'static str, kind: AuthKind| {
            Radio::new(id)
                .label(label)
                .checked(self.auth == kind)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.auth = kind;
                    cx.notify();
                }))
        };

        let transport_fields = match self.transport {
            TransportKind::Stdio => v_flex()
                .gap_3()
                .child(field("Command", Input::new(&self.command), cx))
                .child(field("Arguments", Input::new(&self.args), cx))
                .child(field("Environment", Textarea::new(&self.env), cx))
                .child(hint(
                    "Pass API keys and other secrets to local servers as environment variables.",
                    cx,
                ))
                .child(field("Working directory", Input::new(&self.cwd), cx)),
            TransportKind::Http => v_flex()
                .gap_3()
                .child(field("URL", Input::new(&self.url), cx))
                .child(field("Headers", Textarea::new(&self.headers), cx))
                .child(field(
                    "Authentication",
                    h_flex()
                        .gap_4()
                        .flex_wrap()
                        .child(auth_radio("auth-none", "None", AuthKind::None))
                        .child(auth_radio("auth-bearer", "Bearer token", AuthKind::Bearer))
                        .child(auth_radio("auth-oauth", "OAuth", AuthKind::OAuth))
                        .child(auth_radio(
                            "auth-cc",
                            "Client credentials",
                            AuthKind::ClientCredentials,
                        )),
                    cx,
                ))
                .child(match self.auth {
                    AuthKind::None => div(),
                    AuthKind::Bearer => div().child(field("Token", Input::new(&self.token), cx)),
                    AuthKind::OAuth => v_flex()
                        .gap_3()
                        .child(hint(
                            "Signs in through your browser. Leave the client ID empty to \
                             register mcpx with the server automatically.",
                            cx,
                        ))
                        .child(field("Client ID", Input::new(&self.client_id), cx))
                        .child(field("Client secret", Input::new(&self.client_secret), cx))
                        .child(field("Scopes", Input::new(&self.scopes), cx)),
                    AuthKind::ClientCredentials => v_flex()
                        .gap_3()
                        .child(field("Client ID", Input::new(&self.client_id), cx))
                        .child(field("Client secret", Input::new(&self.client_secret), cx))
                        .child(field("Scopes", Input::new(&self.scopes), cx)),
                }),
        };

        v_flex()
            .gap_4()
            .p_4()
            .max_w(px(640.))
            .child(
                div()
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(if self.is_new {
                        "Add server"
                    } else {
                        "Edit server"
                    }),
            )
            .child(field("Name", Input::new(&self.name), cx))
            .child(field(
                "Transport",
                h_flex()
                    .gap_4()
                    .child(transport_radio(
                        "t-stdio",
                        "Local process (stdio)",
                        TransportKind::Stdio,
                    ))
                    .child(transport_radio(
                        "t-http",
                        "Streamable HTTP",
                        TransportKind::Http,
                    )),
                cx,
            ))
            .child(transport_fields)
            .when_some(self.error.clone(), |this, err| {
                this.child(div().text_sm().text_color(cx.theme().danger).child(err))
            })
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("cancel")
                            .label("Cancel")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(FormEvent::Cancel))),
                    )
                    .child(
                        Button::new("save")
                            .primary()
                            .label("Save")
                            .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    // Explicit imports: a glob of `super` would pull in GPUI's `test` macro.
    use super::{AuthKind, FormValues, TransportKind, join_args, parse_pairs, split_args};
    use crate::config::Auth;
    use uuid::Uuid;

    #[test]
    fn split_and_join_args() {
        let args = split_args(r#"-y "@scope/pkg" --dir 'my dir' a\ b --flag="x y""#).unwrap();
        assert_eq!(
            args,
            ["-y", "@scope/pkg", "--dir", "my dir", "a b", "--flag=x y"]
        );
        assert_eq!(split_args(&join_args(&args)).unwrap(), args);
        assert_eq!(split_args("  ").unwrap(), Vec::<String>::new());
        assert_eq!(split_args("''").unwrap(), [""]);
        assert!(split_args("'open").is_err());
        let tricky = vec!["it's".to_string(), "".into(), "back\\slash".into()];
        assert_eq!(split_args(&join_args(&tricky)).unwrap(), tricky);
    }

    #[test]
    fn pairs() {
        let env = parse_pairs("A=1\n# c\n\nB = x=y\n", '=').unwrap();
        assert_eq!(env["A"], "1");
        assert_eq!(env["B"], "x=y");
        let h = parse_pairs("Authorization: Basic abc:def", ':').unwrap();
        assert_eq!(h["Authorization"], "Basic abc:def");
        assert!(parse_pairs("novalue", '=').is_err());
        assert!(parse_pairs("=x", '=').is_err());
    }

    #[test]
    fn values_round_trip() {
        let id = Uuid::new_v4();
        let mut v = FormValues {
            name: "srv".into(),
            transport: TransportKind::Http,
            url: "https://x.test/mcp".into(),
            headers: "X-A: 1".into(),
            auth: AuthKind::OAuth,
            scopes: "a b".into(),
            ..Default::default()
        };
        let c = v.to_config(id).unwrap();
        assert_eq!(
            c.auth,
            Auth::OAuth {
                client_id: None,
                client_secret: None,
                scopes: vec!["a".into(), "b".into()]
            }
        );
        assert_eq!(FormValues::from_config(&c).to_config(id).unwrap(), c);

        v.auth = AuthKind::ClientCredentials;
        assert!(v.to_config(id).is_err());
        v.url = "ftp://x".into();
        assert!(v.to_config(id).is_err());

        let stdio = FormValues {
            name: "local".into(),
            command: "npx".into(),
            args: "-y pkg".into(),
            env: "K=V".into(),
            auth: AuthKind::Bearer, // ignored for stdio
            ..Default::default()
        };
        let c = stdio.to_config(id).unwrap();
        assert_eq!(c.auth, Auth::None);
        assert_eq!(FormValues::from_config(&c).to_config(id).unwrap(), c);
    }
}
