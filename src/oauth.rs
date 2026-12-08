//! OAuth 2.1 support for HTTP servers.
//!
//! Discovery (RFC 9728 / RFC 8414), dynamic client registration (RFC 7591),
//! PKCE and token refresh are handled by rmcp's `AuthorizationManager`.
//! mcpx adds a file-backed token store and the loopback redirect used for the
//! browser-based authorization code flow (RFC 8252).

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use rmcp::transport::auth::{
    AuthError, AuthorizationManager, AuthorizationRequest, AuthorizationSession,
    ClientCredentialsConfig, CredentialStore, StoredCredentials,
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

/// How long to wait for the user to finish signing in.
const LOGIN_TIMEOUT: Duration = Duration::from_secs(300);

/// Persists one server's OAuth tokens as a JSON file readable only by the user.
#[derive(Debug, Clone)]
pub struct FileCredentialStore {
    path: PathBuf,
}

impl FileCredentialStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }
}

fn store_err(e: impl std::fmt::Display) -> AuthError {
    AuthError::CredentialStoreError(e.to_string())
}

#[async_trait::async_trait]
impl CredentialStore for FileCredentialStore {
    async fn load(&self) -> Result<Option<StoredCredentials>, AuthError> {
        match tokio::fs::read(&self.path).await {
            Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(store_err),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(store_err(e)),
        }
    }

    async fn save(&self, credentials: StoredCredentials) -> Result<(), AuthError> {
        let bytes = serde_json::to_vec_pretty(&credentials).map_err(store_err)?;
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || crate::config::write_private(&path, &bytes))
            .await
            .map_err(store_err)?
            .map_err(store_err)
    }

    async fn clear(&self) -> Result<(), AuthError> {
        match tokio::fs::remove_file(&self.path).await {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(store_err(e)),
        }
    }
}

/// Settings for the interactive (browser) flow.
#[derive(Debug, Clone, Default)]
pub struct InteractiveLogin {
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    pub scopes: Vec<String>,
}

async fn new_manager(server_url: &str, store: FileCredentialStore) -> Result<AuthorizationManager> {
    let mut manager = if is_loopback(server_url) {
        // Local development servers live on loopback addresses, which the
        // default metadata resolver refuses for discovered endpoints.
        AuthorizationManager::new_allowing_private_addresses(server_url).await
    } else {
        AuthorizationManager::new(server_url).await
    }
    .context("initializing OAuth")?;
    manager.set_credential_store(store);
    Ok(manager)
}

fn is_loopback(url: &str) -> bool {
    url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .is_some_and(|h| h == "localhost" || h == "127.0.0.1" || h == "[::1]")
}

/// Return an authorized manager using stored tokens, or run the browser flow.
/// `open_browser` is called with the authorization URL.
pub async fn authorize_interactive(
    server_url: &str,
    store: FileCredentialStore,
    login: InteractiveLogin,
    open_browser: impl FnOnce(&str),
) -> Result<AuthorizationManager> {
    let mut manager = new_manager(server_url, store).await?;
    if manager.initialize_from_store().await.unwrap_or(false) {
        // Stored tokens are usable (refreshed transparently when expired).
        if manager.get_access_token().await.is_ok() {
            return Ok(manager);
        }
    }

    let resolution = manager
        .resolve_metadata()
        .await
        .context("server does not advertise OAuth metadata")?;
    manager.set_metadata(resolution.metadata);

    // Loopback redirect on an ephemeral port.
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let redirect_uri = format!(
        "http://127.0.0.1:{}/callback",
        listener.local_addr()?.port()
    );

    let mut request = AuthorizationRequest::new(redirect_uri.clone()).with_client_name("mcpx");
    if !login.scopes.is_empty() {
        request = request.with_scopes(login.scopes.iter().map(String::as_str));
    }
    if let Some(id) = login.client_id.filter(|s| !s.is_empty()) {
        request = request.with_preregistered_client(id);
        if let Some(secret) = login.client_secret.filter(|s| !s.is_empty()) {
            request = request.with_client_secret(secret);
        }
    }

    let session = AuthorizationSession::new(manager, request)
        .await
        .map_err(|(_, e)| anyhow!(e))
        .context("starting authorization")?;

    open_browser(session.get_authorization_url());

    let callback_url = tokio::time::timeout(LOGIN_TIMEOUT, wait_for_callback(&listener))
        .await
        .map_err(|_| anyhow!("timed out waiting for the browser sign-in"))??;
    session
        .handle_callback_url(&callback_url)
        .await
        .context("exchanging authorization code")?;
    Ok(session.auth_manager)
}

/// Machine-to-machine client credentials grant.
pub async fn authorize_client_credentials(
    server_url: &str,
    store: FileCredentialStore,
    client_id: String,
    client_secret: String,
    scopes: Vec<String>,
) -> Result<AuthorizationManager> {
    let mut manager = new_manager(server_url, store).await?;
    let resolution = manager
        .resolve_metadata()
        .await
        .context("server does not advertise OAuth metadata")?;
    manager.set_metadata(resolution.metadata);
    let config = ClientCredentialsConfig::ClientSecret {
        client_id,
        client_secret,
        scopes,
        resource: Some(server_url.to_string()),
    };
    manager.validate_client_credentials_metadata(&config)?;
    manager.configure_client_credentials(&config)?;
    manager
        .exchange_client_credentials(&config)
        .await
        .context("client credentials exchange failed")?;
    Ok(manager)
}

/// Accept connections on the loopback listener until one carries the OAuth
/// redirect; returns the full redirect URL.
async fn wait_for_callback(listener: &TcpListener) -> Result<String> {
    loop {
        let (mut stream, _) = listener.accept().await?;
        let (reader, mut writer) = stream.split();
        let mut line = String::new();
        BufReader::new(reader).read_line(&mut line).await?;
        // "GET /callback?code=...&state=... HTTP/1.1"
        let target = line
            .split_whitespace()
            .nth(1)
            .unwrap_or_default()
            .to_string();
        if !target.starts_with("/callback") {
            writer
                .write_all(
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await
                .ok();
            continue;
        }
        let url = format!("http://127.0.0.1{target}");
        let parsed = url::Url::parse(&url)?;
        let error = parsed
            .query_pairs()
            .find(|(k, _)| k == "error")
            .map(|(_, v)| v.into_owned());
        let body = match &error {
            None => "Signed in. You can close this tab and return to mcpx.".to_string(),
            Some(e) => format!("Sign-in failed: {}", html_escape(e)),
        };
        let page = format!(
            "<!doctype html><meta charset=utf-8><title>mcpx</title>\
             <body style=\"font-family:system-ui;padding:2em\"><p>{body}</p></body>"
        );
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{page}",
            page.len()
        );
        writer.write_all(response.as_bytes()).await.ok();
        if let Some(e) = error {
            bail!("authorization server returned an error: {e}");
        }
        return Ok(url);
    }
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn callback_listener_extracts_redirect() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let client = tokio::spawn(async move {
            // A stray request first (browsers often ask for /favicon.ico).
            for path in ["/favicon.ico", "/callback?code=abc&state=xyz"] {
                let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
                    .await
                    .unwrap();
                s.write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes())
                    .await
                    .unwrap();
                let mut buf = Vec::new();
                tokio::io::AsyncReadExt::read_to_end(&mut s, &mut buf)
                    .await
                    .unwrap();
            }
        });
        let url = wait_for_callback(&listener).await.unwrap();
        client.await.unwrap();
        assert_eq!(url, "http://127.0.0.1/callback?code=abc&state=xyz");
    }

    #[tokio::test]
    async fn file_store_round_trip() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target/test-tmp")
            .join(uuid::Uuid::new_v4().to_string())
            .join("cred.json");
        let store = FileCredentialStore::new(path.clone());
        assert!(store.load().await.unwrap().is_none());
        store
            .save(StoredCredentials::new(
                "cid".into(),
                None,
                vec!["a".into()],
                Some(1),
            ))
            .await
            .unwrap();
        let loaded = store.load().await.unwrap().unwrap();
        assert_eq!(loaded.client_id, "cid");
        store.clear().await.unwrap();
        assert!(store.load().await.unwrap().is_none());
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}
