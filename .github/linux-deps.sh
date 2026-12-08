#!/usr/bin/env bash
# System libraries GPUI needs to build on Debian/Ubuntu (keep in sync with
# docker/Dockerfile.dev).
set -euo pipefail
sudo apt-get update
sudo apt-get install -y --no-install-recommends \
  pkg-config clang cmake \
  libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev \
  libx11-dev libx11-xcb-dev libxcb1-dev libxcb-xkb-dev \
  libvulkan-dev libfontconfig-dev libfreetype-dev \
  libssl-dev libzstd-dev libasound2-dev
