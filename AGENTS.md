# Agent notes

## Verify
- `cargo build`, `cargo test`, `cargo clippy` (two pre-existing warnings: `clips.rs` sort_by, `ui.rs` type_complexity).
- Player tests that need real clips are `#[ignore]`: `cargo test --release player -- --ignored --nocapture --test-threads=1` (expects `/tmp/clip-play/test.mp4` with Game+Mic tracks and `/tmp/clip-play/real.mp4`).
- Release builds take ~3 min (LTO).

## Running a test recorder without touching the user's
- Isolate with `XDG_RUNTIME_DIR=/tmp/clip-rt XDG_CONFIG_HOME=/tmp/clip-cfg --output /tmp/clip-test`. Symlink `pipewire-0` and `pipewire-0-manager` from the real runtime dir into `/tmp/clip-rt`, or pipewiresrc can't connect.
- `--test-source` maps `audio`/`mic = auto` to test tones; set `mic = pipewire` to record a real mic.
- The library is single-instance via the abstract socket `clip-recorder-library-<uid>`; XDG_RUNTIME_DIR does not isolate it.

## Installing on the dev machine
- Replace the binary atomically (`cp` to `~/.local/bin/.clip-recorder.new`, then `mv`) so a running recorder doesn't block it.
- Start the recorder via `kioclient exec ~/.config/autostart/clip-recorder.desktop`; launched from a shell, the GlobalShortcuts portal has no app id and Alt+S won't register.
- `pkill -f "clip-recorder ..."` also matches your own shell; kill by exact PID instead. A recorder started from the app menu runs as plain `clip-recorder` (no args).

## Gotchas
- The AMD VA driver returns garbage alpha for `vapostproc ! RGBA`; the player uses RGBx and forces alpha to 255.
- winit's Wayland `focus_window()` is a no-op; focusing goes through xdg-activation (`src/platform/linux/activate.rs`), bound at protocol version 1 only.
- Compositor move/resize (`drag_window`/`drag_resize_window`) swallows the button release; `compositor_drag` in `ui.rs` sends a synthetic release.

## User preference
- After every change, rebuild the release binary, install it (atomic replace above), and launch it for the user to test: restart the recorder via `kioclient exec ~/.config/autostart/clip-recorder.desktop` and open the library via `kioclient exec ~/.local/share/applications/clip-recorder.desktop`. Check running PIDs first and stop old ones by exact PID.
