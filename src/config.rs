//! Persistent server registry.
//!
//! Servers are stored as JSON in the platform config directory
//! (e.g. `~/.config/mcpx/servers.json` on Linux,
//! `~/Library/Application Support/dev.mcpx.mcpx/servers.json` on macOS,
//! `%APPDATA%\mcpx\mcpx\config\servers.json` on Windows).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerConfig {
    pub id: Uuid,
    pub name: String,
    pub transport: Transport,
    #[serde(default)]
    pub auth: Auth,
}

/// How mcpx talks to the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Transport {
    /// Spawn a local process and speak MCP over stdin/stdout.
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        /// Environment variables, typically used to pass API keys.
        #[serde(default)]
        env: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<PathBuf>,
    },
    /// Remote server using the MCP Streamable HTTP transport.
    Http {
        url: String,
        /// Extra headers sent with every request (e.g. `X-API-Key`).
        #[serde(default)]
        headers: BTreeMap<String, String>,
    },
}

/// Authentication for HTTP servers. Stdio servers authenticate through `env`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Auth {
    #[default]
    None,
    /// Static `Authorization: Bearer <token>` header.
    Bearer { token: String },
    /// OAuth 2.1 authorization code flow with PKCE, run in the system browser.
    /// Without a client id, mcpx registers itself dynamically (RFC 7591).
    #[serde(rename = "oauth")]
    OAuth {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client_secret: Option<String>,
        #[serde(default)]
        scopes: Vec<String>,
    },
    /// OAuth 2.1 client credentials grant (machine-to-machine).
    ClientCredentials {
        client_id: String,
        client_secret: String,
        #[serde(default)]
        scopes: Vec<String>,
    },
}

impl Auth {
    pub fn label(&self) -> &'static str {
        match self {
            Auth::None => "None",
            Auth::Bearer { .. } => "Bearer token",
            Auth::OAuth { .. } => "OAuth (browser)",
            Auth::ClientCredentials { .. } => "OAuth client credentials",
        }
    }
}

impl ServerConfig {
    pub fn new(name: impl Into<String>, transport: Transport) -> Self {
        Self {
            id: Uuid::new_v4(),
            name: name.into(),
            transport,
            auth: Auth::None,
        }
    }

    /// A one-line summary for list rows.
    pub fn summary(&self) -> String {
        match &self.transport {
            Transport::Stdio { command, args, .. } if args.is_empty() => command.clone(),
            Transport::Stdio { command, args, .. } => format!("{command} {}", join_args(args)),
            Transport::Http { url, .. } => url.clone(),
        }
    }
}

/// Quote arguments so the result splits back into the same list
/// (POSIX-shell style).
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

#[derive(Debug, Default, Serialize, Deserialize)]
struct ConfigFile {
    #[serde(default)]
    servers: Vec<ServerConfig>,
}

/// Directory layout used by mcpx.
#[derive(Debug, Clone)]
pub struct Paths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
}

impl Paths {
    pub fn platform() -> Result<Self> {
        let dirs = directories::ProjectDirs::from("dev", "mcpx", "mcpx")
            .context("could not determine a home directory")?;
        Ok(Self {
            config_dir: dirs.config_dir().to_path_buf(),
            data_dir: dirs.data_dir().to_path_buf(),
        })
    }

    pub fn servers_file(&self) -> PathBuf {
        self.config_dir.join("servers.json")
    }

    /// Where OAuth tokens for a server are kept.
    pub fn credentials_file(&self, id: Uuid) -> PathBuf {
        self.data_dir.join("credentials").join(format!("{id}.json"))
    }
}

/// The list of registered servers, backed by a JSON file.
#[derive(Debug)]
pub struct Registry {
    path: PathBuf,
    servers: Vec<ServerConfig>,
}

impl Registry {
    pub fn load(path: impl Into<PathBuf>) -> Result<Self> {
        let path = path.into();
        let servers = match std::fs::read(&path) {
            Ok(bytes) => {
                serde_json::from_slice::<ConfigFile>(&bytes)
                    .with_context(|| format!("invalid config file {}", path.display()))?
                    .servers
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        Ok(Self { path, servers })
    }

    /// An empty registry that saves to `path`.
    pub fn empty(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            servers: Vec::new(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn servers(&self) -> &[ServerConfig] {
        &self.servers
    }

    pub fn get(&self, id: Uuid) -> Option<&ServerConfig> {
        self.servers.iter().find(|s| s.id == id)
    }

    /// Insert a new server or replace the one with the same id.
    pub fn upsert(&mut self, server: ServerConfig) -> Result<()> {
        match self.servers.iter_mut().find(|s| s.id == server.id) {
            Some(existing) => *existing = server,
            None => self.servers.push(server),
        }
        self.save()
    }

    pub fn remove(&mut self, id: Uuid) -> Result<Option<ServerConfig>> {
        let Some(pos) = self.servers.iter().position(|s| s.id == id) else {
            return Ok(None);
        };
        let removed = self.servers.remove(pos);
        self.save()?;
        Ok(Some(removed))
    }

    fn save(&self) -> Result<()> {
        let file = ConfigFile {
            servers: self.servers.clone(),
        };
        write_private(&self.path, &serde_json::to_vec_pretty(&file)?)
    }
}

/// Atomically write a file readable only by the current user, since it may
/// contain tokens and secrets.
pub fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().context("path has no parent directory")?;
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let tmp = path.with_extension("json.tmp");
    {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts
            .open(&tmp)
            .with_context(|| format!("writing {}", tmp.display()))?;
        std::io::Write::write_all(&mut f, bytes)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> PathBuf {
        // Inside the build directory so tests leave nothing behind elsewhere.
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target/test-tmp")
            .join(Uuid::new_v4().to_string());
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample() -> Vec<ServerConfig> {
        let mut stdio = ServerConfig::new(
            "everything",
            Transport::Stdio {
                command: "npx".into(),
                args: vec![
                    "-y".into(),
                    "@modelcontextprotocol/server-everything".into(),
                ],
                env: BTreeMap::from([("API_KEY".into(), "k".into())]),
                cwd: None,
            },
        );
        stdio.auth = Auth::None;
        let mut http = ServerConfig::new(
            "remote",
            Transport::Http {
                url: "https://example.com/mcp".into(),
                headers: BTreeMap::from([("X-Team".into(), "a".into())]),
            },
        );
        http.auth = Auth::OAuth {
            client_id: None,
            client_secret: None,
            scopes: vec!["read".into()],
        };
        vec![stdio, http]
    }

    #[test]
    fn registry_round_trip() {
        let dir = temp_dir();
        let path = dir.join("servers.json");
        let mut reg = Registry::load(&path).unwrap();
        assert!(reg.servers().is_empty());
        for s in sample() {
            reg.upsert(s).unwrap();
        }
        let loaded = Registry::load(&path).unwrap();
        assert_eq!(loaded.servers(), reg.servers());

        // Modify
        let mut edited = loaded.servers()[1].clone();
        edited.name = "renamed".into();
        edited.auth = Auth::Bearer { token: "t".into() };
        let mut reg = loaded;
        reg.upsert(edited.clone()).unwrap();
        assert_eq!(Registry::load(&path).unwrap().get(edited.id), Some(&edited));

        // Delete
        let first = reg.servers()[0].id;
        assert!(reg.remove(first).unwrap().is_some());
        assert!(reg.remove(first).unwrap().is_none());
        assert_eq!(Registry::load(&path).unwrap().servers().len(), 1);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn json_shape_is_stable() {
        let json = r#"{"servers":[{"id":"00000000-0000-0000-0000-000000000001","name":"x",
            "transport":{"type":"http","url":"http://localhost:3000/mcp"}}]}"#;
        let file: ConfigFile = serde_json::from_str(json).unwrap();
        assert_eq!(file.servers[0].auth, Auth::None);
        let oauth = serde_json::to_value(Auth::OAuth {
            client_id: None,
            client_secret: None,
            scopes: vec![],
        })
        .unwrap();
        assert_eq!(oauth["type"], "oauth");
        let cc = serde_json::to_value(Auth::ClientCredentials {
            client_id: "a".into(),
            client_secret: "b".into(),
            scopes: vec![],
        })
        .unwrap();
        assert_eq!(cc["type"], "client_credentials");
        assert!(matches!(file.servers[0].transport, Transport::Http { .. }));
    }
}
