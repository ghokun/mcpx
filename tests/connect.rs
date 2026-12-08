//! End-to-end: register the demo server and list its tools through mcpx's
//! connection layer, the same way the UI does.

use std::collections::BTreeMap;
use std::path::PathBuf;

use mcpx::config::{Paths, ServerConfig, Transport};
use mcpx::{mcp, runtime};

fn demo_server() -> PathBuf {
    // `cargo test` builds examples into target/<profile>/examples; the test
    // binary lives somewhere below target/<profile>.
    let name = format!("demo_server{}", std::env::consts::EXE_SUFFIX);
    let exe = std::env::current_exe().unwrap();
    exe.ancestors()
        .map(|dir| dir.join("examples").join(&name))
        .find(|p| p.exists())
        .unwrap_or_else(|| panic!("demo_server example not found above {}", exe.display()))
}

fn paths() -> Paths {
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("mcpx-test");
    Paths {
        config_dir: base.join("config"),
        data_dir: base.join("data"),
    }
}

fn stdio(env: BTreeMap<String, String>) -> ServerConfig {
    ServerConfig::new(
        "demo",
        Transport::Stdio {
            command: demo_server().display().to_string(),
            args: vec![],
            env,
            cwd: None,
        },
    )
}

#[test]
fn lists_tools_over_stdio() {
    let server = stdio(BTreeMap::new());
    let paths = paths();
    // Same path the UI takes: run on the shared runtime, await from elsewhere.
    let (details, mut names) = block_on_foreign_thread(runtime::run(async move {
        let conn = mcp::connect(&server, &paths, |_| {}).await?;
        assert!(conn.supports_tools());
        let tools = conn.list_tools().await?;
        let names: Vec<String> = tools.iter().map(|t| t.name.to_string()).collect();
        let add = tools.iter().find(|t| t.name == "add").unwrap();
        assert_eq!(add.description.as_deref(), Some("Add two numbers"));
        assert!(
            add.input_schema
                .get("properties")
                .unwrap()
                .get("a")
                .is_some()
        );
        let details = conn.details.clone();
        conn.close().await;
        Ok((details, names))
    }))
    .unwrap();
    names.sort();
    assert_eq!(names, ["add", "echo"]);
    assert_eq!(details.name.as_deref(), Some("mcpx-demo"));
    assert_eq!(
        details.instructions.as_deref(),
        Some("Demo server bundled with mcpx.")
    );
}

#[test]
fn failing_server_reports_stderr() {
    let server = stdio(BTreeMap::from([("DEMO_FAIL".into(), "1".into())]));
    let paths = paths();
    let err = block_on_foreign_thread(runtime::run(async move {
        mcp::connect(&server, &paths, |_| {}).await.map(|_| ())
    }))
    .unwrap_err();
    let msg = format!("{err:#}");
    assert!(
        msg.contains("DEMO_FAIL"),
        "stderr missing from error: {msg}"
    );
}

/// Await a future on a thread with no tokio context, like GPUI's executor.
fn block_on_foreign_thread<F>(fut: F) -> F::Output
where
    F: std::future::Future + Send,
    F::Output: Send,
{
    std::thread::scope(|s| {
        s.spawn(|| {
            let rt = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap();
            // A runtime without I/O or timers: only the oneshot is awaited here.
            rt.block_on(fut)
        })
        .join()
        .unwrap()
    })
}
