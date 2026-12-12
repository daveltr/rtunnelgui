use eframe::egui;

use super::App;
use crate::model::{Forward, Status};
use crate::transfer::{self, Bundle};
use crate::tunnel;
use uuid::Uuid;

fn set_launch_at_login(enable: bool) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let al = auto_launch::AutoLaunchBuilder::new()
        .set_app_name("SSH Tunnel Manager")
        .set_app_path(&exe.to_string_lossy())
        .build()
        .map_err(|e| e.to_string())?;
    if enable { al.enable() } else { al.disable() }.map_err(|e| e.to_string())
}

/// Hand a folder or URL to the OS (default file manager or browser).
pub(super) fn open_external(target: impl AsRef<std::ffi::OsStr>) {
    let opener = if cfg!(target_os = "macos") { "open" } else if cfg!(windows) { "explorer" } else { "xdg-open" };
    let _ = std::process::Command::new(opener).arg(target).spawn();
}

fn open_folder(p: &std::path::Path) {
    let _ = std::fs::create_dir_all(p);
    open_external(p);
}

impl App {
    pub(super) fn settings_tab(&mut self, ui: &mut egui::Ui) {
        let before = self.settings.clone();
        egui::Grid::new("settings").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label("ssh binary");
            ui.vertical(|ui| {
                let mut path = self.settings.ssh_path.as_ref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
                let detected = tunnel::detect_ssh().map(|p| p.display().to_string()).unwrap_or_else(|| "not found on PATH".into());
                ui.add(egui::TextEdit::singleline(&mut path).hint_text(format!("auto-detect ({detected})")).desired_width(360.0));
                self.settings.ssh_path = Some(path.trim().into()).filter(|p: &std::path::PathBuf| !p.as_os_str().is_empty());
            });
            ui.end_row();

            ui.label("SSH_AUTH_SOCK");
            let mut sock = self.settings.ssh_auth_sock.clone().unwrap_or_default();
            ui.add(egui::TextEdit::singleline(&mut sock).hint_text("inherit (macOS: asks launchd)").desired_width(360.0));
            self.settings.ssh_auth_sock = Some(sock.trim().to_string()).filter(|s| !s.is_empty());
            ui.end_row();

            ui.label("");
            ui.checkbox(&mut self.settings.start_minimized, "Start minimized to tray");
            ui.end_row();
            ui.label("");
            ui.checkbox(&mut self.settings.launch_at_login, "Launch at login");
            ui.end_row();
            ui.label("");
            ui.checkbox(&mut self.settings.reconnect_default, "Reconnect automatically by default (new forwards)");
            ui.end_row();
            ui.label("Far-end check");
            ui.horizontal(|ui| {
                ui.add(egui::DragValue::new(&mut self.settings.health_interval_secs).range(0..=600).suffix(" s"));
                ui.label("0 = off, otherwise at least 5. Warns when a running tunnel has no listener at its target.");
            });
            ui.end_row();
        });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button("Open config folder").clicked() {
                if let Ok(p) = crate::store::config_dir() {
                    open_folder(&p);
                }
            }
            if ui.button("Open data folder (history, logs)").clicked() {
                if let Ok(p) = crate::store::data_dir() {
                    open_folder(&p);
                }
            }
        });
        ui.small("Changes to the ssh path apply to tunnels started afterwards.");
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button("Export forwards…").clicked() {
                self.export_bundle();
            }
            if ui.button("Import…").clicked() {
                self.import_bundle();
            }
            if ui.button("Import from ~/.ssh/config").clicked() {
                self.import_ssh_config();
            }
        });
        ui.small("Export/import covers forwards, groups and profiles (JSON). Import adds new items and skips ones already present.");

        // Persist on change (text fields save per keystroke; the file is tiny).
        let s = &self.settings;
        let changed = s.ssh_path != before.ssh_path
            || s.ssh_auth_sock != before.ssh_auth_sock
            || s.start_minimized != before.start_minimized
            || s.launch_at_login != before.launch_at_login
            || s.reconnect_default != before.reconnect_default
            || s.health_interval_secs != before.health_interval_secs;
        if changed {
            if s.launch_at_login != before.launch_at_login {
                if let Err(e) = set_launch_at_login(s.launch_at_login) {
                    self.notice = Some(format!("launch at login: {e}"));
                    self.settings.launch_at_login = before.launch_at_login;
                }
            }
            self.save_settings();
        }
    }
}

impl App {
    fn export_bundle(&mut self) {
        let Some(path) = rfd::FileDialog::new().set_file_name("ssh-tunnel-manager.json").add_filter("JSON", &["json"]).save_file() else { return };
        let b = Bundle { forwards: self.forwards.clone(), groups: self.groups.clone(), profiles: self.profiles.clone() };
        let r = serde_json::to_vec_pretty(&b).map_err(anyhow::Error::from).and_then(|j| std::fs::write(&path, j).map_err(Into::into));
        self.notice = Some(match r {
            Ok(()) => format!("Exported {} forwards, {} groups, {} profiles to {}", b.forwards.len(), b.groups.len(), b.profiles.len(), path.display()),
            Err(e) => format!("export failed: {e:#}"),
        });
    }

    fn import_bundle(&mut self) {
        let Some(path) = rfd::FileDialog::new().add_filter("JSON", &["json"]).pick_file() else { return };
        let r = std::fs::read(&path).map_err(anyhow::Error::from).and_then(|b| serde_json::from_slice::<Bundle>(&b).map_err(Into::into));
        match r {
            Ok(b) => self.apply_import(b, &path.display().to_string()),
            Err(e) => self.notice = Some(format!("import failed: {e:#}")),
        }
    }

    fn import_ssh_config(&mut self) {
        let forwards = transfer::from_ssh_config();
        if forwards.is_empty() {
            self.notice = Some("no LocalForward/RemoteForward/DynamicForward lines found in ~/.ssh/config".into());
            return;
        }
        // Same Host+port seen before (an earlier import) counts as present: ids are random, so compare content.
        let new: Vec<Forward> = forwards.into_iter().filter(|f| !self.forwards.iter().any(|x| (x.ssh_host.as_str(), x.kind, x.bind_port) == (f.ssh_host.as_str(), f.kind, f.bind_port))).collect();
        self.apply_import(Bundle { forwards: new, ..Default::default() }, "~/.ssh/config");
    }

    fn apply_import(&mut self, b: Bundle, source: &str) {
        let before: Vec<Uuid> = self.forwards.iter().map(|f| f.id).collect();
        let m = transfer::merge(b, &mut self.forwards, &mut self.groups, &mut self.profiles);
        for f in self.forwards.iter().filter(|f| !before.contains(&f.id)) {
            self.status.insert(f.id, Status::Stopped);
        }
        self.save();
        self.save_groups();
        self.save_profiles();
        self.notice = Some(format!("Imported {} new item(s) from {source}; {} already present", m.added, m.skipped));
    }
}
