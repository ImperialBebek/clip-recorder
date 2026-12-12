//! Global hotkeys through the xdg-desktop-portal GlobalShortcuts API (KDE,
//! GNOME 48+, Hyprland): no `input` group needed, and the desktop shows the
//! bindings in its own shortcut settings.

use std::sync::{Arc, Mutex};

use anyhow::Result;
use ashpd::desktop::global_shortcuts::{
    BindShortcutsOptions, ConfigureShortcutsOptions, GlobalShortcuts, NewShortcut, Shortcut,
};
use ashpd::desktop::CreateSessionOptions;
use futures_util::StreamExt;
use tokio::sync::{mpsc, oneshot};

pub const APP_ID: &str = "io.github.imperialbebek.ClipRecorder";

/// `alt+s` -> `ALT+s`, the trigger syntax of the XDG shortcuts spec.
pub fn trigger(combo: &str) -> String {
    combo
        .split('+')
        .map(|p| match p.trim().to_lowercase().as_str() {
            "alt" => "ALT".to_owned(),
            "ctrl" | "control" => "CTRL".to_owned(),
            "shift" => "SHIFT".to_owned(),
            "super" | "meta" | "win" | "logo" => "LOGO".to_owned(),
            k if k.len() == 1 => k.to_owned(),
            k => {
                let mut c = k.chars();
                c.next()
                    .map(|f| f.to_uppercase().chain(c).collect())
                    .unwrap_or_default()
            }
        })
        .collect::<Vec<_>>()
        .join("+")
}

/// The portal shortcut id of binding `index` (0 is the primary key).
pub fn shortcut_id(index: usize) -> String {
    match index {
        0 => "save-clip".into(),
        i => format!("save-clip-{}", i + 1),
    }
}

fn description(secs: Option<u32>) -> String {
    match secs {
        None => "Save the last clip".into(),
        Some(s) => format!("Save the last {s} seconds"),
    }
}

enum Msg {
    Rebind(Vec<(String, Option<u32>)>, Option<oneshot::Sender<()>>),
    Configure(oneshot::Sender<Result<(), String>>),
    Close(oneshot::Sender<()>),
}

/// A live portal session: the bindings can be swapped and the desktop's own
/// trigger choices read back while the recorder keeps running.
#[derive(Clone)]
pub struct Portal {
    /// (shortcut id, actual trigger) as the desktop bound them.
    pub triggers: Arc<Mutex<Vec<(String, String)>>>,
    tx: mpsc::UnboundedSender<Msg>,
}

impl Portal {
    /// True when the desktop returned at least one non-empty trigger string.
    /// Backends like `xdg-desktop-portal-hyprland` return empty strings until
    /// keys are bound separately in the compositor.
    pub fn has_triggers(&self) -> bool {
        self.triggers
            .lock()
            .unwrap()
            .iter()
            .any(|(_, t)| !t.is_empty())
    }

    /// Closes the session and binds the new list on a fresh one.
    pub fn rebind(&self, bindings: Vec<(String, Option<u32>)>) {
        let _ = self.tx.send(Msg::Rebind(bindings, None));
    }

    /// Same as `rebind`, waiting until the portal has updated its bindings.
    pub async fn rebind_wait(&self, bindings: Vec<(String, Option<u32>)>) {
        let (tx, rx) = oneshot::channel();
        if self.tx.send(Msg::Rebind(bindings, Some(tx))).is_ok() {
            let _ = rx.await;
        }
    }

    /// Closes the portal session cleanly.
    pub async fn close(&self) {
        let (tx, rx) = oneshot::channel();
        if self.tx.send(Msg::Close(tx)).is_ok() {
            let _ = rx.await;
        }
    }

    /// Opens the desktop's own shortcut settings for this app (portal v2).
    pub async fn configure(&self) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        let _ = self.tx.send(Msg::Configure(tx));
        rx.await.map_err(|_| "portal task is gone".to_owned())?
    }
}

fn record_triggers(slot: &Arc<Mutex<Vec<(String, String)>>>, shortcuts: &[Shortcut]) {
    let mut t = slot.lock().unwrap();
    for s in shortcuts {
        let id = s.id().to_owned();
        let trigger = s.trigger_description().to_owned();
        match t.iter_mut().find(|(i, _)| *i == id) {
            Some(e) => e.1 = trigger,
            None => t.push((id, trigger)),
        }
    }
}

/// Binds the save shortcuts and calls `on_press` with each binding's seconds
/// (`None` for the whole buffer) on every activation. Errors mean the portal
/// is missing or refused.
pub async fn spawn(
    bindings: &[(String, Option<u32>)],
    on_press: impl Fn(Option<u32>) + Send + 'static,
) -> Result<Portal> {
    if let Ok(id) = APP_ID.try_into() {
        let _ = ashpd::register_host_app(id).await;
    }
    let portal = GlobalShortcuts::new().await?;
    let version = portal.version();
    let (tx, mut rx) = mpsc::unbounded_channel::<Msg>();
    let triggers: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
    let handle = Portal {
        triggers: triggers.clone(),
        tx,
    };
    let mut bindings = bindings.to_vec();

    // Binds a fresh session; the desktop may keep its own trigger for a
    // shortcut id it has seen before, so the response — not the request —
    // says what the keys are.
    async fn bind(
        portal: &GlobalShortcuts,
        bindings: &[(String, Option<u32>)],
        triggers: &Arc<Mutex<Vec<(String, String)>>>,
    ) -> Result<ashpd::desktop::Session<GlobalShortcuts>> {
        let session = portal
            .create_session(CreateSessionOptions::default())
            .await?;
        let shortcuts: Vec<NewShortcut> = bindings
            .iter()
            .enumerate()
            .map(|(i, (combo, secs))| {
                NewShortcut::new(shortcut_id(i), description(*secs))
                    .preferred_trigger(trigger(combo).as_str())
            })
            .collect();
        let response = portal
            .bind_shortcuts(&session, &shortcuts, None, BindShortcutsOptions::default())
            .await?
            .response()?;
        triggers.lock().unwrap().clear();
        record_triggers(triggers, response.shortcuts());
        Ok(session)
    }

    let session = bind(&portal, &bindings, &triggers).await?;
    let mut activated = portal.receive_activated().await?;
    let mut changed = portal.receive_shortcuts_changed().await?;
    tokio::spawn(async move {
        let mut session = session;
        loop {
            tokio::select! {
                Some(ev) = activated.next() => {
                    let id = ev.shortcut_id().to_owned();
                    if let Some(i) = (0..bindings.len()).position(|i| shortcut_id(i) == id) {
                        on_press(bindings[i].1);
                    }
                }
                Some(ev) = changed.next() => {
                    record_triggers(&triggers, ev.shortcuts());
                }
                Some(msg) = rx.recv() => match msg {
                    Msg::Rebind(new, done) => {
                        let previous = std::mem::replace(&mut bindings, new);
                        // A dropped session stays open (and bound) portal-side:
                        // close it before the same ids get bound again.
                        if let Err(e) = session.close().await {
                            eprintln!("hotkey: closing the old shortcut session failed: {e:#}");
                        }
                        match bind(&portal, &bindings, &triggers).await {
                            Ok(s) => session = s,
                            Err(e) => {
                                eprintln!("hotkey: rebind failed: {e:#}");
                                bindings = previous;
                                match bind(&portal, &bindings, &triggers).await {
                                    Ok(s) => session = s,
                                    Err(e) => {
                                        eprintln!("hotkey: restoring the previous bindings failed: {e:#}")
                                    }
                                }
                            }
                        }
                        if let Some(done) = done {
                            let _ = done.send(());
                        }
                    }
                    Msg::Configure(reply) => {
                        let r = if version < 2 {
                            Err("the portal is too old to open shortcut settings".to_owned())
                        } else {
                            portal
                                .configure_shortcuts(&session, None, ConfigureShortcutsOptions::default())
                                .await
                                .map_err(|e| format!("{e:#}"))
                        };
                        let _ = reply.send(r);
                    }
                    Msg::Close(done) => {
                        if let Err(e) = session.close().await {
                            eprintln!("hotkey: closing shortcut session failed: {e:#}");
                        }
                        let _ = done.send(());
                        break;
                    }
                },
                else => break,
            }
        }
    });
    Ok(handle)
}

#[cfg(test)]
mod tests {
    #[test]
    fn triggers() {
        assert_eq!(super::trigger("alt+s"), "ALT+s");
        assert_eq!(super::trigger("Ctrl+Shift+f9"), "CTRL+SHIFT+F9");
    }
}
