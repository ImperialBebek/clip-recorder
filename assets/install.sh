#!/bin/sh
# Installs Flick for the current user (no root needed).
#   ./install.sh            install or update
#   ./install.sh uninstall  remove it (clips and settings are kept)
set -eu

here=$(cd "$(dirname "$0")" && pwd)
bin="${XDG_BIN_HOME:-$HOME/.local/bin}"
apps="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
autostart="${XDG_CONFIG_HOME:-$HOME/.config}/autostart"

# Clean up the old name (this app was called clip-recorder before Flick).
if [ -e "$bin/clip-recorder" ] || [ -e "$apps/clip-recorder.desktop" ]; then
    "$bin/clip-recorder" quit 2>/dev/null || true
    rm -f "$bin/clip-recorder" "$apps/clip-recorder.desktop" "$autostart/clip-recorder.desktop"
    systemctl --user disable --now clip-recorder.service 2>/dev/null || true
    echo "Replaced the old clip-recorder install. Your settings move to ~/.config/flick on first run."
fi

if [ "${1:-}" = "uninstall" ]; then
    "$bin/flick" quit 2>/dev/null || true
    rm -f "$bin/flick" "$apps/flick.desktop" "$autostart/flick.desktop"
    echo "Removed. Clips in ~/Videos/Clips and ~/.config/flick are untouched."
    exit 0
fi

"$bin/flick" quit 2>/dev/null || true
install -Dm755 "$here/flick" "$bin/flick"
# The menu entry opens the library; the autostart entry stays in the tray.
mkdir -p "$apps" "$autostart"
sed "s|^Exec=.*|Exec=$bin/flick|" "$here/flick.desktop" > "$apps/flick.desktop"
sed "s|^Exec=.*|Exec=$bin/flick --background|" "$here/flick.desktop" > "$autostart/flick.desktop"

missing=""
if ! command -v gst-inspect-1.0 >/dev/null 2>&1; then
    missing="GStreamer (gstreamer, gst-plugins-base, gst-plugins-good, gst-plugins-bad, the PipeWire plugin)"
else
    for el in pipewiresrc mp4mux h264parse; do
        gst-inspect-1.0 "$el" >/dev/null 2>&1 || missing="$missing $el"
    done
fi
if [ -n "$missing" ]; then
    echo "warning: missing GStreamer pieces: $missing"
    echo "  Arch:   sudo pacman -S gstreamer gst-plugins-base gst-plugins-good gst-plugins-bad gst-plugin-pipewire gst-libav"
    echo "  Fedora: sudo dnf install gstreamer1-plugins-base gstreamer1-plugins-good gstreamer1-plugins-bad-free pipewire-gstreamer"
    echo "  Ubuntu: sudo apt install gstreamer1.0-plugins-base gstreamer1.0-plugins-good gstreamer1.0-plugins-bad gstreamer1.0-pipewire gstreamer1.0-libav"
fi

echo "Installed to $bin/flick. It starts with your session; start it now from the app menu or run: flick"
case ":$PATH:" in
    *":$bin:"*) ;;
    *) echo "note: $bin is not on your PATH" ;;
esac
