# Configuration

## Settings

The library's popover sets Quality (Light/High/Max), Duration (30/60/120 s), the App audio tracks (Game / Voice chat / Other apps) and the Microphone (Off / System default / a specific device); the encoder is picked automatically, with an AV1 / H.264 switch when the GPU supports AV1, and so is the folder. Both live in `~/.config/clip-recorder/config`, which the running recorder applies at once: buffer length on the next keyframe, encoder, quality, frame rate and audio by restarting the encoder (the buffer starts over). Command-line options override the file for that run. The file is plain `key = value`:

```
duration = 60
fps = 60
quality = high            # light 8 Mb/s, high 12 Mb/s, max 20 Mb/s
encoder = auto
codec = auto              # auto = AV1 when the GPU can encode it (bitrate 60% of the preset), h264 = always H.264
audio = auto            # auto: per-app tracks; pipewire/pulse: whole desktop, one track; none
track_game = true       # Game track: only the game's audio
track_voice = true      # Voice track: Discord, TeamSpeak, Mumble, Zoom, …
track_other = false     # Other track: browser, music, everything else
mic = auto              # your microphone, saved as its own audio track
mic_device =            # empty: system default; else a source name from the library's Microphone list or `pactl list short sources`
capture = auto            # auto: the game's window on KDE, else a portal screen (read at startup); screen: always a screen
output = ~/Videos/Clips
hotkey = alt+s            # read at startup
pause_without_game = false
toast = true
sound = true              # short "blip" when a clip is saved
check_updates = true      # daily release check
```

The frame rate cap also holds when the source delivers a variable rate, as KDE's game-window capture does on high-refresh monitors — a 180 Hz stream is still recorded at 60 fps. RAM use is roughly `bitrate × duration`: 12 Mbit/s for 60 s is about 90 MB. "Pause when no game is running" (portal capture only; the KDE window capture always idles between games) stops the encoder and frees the buffer while no Steam, Lutris, Heroic, Wine or gamescope game is running.

## Fonts

The UI uses Geist for headings and body text and Geist Mono for numbers, keys and paths. Both are OFL and bundled into the binary from `assets/fonts`, so nothing needs to be installed.

## Run as a systemd service

Instead of autostart, `~/.config/systemd/user/clip-recorder.service`:

```ini
[Unit]
Description=clip-recorder
PartOf=graphical-session.target
After=graphical-session.target

[Service]
ExecStart=%h/.local/bin/clip-recorder --background
Restart=on-failure

[Install]
WantedBy=graphical-session.target
```

```sh
systemctl --user enable --now clip-recorder
```
