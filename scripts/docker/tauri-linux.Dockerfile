FROM ubuntu:24.04

ENV DEBIAN_FRONTEND=noninteractive

# Tauri 2.13 / wry 0.58 Linux build dependencies.  xvfb/xauth/dbus-x11/xdotool
# are included so the packaged desktop shell can be smoke-tested in CI or on a
# headless build host; they are not runtime dependencies of the package binary.
RUN apt-get update \
 && apt-get install -y --no-install-recommends \
    build-essential \
    ca-certificates \
    curl \
    file \
    pkg-config \
    libwebkit2gtk-4.1-dev \
    libjavascriptcoregtk-4.1-dev \
    libgtk-3-dev \
    libsoup-3.0-dev \
    libglib2.0-dev \
    librsvg2-dev \
    libayatana-appindicator3-dev \
    libxdo-dev \
    libssl-dev \
    patchelf \
    xvfb \
    xauth \
    dbus-x11 \
    xdotool \
 && rm -rf /var/lib/apt/lists/*
