//! Window/tray control and the `AppEvent` drain. All of it runs from `App::logic`, never from `ui`.

use chrono::Local;
use eframe::egui::{self, ViewportCommand};
use uuid::Uuid;

use super::{App, ports, Ordering, Forward, Group, TrayState, tray, Status, AppEvent, TrayAction, TunnelEvent, notify, STABLE_AFTER_SECS, Draft};

impl App {
    // ---- window / tray -------------------------------------------------------------------

    pub(super) fn set_visible(&mut self, ctx: &egui::Context, visible: bool) {
        ctx.send_viewport_cmd(ViewportCommand::Visible(visible));
        if visible {
            ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(ViewportCommand::Focus);
        }
        self.window_visible = visible;
        ports::WINDOW_VISIBLE.store(visible, Ordering::Relaxed);
    }

    pub(super) fn quit(&mut self) -> ! {
        self.manager.stop_all();
        // Exit directly: a hidden window may not process a Close command.
        std::process::exit(0)
    }

    /// Forward ids on one SSH host: standalone forwards, then group ports.
    /// Standalone forwards on a host (group ports are not included).
    pub(super) fn forwards_on<'a>(&'a self, host: &'a str) -> impl Iterator<Item = &'a Forward> {
        self.forwards.iter().filter(move |f| f.ssh_host == host)
    }

    pub(super) fn host_forward_ids(&self, host: &str) -> Vec<Uuid> {
        let mut ids: Vec<Uuid> = self.forwards_on(host).map(|f| f.id).collect();
        ids.extend(self.groups.iter().filter(|g| g.ssh_host == host).flat_map(Group::forwards).map(|f| f.id));
        ids
    }

    pub(super) fn tray_state(&self) -> TrayState {
        // Servers in order of first appearance.
        let mut hosts: Vec<&str> = vec![];
        for h in self.forwards.iter().map(|f| f.ssh_host.as_str()).chain(self.groups.iter().map(|g| g.ssh_host.as_str())) {
            if !hosts.contains(&h) {
                hosts.push(h);
            }
        }
        let servers = hosts
            .into_iter()
            .map(|host| {
                let ids = self.host_forward_ids(host);
                let running = ids.iter().filter(|i| self.active(**i)).count();
                let mut items: Vec<tray::Entry> =
                    self.forwards_on(host).map(|f| tray::Entry { id: format!("f:{}", f.id), label: f.name.clone(), checked: self.active(f.id) }).collect();
                items.extend(self.groups.iter().filter(|g| g.ssh_host == host).map(|g| tray::Entry {
                    id: format!("g:{}", g.id),
                    label: format!("★ {} ({} ports)", g.name, g.ports.len()),
                    checked: self.group_active(g.id),
                }));
                tray::Server { host: host.to_string(), label: format!("{host}  ({running}/{})", ids.len()), checked: running > 0, items }
            })
            .collect();
        let profiles = self.profiles.iter().map(|p| tray::Entry { id: format!("p:{}", p.id), label: format!("▶ {}", p.name), checked: self.profile_active(p.id) }).collect();
        let active = self.status.values().filter(|s| matches!(s, Status::Running { .. })).count();
        tray::TrayState { profiles, servers, active }
    }

    // ---- events --------------------------------------------------------------------------

    pub(super) fn drain_events(&mut self, ctx: &egui::Context) {
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                AppEvent::Ports(p) => self.ports = p,
                AppEvent::Hosts(h) => self.hosts = h,
                AppEvent::Health { id, ok } => {
                    self.probing.remove(&id);
                    match ok {
                        Some(true) => {
                            self.misses.remove(&id);
                        }
                        Some(false) => *self.misses.entry(id).or_default() += 1,
                        None => {}
                    }
                }
                AppEvent::Latency { host, ms } => match ms {
                    Some(ms) => {
                        self.latency.insert(host, ms);
                    }
                    None => {
                        self.latency.remove(&host);
                    }
                },
                AppEvent::Tray(a) => match a {
                    TrayAction::ToggleWindow => self.set_visible(ctx, !self.window_visible),
                    TrayAction::Show => self.set_visible(ctx, true),
                    TrayAction::ToggleForward(id) => {
                        if self.active(id) {
                            self.stop_tunnel(id);
                        } else {
                            self.start(id);
                        }
                    }
                    TrayAction::ToggleGroup(id) => {
                        if self.group_active(id) {
                            self.stop_group(id);
                        } else {
                            self.start_group(id);
                        }
                    }
                    TrayAction::ToggleProfile(id) => {
                        if self.profile_active(id) {
                            self.stop_profile(id);
                        } else {
                            self.start_profile(id);
                        }
                    }
                    TrayAction::ToggleServer(host) => {
                        let ids = self.host_forward_ids(&host);
                        let any = ids.iter().any(|i| self.active(*i));
                        for id in ids {
                            if any {
                                self.stop_tunnel(id);
                            } else {
                                self.start(id);
                            }
                        }
                    }
                    TrayAction::Quit => self.quit(),
                },
                AppEvent::Tunnel(TunnelEvent::Running { id, pid }) => {
                    if self.manager.pid_of(id) == Some(pid) {
                        self.status.insert(id, Status::Running { pid, since: Local::now() });
                    }
                }
                AppEvent::Tunnel(TunnelEvent::Exited { id, pid, code, stopped, stderr }) => {
                    if !self.manager.reap(id, pid) {
                        continue;
                    }
                    let msg = if stderr.trim().is_empty() { "ssh exited unexpectedly".to_string() } else { stderr };
                    self.close_session(id, code, (!stopped).then(|| msg.clone()));
                    if stopped {
                        self.status.insert(id, Status::Stopped);
                        continue;
                    }
                    let name = self.tunnel_name(id);
                    tracing::warn!("{name} exited ({code:?}): {msg}");
                    notify(format!("Tunnel failed: {name}"), msg.lines().last().unwrap_or("").to_string());
                    if self.find_forward(id).is_some_and(|f| f.auto_reconnect) {
                        let stable = matches!(self.status.get(&id), Some(Status::Running { since, .. }) if (Local::now() - *since).num_seconds() >= STABLE_AFTER_SECS);
                        self.schedule_retry(id, stable);
                    } else {
                        self.status.insert(id, Status::Failed(msg));
                    }
                }
            }
        }
    }

    pub(super) fn pick_host(&mut self, alias: String) {
        if let Some(d) = &mut self.group_draft {
            d.ssh_host = alias;
        } else if let Some(d) = &mut self.draft {
            d.ssh_host = alias;
        } else {
            let mut d = Draft::new(self.settings.reconnect_default);
            d.ssh_host = alias;
            self.draft = Some(d);
        }
    }
}
