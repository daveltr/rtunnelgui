use std::collections::HashSet;

use eframe::egui::{self, Color32, RichText};
use uuid::Uuid;

use super::{is_active, App};
use crate::model::{Group, Profile};

/// Checkbox state of the profile dialog.
pub(super) struct ProfileDraft {
    id: Uuid,
    is_new: bool,
    name: String,
    forwards: HashSet<Uuid>,
    groups: HashSet<Uuid>,
}

impl ProfileDraft {
    fn new() -> Self {
        Self { id: Uuid::new_v4(), is_new: true, name: String::new(), forwards: HashSet::new(), groups: HashSet::new() }
    }

    fn from(p: &Profile) -> Self {
        Self { id: p.id, is_new: false, name: p.name.clone(), forwards: p.forwards.iter().copied().collect(), groups: p.groups.iter().copied().collect() }
    }
}

fn toggle(set: &mut HashSet<Uuid>, id: Uuid, on: bool) {
    if on {
        set.insert(id);
    } else {
        set.remove(&id);
    }
}

impl App {
    /// Forward ids a profile covers right now (members that were deleted are ignored).
    fn profile_forward_ids(&self, p: &Profile) -> Vec<Uuid> {
        let mut ids: Vec<Uuid> = p.forwards.iter().copied().filter(|id| self.forwards.iter().any(|f| f.id == *id)).collect();
        ids.extend(self.groups.iter().filter(|g| p.groups.contains(&g.id)).flat_map(Group::forwards).map(|f| f.id));
        ids
    }

    pub(super) fn profile_active(&self, id: Uuid) -> bool {
        self.profiles.iter().find(|p| p.id == id).is_some_and(|p| self.profile_forward_ids(p).into_iter().any(|i| self.active(i)))
    }

    pub(super) fn start_profile(&mut self, id: Uuid) {
        let Some(p) = self.profiles.iter().find(|p| p.id == id) else { return };
        for fid in self.profile_forward_ids(p) {
            if !self.active(fid) {
                self.start(fid);
            }
        }
    }

    pub(super) fn stop_profile(&mut self, id: Uuid) {
        let Some(p) = self.profiles.iter().find(|p| p.id == id) else { return };
        for fid in self.profile_forward_ids(p) {
            self.stop_tunnel(fid);
        }
    }

    pub(super) fn profiles_section(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading("Profiles");
            if ui.button("➕ Add profile").clicked() {
                self.profile_draft = Some(ProfileDraft::new());
            }
        });
        let mut action: Option<(&str, Uuid)> = None;
        for p in &self.profiles {
            let ids = self.profile_forward_ids(p);
            let active = ids.iter().filter(|i| self.status.get(i).is_some_and(is_active)).count();
            ui.horizontal(|ui| {
                let color = if active == 0 { Color32::GRAY } else if active == ids.len() { Color32::GREEN } else { Color32::YELLOW };
                ui.label(RichText::new("●").color(color));
                ui.strong(&p.name);
                ui.label(format!("({active}/{} running)", ids.len()));
                if active < ids.len() && ui.button("Start").clicked() {
                    action = Some(("start", p.id));
                }
                if active > 0 && ui.button("Stop").clicked() {
                    action = Some(("stop", p.id));
                }
                if ui.button("Edit").clicked() {
                    action = Some(("edit", p.id));
                }
                if ui.button("Delete").clicked() {
                    action = Some(("delete", p.id));
                }
            });
        }
        ui.separator();
        match action {
            Some(("start", id)) => self.start_profile(id),
            Some(("stop", id)) => self.stop_profile(id),
            Some(("edit", id)) => self.profile_draft = self.profiles.iter().find(|p| p.id == id).map(ProfileDraft::from),
            Some(("delete", id)) => {
                // Members are untouched, so no confirmation.
                self.profiles.retain(|p| p.id != id);
                self.save_profiles();
            }
            _ => {}
        }
    }

    pub(super) fn profile_window(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.profile_draft.take() else { return };
        let mut open = true;
        let (mut save, mut cancel) = (false, false);
        egui::Window::new(if d.is_new { "Add profile" } else { "Edit profile" }).open(&mut open).collapsible(false).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label("Name");
                ui.text_edit_singleline(&mut d.name);
            });
            ui.separator();
            ui.label("Forwards and groups in this profile:");
            egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                for f in &self.forwards {
                    let mut on = d.forwards.contains(&f.id);
                    if ui.checkbox(&mut on, format!("{}  ({})", f.name, f.ssh_host)).changed() {
                        toggle(&mut d.forwards, f.id, on);
                    }
                }
                for g in &self.groups {
                    let mut on = d.groups.contains(&g.id);
                    if ui.checkbox(&mut on, format!("★ {}  ({} ports, {})", g.name, g.ports.len(), g.ssh_host)).changed() {
                        toggle(&mut d.groups, g.id, on);
                    }
                }
                if self.forwards.is_empty() && self.groups.is_empty() {
                    ui.label("Add a forward or group first.");
                }
            });
            ui.horizontal(|ui| {
                save = ui.add_enabled(!d.name.trim().is_empty(), egui::Button::new("Save")).clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
        if save {
            let p = Profile {
                id: d.id,
                name: d.name.trim().into(),
                // Keep list order stable: follow the forwards/groups lists, not set order.
                forwards: self.forwards.iter().map(|f| f.id).filter(|i| d.forwards.contains(i)).collect(),
                groups: self.groups.iter().map(|g| g.id).filter(|i| d.groups.contains(i)).collect(),
            };
            match self.profiles.iter_mut().find(|x| x.id == p.id) {
                Some(slot) => *slot = p,
                None => self.profiles.push(p),
            }
            self.save_profiles();
            return;
        }
        if open && !cancel {
            self.profile_draft = Some(d);
        }
    }
}
