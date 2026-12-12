//! Tunnel lifecycle: start/stop, reconnect backoff, history sessions, far-end health probes.

use std::time::{Duration, Instant};

use chrono::Local;
use eframe::egui;
use uuid::Uuid;

use super::{App, Forward, Status, HistoryEntry, history, Group, HashSet, AppEvent, MISSES_TO_WARN};

/// Reconnect delay: 1s, 2s, 4s … capped at 60s.
pub(super) fn backoff_secs(attempt: u32) -> u64 {
    (1u64 << attempt.saturating_sub(1).min(6)).min(60)
}

/// Attempt number for the next retry; a tunnel that stayed up long enough restarts the backoff.
pub(super) fn next_attempt(prev: u32, stable: bool) -> u32 {
    if stable { 1 } else { prev + 1 }
}

impl App {
    // ---- tunnel control ------------------------------------------------------------------

    pub(super) fn start(&mut self, id: Uuid) {
        if let Some(f) = self.find_forward(id) {
            self.start_forward(&f, false);
        }
    }

    /// `retry`: called by the backoff timer, so a failure reschedules instead of surfacing and history stays quiet.
    pub(super) fn start_forward(&mut self, f: &Forward, retry: bool) {
        let id = f.id;
        if self.manager.pid_of(id).is_some() {
            return;
        }
        if !retry {
            self.attempts.remove(&id);
            self.due.remove(&id);
        }
        match self.manager.start(f, &self.settings) {
            Ok(()) => {
                tracing::info!("started {}", f.summary());
                self.record_session(f, None);
                self.status.insert(id, Status::Starting);
            }
            Err(e) => {
                tracing::warn!("{} failed to start: {e}", f.name);
                if retry && f.auto_reconnect {
                    self.schedule_retry(id, false);
                } else {
                    if !retry {
                        self.record_session(f, Some(e.clone()));
                    }
                    self.status.insert(id, Status::Failed(e));
                }
            }
        }
    }

    /// `failed`: log a session that never ran (start error), otherwise open one.
    pub(super) fn record_session(&mut self, f: &Forward, failed: Option<String>) {
        let now = Local::now();
        let e = HistoryEntry { session: Uuid::new_v4(), forward: f.clone(), started: now, ended: failed.as_ref().map(|_| now), exit_code: None, error: failed.clone() };
        history::append(&e);
        self.history.push(e.clone());
        if failed.is_none() {
            self.sessions.insert(f.id, e);
        }
    }

    pub(super) fn close_session(&mut self, id: Uuid, code: Option<i32>, error: Option<String>) {
        if let Some(mut e) = self.sessions.remove(&id) {
            e.ended = Some(Local::now());
            e.exit_code = code;
            e.error = error;
            history::append(&e);
            if let Some(slot) = self.history.iter_mut().rev().find(|h| h.session == e.session) {
                *slot = e;
            }
        }
    }

    /// Manual stop: also cancels a pending reconnect.
    pub(super) fn stop_tunnel(&mut self, id: Uuid) {
        self.attempts.remove(&id);
        if self.due.remove(&id).is_some() {
            self.status.insert(id, Status::Stopped);
        }
        self.manager.stop(id);
    }

    pub(super) fn start_group(&mut self, id: Uuid) {
        let todo: Vec<Forward> = self.groups.iter().filter(|g| g.id == id).flat_map(Group::forwards).filter(|f| !self.active(f.id)).collect();
        for f in todo {
            self.start_forward(&f, false);
        }
    }

    pub(super) fn stop_group(&mut self, id: Uuid) {
        let ids: Vec<Uuid> = self.groups.iter().filter(|g| g.id == id).flat_map(Group::forwards).map(|f| f.id).collect();
        for i in ids {
            self.stop_tunnel(i);
        }
    }

    pub(super) fn rerun(&mut self, f: Forward) {
        if let Some(cur) = self.find_forward(f.id) {
            return self.start_forward(&cur, false);
        }
        // Source was deleted: recreate it from the snapshot.
        let mut f = f;
        if self.forwards.iter().any(|o| o.name == f.name) {
            f.name = format!("{} (re-run)", f.name);
        }
        self.status.insert(f.id, Status::Stopped);
        self.forwards.push(f.clone());
        self.save();
        self.start_forward(&f, false);
    }

    pub(super) fn schedule_retry(&mut self, id: Uuid, stable: bool) {
        let n = next_attempt(self.attempts.get(&id).copied().unwrap_or(0), stable);
        self.attempts.insert(id, n);
        self.due.insert(id, Instant::now() + Duration::from_secs(backoff_secs(n)));
        self.status.insert(id, Status::Reconnecting { attempt: n });
    }

    pub(super) fn run_due_retries(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        let ready: Vec<Uuid> = self.due.iter().filter(|(_, t)| **t <= now).map(|(i, _)| *i).collect();
        for id in ready {
            self.due.remove(&id);
            if let Some(f) = self.find_forward(id) { self.start_forward(&f, true) } else {
                self.attempts.remove(&id);
                self.status.insert(id, Status::Stopped);
            }
        }
        if let Some(t) = self.due.values().min() {
            ctx.request_repaint_after(t.saturating_duration_since(now));
        }
    }

    /// Probe the far end of every running tunnel each `health_interval_secs`.
    pub(super) fn run_health(&mut self, ctx: &egui::Context) {
        let running: Vec<Forward> = self.status.iter().filter(|(_, s)| matches!(s, Status::Running { .. })).filter_map(|(id, _)| self.find_forward(*id)).collect();
        self.misses.retain(|id, _| running.iter().any(|f| f.id == *id));
        self.latency.retain(|h, _| running.iter().any(|f| &f.ssh_host == h));
        let secs = self.settings.health_interval_secs;
        if secs == 0 {
            self.misses.clear();
            self.latency.clear();
            return;
        }
        let now = Instant::now();
        if now >= self.next_probe {
            self.next_probe = now + Duration::from_secs(u64::from(secs.max(5)));
            let mut seen = HashSet::new();
            for f in running.iter().filter(|f| seen.insert(f.ssh_host.clone())) {
                let (host, port) = self.ssh_endpoint(f);
                let (bus, alias) = (self.bus.clone(), f.ssh_host.clone());
                std::thread::spawn(move || bus.send(AppEvent::Latency { host: alias, ms: crate::health::latency(&host, port) }));
            }
            for f in running {
                if self.probing.insert(f.id) {
                    let bus = self.bus.clone();
                    std::thread::spawn(move || bus.send(AppEvent::Health { id: f.id, ok: crate::health::probe(&f) }));
                }
            }
        }
        ctx.request_repaint_after(self.next_probe.saturating_duration_since(now));
    }

    /// Where to reach the SSH server of a forward: the resolved config entry if known, else the typed host.
    pub(super) fn ssh_endpoint(&self, f: &Forward) -> (String, u16) {
        if let Some(h) = self.hosts.iter().find(|h| h.alias == f.ssh_host) {
            return (h.hostname.clone(), f.ssh_port.unwrap_or(h.port));
        }
        let host = f.ssh_host.rsplit('@').next().unwrap_or(&f.ssh_host).to_string();
        (host, f.ssh_port.unwrap_or(22))
    }

    pub(super) fn latency_label(&self, host: &str) -> Option<String> {
        self.latency.get(host).map(|ms| format!("{ms} ms"))
    }

    /// Running, but the last probes found nothing listening at the far end.
    pub(super) fn no_listener(&self, id: Uuid) -> bool {
        self.misses.get(&id).is_some_and(|n| *n >= MISSES_TO_WARN) && matches!(self.status.get(&id), Some(Status::Running { .. }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_to_cap() {
        let v: Vec<u64> = (1..=9).map(backoff_secs).collect();
        assert_eq!(v, [1, 2, 4, 8, 16, 32, 60, 60, 60]);
    }

    #[test]
    fn backoff_resets_only_when_stable() {
        assert_eq!(next_attempt(0, false), 1);
        assert_eq!(next_attempt(4, false), 5);
        assert_eq!(next_attempt(4, true), 1);
    }
}

