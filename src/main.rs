use gpui_kit::*;
use mcpx::{config, runtime, ui};

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "mcpx=info,rmcp=warn".into()),
        )
        .init();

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
