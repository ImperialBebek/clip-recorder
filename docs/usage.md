# Usage

## First start

The first time it starts, the library opens with a short welcome card: how it spots your game, what Alt+S does and that it keeps running from the tray. After you dismiss it, starting the app by hand (app menu) opens the library, or just raises it if the recorder is already running. Autostart at login (`--background`) goes straight to the tray without a window.

## Hotkey

On KDE and GNOME 48+, Alt+S is registered through the GlobalShortcuts portal and shows up in the desktop's own shortcut settings; on Hyprland, Flick binds the configured keys at runtime via Hyprland IPC if you haven't already bound `flick:save-clip` in your Hyprland config. Nothing else to do.

Elsewhere (Sway, older GNOME, ...) the recorder reads keyboards from `/dev/input`, which needs the `input` group:

```sh
sudo usermod -aG input $USER   # then log out and back in
```

Or skip both: run with `--no-hotkey` and bind `flick save` to a key in your desktop (Hyprland: `bind = ALT, S, exec, flick save`; Sway: `bindsym Mod1+s exec flick save`).

## Using it

```sh
flick
```

On KDE Plasma there is nothing to pick at all: the recorder asks KWin for the game's own window (found by its Steam, Lutris, Heroic or Wine marker), records that window while the game runs, and goes idle when it closes, so every clip is just the game, with a fresh buffer per game. Set `capture = screen` (or pass `--reselect`) to record a whole screen instead. 

Elsewhere (GNOME, Hyprland, Sway, ...) the portal is used. The first run shows the portal's screen picker, after a toast that says what it is for. Pick the monitor your games run on (windows aren't offered, since they'd vanish when a game restarts). The choice is remembered, so every later start, including autostart at login, records straight away. If a game is already running on a first run, the picker waits until it has closed instead of appearing on top of it. If you cancel, or the desktop forgets the choice, the tray icon turns into a warning and its menu offers **Choose screen…**; the library's state pill and its settings popover (**Change screen…**) do the same, as does `flick reselect` (`--reselect` at startup). 

Press **Alt+S** and the last 60 seconds land in `~/Videos/Clips/<Game>_<date>_<time>.mp4` with a toast in the corner. When a game starts and the buffer is really recording, a toast names it and reminds you to press Alt+S; if it isn't recording (no screen chosen, encoder failed), the toast says so instead (turn it off with `toast = false`); there is nothing to pick first. The game name comes from Steam (`SteamAppId`, Proton included), Lutris or Heroic; otherwise clips are named `clip_...`.

Double-click the tray icon to open the library, or to focus it if it's already open; its menu has Save clip, Open library and Quit (quitting the recorder closes the library window too). Without a tray (GNOME without the AppIndicator extension), run `flick library`.

To delete clips, click the check button in the library header, or just hold **Ctrl** and click a clip. Then click clips to pick them, **Shift**+click for a range, or drag a box over them. **Ctrl+A** selects all, **Delete** asks to delete the selection (**Delete** or **Enter** again confirms), **Esc** backs out. Deleting removes the files for good.

Clicking a clip opens the built-in player: video on top, and below it one timeline lane per track — the video filmstrip, then a waveform per audio track (game audio, mic, and any future tracks), each with its own mute and volume (0–200%, so a quiet mic can be boosted). Click or drag on a lane to seek. The transport row has previous/next clip, a volume slider, open-in-external-player, open-folder, delete (asks first) and fullscreen. Back returns to the library.

| Key | Action |
| --- | --- |
| Space, K | play/pause |
| Left, Right | −5 s / +5 s |
| Up, Down | volume ±10% |
| M | mute |
| F | fullscreen |
| PageUp, PageDown | previous / next clip |
| Delete, Enter | delete the clip (asks first) |
| Esc | leave fullscreen, cancel delete, or back to the library |

```
flick [run] [OPTIONS]   start recording (tray icon, Alt+S to save)
flick save              save a clip from the running recorder
flick pause|resume      pause or resume the buffer (pausing frees its RAM)
flick reselect          choose the screen to record again
flick status            print the recorder's state
flick library           open the clips window
flick quit              stop the running recorder

-d, --duration <SECS>     seconds kept in the buffer          [default: 60]
-f, --fps <N>             frame rate cap                      [default: 60]
-b, --bitrate <KBPS>      video bitrate, overrides the quality preset
-e, --encoder <NAME>      auto, va, vaapi, nvenc, x264        [default: auto]
-a, --audio <MODE>        auto (per-app tracks), pipewire|pulse (whole desktop, one track), none
                          [default: auto]
-m, --mic <SOURCE>        microphone, its own audio track     [default: auto]
    --mic-device <NAME>   microphone to record, from the library's list [default: system default]
-o, --output <DIR>        where clips go                      [default: ~/Videos/Clips]
-k, --hotkey <COMBO>      global save hotkey                  [default: alt+s]
    --no-hotkey           only save via `flick save` or SIGUSR1
    --headless            no tray or toasts
    --background          stay in the tray; without it the library opens (autostart uses it)
    --reselect            show the screen picker again
    --test-source         record a test pattern and tone instead of the screen
```

`pkill -USR1 flick` also saves a clip.
