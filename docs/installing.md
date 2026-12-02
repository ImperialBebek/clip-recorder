# Installing

## Prebuilt binary

Download `clip-recorder-x86_64-linux.tar.gz` from the [latest release](https://github.com/ImperialBebek/clip-recorder/releases/latest), then:

```sh
tar -xzf clip-recorder-x86_64-linux.tar.gz
./clip-recorder/install.sh        # ~/.local/bin, app menu entry, autostart
clip-recorder
```

The binary links the system GStreamer, so the runtime plugins below are still needed (not the `-dev` packages); `install.sh` warns when one is missing. `./install.sh uninstall` removes it again and keeps your clips and settings.

Or run the **AppImage** instead — same binary, single file:

```sh
chmod +x clip-recorder-x86_64.AppImage
./clip-recorder-x86_64.AppImage
```

It still needs the same system GStreamer plugins as the tarball. It updates itself in place (`clip-recorder update` replaces the file), but does not add an app-menu or autostart entry — use `install.sh` above if you want it to start with your session.

## Updates

The recorder checks for a new release once a day. When there is one, the tray menu shows **Update to vX.Y.Z**; or run `clip-recorder update` (`--check` only reports). It downloads the release, verifies its checksum, replaces the binary and restarts the recorder. The check is one anonymous HTTPS request to `api.github.com` (nothing about you or your clips is sent). Turn it off with `check_updates = false`. If you hit GitHub's rate limit, set `CLIP_RECORDER_GITHUB_TOKEN`; no other token or `gh` login is ever read.

## Dependencies

Arch / CachyOS / EndeavourOS:

```sh
sudo pacman -S --needed rust gstreamer gst-plugins-base gst-plugins-good gst-plugins-bad gst-plugin-pipewire xdg-desktop-portal fontconfig libxkbcommon
# Intel/AMD hardware encoding is in gst-plugins-bad (va). NVIDIA: gst-plugins-bad (nvcodec) + nvidia-utils.
# Optional software fallback: gst-plugins-ugly. Optional AAC audio: gst-libav.
```

Fedora:

```sh
sudo dnf install rust cargo gstreamer1-devel gstreamer1-plugins-base-devel gstreamer1-plugins-good gstreamer1-plugins-bad-free gstreamer1-plugins-bad-free-extras pipewire-gstreamer fontconfig-devel libxkbcommon-devel
# AAC + x264 come from RPM Fusion (gstreamer1-plugins-ugly, gstreamer1-libav).
```

Ubuntu / Debian:

```sh
sudo apt install cargo libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev gstreamer1.0-plugins-good \
  gstreamer1.0-plugins-bad gstreamer1.0-pipewire gstreamer1.0-vaapi gstreamer1.0-plugins-ugly gstreamer1.0-libav \
  libfontconfig1-dev libxkbcommon-dev
```

You also need a portal backend for your desktop (`xdg-desktop-portal-gnome`, `-kde`, `-hyprland`, `-wlr`, ...), which most desktops ship already.

## Build

```sh
cargo build --release
install -Dm755 target/release/clip-recorder ~/.local/bin/clip-recorder
install -Dm644 assets/clip-recorder.desktop ~/.local/share/applications/clip-recorder.desktop
# start it with your session:
sed 's|^Exec=.*|Exec=clip-recorder --background|' assets/clip-recorder.desktop > ~/.config/autostart/clip-recorder.desktop
```
