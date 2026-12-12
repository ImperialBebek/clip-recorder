//! Hyprland runtime keybind helper via `$XDG_RUNTIME_DIR/hypr/$HYPRLAND_INSTANCE_SIGNATURE`.
//!
//! `xdg-desktop-portal-hyprland` registers `GlobalShortcuts` targets (such as
//! `clip-recorder:save-clip`) without automatically binding their
//! `preferred_trigger` keys. This module binds those triggers at runtime (using
//! Lua `eval` on Hyprland 0.57+ or `keyword bindn` on older versions), avoids
//! clobbering existing binds, and re-applies them on `configreloaded`.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, oneshot};

use super::shortcuts;

const MOD_SHIFT: u32 = 1;
const MOD_CTRL: u32 = 4;
const MOD_ALT: u32 = 8;
const MOD_SUPER: u32 = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedCombo {
    modmask: u32,
    mods: Vec<&'static str>,
    key: String,
}

impl ParsedCombo {
    fn lua_combo(&self) -> String {
        if self.mods.is_empty() {
            self.key.clone()
        } else {
            format!("{} + {}", self.mods.join(" + "), self.key)
        }
    }

    fn legacy_spec(&self) -> String {
        format!("{}, {}", self.mods.join(" "), self.key)
    }
}

fn hypr_key_name(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.len() == 1 {
        return lower.to_ascii_uppercase();
    }
    if let Some(n) = lower
        .strip_prefix('f')
        .and_then(|s| s.parse::<u8>().ok())
        .filter(|&n| (1..=24).contains(&n))
    {
        return format!("F{n}");
    }
    match lower.as_str() {
        "esc" | "escape" => "Escape".into(),
        "enter" | "return" => "Return".into(),
        "space" => "space".into(),
        "tab" => "Tab".into(),
        "backspace" => "BackSpace".into(),
        "delete" | "del" => "Delete".into(),
        "insert" | "ins" => "Insert".into(),
        "home" => "Home".into(),
        "end" => "End".into(),
        "pageup" | "page_up" | "prior" => "Prior".into(),
        "pagedown" | "page_down" | "next" => "Next".into(),
        "left" => "Left".into(),
        "right" => "Right".into(),
        "up" => "Up".into(),
        "down" => "Down".into(),
        "print" | "sysrq" => "Print".into(),
        other => {
            let mut c = other.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect())
                .unwrap_or_default()
        }
    }
}

fn parse_combo(combo: &str) -> Result<ParsedCombo> {
    let mut modmask = 0u32;
    let mut mods = Vec::new();
    let mut key: Option<String> = None;
    for part in combo.split('+').map(|p| p.trim().to_ascii_lowercase()) {
        if part.is_empty() {
            continue;
        }
        match part.as_str() {
            "ctrl" | "control" => {
                if modmask & MOD_CTRL == 0 {
                    modmask |= MOD_CTRL;
                    mods.push("CTRL");
                }
            }
            "alt" => {
                if modmask & MOD_ALT == 0 {
                    modmask |= MOD_ALT;
                    mods.push("ALT");
                }
            }
            "shift" => {
                if modmask & MOD_SHIFT == 0 {
                    modmask |= MOD_SHIFT;
                    mods.push("SHIFT");
                }
            }
            "super" | "meta" | "win" | "logo" => {
                if modmask & MOD_SUPER == 0 {
                    modmask |= MOD_SUPER;
                    mods.push("SUPER");
                }
            }
            other if key.is_none() => key = Some(hypr_key_name(other)),
            _ => bail!("hotkey '{combo}' has more than one non-modifier key"),
        }
    }
    let key = key.ok_or_else(|| anyhow!("hotkey '{combo}' has no key"))?;
    Ok(ParsedCombo { modmask, mods, key })
}

fn socket_path(name: &str) -> Option<PathBuf> {
    let sig = std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE")?;
    if sig.is_empty() {
        return None;
    }
    let rt = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from)?;
    Some(rt.join("hypr").join(sig).join(name))
}

/// True when running under a Hyprland session with an accessible IPC socket.
pub fn is_available() -> bool {
    socket_path(".socket.sock").is_some_and(|p| p.exists())
}

async fn request(cmd: &str) -> Result<String> {
    let path = socket_path(".socket.sock").context("HYPRLAND_INSTANCE_SIGNATURE is not set")?;
    let mut stream = UnixStream::connect(&path)
        .await
        .with_context(|| format!("connect {}", path.display()))?;
    stream.write_all(cmd.as_bytes()).await?;
    stream.shutdown().await?;
    let mut buf = Vec::new();
    tokio::io::AsyncReadExt::read_to_end(&mut stream, &mut buf).await?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

async fn global_shortcuts() -> Result<Vec<String>> {
    let raw = request("j/globalshortcuts").await?;
    let items: Vec<Value> = serde_json::from_str(&raw).context("parse j/globalshortcuts")?;
    Ok(items
        .into_iter()
        .filter_map(|v| v.get("name")?.as_str().map(str::to_owned))
        .collect())
}

#[derive(Debug, Clone)]
struct ExistingBind {
    modmask: u32,
    key: String,
    dispatcher: String,
}

async fn existing_binds() -> Result<Vec<ExistingBind>> {
    let raw = request("j/binds").await?;
    let items: Vec<Value> = serde_json::from_str(&raw).context("parse j/binds")?;
    Ok(items
        .into_iter()
        .filter(|v| {
            v.get("submap").and_then(Value::as_str).unwrap_or("").is_empty()
                && !v.get("mouse").and_then(Value::as_bool).unwrap_or(false)
                && !v.get("release").and_then(Value::as_bool).unwrap_or(false)
                && !v.get("catch_all").and_then(Value::as_bool).unwrap_or(false)
        })
        .filter_map(|v| {
            Some(ExistingBind {
                modmask: v.get("modmask")?.as_u64()? as u32,
                key: v.get("key")?.as_str()?.to_owned(),
                dispatcher: v.get("dispatcher")?.as_str()?.to_owned(),
            })
        })
        .collect())
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Target {
    Global(String),
    Exec(String),
}

#[derive(Debug, Clone)]
struct BindSpec {
    combo: String,
    parsed: ParsedCombo,
    description: String,
    target: Target,
}

fn find_global_name(available: &[String], id: &str) -> Option<String> {
    let suffix = format!(":{id}");
    let preferred = [format!("clip-recorder{suffix}"), format!("{}:{id}", shortcuts::APP_ID)];
    for p in &preferred {
        if let Some(hit) = available.iter().find(|n| *n == p) {
            return Some(hit.clone());
        }
    }
    available.iter().find(|n| n.ends_with(&suffix)).cloned()
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn lua_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn build_specs(
    bindings: &[(String, Option<u32>)],
    available_globals: &[String],
    use_portal_globals: bool,
    exe: Option<&str>,
) -> Result<Vec<BindSpec>> {
    let mut specs = Vec::new();
    for (i, (combo, secs)) in bindings.iter().enumerate() {
        let parsed = parse_combo(combo)?;
        let id = shortcuts::shortcut_id(i);
        let description = match secs {
            None => "Save the last clip".into(),
            Some(s) => format!("Save the last {s} seconds"),
        };
        let target = if use_portal_globals {
            let Some(name) = find_global_name(available_globals, &id) else {
                bail!("Hyprland global shortcut '{id}' is not registered");
            };
            Target::Global(name)
        } else {
            let exe = exe.context("cannot determine clip-recorder executable path")?;
            let cmd = match secs {
                None => format!("{} save", shell_quote(exe)),
                Some(s) => format!("{} save {s}", shell_quote(exe)),
            };
            Target::Exec(cmd)
        };
        specs.push(BindSpec {
            combo: combo.clone(),
            parsed,
            description,
            target,
        });
    }
    Ok(specs)
}

#[derive(Default)]
struct ApplyState {
    uses_lua: Option<bool>,
    legacy_specs: Vec<String>,
}

async fn clear_runtime_binds(state: &mut ApplyState) {
    if state.uses_lua != Some(false) {
        let resp = request(
            "eval _G.__clip_recorder_binds = _G.__clip_recorder_binds or {}; \
             for _, b in ipairs(_G.__clip_recorder_binds) do pcall(function() b:unbind() end) end; \
             _G.__clip_recorder_binds = {}",
        )
        .await;
        match resp {
            Ok(s) if s.trim() == "ok" => {
                state.uses_lua = Some(true);
                return;
            }
            Ok(s) if s.trim() == "unknown request" => state.uses_lua = Some(false),
            Ok(s) => eprintln!("hotkey: hyprland eval clear returned: {}", s.trim()),
            Err(e) => eprintln!("hotkey: hyprland clear failed: {e:#}"),
        }
    }
    for spec in state.legacy_specs.drain(..) {
        let _ = request(&format!("keyword unbind {spec}")).await;
    }
}

fn build_lua_bind_script(specs: &[&BindSpec]) -> String {
    let mut script = String::from(
        "eval _G.__clip_recorder_binds = _G.__clip_recorder_binds or {}; \
         for _, b in ipairs(_G.__clip_recorder_binds) do pcall(function() b:unbind() end) end; \
         _G.__clip_recorder_binds = {",
    );
    for s in specs {
        let dsp = match &s.target {
            Target::Global(name) => format!("hl.dsp.global({})", lua_quote(name)),
            Target::Exec(cmd) => format!("hl.dsp.exec_cmd({})", lua_quote(cmd)),
        };
        let _ = write!(
            script,
            " hl.bind({}, {}, {{ non_consuming = true, description = {} }}),",
            lua_quote(&s.parsed.lua_combo()),
            dsp,
            lua_quote(&s.description),
        );
    }
    script.push_str(" }");
    script
}

fn format_conflict_warning(conflicts: &[String]) -> Option<String> {
    if conflicts.is_empty() {
        return None;
    }
    let keys = conflicts.join(", ");
    let verb = if conflicts.len() == 1 { "is" } else { "are" };
    Some(format!(
        "{keys} {verb} already bound in Hyprland — pick another key or bind clip-recorder:save-clip in your Hyprland config"
    ))
}

async fn apply_binds(
    bindings: &[(String, Option<u32>)],
    use_portal_globals: bool,
    exe: Option<&str>,
    state: &mut ApplyState,
    warning_slot: &Arc<Mutex<Option<String>>>,
) -> Result<()> {
    clear_runtime_binds(state).await;

    let globals = if use_portal_globals {
        global_shortcuts().await?
    } else {
        Vec::new()
    };
    let specs = build_specs(bindings, &globals, use_portal_globals, exe)?;
    let existing = existing_binds().await?;

    let mut to_bind: Vec<&BindSpec> = Vec::new();
    let mut conflicts: Vec<String> = Vec::new();
    let mut already_global = 0usize;

    for s in &specs {
        let hit = existing
            .iter()
            .find(|b| b.modmask == s.parsed.modmask && b.key.eq_ignore_ascii_case(&s.parsed.key));
        match hit {
            Some(b) if matches!(s.target, Target::Global(_)) && b.dispatcher.contains("global") => {
                already_global += 1;
            }
            Some(_) => conflicts.push(crate::daemon::pretty_combo(&s.combo)),
            None => to_bind.push(s),
        }
    }

    if to_bind.is_empty() {
        *warning_slot.lock().unwrap() = format_conflict_warning(&conflicts);
        if already_global == 0 && !conflicts.is_empty() {
            eprintln!("hotkey: {}", format_conflict_warning(&conflicts).unwrap_or_default());
        }
        return Ok(());
    }

    if state.uses_lua != Some(false) {
        let resp = request(&build_lua_bind_script(&to_bind)).await?;
        let trimmed = resp.trim();
        if trimmed == "ok" {
            state.uses_lua = Some(true);
            *warning_slot.lock().unwrap() = format_conflict_warning(&conflicts);
            eprintln!("hotkey: bound {} shortcut(s) via Hyprland IPC", to_bind.len());
            return Ok(());
        }
        if trimmed != "unknown request" {
            bail!("Hyprland eval bind failed: {trimmed}");
        }
        state.uses_lua = Some(false);
    }

    for s in to_bind {
        let spec = s.parsed.legacy_spec();
        let cmd = match &s.target {
            Target::Global(name) => format!("keyword bindn {spec}, global, {name}"),
            Target::Exec(cmd) => format!("keyword bindn {spec}, exec, {cmd}"),
        };
        let resp = request(&cmd).await?;
        if resp.trim() != "ok" {
            bail!("Hyprland keyword bind failed: {}", resp.trim());
        }
        state.legacy_specs.push(spec);
    }
    *warning_slot.lock().unwrap() = format_conflict_warning(&conflicts);
    Ok(())
}

enum Msg {
    Rebind(Vec<(String, Option<u32>)>),
    Close(oneshot::Sender<()>),
}

/// Live Hyprland runtime keybind manager: tracks conflicts and re-applies
/// binds whenever Hyprland reloads its config (`configreloaded`).
#[derive(Clone)]
pub struct Hyprland {
    warning: Arc<Mutex<Option<String>>>,
    tx: mpsc::UnboundedSender<Msg>,
}

impl Hyprland {
    pub fn warning(&self) -> Option<String> {
        self.warning.lock().unwrap().clone()
    }

    pub fn rebind(&self, bindings: Vec<(String, Option<u32>)>) {
        let _ = self.tx.send(Msg::Rebind(bindings));
    }

    pub async fn close(&self) {
        let (tx, rx) = oneshot::channel();
        if self.tx.send(Msg::Close(tx)).is_ok() {
            let _ = rx.await;
        }
    }
}

pub async fn spawn(bindings: &[(String, Option<u32>)], use_portal_globals: bool) -> Result<Hyprland> {
    let exe = if use_portal_globals {
        None
    } else {
        Some(
            std::env::current_exe()
                .context("resolve clip-recorder executable")?
                .display()
                .to_string(),
        )
    };
    let warning: Arc<Mutex<Option<String>>> = Arc::default();
    let mut state = ApplyState::default();
    let mut current = bindings.to_vec();

    apply_binds(
        &current,
        use_portal_globals,
        exe.as_deref(),
        &mut state,
        &warning,
    )
    .await?;

    let (tx, mut rx) = mpsc::unbounded_channel::<Msg>();
    let (reload_tx, mut reload_rx) = mpsc::unbounded_channel::<()>();

    if let Some(sock2) = socket_path(".socket2.sock") {
        tokio::spawn(async move {
            let Ok(stream) = UnixStream::connect(&sock2).await else {
                return;
            };
            let mut lines = BufReader::new(stream).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if line.starts_with("configreloaded>>") && reload_tx.send(()).is_err() {
                    break;
                }
            }
        });
    }

    let warning_task = warning.clone();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                Some(()) = reload_rx.recv() => {
                    // Let Hyprland finish applying its reloaded config before reading binds.
                    tokio::time::sleep(Duration::from_millis(150)).await;
                    while reload_rx.try_recv().is_ok() {}
                    if let Err(e) = apply_binds(
                        &current,
                        use_portal_globals,
                        exe.as_deref(),
                        &mut state,
                        &warning_task,
                    ).await {
                        eprintln!("hotkey: re-applying Hyprland binds after reload failed: {e:#}");
                    }
                }
                Some(msg) = rx.recv() => match msg {
                    Msg::Rebind(new) => {
                        current = new;
                        if let Err(e) = apply_binds(
                            &current,
                            use_portal_globals,
                            exe.as_deref(),
                            &mut state,
                            &warning_task,
                        ).await {
                            eprintln!("hotkey: Hyprland rebind failed: {e:#}");
                        }
                    }
                    Msg::Close(reply) => {
                        clear_runtime_binds(&mut state).await;
                        let _ = reply.send(());
                        break;
                    }
                },
                else => {
                    clear_runtime_binds(&mut state).await;
                    break;
                }
            }
        }
    });

    Ok(Hyprland { warning, tx })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hyprland_combos() {
        let p = parse_combo("alt+s").unwrap();
        assert_eq!(p.modmask, MOD_ALT);
        assert_eq!(p.lua_combo(), "ALT + S");
        assert_eq!(p.legacy_spec(), "ALT, S");

        let p = parse_combo("ctrl+alt+s").unwrap();
        assert_eq!(p.modmask, MOD_CTRL | MOD_ALT);
        assert_eq!(p.lua_combo(), "CTRL + ALT + S");

        let p = parse_combo("super+shift+f9").unwrap();
        assert_eq!(p.modmask, MOD_SUPER | MOD_SHIFT);
        assert_eq!(p.lua_combo(), "SUPER + SHIFT + F9");

        let p = parse_combo("f12").unwrap();
        assert_eq!(p.modmask, 0);
        assert_eq!(p.lua_combo(), "F12");
        assert_eq!(p.legacy_spec(), ", F12");

        assert!(parse_combo("alt").is_err());
        assert!(parse_combo("alt+a+b").is_err());
    }

    #[test]
    fn resolves_global_and_exec_targets() {
        let bindings = vec![("alt+s".into(), None), ("ctrl+alt+s".into(), Some(30))];
        let globals = vec![
            "clip-recorder:save-clip".into(),
            "clip-recorder:save-clip-2".into(),
        ];
        let specs = build_specs(&bindings, &globals, true, None).unwrap();
        assert_eq!(
            specs[0].target,
            Target::Global("clip-recorder:save-clip".into())
        );
        assert_eq!(
            specs[1].target,
            Target::Global("clip-recorder:save-clip-2".into())
        );

        let exec_specs =
            build_specs(&bindings, &[], false, Some("/opt/my app/clip-recorder")).unwrap();
        assert_eq!(
            exec_specs[0].target,
            Target::Exec("'/opt/my app/clip-recorder' save".into())
        );
        assert_eq!(
            exec_specs[1].target,
            Target::Exec("'/opt/my app/clip-recorder' save 30".into())
        );
    }
}
