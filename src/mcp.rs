//! Connecting to MCP servers and listing their tools.
//!
//! Everything here must run on the tokio runtime (see [`crate::runtime`]).

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::{Arc, Mutex};

use anyhow::{Context as _, Result, anyhow};
use reqwest::header::{HeaderName, HeaderValue};
use rmcp::model::{ClientCapabilities, ClientConfig, Implementation, Tool};
use rmcp::service::RunningService;
use rmcp::transport::auth::AuthClient;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::{StreamableHttpClientTransport, TokioChildProcess};
use rmcp::{RoleClient, ServiceExt};
use tokio::io::{AsyncBufReadExt, BufReader};

use crate::config::{Auth, Paths, ServerConfig, Transport};
use crate::oauth::{self, FileCredentialStore, InteractiveLogin};

/// Lines of server stderr kept for diagnostics.
const STDERR_LINES: usize = 200;

pub type Client = RunningService<RoleClient, ClientConfig>;

/// What the server told us during initialization.
#[derive(Debug, Clone, Default)]
pub struct ServerDetails {
    pub name: Option<String>,
    pub version: Option<String>,
    pub protocol_version: String,
    pub instructions: Option<String>,
}

pub struct Connection {
    client: Client,
    pub details: ServerDetails,
    /// Recent stderr output of stdio servers.
    pub stderr: Arc<Mutex<Vec<String>>>,
}

impl Connection {
    pub async fn list_tools(&self) -> Result<Vec<Tool>> {
        self.client
            .peer()
            .list_all_tools()
            .await
            .context("tools/list failed")
    }

    pub fn supports_tools(&self) -> bool {
        self.client
            .peer_info()
            .is_none_or(|info| info.capabilities.tools.is_some())
    }

    pub async fn close(self) {
        let _ = self.client.cancel().await;
    }
}

fn client_config() -> ClientConfig {
    ClientConfig::new(
        ClientCapabilities::default(),
        Implementation::new("mcpx", env!("CARGO_PKG_VERSION")),
    )
}

/// Connect to `server` and complete the MCP handshake. For OAuth servers
/// without stored tokens this opens the browser via `open_browser`.
pub async fn connect(
    server: &ServerConfig,
    paths: &Paths,
    open_browser: impl FnOnce(&str) + Send,
) -> Result<Connection> {
    let stderr = Arc::new(Mutex::new(Vec::new()));
    let client = match &server.transport {
        Transport::Stdio {
            command,
            args,
            env,
            cwd,
        } => {
            let mut cmd =
                tokio::process::Command::new(resolve_command(command, env, cwd.as_deref()));
            cmd.args(args).envs(env);
            if let Some(cwd) = cwd {
                cmd.current_dir(cwd);
            }
            #[cfg(windows)]
            {
                // CREATE_NO_WINDOW: don't flash a console for each server.
                cmd.creation_flags(0x0800_0000);
            }
            let (transport, child_stderr) = TokioChildProcess::builder(cmd)
                .stderr(Stdio::piped())
                .spawn()
                .with_context(|| format!("failed to start `{command}`"))?;
            if let Some(child_stderr) = child_stderr {
                let sink = stderr.clone();
                tokio::spawn(async move {
                    let mut lines = BufReader::new(child_stderr).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        let mut buf = sink.lock().unwrap();
                        if buf.len() >= STDERR_LINES {
                            buf.remove(0);
                        }
                        buf.push(line);
                    }
                });
            }
            client_config().serve(transport).await.map_err(|e| {
                let tail = stderr.lock().unwrap().join("\n");
                if tail.is_empty() {
                    anyhow!(e)
                } else {
                    anyhow!("{e}\n\nserver stderr:\n{tail}")
                }
            })?
        }
        Transport::Http { url, headers } => {
            let mut config = StreamableHttpClientTransportConfig::with_uri(url.as_str())
                .custom_headers(parse_headers(headers)?);
            let store = FileCredentialStore::new(paths.credentials_file(server.id));
            match &server.auth {
                Auth::None => client_config()
                    .serve(StreamableHttpClientTransport::from_config(config))
                    .await
                    .map_err(|e| anyhow!(e))?,
                Auth::Bearer { token } => {
                    config = config.auth_header(token.trim().trim_start_matches("Bearer ").trim());
                    client_config()
                        .serve(StreamableHttpClientTransport::from_config(config))
                        .await
                        .map_err(|e| anyhow!(e))?
                }
                Auth::OAuth {
                    client_id,
                    client_secret,
                    scopes,
                } => {
                    let login = InteractiveLogin {
                        client_id: client_id.clone(),
                        client_secret: client_secret.clone(),
                        scopes: scopes.clone(),
                    };
                    let manager =
                        oauth::authorize_interactive(url, store, login, open_browser).await?;
                    let client = AuthClient::new(reqwest::Client::default(), manager);
                    client_config()
                        .serve(StreamableHttpClientTransport::with_client(client, config))
                        .await
                        .map_err(|e| anyhow!(e))?
                }
                Auth::ClientCredentials {
                    client_id,
                    client_secret,
                    scopes,
                } => {
                    let manager = oauth::authorize_client_credentials(
                        url,
                        store,
                        client_id.clone(),
                        client_secret.clone(),
                        scopes.clone(),
                    )
                    .await?;
                    let client = AuthClient::new(reqwest::Client::default(), manager);
                    client_config()
                        .serve(StreamableHttpClientTransport::with_client(client, config))
                        .await
                        .map_err(|e| anyhow!(e))?
                }
            }
        }
    };

    let details = client
        .peer_info()
        .map(|info| ServerDetails {
            name: info.server_info.as_ref().map(|i| i.name.clone()),
            version: info.server_info.as_ref().map(|i| i.version.clone()),
            protocol_version: info.protocol_version.to_string(),
            instructions: info.instructions.clone(),
        })
        .unwrap_or_default();

    Ok(Connection {
        client,
        details,
        stderr,
    })
}

/// Remove stored OAuth tokens for a server.
pub async fn forget_credentials(paths: &Paths, server: &ServerConfig) -> Result<()> {
    use rmcp::transport::auth::CredentialStore as _;
    FileCredentialStore::new(paths.credentials_file(server.id))
        .clear()
        .await
        .map_err(|e| anyhow!(e))
}

/// Resolve a bare program name against PATH (honouring a `PATH` override in
/// the server's environment). On Windows this also finds `.cmd`/`.bat` shims
/// such as `npx.cmd`, which `CreateProcess` would not find on its own.
/// Paths containing a separator are used as given.
fn resolve_command(
    command: &str,
    env: &std::collections::BTreeMap<String, String>,
    cwd: Option<&std::path::Path>,
) -> std::path::PathBuf {
    let raw = std::path::PathBuf::from(command);
    if raw.components().count() > 1 {
        return raw;
    }
    let path = env
        .get("PATH")
        .cloned()
        .or_else(|| std::env::var("PATH").ok());
    let cwd = cwd
        .map(std::path::Path::to_path_buf)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_default();
    which::which_in(command, path, cwd).unwrap_or(raw)
}

fn parse_headers(
    headers: &std::collections::BTreeMap<String, String>,
) -> Result<HashMap<HeaderName, HeaderValue>> {
    headers
        .iter()
        .map(|(k, v)| {
            Ok((
                HeaderName::try_from(k.as_str())
                    .with_context(|| format!("invalid header name `{k}`"))?,
                HeaderValue::try_from(v.as_str())
                    .with_context(|| format!("invalid value for header `{k}`"))?,
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::resolve_command;

    #[test]
    fn resolves_bare_names_on_path() {
        let env = BTreeMap::new();
        #[cfg(unix)]
        assert!(resolve_command("sh", &env, None).is_absolute());
        #[cfg(windows)]
        assert!(resolve_command("cmd", &env, None).is_absolute());
        assert_eq!(
            resolve_command("no-such-binary-xyz", &env, None),
            std::path::PathBuf::from("no-such-binary-xyz")
        );
        assert_eq!(
            resolve_command("./local/server", &env, None),
            std::path::PathBuf::from("./local/server")
        );
    }
}
