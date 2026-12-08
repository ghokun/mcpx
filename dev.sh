#!/usr/bin/env bash
# Run a command inside the mcpx build container.
#   ./dev.sh cargo build
#   ./dev.sh cargo run          (forwards X11/Wayland so the window can open)
set -euo pipefail
cd "$(dirname "$0")"
IMAGE=mcpx-dev
docker image inspect "$IMAGE" >/dev/null 2>&1 || docker build -t "$IMAGE" -f docker/Dockerfile.dev docker

USER_ID="$(id -u):$(id -g)"
VOLUMES=(-v mcpx-cargo-registry:/cargo/registry -v mcpx-cargo-git:/cargo/git -v mcpx-home:/home/dev)

# Docker creates new named volumes owned by root, but builds run as the
# calling user. Hand anything not owned by that user over to it (a no-op
# once the volumes are set up).
docker run --rm -u 0 "${VOLUMES[@]}" "$IMAGE" \
  find /cargo/registry /cargo/git /home/dev ! -user "$(id -u)" -exec chown "$USER_ID" {} +

args=(--rm -i
  -u "$USER_ID"
  -e HOME=/home/dev -e CARGO_HOME=/cargo
  -v "$PWD":/src -w /src
  "${VOLUMES[@]}"
  --network host)
[ -t 0 ] && args+=(-t)

# Display forwarding for `cargo run` (Linux hosts only; the container
# builds Linux binaries, so on macOS/Windows build natively instead).
if [ "$(uname -s)" != Linux ]; then
  :
elif [ -n "${WAYLAND_DISPLAY:-}" ] && [ -n "${XDG_RUNTIME_DIR:-}" ]; then
  args+=(-e WAYLAND_DISPLAY -e XDG_RUNTIME_DIR=/run/user/host
         -v "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY:/run/user/host/$WAYLAND_DISPLAY")
fi
if [ "$(uname -s)" = Linux ] && [ -n "${DISPLAY:-}" ]; then
  args+=(-e DISPLAY -v /tmp/.X11-unix:/tmp/.X11-unix:ro)
fi
if [ -e /dev/dri ]; then args+=(--device /dev/dri); fi

exec docker run "${args[@]}" "$IMAGE" "$@"
