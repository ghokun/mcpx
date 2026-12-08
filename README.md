# mcpx

A cross-platform desktop explorer for [Model Context Protocol](https://modelcontextprotocol.io)
servers, built with [GPUI](https://gpui.rs) (via [gpui-kit](https://gpui-kit.com)) and the
official Rust MCP SDK ([rmcp](https://crates.io/crates/rmcp)).

## Features

- Register, edit and delete any number of MCP servers
- Transports: **stdio** (local process) and **Streamable HTTP**
- Connect, inspect server info/instructions, list and refresh tools, filter them,
  and expand a tool to see its input schema
- Authentication
  - stdio: environment variables (API keys etc.)
  - HTTP: custom headers, static bearer token,
    **OAuth 2.1** in the system browser (discovery, dynamic client registration or a
    pre-registered client, PKCE, token refresh), and **OAuth client credentials**
- Follows the system light/dark appearance and uses the native window title bar

Legacy HTTP+SSE servers (pre-2025-03 spec) are not supported.

OAuth sign-in redirects to `http://127.0.0.1:<random port>/callback`. Dynamic registration
handles this automatically; a pre-registered client must allow loopback redirects on any
port (RFC 8252), or sign-in will be rejected by the authorization server.

On Windows, commands such as `npx` are resolved through `PATH`/`PATHEXT` (so `npx.cmd`
works). On macOS, mcpx adopts your login shell's `PATH` so Homebrew/nvm tools are found
when launched from Finder.

## Where data lives

| | Linux | macOS | Windows |
|---|---|---|---|
| Servers | `~/.config/mcpx/servers.json` | `~/Library/Application Support/dev.mcpx.mcpx/servers.json` | `%APPDATA%\mcpx\mcpx\config\servers.json` |
| OAuth tokens | `~/.local/share/mcpx/credentials/` | same folder as servers | `%APPDATA%\mcpx\mcpx\data\credentials\` |

Files are written with owner-only permissions on Unix. Secrets (bearer tokens, client
secrets, OAuth tokens) are stored in these files in plain text, not in the OS keychain yet.

## Building

No toolchain is needed on the host: everything builds in Docker.

```sh
./dev.sh cargo build            # build
./dev.sh cargo test             # unit + end-to-end tests (stdio and HTTP, via the demo server)
./dev.sh cargo clippy --all-targets
./dev.sh cargo run              # opens the window (X11/Wayland is forwarded)
```

The container produces **Linux** binaries. On macOS or Windows, `./dev.sh cargo test` still
works for checking the code, but to get a native app build directly on that machine:
`cargo build --release` (macOS needs the Xcode command line tools for GPUI's Metal shaders).

`dev.sh` builds the `mcpx-dev` image from `docker/Dockerfile.dev` on first use and keeps the
cargo registry in Docker volumes (`mcpx-cargo-*`). With a local Rust toolchain, plain
`cargo build` works as well (Linux needs the libraries listed in the Dockerfile).

## Releases

Download builds from the [Releases page](https://github.com/ghokun/mcpx/releases):

| Platform | Archive |
|---|---|
| macOS (Apple Silicon + Intel) | `mcpx-<version>-macos-universal.zip` (contains `mcpx.app`) |
| Linux x86_64 / aarch64 | `mcpx-<version>-linux-<arch>.tar.gz` (glibc 2.35+) |
| Windows x86_64 / ARM64 | `mcpx-<version>-windows-<arch>.zip` |

The macOS app is only ad-hoc signed (not notarized) for now. After unzipping, clear the
download quarantine once: `xattr -dr com.apple.quarantine mcpx.app`.

To cut a release, bump `version` in `Cargo.toml`, commit, then tag and push:

```sh
git tag v0.1.0 && git push origin v0.1.0
```

`.github/workflows/release.yml` checks that the tag matches `Cargo.toml`, builds all targets,
and publishes the release with `SHA256SUMS.txt`. Running that workflow manually (Actions →
Release → Run workflow) builds the same archives without publishing anything.

### Demo server

`examples/demo_server.rs` is a minimal stdio MCP server with two tools. Build it with
`./dev.sh cargo build --example demo_server` and add a stdio server in mcpx whose command
is the absolute path of `target/debug/examples/demo_server`.

## Layout

- `src/config.rs` – server registry and on-disk format
- `src/mcp.rs` – connecting (stdio / HTTP + auth) and listing tools
- `src/oauth.rs` – token store and the browser loopback flow
- `src/runtime.rs` – the tokio runtime that rmcp runs on, bridged to GPUI's executor
- `src/ui/` – the window (`app.rs`) and the add/edit form (`form.rs`)
