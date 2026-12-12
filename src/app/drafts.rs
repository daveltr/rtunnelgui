//! Dialog drafts: text-field mirrors of `Forward`/`Group` plus their parsing. No egui here.

use uuid::Uuid;

use crate::model::{parse_ports, Forward, Group, Kind};

pub(super) fn opt(s: &str) -> Option<String> {
    Some(s.trim().to_string()).filter(|s| !s.is_empty())
}

pub(super) fn parse_port(label: &str, s: &str) -> Result<u16, String> {
    match s.trim().parse::<u16>() {
        Ok(p) if p >= 1 => Ok(p),
        _ => Err(format!("{label} must be a port 1–65535")),
    }
}

/// "8080" → (8080, 8080); "8080:80" → (8080, 80). Dynamic takes one port; its target is 0.
pub(super) fn parse_port_pair(s: &str, dynamic: bool) -> Result<(u16, u16), String> {
    let (l, r) = match s.split_once(':') {
        Some((l, r)) => (l, Some(r)),
        None => (s, None),
    };
    let local = parse_port("port", l)?;
    match (dynamic, r) {
        (true, Some(_)) => Err("dynamic takes one port".into()),
        (true, None) => Ok((local, 0)),
        (false, r) => Ok((local, r.map(|r| parse_port("remote port", r)).transpose()?.unwrap_or(local))),
    }
}

/// Inverse of `parse_port_pair`.
pub(super) fn port_text(local: u16, remote: Option<u16>) -> String {
    match remote {
        Some(r) if r != local => format!("{local}:{r}"),
        _ => local.to_string(),
    }
}

/// Text-field mirror of a `Forward` while the dialog is open.
pub(super) struct Draft {
    pub(super) id: Uuid,
    pub(super) is_new: bool,
    pub(super) name: String,
    pub(super) kind: Kind,
    pub(super) bind_addr: String,
    /// "3000" (same both sides) or "8080:80" (local:remote).
    pub(super) port: String,
    pub(super) target_host: String,
    pub(super) ssh_host: String,
    pub(super) ssh_port: String,
    pub(super) identity: String,
    pub(super) extra_opts: String,
    pub(super) auto_start: bool,
    pub(super) auto_reconnect: bool,
    /// Host whose last forward already seeded the advanced fields.
    pub(super) inherited_for: String,
}

impl Draft {
    pub(super) fn new(reconnect_default: bool) -> Self {
        Self {
            id: Uuid::new_v4(),
            is_new: true,
            name: String::new(),
            kind: Kind::Local,
            bind_addr: String::new(),
            port: String::new(),
            target_host: "localhost".into(),
            ssh_host: String::new(),
            ssh_port: String::new(),
            identity: String::new(),
            extra_opts: String::new(),
            auto_start: false,
            auto_reconnect: reconnect_default,
            inherited_for: String::new(),
        }
    }

    pub(super) fn from(f: &Forward) -> Self {
        Self {
            id: f.id,
            is_new: false,
            name: f.name.clone(),
            kind: f.kind,
            bind_addr: f.bind_addr.clone().unwrap_or_default(),
            port: port_text(f.bind_port, (f.kind != Kind::Dynamic).then_some(f.target_port)),
            target_host: f.target_host.clone(),
            ssh_host: f.ssh_host.clone(),
            ssh_port: f.ssh_port.map(|p| p.to_string()).unwrap_or_default(),
            identity: f.identity.as_ref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
            extra_opts: f.extra_opts.join(" "),
            auto_start: f.auto_start,
            auto_reconnect: f.auto_reconnect,
            inherited_for: f.ssh_host.clone(),
        }
    }

    /// Name used when the field is left empty.
    pub(super) fn auto_name(&self) -> String {
        let port = self.port.split(':').next().unwrap_or_default().trim();
        format!("{} :{port}", self.ssh_host.trim())
    }

    pub(super) fn to_forward(&self, others: &[Forward]) -> Result<Forward, String> {
        if self.ssh_host.trim().is_empty() {
            return Err("SSH host is required".into());
        }
        let dynamic = self.kind == Kind::Dynamic;
        let (bind_port, target_port) = parse_port_pair(&self.port, dynamic)?;
        let taken = |n: &str| others.iter().any(|o| o.id != self.id && o.name == n);
        let name = if self.name.trim().is_empty() {
            // Auto name: add " (2)", " (3)" … until unique.
            let base = self.auto_name();
            let mut n = base.clone();
            for i in 2.. {
                if !taken(&n) {
                    break;
                }
                n = format!("{base} ({i})");
            }
            n
        } else {
            let n = self.name.trim().to_string();
            if taken(&n) {
                return Err(format!("name \"{n}\" is already used"));
            }
            n
        };
        if !dynamic && self.target_host.trim().is_empty() {
            return Err("target host is required".into());
        }
        Ok(Forward {
            id: self.id,
            name,
            kind: self.kind,
            bind_addr: opt(&self.bind_addr),
            bind_port,
            target_host: self.target_host.trim().into(),
            target_port,
            ssh_host: self.ssh_host.trim().into(),
            ssh_port: opt(&self.ssh_port).map(|_| parse_port("SSH port", &self.ssh_port)).transpose()?,
            identity: opt(&self.identity).map(Into::into),
            // ponytail: split on whitespace, no quoting; fine for -J/-o style options.
            extra_opts: self.extra_opts.split_whitespace().map(String::from).collect(),
            auto_start: self.auto_start,
            auto_reconnect: self.auto_reconnect,
        })
    }
}

/// Text-field mirror of a `Group` while the dialog is open.
pub(super) struct GroupDraft {
    pub(super) id: Uuid,
    pub(super) is_new: bool,
    pub(super) name: String,
    pub(super) ssh_host: String,
    pub(super) ssh_port: String,
    pub(super) identity: String,
    pub(super) extra_opts: String,
    pub(super) ports: String,
    pub(super) auto_start: bool,
    pub(super) auto_reconnect: bool,
}

impl GroupDraft {
    pub(super) fn new(reconnect_default: bool) -> Self {
        Self {
            id: Uuid::new_v4(),
            is_new: true,
            name: String::new(),
            ssh_host: String::new(),
            ssh_port: String::new(),
            identity: String::new(),
            extra_opts: String::new(),
            ports: String::new(),
            auto_start: false,
            auto_reconnect: reconnect_default,
        }
    }

    pub(super) fn from(g: &Group) -> Self {
        Self {
            id: g.id,
            is_new: false,
            name: g.name.clone(),
            ssh_host: g.ssh_host.clone(),
            ssh_port: g.ssh_port.map(|p| p.to_string()).unwrap_or_default(),
            identity: g.identity.as_ref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
            extra_opts: g.extra_opts.join(" "),
            ports: g.ports.iter().map(|p| if p.local == p.remote { p.local.to_string() } else { format!("{}:{}", p.local, p.remote) }).collect::<Vec<_>>().join(" "),
            auto_start: g.auto_start,
            auto_reconnect: g.auto_reconnect,
        }
    }

    pub(super) fn to_group(&self, others: &[Group]) -> Result<Group, String> {
        let name = self.name.trim();
        if name.is_empty() {
            return Err("name is required".into());
        }
        if others.iter().any(|o| o.id != self.id && o.name == name) {
            return Err(format!("group \"{name}\" already exists"));
        }
        if self.ssh_host.trim().is_empty() {
            return Err("SSH host is required".into());
        }
        Ok(Group {
            id: self.id,
            name: name.into(),
            ssh_host: self.ssh_host.trim().into(),
            ssh_port: opt(&self.ssh_port).map(|_| parse_port("SSH port", &self.ssh_port)).transpose()?,
            identity: opt(&self.identity).map(Into::into),
            extra_opts: self.extra_opts.split_whitespace().map(String::from).collect(),
            ports: parse_ports(&self.ports)?,
            auto_start: self.auto_start,
            auto_reconnect: self.auto_reconnect,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_field_round_trips() {
        assert_eq!(parse_port_pair("5173", false), Ok((5173, 5173)));
        assert_eq!(parse_port_pair("8080:80", false), Ok((8080, 80)));
        assert_eq!(parse_port_pair("1080", true), Ok((1080, 0)));
        assert!(parse_port_pair("1080:80", true).is_err() && parse_port_pair("", false).is_err() && parse_port_pair("1:x", false).is_err());
        assert_eq!(port_text(8080, Some(80)), "8080:80");
        assert_eq!(port_text(5173, Some(5173)), "5173");
        assert_eq!(port_text(1080, None), "1080");
    }

    #[test]
    fn empty_name_gets_unique_auto_name() {
        let mut d = Draft::new(false);
        d.ssh_host = "phobos".into();
        d.port = "5173".into();
        let mut other = d.to_forward(&[]).unwrap();
        assert_eq!(other.name, "phobos :5173");
        assert_eq!(d.to_forward(&[other.clone()]).unwrap().name, "phobos :5173"); // editing itself: not a clash
        other.id = Uuid::new_v4();
        assert_eq!(d.to_forward(&[other]).unwrap().name, "phobos :5173 (2)");
    }
}
