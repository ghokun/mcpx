#!/usr/bin/env bash
# Run a command inside the mcpx build container.
#   ./dev.sh cargo build
#   ./dev.sh cargo run          (forwards X11/Wayland so the window can open)
set -euo pipefail
cd "$(dirname "$0")"
IMAGE=mcpx-dev
docker image inspect "$IMAGE" >/dev/null 2>&1 || docker build -t "$IMAGE" -f docker/Dockerfile.dev docker

args=(--rm -i
  -u "$(id -u):$(id -g)"
  -e HOME=/home/dev -e CARGO_HOME=/cargo
  -v "$PWD":/src -w /src
  -v mcpx-cargo-registry:/cargo/registry
  -v mcpx-cargo-git:/cargo/git
  -v mcpx-home:/home/dev
  --network host)
[ -t 0 ] && args+=(-t)

# Display forwarding for `cargo run`
if [ -n "${WAYLAND_DISPLAY:-}" ] && [ -n "${XDG_RUNTIME_DIR:-}" ]; then
  args+=(-e WAYLAND_DISPLAY -e XDG_RUNTIME_DIR=/run/user/host
         -v "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY:/run/user/host/$WAYLAND_DISPLAY")
fi
if [ -n "${DISPLAY:-}" ]; then
  args+=(-e DISPLAY -v /tmp/.X11-unix:/tmp/.X11-unix:ro)
fi
[ -e /dev/dri ] && args+=(--device /dev/dri)

exec docker run "${args[@]}" "$IMAGE" "$@"
