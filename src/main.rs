// Release builds on Windows are GUI apps: no console window next to mcpx.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use gpui_kit::*;
use mcpx::{config, runtime, ui};

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "mcpx=info,rmcp=warn".into()),
        )
        .init();

    #[cfg(target_os = "macos")]
    import_login_shell_path();

    let paths = config::Paths::platform()?;
    // Start the I/O runtime before the UI so the first connect is instant.
    runtime::runtime();

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let options = WindowOptions {
                titlebar: Some(TitlebarOptions {
                    title: Some("mcpx".into()),
                    ..Default::default()
                }),
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1100.), px(720.)),
                    cx,
                ))),
                app_id: Some("mcpx".into()),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, move |window, cx| {
                cx.new(|cx| ui::McpxApp::new(paths, window, cx))
            })
            .detach_and_log_err(cx);
        });
    Ok(())
}

/// Apps started from Finder/Dock get a minimal PATH, so Homebrew/nvm tools
/// such as `npx` would not be found. Adopt the login shell's PATH instead.
/// Runs before any other thread is started.
#[cfg(target_os = "macos")]
fn import_login_shell_path() {
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
    let Ok(out) = std::process::Command::new(shell)
        .args(["-l", "-c", "printf %s \"$PATH\""])
        .stdin(std::process::Stdio::null())
        .output()
    else {
        return;
    };
    let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if out.status.success() && !path.is_empty() {
        // SAFETY: called at the top of `main`, before any threads exist.
        unsafe { std::env::set_var("PATH", path) };
    }
}
