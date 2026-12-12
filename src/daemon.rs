//! The recorder process: capture pipelines, rolling buffer, hotkey, tray and
//! control socket. Windows are separate short-lived processes (see `ui`).

use std::future::Future;
use std::io::Write;
use std::os::fd::AsRawFd;
use std::pin::Pin;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use gstreamer as gst;
use gstreamer::prelude::*;
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::mpsc;

use crate::capture::{AudioSource, BusEvent, Recorder, Settings, VideoSource};
use crate::config::{self, Capture, CodecSetting, Config};
use crate::encoder::{candidates, Codec, Encoder};
use crate::platform::{self, hotkey, hyprland, ipc, kwin, portal, shortcuts, tray};
use crate::ring::Ring;
use crate::{clips, save, sysinfo};

pub struct Flags {
    /// Explicit `--bitrate`, overriding the quality preset.
    pub kbps: Option<u32>,
    pub hotkey: bool,
    pub reselect: bool,
    /// Autostart: stay in the tray instead of opening the library.
    pub background: bool,
    pub test_source: bool,
    /// Tray and save toast. Off with `--headless`.
    pub ui: bool,
}

fn secs(s: u32) -> gst::ClockTime {
    gst::ClockTime::from_seconds(s.into())
}

/// `alt+s` -> `Alt+S`.
pub fn pretty_combo(combo: &str) -> String {
    combo
        .split('+')
        .map(|p| {
            let p = p.trim();
            let mut c = p.chars();
            match c.next() {
                Some(f) if p.len() == 1 => f.to_uppercase().collect(),
                Some(f) => f.to_uppercase().chain(c).collect(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join("+")
}

enum Hotkeys {
    Portal(shortcuts::Portal),
    Hyprland {
        portal: Option<shortcuts::Portal>,
        hypr: hyprland::Hyprland,
    },
    Evdev(hotkey::Bindings),
}

/// Primary key first (whole buffer), then the extra keys with their lengths.
fn bindings(cfg: &Config) -> Vec<(String, Option<u32>)> {
    let mut b = vec![(cfg.hotkey.clone(), None)];
    b.extend(cfg.extra_hotkeys.iter().map(|(c, s)| (c.clone(), Some(*s))));
    b
}

/// A save key for the status line: the combo (or the desktop's own trigger)
/// and its seconds, 0 for the whole buffer.
pub struct BoundKey {
    pub combo: String,
    pub secs: u32,
}

struct Daemon {
    /// Effective settings: the config file plus command-line overrides.
    cfg: Config,
    /// The config file as last read, to tell what a reload changed.
    disk: Config,
    flags: Flags,
    /// The screen to record; `None` until one is chosen (first run, or the
    /// desktop revoked the old choice).
    source: Option<VideoSource>,
    /// The picker was already offered, so it is not offered again on its own.
    setup_prompted: bool,
    /// KDE: the recorder follows the game's window instead of a picked screen.
    kwin: Option<kwin::Kwin>,
    /// The game window being recorded (KWin mode), with its stream.
    window: Option<(String, kwin::Stream)>,
    /// A window whose stream failed; not retried while it stays open.
    failed_window: Option<String>,
    ring: Arc<Mutex<Ring>>,
    recorder: Option<Recorder>,
    bus_tx: mpsc::UnboundedSender<BusEvent>,
    manual_pause: bool,
    auto_pause: bool,
    /// Set when the user resumes while auto-paused; holds off auto-pause until
    /// a game shows up and goes away again.
    auto_override: bool,
    game: Option<String>,
    gpu: Option<String>,
    warning: String,
    hotkey_backend: &'static str,
    hotkey_warning: Option<String>,
    hotkeys: Option<Hotkeys>,
    saving: Arc<AtomicBool>,
    /// Version of a newer release, once the daily check finds one.
    update: Option<String>,
}

impl Daemon {
    fn settings(&self) -> Settings {
        let audio = match (self.flags.test_source, self.cfg.audio) {
            (true, AudioSource::Auto) => AudioSource::Test,
            (_, a) => a,
        };
        let mic = match (self.flags.test_source, self.cfg.mic) {
            (true, AudioSource::Auto) => AudioSource::Test,
            (_, m) => m,
        };
        Settings {
            fps: self.cfg.fps,
            kbps: self.flags.kbps.unwrap_or(self.cfg.quality.kbps()),
            kbps_from_preset: self.flags.kbps.is_none(),
            encoder: self.cfg.encoder,
            codec_auto: self.cfg.codec == CodecSetting::Auto,
            audio,
            mic,
            mic_device: (!self.cfg.mic_device.is_empty()).then(|| self.cfg.mic_device.clone()),
            track_game: self.cfg.track_game,
            track_voice: self.cfg.track_voice,
            track_other: self.cfg.track_other,
            resolution: self.cfg.resolution,
        }
    }

    fn av1_supported(&self) -> bool {
        candidates(self.cfg.encoder)
            .into_iter()
            .any(|e| e.supports(Codec::Av1))
    }

    /// The running recorder's codec, else the one the next start would pick.
    fn status_codec(&self) -> Codec {
        match &self.recorder {
            Some(rec) => rec.codec,
            None if self.settings().codec_auto && self.av1_supported() => Codec::Av1,
            None => Codec::H264,
        }
    }

    fn status_kbps(&self) -> u32 {
        if let Some(rec) = &self.recorder {
            return rec.kbps;
        }
        let s = self.settings();
        if !s.kbps_from_preset {
            return s.kbps;
        }
        self.status_codec().kbps(s.kbps)
    }

    fn start(&mut self) -> Result<()> {
        if self.recorder.is_some() {
            return Ok(());
        }
        let Some(source) = &self.source else {
            return Ok(());
        };
        let tx = self.bus_tx.clone();
        let rec = Recorder::start(source, &self.settings(), self.ring.clone(), move |ev| {
            let _ = tx.send(ev);
        })?;
        self.warning.clear();
        if self.cfg.encoder.is_none() && !rec.encoder.is_hardware() {
            self.warning = "No hardware encoder found, recording on the CPU (x264)".into();
            if self.flags.ui {
                notify("Flick", &self.warning);
            }
        }
        eprintln!(
            "recording: {}s buffer, {} fps, {} kbit/s, {} on {}, audio {}",
            self.cfg.duration,
            self.cfg.fps,
            rec.kbps,
            rec.codec.label(),
            rec.encoder.name(),
            rec.audio_name.unwrap_or("off"),
        );
        if let Some(mic) = rec.mic_name {
            let dev = if self.cfg.mic_device.is_empty() {
                "default"
            } else {
                self.cfg.mic_device.as_str()
            };
            eprintln!("microphone: {mic} ({dev})");
        }
        self.recorder = Some(rec);
        Ok(())
    }

    /// Stops the pipelines and drops the buffer, which frees its RAM.
    fn stop(&mut self) {
        if let Some(mut r) = self.recorder.take() {
            r.stop();
        }
        self.ring.lock().unwrap().clear();
    }

    fn restart(&mut self) -> Result<()> {
        let was_running = self.recorder.is_some();
        self.stop();
        if was_running {
            self.start()?;
        }
        Ok(())
    }

    fn paused(&self) -> bool {
        self.manual_pause || self.auto_pause
    }

    fn sync_running(&mut self) -> Result<()> {
        if self.paused() {
            self.stop();
            Ok(())
        } else {
            self.start()
        }
    }

    fn status(&self) -> String {
        let ring = self.ring.lock().unwrap();
        let state = if self.manual_pause {
            "paused"
        } else if self.auto_pause {
            "idle"
        } else if self.source.is_none() {
            if self.kwin.is_some() {
                "idle"
            } else {
                "setup"
            }
        } else if self.recorder.is_none() {
            "error"
        } else {
            "live"
        };
        let rec = self.recorder.as_ref();
        let encoder = rec.map(|r| r.encoder).or(self.cfg.encoder);
        let lines = [
            ("state", state.to_owned()),
            ("window", self.cfg.duration.to_string()),
            ("buffered_ms", ring.buffered().mseconds().to_string()),
            ("ram", ring.bytes().to_string()),
            ("encoder", encoder.map_or("Auto", Encoder::label).to_owned()),
            (
                "encoder_setting",
                self.cfg.encoder.map_or("auto", |e| e.name()).to_owned(),
            ),
            ("codec", self.status_codec().label().into()),
            ("codec_setting", self.cfg.codec.name().into()),
            (
                "av1",
                if self.av1_supported() { "yes" } else { "no" }.into(),
            ),
            ("video", ring.video_label(self.cfg.fps).unwrap_or_default()),
            ("fps", self.cfg.fps.to_string()),
            (
                "resolution",
                self.cfg
                    .resolution
                    .map_or("native".into(), |h| h.to_string()),
            ),
            ("kbps", self.status_kbps().to_string()),
            ("quality", self.cfg.quality.name().into()),
            (
                "audio",
                rec.and_then(|r| r.audio_name).unwrap_or("off").into(),
            ),
            ("audio_setting", self.cfg.audio.name().into()),
            ("mic", rec.and_then(|r| r.mic_name).unwrap_or("off").into()),
            ("mic_setting", self.cfg.mic.name().into()),
            ("mic_device", self.cfg.mic_device.clone()),
            (
                "tracks",
                rec.map(|r| r.tracks.join(",")).unwrap_or_default(),
            ),
            (
                "streams",
                rec.map(|r| r.stream_counts()).unwrap_or_default(),
            ),
            ("output", config::tilde(&self.cfg.output)),
            ("output_abs", self.cfg.output.display().to_string()),
            ("hotkey", pretty_combo(&self.cfg.hotkey)),
            ("hotkey_backend", self.hotkey_backend.into()),
            ("hotkey_warning", self.current_hotkey_warning()),
            (
                "hotkeys",
                self.bound_keys()
                    .iter()
                    .map(|k| format!("{}:{}", k.combo, k.secs))
                    .collect::<Vec<_>>()
                    .join(","),
            ),
            ("game", self.game.clone().unwrap_or_default()),
            (
                "capture",
                if self.kwin.is_some() {
                    "game"
                } else {
                    "screen"
                }
                .into(),
            ),
            ("gpu", self.gpu.clone().unwrap_or_default()),
            ("warning", self.warning.clone()),
            (
                "pause_without_game",
                self.cfg.pause_without_game.to_string(),
            ),
            ("toast", self.cfg.toast.to_string()),
            ("sound", self.cfg.sound.to_string()),
            ("session", sysinfo::session_type().into()),
            ("saving", self.saving.load(Ordering::SeqCst).to_string()),
            ("version", env!("CARGO_PKG_VERSION").into()),
            ("update", self.update.clone().unwrap_or_default()),
            ("args", launch_args()),
            ("unit", systemd_unit().unwrap_or_default()),
        ];
        lines
            .iter()
            .map(|(k, v)| format!("{k}={}\n", v.replace('\n', " ")))
            .collect()
    }

    /// A toast that is always shown (unless headless): setup and failures
    /// matter even with `toast = false`.
    fn notice(&self, warn: bool, heading: &str, detail: &str) {
        if self.flags.ui {
            show_notice(warn, heading, detail);
        }
    }

    /// Tells the user a game was found and how to save a clip.
    fn announce_game(&self) {
        let Some(name) = self.game.clone() else {
            return;
        };
        let hotkey = pretty_combo(&self.cfg.hotkey);
        if let Some(mut o) = Osd::open() {
            o.send(&format!("game {name}\t{hotkey}"));
        }
    }

    fn reload(&mut self, force: &[&str]) -> Result<()> {
        let disk = Config::load();
        let mut new = self.cfg.clone();
        new.apply_changes(&self.disk, &disk, force);
        self.disk = disk;
        let restart = new.fps != self.cfg.fps
            || new.quality != self.cfg.quality
            || new.encoder != self.cfg.encoder
            || new.codec != self.cfg.codec
            || new.audio != self.cfg.audio
            || new.mic != self.cfg.mic
            || new.mic_device != self.cfg.mic_device
            || new.track_game != self.cfg.track_game
            || new.track_voice != self.cfg.track_voice
            || new.track_other != self.cfg.track_other
            || new.resolution != self.cfg.resolution;
        if new.duration != self.cfg.duration {
            self.ring.lock().unwrap().set_window(secs(new.duration));
        }
        let rebind = new.hotkey != self.cfg.hotkey || new.extra_hotkeys != self.cfg.extra_hotkeys;
        let _ = std::fs::create_dir_all(&new.output);
        if rebind {
            let new_bindings = bindings(&new);
            match &self.hotkeys {
                Some(Hotkeys::Portal(p)) => p.rebind(new_bindings),
                Some(Hotkeys::Hyprland { portal, hypr }) => {
                    let portal = portal.clone();
                    let hypr = hypr.clone();
                    tokio::spawn(async move {
                        if let Some(p) = portal {
                            p.rebind_wait(new_bindings.clone()).await;
                        }
                        hypr.rebind(new_bindings);
                    });
                }
                Some(Hotkeys::Evdev(list)) => {
                    let parsed: Vec<(hotkey::Hotkey, Option<u32>)> = new_bindings
                        .iter()
                        .filter_map(|(c, s)| hotkey::Hotkey::parse(c).ok().map(|h| (h, *s)))
                        .collect();
                    if parsed.is_empty() {
                        eprintln!("hotkey: no valid key configured");
                    } else {
                        *list.write().unwrap() = parsed;
                    }
                }
                None => {}
            }
        }
        if new.cleanup_days != self.cfg.cleanup_days || new.cleanup_gb != self.cfg.cleanup_gb {
            cleanup(&new.output, new.cleanup_days, new.cleanup_gb, &new.filename);
        }
        self.cfg = new;
        self.auto_pause = self.auto_pause && self.cfg.pause_without_game;
        if restart {
            self.restart()?;
        }
        self.sync_running()
    }

    fn save(&self, reply: Option<ipc::Reply>, secs: Option<u32>) {
        if self.source.is_none() {
            let (heading, detail, err) = if self.kwin.is_some() {
                (
                    "No game running",
                    "Start a game to record it",
                    "no game window is being recorded",
                )
            } else {
                (
                    "No screen chosen",
                    "Tray icon → Choose screen",
                    "no screen chosen yet; run `flick reselect`",
                )
            };
            self.notice(true, heading, detail);
            if let Some(r) = reply {
                let _ = r.send(Err(err.into()));
            }
            return;
        }
        if self.saving.swap(true, Ordering::SeqCst) {
            if let Some(r) = reply {
                let _ = r.send(Err("a clip is already being saved".into()));
            }
            return;
        }
        let ring = self.ring.lock().unwrap();
        let buffered = ring.buffered();
        let snap = ring.snapshot_last(secs.map(|s| gst::ClockTime::from_seconds(s.into())));
        let video = ring.video_label(self.cfg.fps).unwrap_or_default();
        drop(ring);
        let path = clips::new_path(&self.cfg.output, self.game.as_deref(), &self.cfg.filename);
        let (toast, sound, ui) = (self.cfg.toast, self.cfg.sound, self.flags.ui);
        let dir = config::tilde(&self.cfg.output);
        // The toast and the log say what will actually be in the clip.
        let window = secs
            .map(|s| s.min(buffered.seconds() as u32))
            .unwrap_or(self.cfg.duration)
            .max(1);
        let saving = self.saving.clone();
        let (out_dir, cleanup_days, cleanup_gb, filename) = (
            self.cfg.output.clone(),
            self.cfg.cleanup_days,
            self.cfg.cleanup_gb,
            self.cfg.filename.clone(),
        );
        tokio::task::spawn_blocking(move || {
            let mut osd = (ui && toast).then(Osd::open).flatten();
            if let Some(o) = &mut osd {
                o.send(&format!("saving {window}"));
            }
            let result = save::write_mp4(snap, &path);
            saving.store(false, Ordering::SeqCst);
            let msg = match result {
                Ok(len) => {
                    let s = len.mseconds() as f64 / 1000.0;
                    let bytes = std::fs::metadata(&path).map_or(0, |m| m.len());
                    eprintln!("saved {s:.1}s clip: {}", path.display());
                    match &mut osd {
                        Some(o) => o.send(&format!("saved {s:.0}\t{video}\t{bytes}")),
                        None if ui && toast => notify("Clip saved", &path.display().to_string()),
                        None => {}
                    }
                    if sound {
                        play_click();
                    }
                    Ok(path.display().to_string())
                }
                Err(e) => {
                    eprintln!("save failed: {e:#}");
                    let reason = save_error_reason(&e);
                    match &mut osd {
                        Some(o) => o.send(&format!("failed {reason}\t{dir}")),
                        None if ui => notify("Couldn't save clip", &reason),
                        None => {}
                    }
                    Err(format!("{e:#}"))
                }
            };
            if msg.is_ok() && (cleanup_days > 0 || cleanup_gb > 0) {
                cleanup(&out_dir, cleanup_days, cleanup_gb, &filename);
            }
            if let Some(r) = reply {
                let _ = r.send(msg);
            }
        });
    }

    /// The save keys as bound, for the status line: the portal's actual
    /// triggers, or the configured combos for evdev.
    fn bound_keys(&self) -> Vec<BoundKey> {
        let all = bindings(&self.cfg);
        match &self.hotkeys {
            Some(Hotkeys::Portal(p)) => {
                let triggers = p.triggers.lock().unwrap();
                all.iter()
                    .enumerate()
                    .map(|(i, (combo, secs))| {
                        let id = shortcuts::shortcut_id(i);
                        let actual = triggers
                            .iter()
                            .find(|(t, _)| *t == id)
                            .map(|(_, t)| t.clone())
                            .filter(|t| !t.is_empty())
                            .unwrap_or_else(|| combo.clone());
                        BoundKey {
                            combo: actual,
                            secs: secs.unwrap_or(0),
                        }
                    })
                    .collect()
            }
            _ => all
                .iter()
                .map(|(combo, secs)| BoundKey {
                    combo: combo.clone(),
                    secs: secs.unwrap_or(0),
                })
                .collect(),
        }
    }

    fn current_hotkey_warning(&self) -> String {
        match &self.hotkeys {
            Some(Hotkeys::Hyprland { hypr, .. }) => hypr.warning().unwrap_or_default(),
            _ => self.hotkey_warning.clone().unwrap_or_default(),
        }
    }
}

/// Moves the clips the cleanup plan picks to the Trash, logging each one.
/// Runs off the select loop — `clips::list` parses every MP4 — and skips
/// overlapping invocations: the next scheduled run picks up whatever a
/// skipped one would have caught.
fn cleanup(dir: &std::path::Path, days: u32, gb: u32, template: &str) {
    use std::sync::atomic::{AtomicBool, Ordering};
    if days == 0 && gb == 0 {
        return;
    }
    static BUSY: AtomicBool = AtomicBool::new(false);
    if BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    let (dir, template) = (dir.to_path_buf(), template.to_owned());
    tokio::task::spawn_blocking(move || {
        let clips = clips::list(&dir, &template);
        let favourites = clips::load_favorites(&dir);
        let plan = clips::cleanup_plan(&clips, days, gb, &favourites, std::time::SystemTime::now());
        for p in clips::trash(&dir, &plan) {
            eprintln!("cleanup: trashed {}", p.display());
        }
        BUSY.store(false, Ordering::SeqCst);
    });
}

fn save_error_reason(e: &anyhow::Error) -> String {
    let text = format!("{e:#}").to_lowercase();
    if text.contains("no space") {
        "Disk full".into()
    } else if text.contains("no video") || text.contains("empty") {
        "Buffer is empty".into()
    } else if text.contains("permission") {
        "No write permission".into()
    } else {
        "Save failed".into()
    }
}

fn show_notice(warn: bool, heading: &str, detail: &str) {
    if let Some(mut o) = Osd::open() {
        o.send(&format!(
            "{} {heading}\t{detail}",
            if warn { "warn" } else { "info" }
        ));
    }
}

type Picking = Pin<Box<dyn Future<Output = Result<portal::PortalStream>>>>;

/// The portal's screen picker. `intro` first says what the dialog is for, since
/// the dialog itself is the compositor's and can't explain this app's choice.
fn pick(reselect: bool, intro: bool) -> Picking {
    Box::pin(async move {
        if intro {
            show_notice(
                false,
                "Pick your game screen",
                "One time only, then it's automatic",
            );
            tokio::time::sleep(Duration::from_millis(1500)).await;
        }
        portal::open(reselect).await
    })
}

fn pick_failure_detail(e: &anyhow::Error) -> &'static str {
    if format!("{e:#}").contains("not available") {
        "No screencast portal running"
    } else {
        "See the terminal log"
    }
}

async fn sync_tray(tray: &Option<ksni::Handle<tray::Tray>>, d: &Daemon) {
    if let Some(t) = tray {
        let (paused, seconds) = (d.paused(), d.cfg.duration);
        let (setup, waiting) = (
            d.source.is_none() && d.kwin.is_none(),
            d.source.is_none() && d.kwin.is_some(),
        );
        t.update(|t| {
            t.paused = paused;
            t.seconds = seconds;
            t.setup = setup;
            t.waiting = waiting;
        })
        .await;
    }
}

type Streaming = Pin<Box<dyn Future<Output = Result<kwin::Stream>>>>;

/// The game window that has focus right now, if any.
fn active_game(wins: &[kwin::Window], skip: Option<&str>) -> Option<(String, String)> {
    wins.iter()
        .filter(|w| w.active && skip != Some(w.uuid.as_str()))
        .find_map(|w| Some((w.uuid.clone(), sysinfo::game_of_window(&w.app_id, w.pid)?)))
}

/// The game window to record: the focused one, else any open game.
fn pick_game(wins: &[kwin::Window], skip: Option<&str>) -> Option<(String, String)> {
    active_game(wins, skip).or_else(|| {
        wins.iter()
            .filter(|w| skip != Some(w.uuid.as_str()))
            .find_map(|w| Some((w.uuid.clone(), sysinfo::game_of_window(&w.app_id, w.pid)?)))
    })
}

impl Daemon {
    /// Stops recording the game window and forgets it (KWin mode).
    fn drop_window(&mut self) {
        self.stop();
        self.source = None;
        self.window = None;
        self.game = None;
    }
}

/// The on-screen toast, a child process fed one state line at a time.
struct Osd(Option<std::process::Child>);

impl Osd {
    fn open() -> Option<Self> {
        let exe = std::env::current_exe().ok()?;
        Command::new(exe)
            .arg("osd")
            .stdin(Stdio::piped())
            .spawn()
            .ok()
            .map(|c| Osd(Some(c)))
    }
    fn send(&mut self, line: &str) {
        if let Some(stdin) = self.0.as_mut().and_then(|c| c.stdin.as_mut()) {
            let _ = writeln!(stdin, "{line}");
        }
    }
}

impl Drop for Osd {
    /// Closing stdin lets the toast finish its animation and exit on its own.
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            drop(child.stdin.take());
            std::thread::spawn(move || child.wait());
        }
    }
}

/// This process's arguments, tab-separated, for the updater to relaunch with.
/// Empty when one can't survive that trip (not UTF-8, or has a tab or newline),
/// so the updater falls back to a plain `run`.
fn launch_args() -> String {
    let args: Option<Vec<String>> = std::env::args_os()
        .skip(1)
        .map(|a| a.into_string().ok().filter(|a| !a.contains(['\t', '\n'])))
        .collect();
    args.map(|a| a.join("\t")).unwrap_or_default()
}

/// The systemd user unit running this process, e.g. `flick.service`.
/// Only when this process is the unit's main process, so a compositor service
/// that merely launched the recorder is never restarted.
fn systemd_unit() -> Option<String> {
    static UNIT: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    UNIT.get_or_init(|| {
        std::env::var_os("INVOCATION_ID")?;
        let cg = std::fs::read_to_string("/proc/self/cgroup").ok()?;
        let unit = cg.lines().last()?.rsplit('/').next()?.to_owned();
        if !unit.ends_with(".service") {
            return None;
        }
        let out = Command::new("systemctl")
            .args(["--user", "show", "-p", "MainPID", "--value", &unit])
            .output()
            .ok()?;
        let main: u32 = String::from_utf8_lossy(&out.stdout).trim().parse().ok()?;
        (main == std::process::id()).then_some(unit)
    })
    .clone()
}

pub fn notify(title: &str, body: &str) {
    if let Ok(mut child) = Command::new("notify-send")
        .args([
            "-a",
            "Flick",
            "-i",
            "media-record",
            "-t",
            "3000",
            title,
            body,
        ])
        .spawn()
    {
        std::thread::spawn(move || child.wait());
    }
}

/// A short "blip" on the default sink, so a save is audible without looking.
fn play_click() {
    let samples = blip_samples();
    let Ok(p) = gst::parse::launch(&format!(
        "appsrc name=src format=time ! audio/x-raw,format=S16LE,rate={BLIP_RATE},channels=1,layout=interleaved ! audioconvert ! audioresample ! autoaudiosink"
    )) else {
        return;
    };
    let Some(pipeline) = p.downcast_ref::<gst::Pipeline>() else {
        return;
    };
    let Some(src) = pipeline
        .by_name("src")
        .and_then(|e| e.downcast::<gstreamer_app::AppSrc>().ok())
    else {
        return;
    };
    src.set_caps(Some(
        &gst::Caps::builder("audio/x-raw")
            .field("format", "S16LE")
            .field("rate", BLIP_RATE as i32)
            .field("channels", 1i32)
            .field("layout", "interleaved")
            .build(),
    ));
    let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    let _ = pipeline.set_state(gst::State::Playing);
    if src.push_buffer(gst::Buffer::from_slice(bytes)).is_ok() {
        let _ = src.end_of_stream();
        if let Some(bus) = pipeline.bus() {
            bus.timed_pop_filtered(
                gst::ClockTime::from_seconds(2),
                &[gst::MessageType::Eos, gst::MessageType::Error],
            );
        }
    }
    let _ = pipeline.set_state(gst::State::Null);
}

const BLIP_RATE: u32 = 44_100;

/// 90 ms sine that glides from 1500 Hz down to 900 Hz and fades out fast:
/// short and soft enough not to cut across game audio.
fn blip_samples() -> Vec<i16> {
    let n = (BLIP_RATE as f32 * 0.09) as usize;
    let mut phase = 0f32;
    (0..n)
        .map(|i| {
            let t = i as f32 / n as f32;
            let freq = 1500.0 - 600.0 * t;
            phase += std::f32::consts::TAU * freq / BLIP_RATE as f32;
            let attack = (i as f32 / 220.0).min(1.0); // 5 ms ramp, no click
            let env = attack * (1.0 - t).powi(2);
            (phase.sin() * env * 0.25 * i16::MAX as f32) as i16
        })
        .collect()
}

fn open_path(p: &std::path::Path) {
    if let Ok(mut child) = Command::new("xdg-open").arg(p).spawn() {
        std::thread::spawn(move || child.wait());
    }
}

async fn install_hotkey(
    cfg: &Config,
    tx: &mpsc::UnboundedSender<ipc::Request>,
) -> (&'static str, Option<Hotkeys>, Option<String>) {
    let save = |tx: mpsc::UnboundedSender<ipc::Request>| {
        move |secs: Option<u32>| {
            let cmd = match secs {
                Some(s) => format!("save {s}"),
                None => "save".into(),
            };
            let _ = tx.send(ipc::Request { cmd, reply: None });
        }
    };
    let list = bindings(cfg);
    match shortcuts::spawn(&list, save(tx.clone())).await {
        Ok(p) if p.has_triggers() => return ("portal", Some(Hotkeys::Portal(p)), None),
        Ok(p) => {
            if hyprland::is_available() {
                match hyprland::spawn(&list, true).await {
                    Ok(hypr) => {
                        return (
                            "portal+hyprland",
                            Some(Hotkeys::Hyprland {
                                portal: Some(p),
                                hypr,
                            }),
                            None,
                        );
                    }
                    Err(e) => {
                        eprintln!("hotkey: Hyprland IPC unavailable ({e:#}), trying /dev/input")
                    }
                }
            } else {
                eprintln!(
                    "hotkey: GlobalShortcuts portal returned no bound triggers, trying /dev/input"
                );
            }
            p.close().await;
        }
        Err(e) => eprintln!("hotkey: GlobalShortcuts portal unavailable ({e}), trying /dev/input"),
    }
    let parsed: Vec<(hotkey::Hotkey, Option<u32>)> = list
        .iter()
        .filter_map(|(c, s)| match hotkey::Hotkey::parse(c) {
            Ok(h) => Some((h, *s)),
            Err(e) => {
                eprintln!("hotkey: {e}");
                None
            }
        })
        .collect();
    if !parsed.is_empty() {
        let (list, count) = hotkey::spawn(parsed, save(tx.clone()));
        if count > 0 {
            return ("evdev", Some(Hotkeys::Evdev(list)), None);
        }
    }
    if hyprland::is_available() {
        match hyprland::spawn(&list, false).await {
            Ok(hypr) => {
                return (
                    "hyprland",
                    Some(Hotkeys::Hyprland { portal: None, hypr }),
                    None,
                );
            }
            Err(e) => eprintln!("hotkey: Hyprland IPC fallback failed ({e:#})"),
        }
    }
    if list.iter().all(|(c, _)| hotkey::Hotkey::parse(c).is_err()) {
        return ("none", None, Some("No valid save hotkey configured.".into()));
    }
    eprintln!(
        "hotkey: no readable keyboard in /dev/input; add yourself to the `input` group \
         (sudo usermod -aG input $USER, then log in again) or bind `flick save` \
         to a shortcut in your desktop"
    );
    (
        "none",
        None,
        Some(
            "Global hotkey isn't active: desktop portal and /dev/input are unavailable. \
             Add yourself to the `input` group or bind `flick save` in your desktop."
                .into(),
        ),
    )
}

pub async fn run(cfg: Config, flags: Flags) -> Result<()> {
    gst::init()?;
    std::fs::create_dir_all(&cfg.output)
        .with_context(|| format!("cannot create {}", cfg.output.display()))?;
    if !config::Config::exists() {
        let _ = Config::load().save();
    }

    let (tx, mut rx) = mpsc::unbounded_channel::<ipc::Request>();
    ipc::serve(tx.clone())?;

    // Held for the whole run: dropping it closes the portal session.
    let mut stream: Option<portal::PortalStream> = None;
    // The picker (or a silent restore of the remembered screen) in flight. It
    // runs inside the loop so the tray, hotkey and socket stay responsive while
    // a dialog is open or the user hasn't answered it yet.
    // KDE: follow the game's window, no picker. `--reselect` or
    // `capture = screen` ask for the portal instead.
    let kwin = if flags.test_source || cfg.capture == Capture::Screen || flags.reselect {
        None
    } else {
        match kwin::Kwin::connect() {
            Ok(k) => Some(k),
            Err(e) => {
                if std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|d| d.contains("KDE")) {
                    eprintln!("kwin: {e:#} (using the screen portal)");
                }
                None
            }
        }
    };
    let mut picking: Option<Picking> = if flags.test_source || kwin.is_some() {
        None
    } else if flags.reselect {
        Some(pick(true, false))
    } else if portal::has_token() {
        Some(pick(false, false))
    } else {
        None // first run: the first tick offers the picker, once no game is running
    };

    let (bus_tx, mut bus_rx) = mpsc::unbounded_channel();
    let mut d = Daemon {
        ring: Arc::new(Mutex::new(Ring::new(secs(cfg.duration)))),
        source: flags.test_source.then_some(VideoSource::Test),
        setup_prompted: false,
        kwin,
        window: None,
        failed_window: None,
        recorder: None,
        bus_tx,
        manual_pause: false,
        auto_pause: false,
        auto_override: false,
        game: None,
        gpu: sysinfo::gpu_name(),
        warning: String::new(),
        hotkey_backend: "none",
        hotkey_warning: None,
        hotkeys: None,
        saving: Arc::new(AtomicBool::new(false)),
        update: None,
        disk: Config::load(),
        cfg,
        flags,
    };
    d.start()?;
    cleanup(
        &d.cfg.output,
        d.cfg.cleanup_days,
        d.cfg.cleanup_gb,
        &d.cfg.filename.clone(),
    );

    if d.flags.hotkey {
        let (backend, hotkeys, warn) = install_hotkey(&d.cfg.clone(), &tx).await;
        d.hotkey_backend = backend;
        d.hotkey_warning = warn;
        d.hotkeys = hotkeys;
    }
    eprintln!(
        "press {} (or run `flick save`) to save the last {} s to {}",
        pretty_combo(&d.cfg.hotkey),
        d.cfg.duration,
        d.cfg.output.display()
    );

    let tray = if d.flags.ui {
        tray::spawn(tray::Tray {
            tx: tx.clone(),
            paused: false,
            seconds: d.cfg.duration,
            hotkey: pretty_combo(&d.cfg.hotkey),
            update: None,
            setup: d.source.is_none() && d.kwin.is_none(),
            waiting: d.source.is_none() && d.kwin.is_some(),
            pick: d.kwin.is_none(),
            last_click: None,
        })
        .await
    } else {
        None
    };

    // Opening the app by hand shows the library; autostart stays in the tray,
    // except until the welcome screen has been seen once.
    if d.flags.ui && !d.flags.test_source && (!d.flags.background || !crate::ui::onboarded()) {
        tray::open_window("library", None);
    }

    let (update_tx, mut update_rx) = mpsc::unbounded_channel::<String>();
    if d.flags.ui && !d.flags.test_source {
        tokio::spawn(async move {
            loop {
                // Re-read each time so `check_updates = false` stops the requests too.
                if !Config::load().check_updates {
                    tokio::time::sleep(Duration::from_secs(24 * 3600)).await;
                    continue;
                }
                match tokio::task::spawn_blocking(crate::update::check).await {
                    Ok(Ok(Some(rel))) => {
                        let _ = update_tx.send(rel.version);
                    }
                    Ok(Err(e)) => eprintln!("update check: {e:#}"),
                    _ => {}
                }
                tokio::time::sleep(Duration::from_secs(24 * 3600)).await;
            }
        });
    }

    let mut streaming: Option<(String, String, Streaming)> = None;
    let mut usr1 = signal(SignalKind::user_defined1())?;
    let mut term = signal(SignalKind::terminate())?;
    let mut tick = tokio::time::interval(Duration::from_secs(3));
    let mut hour = tokio::time::interval(Duration::from_secs(3600));

    let outcome: Result<()> = loop {
        tokio::select! {
            Some(req) = rx.recv() => {
                let ipc::Request { cmd, reply } = req;
                let answer = |r: Option<ipc::Reply>, v: Result<String, String>| {
                    if let Some(r) = r {
                        let _ = r.send(v);
                    }
                };
                match cmd.as_str() {
                    c if c == "save" || c.starts_with("save ") => {
                        if d.paused() {
                            answer(reply, Err("buffer is paused".into()));
                        } else {
                            match c.split_whitespace().nth(1).map(|s| (s, s.parse::<u32>())) {
                                Some((s, Err(_))) | Some((s, Ok(0))) => {
                                    answer(reply, Err(format!("'{s}' is not a save length")))
                                }
                                Some((_, Ok(n))) => d.save(reply, Some(n.clamp(15, 300))),
                                None => d.save(reply, None),
                            }
                        }
                    }
                    "configure-shortcuts" => {
                        let r = match &d.hotkeys {
                            Some(Hotkeys::Portal(p))
                            | Some(Hotkeys::Hyprland {
                                portal: Some(p), ..
                            }) => {
                                let p = p.clone();
                                tokio::spawn(async move {
                                    if let Err(e) = p.configure().await {
                                        eprintln!("configure-shortcuts: {e}");
                                    }
                                });
                                Ok(String::new())
                            }
                            _ => Err("the desktop shortcut settings are only available with the portal hotkey".into()),
                        };
                        answer(reply, r);
                    }
                    "status" => answer(reply, Ok(d.status())),
                    "pause" | "resume" | "toggle-pause" => {
                        d.manual_pause = match cmd.as_str() {
                            "pause" => true,
                            "resume" => false,
                            _ => !d.paused(),
                        };
                        if !d.manual_pause && d.auto_pause {
                            d.auto_pause = false;
                            d.auto_override = true;
                        }
                        let r = d.sync_running().map(|_| String::new()).map_err(|e| format!("{e:#}"));
                        answer(reply, r);
                    }
                    c if c == "reload" || c.starts_with("reload ") => {
                        let force: Vec<&str> = c.split_whitespace().skip(1).collect();
                        let r = d.reload(&force).map(|_| String::new()).map_err(|e| format!("{e:#}"));
                        answer(reply, r);
                    }
                    "open-folder" => {
                        open_path(&d.cfg.output);
                        answer(reply, Ok(String::new()));
                    }
                    "reselect" if d.kwin.is_some() => answer(
                        reply,
                        Err("recording follows your game's window; set `capture = screen` to pick a screen".into()),
                    ),
                    "reselect" if !d.flags.test_source => {
                        // Keep recording the old screen until a new one is picked;
                        // cancelling the picker changes nothing.
                        if picking.is_some() {
                            answer(reply, Err("the screen picker is already open".into()));
                        } else {
                            picking = Some(pick(true, false));
                            answer(reply, Ok(String::new()));
                        }
                    }
                    "quit" => {
                        answer(reply, Ok(String::new()));
                        break Ok(());
                    }
                    other => answer(reply, Err(format!("unknown command '{other}'"))),
                }
                sync_tray(&tray, &d).await;
            }
            r = async { picking.as_mut().unwrap().await }, if picking.is_some() => {
                picking = None;
                d.setup_prompted = true;
                match r {
                    Ok(s) => {
                        d.stop();
                        d.source = Some(VideoSource::Screen(platform::Screen {
                            fd: Some(s.fd.as_raw_fd()),
                            node: s.node,
                        }));
                        stream = Some(s);
                        if let Err(e) = d.sync_running() {
                            eprintln!("{e:#}");
                            d.notice(true, "Can't start recording", "See the terminal log");
                        }
                    }
                    Err(e) if e.is::<portal::Cancelled>() => {
                        if d.source.is_none() {
                            d.notice(true, "Setup cancelled", "Tray icon → Choose screen");
                        }
                    }
                    Err(e) => {
                        eprintln!("screen capture: {e:#}");
                        if !d.flags.ui && d.source.is_none() {
                            break Err(e);
                        }
                        d.notice(true, "Can't record the screen", pick_failure_detail(&e));
                    }
                }
                sync_tray(&tray, &d).await;
            }
            r = async { streaming.as_mut().unwrap().2.as_mut().await }, if streaming.is_some() => {
                let (uuid, name, _) = streaming.take().unwrap();
                let still_open = d.kwin.as_ref().is_some_and(|k| k.windows().iter().any(|w| w.uuid == uuid));
                match r {
                    Ok(stream) if still_open => {
                        d.stop();
                        d.source = Some(VideoSource::Screen(platform::Screen { fd: None, node: stream.node }));
                        d.window = Some((uuid, stream));
                        d.game = Some(name);
                        match d.sync_running() {
                            Ok(()) => {
                                if d.flags.ui && d.cfg.toast && d.recorder.is_some() {
                                    d.announce_game();
                                }
                            }
                            Err(e) => {
                                eprintln!("{e:#}");
                                d.notice(true, "Can't start recording", "See the terminal log");
                                d.failed_window = Some(d.window.as_ref().unwrap().0.clone());
                                d.drop_window();
                            }
                        }
                    }
                    Ok(_) => {} // the window closed while KWin was setting up
                    Err(e) => {
                        eprintln!("game window capture: {e:#}");
                        d.notice(true, &format!("Can't record {name}"), "See the terminal log");
                        d.failed_window = Some(uuid);
                    }
                }
                sync_tray(&tray, &d).await;
            }
            _ = usr1.recv() => if !d.paused() { d.save(None, None) },
            Some(v) = update_rx.recv() => {
                if d.update.as_deref() != Some(v.as_str()) {
                    notify("Update available", &format!("Flick v{v} is out. Update from the tray menu or run `flick update`."));
                    d.update = Some(v.clone());
                    if let Some(t) = &tray {
                        t.update(|t| t.update = Some(v)).await;
                    }
                }
            }
            Some(ev) = bus_rx.recv() => match ev {
                BusEvent::Video(e) if d.kwin.is_some() => {
                    // The window's stream ended under the recorder; wait for the next game.
                    eprintln!("game window capture stopped: {e}");
                    if let Some((uuid, _)) = &d.window {
                        d.failed_window = Some(uuid.clone());
                    }
                    d.drop_window();
                    sync_tray(&tray, &d).await;
                }
                BusEvent::Video(e) => break Err(anyhow::anyhow!("video capture stopped: {e}")),
                BusEvent::Audio(e) => {
                    eprintln!("audio capture stopped ({e}), continuing with video only");
                    if let Some(r) = d.recorder.as_mut() {
                        r.stop_audio();
                    }
                }
                BusEvent::Mic(e) => {
                    eprintln!("microphone capture stopped ({e}), continuing without it");
                    if let Some(r) = d.recorder.as_mut() {
                        r.stop_mic();
                    }
                }
            },
            _ = tick.tick() => { if d.kwin.is_some() {
                let wins = d.kwin.as_ref().map(kwin::Kwin::windows).unwrap_or_default();
                if d.failed_window.as_ref().is_some_and(|u| !wins.iter().any(|w| &w.uuid == u)) {
                    d.failed_window = None;
                }
                let gone = d.window.as_ref().is_some_and(|(uuid, s)| s.is_closed() || !wins.iter().any(|w| &w.uuid == uuid));
                // Another game took focus: follow it. Focus on a non-game window
                // (browser, Discord) keeps the current recording.
                let switch = d.window.as_ref().is_some_and(|(cur, _)| {
                    active_game(&wins, d.failed_window.as_deref()).is_some_and(|(uuid, _)| &uuid != cur)
                });
                if gone || switch {
                    d.drop_window();
                    sync_tray(&tray, &d).await;
                }
                if d.window.is_none() && streaming.is_none() {
                    if let Some((uuid, name)) = pick_game(&wins, d.failed_window.as_deref()) {
                        let fut = d.kwin.as_ref().unwrap().stream(&uuid);
                        streaming = Some((uuid, name, Box::pin(fut)));
                    }
                }
            } else {
                let before = d.game.take();
                d.game = sysinfo::running_game();
                let new_game = d.game.is_some() && d.game != before;
                // First run (or a revoked choice): offer the picker once, never
                // on top of a game.
                if d.source.is_none()
                    && picking.is_none()
                    && !d.setup_prompted
                    && (d.game.is_none() || !d.flags.ui)
                {
                    d.setup_prompted = true;
                    picking = Some(pick(false, d.flags.ui));
                }
                if d.game.is_some() {
                    d.auto_override = false;
                }
                let idle = d.cfg.pause_without_game
                    && !d.flags.test_source
                    && !d.auto_override
                    && d.game.is_none();
                if idle != d.auto_pause {
                    d.auto_pause = idle;
                    if let Err(e) = d.sync_running() {
                        eprintln!("{e:#}");
                    }
                    sync_tray(&tray, &d).await;
                }
                // Only now: a game starting from idle resumes the recorder just
                // above, and the toast must see the recorder as running.
                if new_game {
                    if d.source.is_none() {
                        d.notice(true, "Choose a screen to record", "Tray icon → Choose screen");
                    } else if d.recorder.is_some() {
                        if d.flags.ui && d.cfg.toast {
                            d.announce_game();
                        }
                    } else if !d.paused() {
                        d.notice(true, "Not recording", "See the terminal log");
                    }
                }
            } }
            _ = hour.tick() => {
                cleanup(&d.cfg.output.clone(), d.cfg.cleanup_days, d.cfg.cleanup_gb, &d.cfg.filename.clone());
            }
            _ = tokio::signal::ctrl_c() => break Ok(()),
            _ = term.recv() => break Ok(()),
        }
    };
    match d.hotkeys.take() {
        Some(Hotkeys::Portal(p)) => p.close().await,
        Some(Hotkeys::Hyprland { portal, hypr }) => {
            hypr.close().await;
            if let Some(p) = portal {
                p.close().await;
            }
        }
        _ => {}
    }
    d.stop();
    drop(stream);
    ipc::tell_library("quit");
    let _ = std::fs::remove_file(ipc::socket_path());
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win(uuid: &str, app_id: &str, active: bool) -> kwin::Window {
        kwin::Window {
            uuid: uuid.into(),
            pid: 0,
            app_id: app_id.into(),
            title: String::new(),
            active,
        }
    }

    #[test]
    fn game_window_is_picked_by_app_id() {
        let wins = [
            win("a", "firefox", true),
            win("b", "steam", false),
            win("c", "steam_app_1", false),
        ];
        assert_eq!(pick_game(&wins, None).map(|g| g.0), Some("c".into()));
        assert_eq!(
            pick_game(&wins[..2], None),
            None,
            "no game among browser and Steam"
        );
    }

    #[test]
    fn focus_moving_between_games_is_followed_but_not_to_other_windows() {
        // Recording game "a"; "b" is another open game.
        let on_b = [
            win("a", "steam_app_1", false),
            win("b", "steam_app_2", true),
        ];
        assert_eq!(active_game(&on_b, None).map(|g| g.0), Some("b".into()));
        // Focus on a browser: no game is active, so nothing to switch to.
        let on_browser = [
            win("a", "steam_app_1", false),
            win("b", "steam_app_2", false),
            win("c", "firefox", true),
        ];
        assert_eq!(active_game(&on_browser, None), None);
        // A game whose stream failed is not switched to again.
        assert_eq!(active_game(&on_b, Some("b")), None);
    }

    #[test]
    fn active_game_wins_and_failed_one_is_skipped() {
        let wins = [
            win("a", "steam_app_1", false),
            win("b", "steam_app_2", true),
        ];
        assert_eq!(pick_game(&wins, None).map(|g| g.0), Some("b".into()));
        assert_eq!(pick_game(&wins, Some("b")).map(|g| g.0), Some("a".into()));
    }
}

#[cfg(test)]
mod blip_tests {
    use super::blip_samples;

    #[test]
    fn blip_is_short_audible_and_clipless() {
        let s = blip_samples();
        assert!(s.len() < 5_000, "under ~110 ms");
        assert!(s.iter().any(|v| v.abs() > 1_000), "audible");
        assert!(
            s[0].abs() < 200 && s.last().unwrap().abs() < 200,
            "starts and ends near silence"
        );
    }
}
