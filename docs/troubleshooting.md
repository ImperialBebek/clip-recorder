# Troubleshooting


- `ScreenCast portal not available`: install the portal backend for your desktop and make sure `xdg-desktop-portal` is running in your session.
- `encoder va: ...` then falls back to x264: check `gst-inspect-1.0 vah264enc` or `vaav1enc` (Intel/AMD) or `gst-inspect-1.0 nvh264enc` (NVIDIA). Run with `GST_DEBUG=3` for details.
- No audio: per-app capture needs PipeWire's `pw-dump` tool; without it the recorder falls back to the desktop mix. `--audio pulse` records the default output through pipewire-pulse as one track.
- No microphone track: `flick status | grep mic` shows what was picked up; try `--mic pulse`, or `--mic none` to silence the "microphone unavailable" warning.
- Alt+S does nothing: `flick status | grep hotkey_backend` says which path is in use. `none` means neither the portal, Hyprland IPC, nor `/dev/input` was available; see [Hotkey](usage.md#hotkey).
- No tray icon on GNOME: install the AppIndicator extension, or use `flick library`.
