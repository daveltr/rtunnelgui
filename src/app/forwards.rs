use eframe::egui::{self, Color32, RichText};
use uuid::Uuid;

use super::settings_tab::open_external;
use super::{is_active, port_text, App, Draft, GroupDraft, WARN_COLOR};
use crate::hosts::KnownHost;
use crate::model::{Forward, Group, Kind, Status};
use crate::{ports, service, ssh_config, tunnel};

/// "▾" menu listing known hosts matching what's typed; picking one fills the field.
fn host_menu(ui: &mut egui::Ui, hosts: &[KnownHost], field: &mut String) {
    ui.menu_button("▾", |ui| {
        let q = field.to_lowercase();
        egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
            let mut any = false;
            for h in hosts.iter().filter(|h| q.is_empty() || h.alias.to_lowercase().contains(&q)).take(40) {
                any = true;
                if ui.button(format!("{}  ({}:{})", h.alias, h.hostname, h.port)).clicked() {
                    *field = h.alias.clone();
                    ui.close();
                }
            }
            if !any {
                ui.label("no matching hosts");
            }
        });
    });
}

fn identity_row(ui: &mut egui::Ui, field: &mut String) {
    ui.horizontal(|ui| {
        ui.text_edit_singleline(field);
        if ui.button("Browse…").clicked() {
            if let Some(p) = rfd::FileDialog::new().set_directory(directories::BaseDirs::new().map(|d| d.home_dir().join(".ssh")).unwrap_or_default()).pick_file() {
                *field = p.to_string_lossy().into_owned();
            }
        }
    });
}

impl App {
    pub(super) fn groups_section(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading("Favorite groups");
            if ui.button("➕ Add group").clicked() {
                self.group_draft = Some(GroupDraft::new(self.settings.reconnect_default));
            }
        });
        let mut action: Option<(&str, Uuid)> = None;
        for g in &self.groups {
            let fwds = g.forwards();
            let st = |f: &Forward| self.status.get(&f.id).cloned().unwrap_or(Status::Stopped);
            let running = fwds.iter().filter(|f| matches!(st(f), Status::Running { .. })).count();
            let active = fwds.iter().filter(|f| is_active(&st(f))).count();
            let ports: Vec<String> = g.ports.iter().map(|p| if p.local == p.remote { p.local.to_string() } else { format!("{}:{}", p.local, p.remote) }).collect();
            let dead: Vec<String> = fwds.iter().filter(|f| self.no_listener(f.id)).map(|f| f.bind_port.to_string()).collect();
            ui.horizontal(|ui| {
                let color = if !dead.is_empty() { WARN_COLOR } else if running == fwds.len() { Color32::GREEN } else if active > 0 { Color32::YELLOW } else { Color32::GRAY };
                ui.label(RichText::new("●").color(color));
                ui.strong(&g.name);
                ui.label(format!("{} — ports {} ({running}/{} running)", g.ssh_host, ports.join(", "), fwds.len()));
                if let Some(l) = self.latency_label(&g.ssh_host) {
                    ui.weak(l).on_hover_text("TCP connect time to the SSH server");
                }
                if !dead.is_empty() {
                    ui.colored_label(WARN_COLOR, format!("⚠ no listener at target: {}", dead.join(", ")));
                }
                if active < fwds.len() && ui.button("Start").clicked() {
                    action = Some(("start", g.id));
                }
                if active > 0 && ui.button("Stop").clicked() {
                    action = Some(("stop", g.id));
                }
                if ui.button("Edit").clicked() {
                    action = Some(("edit", g.id));
                }
                if ui.button("Delete").clicked() {
                    action = Some(("delete", g.id));
                }
            });
            for f in &fwds {
                if let Status::Failed(e) = st(f) {
                    ui.colored_label(Color32::LIGHT_RED, format!("    {}: {e}", f.name));
                }
            }
        }
        ui.separator();
        match action {
            Some(("start", id)) => self.start_group(id),
            Some(("stop", id)) => self.stop_group(id),
            Some(("edit", id)) => self.group_draft = self.groups.iter().find(|g| g.id == id).map(GroupDraft::from),
            Some(("delete", id)) => self.confirm_delete_group = Some(id),
            _ => {}
        }
    }

    pub(super) fn forwards_tab(&mut self, ui: &mut egui::Ui) {
        self.profiles_section(ui);
        self.groups_section(ui);
        ui.horizontal(|ui| {
            ui.heading("Forwards");
            if ui.button("➕ Add forward").clicked() {
                self.draft = Some(Draft::new(self.settings.reconnect_default));
            }
            ui.toggle_value(&mut self.show_hosts, "Hosts panel");
        });
        ui.add_space(6.0);

        let mut action: Option<(&str, Uuid)> = None;
        let mut host_action: Option<(bool, String)> = None; // (start?, ssh host)
        let mut delete_host: Option<String> = None;
        // Servers in order of first appearance.
        let mut servers: Vec<&str> = vec![];
        for f in &self.forwards {
            if !servers.contains(&f.ssh_host.as_str()) {
                servers.push(&f.ssh_host);
            }
        }
        for host in servers {
            let fwds: Vec<&Forward> = self.forwards.iter().filter(|f| f.ssh_host == host).collect();
            let st = |f: &Forward| self.status.get(&f.id).cloned().unwrap_or(Status::Stopped);
            let running = fwds.iter().filter(|f| matches!(st(f), Status::Running { .. })).count();
            let active = fwds.iter().filter(|f| is_active(&st(f))).count();
            let failed = fwds.iter().any(|f| matches!(st(f), Status::Failed(_)));
            let dead = fwds.iter().filter(|f| self.no_listener(f.id)).count();
            let id = ui.make_persistent_id(("server", host));
            egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, false)
                .show_header(ui, |ui| {
                    let color = if failed { Color32::RED } else if dead > 0 { WARN_COLOR } else if running == fwds.len() { Color32::GREEN } else if active > 0 { Color32::YELLOW } else { Color32::GRAY };
                    ui.strong(host);
                    ui.label(RichText::new("●").color(color)).on_hover_text(format!("{running}/{} running", fwds.len()));
                    // Per-server menu; more server-level items can go here later.
                    egui::containers::menu::MenuButton::from_button(egui::Button::new("⚙").frame(false)).ui(ui, |ui| {
                        if active < fwds.len() && ui.button("▶ Start all").clicked() {
                            host_action = Some((true, host.to_string()));
                            ui.close();
                        }
                        if active > 0 && ui.button("■ Stop all").clicked() {
                            host_action = Some((false, host.to_string()));
                            ui.close();
                        }
                        ui.separator();
                        if ui.button("Delete all forwards…").clicked() {
                            delete_host = Some(host.to_string());
                            ui.close();
                        }
                    });
                    ui.label(format!("({running}/{} running)", fwds.len()));
                    if let Some(l) = self.latency_label(host) {
                        ui.weak(l).on_hover_text("TCP connect time to the SSH server");
                    }
                    if dead > 0 {
                        ui.colored_label(WARN_COLOR, format!("⚠ {dead} without listener"));
                    }
                })
                .body(|ui| {
                    egui::Grid::new(("fwds", host)).striped(true).num_columns(4).show(ui, |ui| {
                        for f in &fwds {
                            let stt = st(f);
                            let dead = self.no_listener(f.id);
                            let (color, tip) = match &stt {
                                Status::Stopped => (Color32::GRAY, "stopped".to_string()),
                                Status::Starting => (Color32::YELLOW, "starting".into()),
                                Status::Reconnecting { attempt } => (Color32::YELLOW, format!("reconnecting (attempt {attempt})")),
                                Status::Running { .. } if dead => (WARN_COLOR, format!("running, but nothing is listening at {}:{}", f.target_host, f.target_port)),
                                Status::Running { pid, since } => (Color32::GREEN, format!("running (pid {pid}) since {}", since.format("%H:%M:%S"))),
                                Status::Failed(e) => (Color32::RED, e.clone()),
                            };
                            ui.label(RichText::new("●").color(color)).on_hover_text(tip);
                            ui.label(&f.name);
                            ui.horizontal(|ui| {
                                ui.label(f.spec());
                                if let Some(s) = service::detect(f.target_port).filter(|_| f.kind == Kind::Local) {
                                    ui.weak(format!("[{}]", s.name));
                                }
                                if dead {
                                    ui.colored_label(WARN_COLOR, "⚠ no listener at target");
                                }
                            });
                            ui.horizontal(|ui| {
                                if is_active(&stt) {
                                    if ui.button("Stop").clicked() {
                                        action = Some(("stop", f.id));
                                    }
                                } else if ui.button("Start").clicked() {
                                    action = Some(("start", f.id));
                                }
                                if ui.button("Edit").clicked() {
                                    action = Some(("edit", f.id));
                                }
                                if ui.button("Delete").clicked() {
                                    action = Some(("delete", f.id));
                                }
                                if f.kind == Kind::Local {
                                    egui::containers::menu::MenuButton::from_button(egui::Button::new("⚙").frame(false)).ui(ui, |ui| {
                                        let web = service::detect(f.target_port).map_or(true, |s| s.web);
                                        if web && ui.add_enabled(is_active(&stt), egui::Button::new("Open in browser")).clicked() {
                                            open_external(f.url());
                                            ui.close();
                                        }
                                        if let Some(cs) = service::connection_string(f) {
                                            if ui.button("Copy connection string").clicked() {
                                                ui.ctx().copy_text(cs);
                                                ui.close();
                                            }
                                        }
                                        if ui.button("Copy address").clicked() {
                                            ui.ctx().copy_text(f.local_addr());
                                            ui.close();
                                        }
                                    });
                                }
                            });
                            ui.end_row();
                        }
                    });
                });
        }

        // Failed forwards: show the error under the table so it's readable, not hover-only.
        for f in &self.forwards {
            if let Some(Status::Failed(e)) = self.status.get(&f.id) {
                ui.colored_label(Color32::LIGHT_RED, format!("{}: {e}", f.name));
            }
        }

        if delete_host.is_some() {
            self.confirm_delete_host = delete_host;
        }
        if let Some((start, host)) = host_action {
            let ids: Vec<Uuid> = self.forwards.iter().filter(|f| f.ssh_host == host).map(|f| f.id).collect();
            for id in ids {
                match (start, self.active(id)) {
                    (true, false) => self.start(id),
                    (false, true) => self.stop_tunnel(id),
                    _ => {}
                }
            }
        }
        match action {
            Some(("start", id)) => self.start(id),
            Some(("stop", id)) => self.stop_tunnel(id),
            Some(("edit", id)) => self.draft = self.forward(id).map(Draft::from),
            Some(("delete", id)) => self.confirm_delete = Some(id),
            _ => {}
        }
    }

    /// Latest forwards first: history, then the saved list.
    fn recent_forwards(&self) -> impl Iterator<Item = &Forward> {
        self.history.iter().rev().map(|e| &e.forward).chain(self.forwards.iter().rev())
    }

    pub(super) fn draft_window(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.draft.take() else { return };
        let hosts = self.all_hosts();
        let targets = self.targets();
        // New forward, host just picked: seed the advanced fields from the last forward to that host.
        let host = d.ssh_host.trim().to_string();
        if d.is_new && host != d.inherited_for {
            if let Some(f) = self.recent_forwards().find(|f| f.ssh_host == host) {
                d.ssh_port = f.ssh_port.map(|p| p.to_string()).unwrap_or_default();
                d.identity = f.identity.as_ref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
                d.extra_opts = f.extra_opts.join(" ");
                d.auto_reconnect = f.auto_reconnect;
            }
            d.inherited_for = host.clone();
        }
        // Ports already used with this host and type: one click fills the Port field.
        let mut chips: Vec<String> = vec![];
        if !host.is_empty() {
            for f in self.recent_forwards().filter(|f| f.ssh_host == host && f.kind == d.kind) {
                let t = port_text(f.bind_port, (f.kind != Kind::Dynamic).then_some(f.target_port));
                if !chips.contains(&t) {
                    chips.push(t);
                }
            }
            chips.truncate(8);
        }
        let mut open = true;
        let (mut save, mut cancel) = (false, false);
        egui::Window::new(if d.is_new { "Add forward" } else { "Edit forward" }).open(&mut open).collapsible(false).show(ctx, |ui| {
            egui::Grid::new("draft").num_columns(2).show(ui, |ui| {
                ui.label("SSH host");
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut d.ssh_host).hint_text("alias or user@host"));
                    host_menu(ui, &hosts, &mut d.ssh_host);
                });
                ui.end_row();
                ui.label("Type");
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut d.kind, Kind::Local, "Local -L");
                    ui.selectable_value(&mut d.kind, Kind::Remote, "Remote -R");
                    ui.selectable_value(&mut d.kind, Kind::Dynamic, "Dynamic -D");
                });
                ui.end_row();
                ui.label("Port");
                ui.horizontal(|ui| {
                    let hint = if d.kind == Kind::Dynamic { "1080" } else { "3000 or 8080:80" };
                    ui.add(egui::TextEdit::singleline(&mut d.port).desired_width(110.0).hint_text(hint));
                    if ui.button("Pick free").clicked() {
                        if let Some(p) = ports::pick_free() {
                            d.port = p.to_string();
                        }
                    }
                });
                ui.end_row();
            });
            if d.kind != Kind::Dynamic {
                ui.weak("One number forwards the same port on both sides; local:remote sets them apart.");
            }
            if !chips.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    ui.weak("Used with this host:");
                    for c in &chips {
                        if ui.small_button(c).clicked() {
                            d.port = c.clone();
                        }
                    }
                });
            }

            let parsed = d.to_forward(&self.forwards);
            if let Ok(f) = &parsed {
                if f.kind != Kind::Remote {
                    let warnings = self.conflicts(&[f.bind_port], &[f.id]);
                    for w in &warnings {
                        ui.colored_label(Color32::YELLOW, w);
                    }
                    if !warnings.is_empty() {
                        if let Some(next) = (f.bind_port.saturating_add(1)..=u16::MAX).find(|p| !self.ports.iter().any(|x| x.port == *p)) {
                            if ui.small_button(format!("Use {next}")).clicked() {
                                d.port = port_text(next, (f.kind != Kind::Dynamic).then_some(f.target_port));
                            }
                        }
                    }
                }
            }

            ui.separator();
            match &parsed {
                Ok(f) => {
                    let config = ssh_config::dir().map(|d| format!("-F \"{}\" ", d.join("config").display())).unwrap_or_default();
                    let cmd = format!("ssh {config}{}", tunnel::build_args(f).join(" "));
                    ui.label("Command:");
                    ui.add(egui::Label::new(RichText::new(&cmd).monospace()).wrap());
                    if ui.small_button("Copy").clicked() {
                        // The pasted command needs the config copy to exist, even before the first start.
                        if let Err(e) = ssh_config::dir().and_then(|d| ssh_config::write(&d)) {
                            tracing::warn!("cannot prepare ssh config: {e:#}");
                        }
                        ctx.copy_text(cmd);
                    }
                }
                Err(e) => {
                    ui.colored_label(Color32::LIGHT_RED, e);
                }
            }

            egui::CollapsingHeader::new("Advanced").id_salt(("adv", d.id)).default_open(!d.is_new).show(ui, |ui| {
                egui::Grid::new("draft_adv").num_columns(2).show(ui, |ui| {
                    ui.label("Name");
                    let auto = d.auto_name();
                    ui.add(egui::TextEdit::singleline(&mut d.name).hint_text(auto));
                    ui.end_row();
                    ui.label("Bind address");
                    ui.add(egui::TextEdit::singleline(&mut d.bind_addr).hint_text("127.0.0.1"));
                    ui.end_row();
                    if d.kind != Kind::Dynamic {
                        ui.label("Target host");
                        ui.horizontal(|ui| {
                            ui.text_edit_singleline(&mut d.target_host);
                            ui.menu_button("▾", |ui| {
                                egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                                    if targets.is_empty() {
                                        ui.label("no previous targets");
                                    }
                                    for (h, p) in &targets {
                                        if ui.button(format!("{h}:{p}")).clicked() {
                                            d.target_host = h.clone();
                                            let local = d.port.split(':').next().unwrap_or_default().trim();
                                            d.port = match local.parse::<u16>() {
                                                Ok(l) => port_text(l, Some(*p)),
                                                Err(_) => p.to_string(),
                                            };
                                            ui.close();
                                        }
                                    }
                                });
                            });
                        });
                        ui.end_row();
                    }
                    ui.label("SSH port");
                    ui.add(egui::TextEdit::singleline(&mut d.ssh_port).desired_width(70.0).hint_text("22"));
                    ui.end_row();
                    ui.label("Identity file");
                    identity_row(ui, &mut d.identity);
                    ui.end_row();
                    ui.label("Extra options");
                    ui.add(egui::TextEdit::singleline(&mut d.extra_opts).hint_text("-J bastion"));
                    ui.end_row();
                    ui.label("");
                    ui.checkbox(&mut d.auto_reconnect, "Reconnect automatically");
                    ui.end_row();
                    ui.label("");
                    ui.checkbox(&mut d.auto_start, "Start on launch");
                    ui.end_row();
                });
            });
            ui.horizontal(|ui| {
                save = ui.add_enabled(parsed.is_ok(), egui::Button::new("Save")).clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });

        if save {
            if let Ok(f) = d.to_forward(&self.forwards) {
                match self.forwards.iter_mut().find(|x| x.id == f.id) {
                    Some(slot) => *slot = f,
                    None => {
                        self.status.insert(f.id, Status::Stopped);
                        self.forwards.push(f);
                    }
                }
                self.save();
                return;
            }
        }
        if open && !cancel {
            self.draft = Some(d);
        }
    }

    pub(super) fn group_window(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.group_draft.take() else { return };
        let hosts = self.all_hosts();
        let mut open = true;
        let (mut save, mut cancel) = (false, false);
        egui::Window::new(if d.is_new { "Add group" } else { "Edit group" }).open(&mut open).collapsible(false).show(ctx, |ui| {
            egui::Grid::new("gdraft").num_columns(2).show(ui, |ui| {
                ui.label("Name");
                ui.text_edit_singleline(&mut d.name);
                ui.end_row();
                ui.label("SSH host");
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut d.ssh_host).hint_text("alias or user@host"));
                    host_menu(ui, &hosts, &mut d.ssh_host);
                });
                ui.end_row();
                ui.label("Ports");
                ui.add(egui::TextEdit::singleline(&mut d.ports).hint_text("3000 9002 80   (or 8080:80 local:remote)"));
                ui.end_row();
                ui.label("SSH port");
                ui.add(egui::TextEdit::singleline(&mut d.ssh_port).desired_width(70.0).hint_text("22"));
                ui.end_row();
                ui.label("Identity file");
                identity_row(ui, &mut d.identity);
                ui.end_row();
                ui.label("Extra options");
                ui.add(egui::TextEdit::singleline(&mut d.extra_opts).hint_text("-J bastion"));
                ui.end_row();
                ui.label("");
                ui.checkbox(&mut d.auto_start, "Start on launch");
                ui.end_row();
                ui.label("");
                ui.checkbox(&mut d.auto_reconnect, "Reconnect automatically");
                ui.end_row();
            });
            let parsed = d.to_group(&self.groups);
            match &parsed {
                Ok(g) => {
                    let fwds = g.forwards();
                    let locals: Vec<u16> = g.ports.iter().map(|p| p.local).collect();
                    let own: Vec<Uuid> = fwds.iter().map(|f| f.id).collect();
                    for w in self.conflicts(&locals, &own) {
                        ui.colored_label(Color32::YELLOW, w);
                    }
                }
                Err(e) => {
                    ui.colored_label(Color32::LIGHT_RED, e);
                }
            }
            ui.horizontal(|ui| {
                save = ui.add_enabled(parsed.is_ok(), egui::Button::new("Save")).clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
        if save {
            if let Ok(g) = d.to_group(&self.groups) {
                match self.groups.iter().position(|x| x.id == g.id) {
                    Some(i) => {
                        // Ports removed by the edit must not keep running.
                        let keep: Vec<Uuid> = g.forwards().iter().map(|f| f.id).collect();
                        for f in self.groups[i].forwards().into_iter().filter(|f| !keep.contains(&f.id)) {
                            self.stop_tunnel(f.id);
                        }
                        self.groups[i] = g;
                    }
                    None => self.groups.push(g),
                }
                self.save_groups();
                return;
            }
        }
        if open && !cancel {
            self.group_draft = Some(d);
        }
    }

    pub(super) fn delete_window(&mut self, ctx: &egui::Context) {
        let Some(id) = self.confirm_delete else { return };
        let name = self.forward(id).map(|f| f.name.clone()).unwrap_or_default();
        let mut close = false;
        egui::Window::new("Delete forward").collapsible(false).resizable(false).show(ctx, |ui| {
            ui.label(format!("Delete \"{name}\"? A running tunnel will be stopped."));
            ui.horizontal(|ui| {
                if ui.button("Delete").clicked() {
                    self.stop_tunnel(id);
                    self.forwards.retain(|f| f.id != id);
                    self.status.remove(&id);
                    self.save();
                    close = true;
                }
                close |= ui.button("Cancel").clicked();
            });
        });
        if close {
            self.confirm_delete = None;
        }
    }

    pub(super) fn delete_host_window(&mut self, ctx: &egui::Context) {
        let Some(host) = self.confirm_delete_host.clone() else { return };
        let ids: Vec<Uuid> = self.forwards.iter().filter(|f| f.ssh_host == host).map(|f| f.id).collect();
        let mut close = false;
        egui::Window::new("Delete all forwards").collapsible(false).resizable(false).show(ctx, |ui| {
            ui.label(format!("Delete all {} forwards on \"{host}\"? Running tunnels will be stopped. Groups are kept.", ids.len()));
            ui.horizontal(|ui| {
                if ui.button("Delete all").clicked() {
                    for id in &ids {
                        self.stop_tunnel(*id);
                        self.status.remove(id);
                    }
                    self.forwards.retain(|f| f.ssh_host != host);
                    self.save();
                    close = true;
                }
                close |= ui.button("Cancel").clicked();
            });
        });
        if close {
            self.confirm_delete_host = None;
        }
    }

    pub(super) fn delete_group_window(&mut self, ctx: &egui::Context) {
        let Some(id) = self.confirm_delete_group else { return };
        let Some(g) = self.groups.iter().find(|g| g.id == id).cloned() else {
            self.confirm_delete_group = None;
            return;
        };
        let mut close = false;
        egui::Window::new("Delete group").collapsible(false).resizable(false).show(ctx, |ui| {
            ui.label(format!("Delete group \"{}\"? Its running tunnels will be stopped.", g.name));
            ui.horizontal(|ui| {
                if ui.button("Delete").clicked() {
                    self.delete_group(&g);
                    close = true;
                }
                close |= ui.button("Cancel").clicked();
            });
        });
        if close {
            self.confirm_delete_group = None;
        }
    }

    fn delete_group(&mut self, g: &Group) {
        for f in g.forwards() {
            self.stop_tunnel(f.id);
            self.status.remove(&f.id);
        }
        self.groups.retain(|x| x.id != g.id);
        self.save_groups();
    }
}
