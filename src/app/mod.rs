mod drafts;
mod events;
mod forwards;
mod history_tab;
mod lifecycle;
mod hosts_panel;
mod ports_tab;
mod profiles;
mod settings_tab;

use std::collections::{HashMap, HashSet};
use std::net::TcpListener;
use std::sync::atomic::Ordering;
use std::time::Instant;

use crossbeam_channel::{unbounded, Receiver, Sender};
use eframe::egui::{self, Color32, ViewportCommand};
use uuid::Uuid;

use drafts::{Draft, GroupDraft};

use crate::history::{self, HistoryEntry};
use crate::hosts::{self, HostSource, KnownHost};
use crate::model::{Forward, Group, Kind, Profile, Settings, Status};
use crate::ports::{self, PortInfo};
use crate::tray::{self, Tray, TrayAction, TrayState};
use crate::tunnel::{self, TunnelEvent, TunnelManager};

/// A connection must stay up this long before the reconnect backoff resets.
const STABLE_AFTER_SECS: i64 = 30;
/// Probes in a row that must find no listener before the UI warns (one miss can be a blip).
const MISSES_TO_WARN: u8 = 2;
pub(super) const WARN_COLOR: Color32 = Color32::from_rgb(255, 140, 0);

/// Dot colour for a row that stands for several tunnels (server, group, profile).
pub(super) fn rollup_color(running: usize, active: usize, total: usize, failed: bool, dead: bool) -> Color32 {
    if failed {
        Color32::RED
    } else if dead {
        WARN_COLOR
    } else if total > 0 && running == total {
        Color32::GREEN
    } else if active > 0 {
        Color32::YELLOW
    } else {
        Color32::GRAY
    }
}

pub enum AppEvent {
    Tunnel(TunnelEvent),
    Ports(Vec<PortInfo>),
    Hosts(Vec<KnownHost>),
    Tray(TrayAction),
    /// Far-end probe result: `Some(true)` listener found, `Some(false)` none, `None` could not tell.
    Health { id: Uuid, ok: Option<bool> },
    /// Connect time to an SSH server in ms, `None` if unreachable.
    Latency { host: String, ms: Option<u32> },
}

/// Channel sender + repaint handle: a hidden window never repaints on its own.
#[derive(Clone)]
pub struct Bus {
    pub(crate) tx: Sender<AppEvent>,
    pub(crate) ctx: egui::Context,
}

impl Bus {
    pub fn send(&self, ev: AppEvent) {
        let _ = self.tx.send(ev);
        self.ctx.request_repaint();
    }
}

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Forwards,
    Ports,
    History,
    Settings,
}

fn is_active(st: &Status) -> bool {
    matches!(st, Status::Starting | Status::Running { .. } | Status::Reconnecting { .. })
}

fn notify(title: String, body: String) {
    std::thread::spawn(move || {
        let _ = notify_rust::Notification::new().summary(&title).body(&body).show();
    });
}

/// What the delete dialog is asking about.
#[derive(Clone)]
enum PendingDelete {
    Forward(Uuid),
    Group(Uuid),
    /// All standalone forwards on an SSH host.
    Host(String),
}

pub struct App {
    rx: Receiver<AppEvent>,
    manager: TunnelManager,
    forwards: Vec<Forward>,
    groups: Vec<Group>,
    settings: Settings,
    status: HashMap<Uuid, Status>,
    ports: Vec<PortInfo>,
    hosts: Vec<KnownHost>,
    history: Vec<HistoryEntry>,
    /// Open history session per running forward id.
    sessions: HashMap<Uuid, HistoryEntry>,
    /// Consecutive failed attempts, and when the next retry fires.
    attempts: HashMap<Uuid, u32>,
    /// Consecutive probes that found no listener at the far end, per running forward.
    misses: HashMap<Uuid, u8>,
    probing: HashSet<Uuid>,
    /// SSH host (as typed in the forward) → last connect time in ms.
    latency: HashMap<String, u32>,
    next_probe: Instant,
    bus: Bus,
    due: HashMap<Uuid, Instant>,
    tray: Option<Tray>,
    window_visible: bool,
    tab: Tab,
    draft: Option<Draft>,
    group_draft: Option<GroupDraft>,
    profiles: Vec<Profile>,
    profile_draft: Option<profiles::ProfileDraft>,
    /// Open delete confirmation, if any (one at a time).
    confirm_delete: Option<PendingDelete>,
    confirm_clear_history: bool,
    show_hosts: bool,
    host_filter: String,
    history_filter: String,
    port_filter: String,
    only_mine: bool,
    notice: Option<String>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, guard: Option<TcpListener>) -> Self {
        let (tx, rx) = unbounded();
        let bus = Bus { tx, ctx: cc.egui_ctx.clone() };
        ports::spawn_scanner(bus.clone());
        if let Some(l) = guard {
            crate::instance::listen(l, bus.clone());
        }
        // Ctrl-C / SIGTERM: quit through the UI loop so children are stopped.
        let b = bus.clone();
        let _ = ctrlc::set_handler(move || {
            b.send(AppEvent::Tray(TrayAction::Quit));
            // ponytail: macOS may not wake an occluded/hidden window for request_repaint, so the UI never sees Quit.
            // Fallback: kill our ssh children and exit. Windows children die with the Job Object.
            std::thread::sleep(std::time::Duration::from_secs(2));
            #[cfg(unix)]
            let _ = std::process::Command::new("pkill").args(["-TERM", "-P", &std::process::id().to_string()]).status();
            std::process::exit(130)
        });

        let mut notice = None;
        let forwards: Vec<Forward> = crate::store::load("forwards.json").unwrap_or_else(|e| {
            notice = Some(format!("forwards.json not loaded: {e:#}"));
            vec![]
        });
        let groups: Vec<Group> = crate::store::load("groups.json").unwrap_or_else(|e| {
            notice = Some(format!("groups.json not loaded: {e:#}"));
            vec![]
        });
        let profiles: Vec<Profile> = crate::store::load("profiles.json").unwrap_or_else(|e| {
            notice = Some(format!("profiles.json not loaded: {e:#}"));
            vec![]
        });
        let settings: Settings = crate::store::load("settings.json").unwrap_or_else(|e| {
            notice = Some(format!("settings.json not loaded: {e:#}"));
            Settings::default()
        });
        hosts::spawn_watcher(bus.clone(), tunnel::ssh_path(&settings));

        let tray = Tray::new(bus.clone());
        // Started hidden (main.rs) but no tray to bring it back: show it.
        let window_visible = !settings.start_minimized || tray.is_none();
        ports::WINDOW_VISIBLE.store(window_visible, Ordering::Relaxed);
        if !window_visible {
            tracing::info!("starting minimized to tray");
        } else if settings.start_minimized {
            cc.egui_ctx.send_viewport_cmd(ViewportCommand::Visible(true));
        }

        let mut app = Self {
            rx,
            manager: TunnelManager::new(bus.clone()),
            bus,
            status: forwards.iter().map(|f| (f.id, Status::Stopped)).collect(),
            forwards,
            groups,
            settings,
            ports: vec![],
            hosts: vec![],
            history: history::load(),
            sessions: HashMap::new(),
            attempts: HashMap::new(),
            misses: HashMap::new(),
            probing: HashSet::new(),
            latency: HashMap::new(),
            next_probe: Instant::now(),
            due: HashMap::new(),
            tray,
            window_visible,
            tab: Tab::Forwards,
            draft: None,
            group_draft: None,
            profiles,
            profile_draft: None,
            confirm_delete: None,
            confirm_clear_history: false,
            show_hosts: false,
            host_filter: String::new(),
            history_filter: String::new(),
            port_filter: String::new(),
            only_mine: false,
            notice,
        };
        let auto: Vec<Forward> = app
            .forwards
            .iter()
            .filter(|f| f.auto_start)
            .cloned()
            .chain(app.groups.iter().filter(|g| g.auto_start).flat_map(Group::forwards))
            .collect();
        for f in auto {
            app.start_forward(&f, false);
        }
        app
    }

    // ---- lookups -------------------------------------------------------------------------

    fn forward(&self, id: Uuid) -> Option<&Forward> {
        self.forwards.iter().find(|f| f.id == id)
    }

    /// A standalone forward or one port of a group.
    fn find_forward(&self, id: Uuid) -> Option<Forward> {
        self.forward(id).cloned().or_else(|| self.groups.iter().flat_map(Group::forwards).find(|f| f.id == id))
    }

    fn tunnel_name(&self, id: Uuid) -> String {
        self.find_forward(id).map(|f| f.name).unwrap_or_else(|| "?".into())
    }

    fn active(&self, id: Uuid) -> bool {
        self.status.get(&id).is_some_and(is_active)
    }

    fn group_active(&self, id: Uuid) -> bool {
        self.groups.iter().filter(|g| g.id == id).flat_map(Group::forwards).any(|f| self.active(f.id))
    }

    fn all_hosts(&self) -> Vec<KnownHost> {
        let mut v = self.hosts.clone();
        let known = self.history.iter().map(|e| &e.forward).chain(&self.forwards);
        for f in known {
            if !v.iter().any(|h| h.alias == f.ssh_host) {
                v.push(KnownHost { alias: f.ssh_host.clone(), user: None, hostname: f.ssh_host.clone(), port: f.ssh_port.unwrap_or(22), identity: None, source: HostSource::History });
            }
        }
        v
    }

    /// Distinct (host, port) targets seen in history and saved forwards.
    fn targets(&self) -> Vec<(String, u16)> {
        let mut v: Vec<(String, u16)> = vec![];
        for f in self.history.iter().rev().map(|e| &e.forward).chain(&self.forwards) {
            let t = (f.target_host.clone(), f.target_port);
            if f.kind != Kind::Dynamic && !v.contains(&t) {
                v.push(t);
            }
        }
        v
    }

    /// Warnings for local ports already held by something that isn't one of `own`'s tunnels.
    fn conflicts(&self, ports: &[u16], own: &[Uuid]) -> Vec<String> {
        let mine = self.manager.pids();
        ports
            .iter()
            .filter_map(|port| {
                let p = self.ports.iter().find(|p| p.port == *port && !mine.get(&p.pid).is_some_and(|id| own.contains(id)))?;
                let who = if p.process.is_empty() { "unknown" } else { &p.process };
                Some(format!("⚠ {} in use by {who} (pid {})", p.port, p.pid))
            })
            .collect()
    }

    // ---- persistence ---------------------------------------------------------------------

    fn save(&mut self) {
        if let Err(e) = crate::store::save("forwards.json", &self.forwards) {
            self.notice = Some(format!("could not save forwards: {e:#}"));
        }
    }

    fn save_profiles(&mut self) {
        if let Err(e) = crate::store::save("profiles.json", &self.profiles) {
            self.notice = Some(format!("could not save profiles: {e:#}"));
        }
    }

    fn save_groups(&mut self) {
        if let Err(e) = crate::store::save("groups.json", &self.groups) {
            self.notice = Some(format!("could not save groups: {e:#}"));
        }
    }

    fn save_settings(&mut self) {
        if let Err(e) = crate::store::save("settings.json", &self.settings) {
            self.notice = Some(format!("could not save settings: {e:#}"));
        }
    }

}

impl eframe::App for App {
    /// eframe skips `ui()` while the window is hidden but still calls `logic()`.
    /// Tray clicks, retries and tray state must run here or they stall in the tray.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_events(ctx);
        self.run_due_retries(ctx);
        self.run_health(ctx);
        let tray_state = self.tray_state();
        if let Some(t) = &mut self.tray {
            t.update(tray_state);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        // Close button hides to the tray (only if there is a tray to restore from).
        if self.tray.is_some() && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.set_visible(&ctx, false);
        }

        egui::Panel::top("tabs").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.tab, Tab::Forwards, "Forwards");
                ui.selectable_value(&mut self.tab, Tab::Ports, "Ports");
                ui.selectable_value(&mut self.tab, Tab::History, "History");
                ui.selectable_value(&mut self.tab, Tab::Settings, "Settings");
            });
        });
        if self.tab == Tab::Forwards && self.show_hosts {
            egui::Panel::right("hosts").default_size(240.0).show(ui, |ui| self.hosts_panel(ui));
        }
        egui::CentralPanel::default().show(ui, |ui| {
            if let Some(n) = self.notice.clone() {
                ui.horizontal(|ui| {
                    ui.colored_label(Color32::LIGHT_RED, n);
                    if ui.small_button("✕").clicked() {
                        self.notice = None;
                    }
                });
            }
            match self.tab {
                Tab::Forwards => self.forwards_tab(ui),
                Tab::Ports => self.ports_tab(ui),
                Tab::History => self.history_tab(ui),
                Tab::Settings => self.settings_tab(ui),
            }
        });
        self.draft_window(&ctx);
        self.delete_window(&ctx);
        self.delete_host_window(&ctx);
        self.group_window(&ctx);
        self.profile_window(&ctx);
        self.delete_group_window(&ctx);
    }

    fn on_exit(&mut self) {
        self.manager.stop_all();
    }
}