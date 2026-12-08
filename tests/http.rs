//! End-to-end over Streamable HTTP: the demo handler behind a server that
//! requires a bearer token and a custom header.

mod common;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::Request;
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::Response;
use mcpx::config::{Auth, Paths, ServerConfig, Transport};
use mcpx::{mcp, runtime};
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};

const TOKEN: &str = "s3cret";

async fn require_auth(req: Request, next: Next) -> Result<Response, StatusCode> {
    let headers = req.headers();
    let bearer_ok = headers.get("authorization").and_then(|v| v.to_str().ok())
        == Some(&format!("Bearer {TOKEN}"));
    let team_ok = headers.get("x-team").and_then(|v| v.to_str().ok()) == Some("mcpx");
    match (bearer_ok, team_ok) {
        (true, true) => Ok(next.run(req).await),
        (true, false) => Err(StatusCode::FORBIDDEN),
        _ => Err(StatusCode::UNAUTHORIZED),
    }
}

/// Start the server on the shared runtime; returns its MCP endpoint URL.
fn start_server() -> String {
    let listener = runtime::runtime()
        .block_on(tokio::net::TcpListener::bind(("127.0.0.1", 0)))
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    runtime::runtime().spawn(async move {
        let service = StreamableHttpService::new(
            || Ok(common::demo::Demo::new()),
            Arc::new(LocalSessionManager::default()),
            StreamableHttpServerConfig::default(),
        );
        let app = axum::Router::new()
            .nest_service("/mcp", service)
            .layer(middleware::from_fn(require_auth));
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://127.0.0.1:{port}/mcp")
}

fn paths() -> Paths {
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("mcpx-http-test");
    Paths {
        config_dir: base.join("config"),
        data_dir: base.join("data"),
    }
}

fn server(url: &str, auth: Auth, team: Option<&str>) -> ServerConfig {
    let mut headers = BTreeMap::new();
    if let Some(team) = team {
        headers.insert("X-Team".to_string(), team.to_string());
    }
    let mut s = ServerConfig::new(
        "http-demo",
        Transport::Http {
            url: url.to_string(),
            headers,
        },
    );
    s.auth = auth;
    s
}

/// Connect and list tool names, the way the UI does.
fn list(server: ServerConfig) -> anyhow::Result<Vec<String>> {
    let paths = paths();
    let fut = runtime::run(async move {
        let conn = mcp::connect(&server, &paths, |_| {}).await?;
        let mut names: Vec<String> = conn
            .list_tools()
            .await?
            .iter()
            .map(|t| t.name.to_string())
            .collect();
        names.sort();
        conn.close().await;
        Ok(names)
    });
    std::thread::scope(|s| {
        s.spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap()
                .block_on(fut)
        })
        .join()
        .unwrap()
    })
}

#[test]
fn http_auth_modes() {
    let url = start_server();
    let bearer = |t: &str| Auth::Bearer {
        token: t.to_string(),
    };

    // Bearer token + custom header: works.
    assert_eq!(
        list(server(&url, bearer(TOKEN), Some("mcpx"))).unwrap(),
        ["add", "echo"]
    );
    // A pasted "Bearer " prefix is tolerated.
    assert_eq!(
        list(server(
            &url,
            bearer(&format!("Bearer {TOKEN}")),
            Some("mcpx")
        ))
        .unwrap(),
        ["add", "echo"]
    );
    // No auth, wrong token, or missing header: rejected.
    assert!(list(server(&url, Auth::None, Some("mcpx"))).is_err());
    assert!(list(server(&url, bearer("wrong"), Some("mcpx"))).is_err());
    assert!(list(server(&url, bearer(TOKEN), None)).is_err());
}
