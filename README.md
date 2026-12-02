# clip-recorder

Lightweight game clip recorder for Linux, written in Rust. It keeps the last 30 to 120 seconds of your screen and audio in RAM as already-encoded video, and saves them to an MP4 when you press **Alt+S**. Nothing touches the disk until you save, and saving never re-encodes.

<!-- TODO(screenshots): add a library screenshot and a short demo GIF here, e.g.
![library](docs/img/library.png) -->

- **Wayland and X11.** Capture goes through the xdg-desktop-portal ScreenCast API and PipeWire. On KDE Plasma it records the game's own window.
- **Hardware encoding.** VA-API (Intel/AMD) or NVENC (NVIDIA), AV1 where the GPU supports it, H.264 otherwise, x264 as a last resort.
- **Per-app audio tracks.** Game, Voice chat (Discord and friends), Other apps, and your microphone, each as its own MP4 track.
- **Small.** Tray icon, a clips library with a built-in player and trimming, a toast after each save. About 90 MB of RAM for a 60 s buffer at 12 Mbit/s.

## Requirements and status

- Linux on **x86_64** only. Windows and macOS are not supported.
- PipeWire, `xdg-desktop-portal` with a backend for your desktop, and GStreamer 1.20+ with the plugins listed in [Installing](docs/installing.md#dependencies).
- **Tested on:** KDE Plasma on Arch-based distros (CachyOS) with an AMD GPU. Other setups (GNOME, Hyprland, Sway, NVIDIA, Intel, Debian/Ubuntu/Fedora) should work but have had far less testing. If something breaks, please [open an issue](https://github.com/ImperialBebek/clip-recorder/issues/new/choose) with your distro, desktop and GPU.

<!-- TODO(maintainer): confirm the "Tested on" line matches the setups you have actually run. -->

## Install

Download `clip-recorder-x86_64-linux.tar.gz` (or the AppImage) from the [latest release](https://github.com/ImperialBebek/clip-recorder/releases/latest):

```sh
tar -xzf clip-recorder-x86_64-linux.tar.gz
./clip-recorder/install.sh        # ~/.local/bin, app menu entry, autostart
clip-recorder
```

The binary uses your system GStreamer, so install its runtime plugins first (Arch: `gstreamer gst-plugins-base gst-plugins-good gst-plugins-bad gst-plugin-pipewire`). `install.sh` warns about missing pieces. Full per-distro package lists, AppImage notes and building from source: [docs/installing.md](docs/installing.md).

**Heads-up, the two first-run snags:**
- **Hotkey on Sway or GNOME older than 48:** Alt+S needs the `input` group (`sudo usermod -aG input $USER`, then log out and in), or bind `clip-recorder save` in your desktop. KDE, GNOME 48+ and Hyprland need nothing.
- **Tray on GNOME:** needs the AppIndicator extension. Without it, use `clip-recorder library`.

## Use

Start `clip-recorder`, play, press **Alt+S**. The last minute is saved to `~/Videos/Clips/<Game>_<date>_<time>.mp4`. On the first run outside KDE, pick the monitor your games run on in the portal's picker; it is remembered after that.

Open the library from the tray icon or app menu to watch, trim, rename and delete clips, and to change quality, duration, audio tracks and microphone.

More: [usage and shortcuts](docs/usage.md) · [configuration](docs/configuration.md) · [how it works](docs/how-it-works.md) · [troubleshooting](docs/troubleshooting.md)

## Privacy

Everything stays on your machine. The only network access is an optional once-a-day check for a new release (one anonymous request to `api.github.com`; it sends nothing about you or your clips). Turn it off with `check_updates = false` in `~/.config/clip-recorder/config`.

## Contributing

Bug reports and PRs are welcome; see [CONTRIBUTING.md](CONTRIBUTING.md).

## License

[MIT](LICENSE). The bundled Geist fonts are under the SIL OFL (`assets/fonts`).
