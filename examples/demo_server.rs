//! A tiny MCP server over stdio, for trying out mcpx and for its tests.
//!
//!     cargo build --example demo_server
//!     # then add a stdio server in mcpx with command: target/debug/examples/demo_server

#[path = "../tests/common/demo.rs"]
mod demo;

use rmcp::ServiceExt;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    if std::env::var("DEMO_FAIL").is_ok() {
        eprintln!("demo server: refusing to start because DEMO_FAIL is set");
        std::process::exit(2);
    }
    eprintln!("demo server: starting");
    let service = demo::Demo::new().serve(rmcp::transport::stdio()).await?;
    service.waiting().await?;
    Ok(())
}
