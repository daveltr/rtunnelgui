use std::path::PathBuf;

use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Local,
    Remote,
    Dynamic,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Forward {
    pub id: Uuid,
    pub name: String,
    pub kind: Kind,
    pub bind_addr: Option<String>, // default 127.0.0.1
    pub bind_port: u16,
    pub target_host: String, // unused for Dynamic
    pub target_port: u16,    // unused for Dynamic
    pub ssh_host: String,    // alias or user@host
    pub ssh_port: Option<u16>,
    pub identity: Option<PathBuf>,
    pub extra_opts: Vec<String>, // e.g. ["-J", "bastion"]
    pub auto_start: bool,
    #[serde(default)]
    pub auto_reconnect: bool,
}

impl Forward {
    /// Short form for rows under a server header: the ssh spec without the flag, `R`/`D` prefix when not local.
    pub fn spec(&self) -> String {
        let bind = self.bind_addr.as_deref().map(|a| format!("{a}:")).unwrap_or_default();
        match self.kind {
            Kind::Local => format!("{bind}{}:{}:{}", self.bind_port, self.target_host, self.target_port),
            Kind::Remote => format!("R {bind}{}:{}:{}", self.bind_port, self.target_host, self.target_port),
            Kind::Dynamic => format!("D {bind}{}", self.bind_port),
        }
    }

    pub fn summary(&self) -> String {
        let bind = self.bind_addr.as_deref().map(|a| format!("{a}:")).unwrap_or_default();
        match self.kind {
            Kind::Local => format!("L {bind}{} → {}:{} via {}", self.bind_port, self.target_host, self.target_port, self.ssh_host),
            Kind::Remote => format!("R {bind}{} → {}:{} via {}", self.bind_port, self.target_host, self.target_port, self.ssh_host),
            Kind::Dynamic => format!("D {bind}{} via {}", self.bind_port, self.ssh_host),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Stopped,
    Starting,
    Reconnecting { attempt: u32 },
    Running { pid: u32, since: DateTime<Local> },
    Failed(String),
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct Settings {
    pub ssh_path: Option<PathBuf>,
    pub ssh_auth_sock: Option<String>,
    pub start_minimized: bool,
    pub launch_at_login: bool,
    pub reconnect_default: bool,
    /// Seconds between far-end listener checks on running tunnels; 0 = off.
    pub health_interval_secs: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self { ssh_path: None, ssh_auth_sock: None, start_minimized: false, launch_at_login: false, reconnect_default: false, health_interval_secs: 30 }
    }
}

/// A named set of forwards and groups that start and stop together.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Profile {
    pub id: Uuid,
    pub name: String,
    pub forwards: Vec<Uuid>,
    pub groups: Vec<Uuid>,
}

/// A favorite server plus several ports; starting it launches one Local forward per port.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Group {
    pub id: Uuid,
    pub name: String,
    pub ssh_host: String,
    pub ssh_port: Option<u16>,
    pub identity: Option<PathBuf>,
    pub extra_opts: Vec<String>,
    pub ports: Vec<PortMap>,
    #[serde(default)]
    pub auto_start: bool,
    #[serde(default)]
    pub auto_reconnect: bool,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct PortMap {
    pub local: u16,
    pub remote: u16,
}

impl Forward {
    /// Where to reach a Local forward from this machine.
    pub fn local_addr(&self) -> String {
        let host = match self.bind_addr.as_deref() {
            None | Some("") | Some("*") | Some("0.0.0.0") | Some("::") => "localhost",
            Some(a) => a,
        };
        format!("{host}:{}", self.bind_port)
    }

    pub fn url(&self) -> String {
        let scheme = if matches!(self.target_port, 443 | 8443) { "https" } else { "http" };
        format!("{scheme}://{}", self.local_addr())
    }
}

impl Group {
    /// Forward ids are derived from the group id + local port, so they are stable across runs and edits.
    pub fn forwards(&self) -> Vec<Forward> {
        self.ports
            .iter()
            .map(|p| Forward {
                id: Uuid::new_v5(&self.id, &p.local.to_be_bytes()),
                name: format!("{} :{}", self.name, p.local),
                kind: Kind::Local,
                bind_addr: None,
                bind_port: p.local,
                target_host: "localhost".into(),
                target_port: p.remote,
                ssh_host: self.ssh_host.clone(),
                ssh_port: self.ssh_port,
                identity: self.identity.clone(),
                extra_opts: self.extra_opts.clone(),
                auto_start: self.auto_start,
                auto_reconnect: self.auto_reconnect,
            })
            .collect()
    }
}

/// "3000 9002, 8080:80" → local[:remote] pairs; remote defaults to local.
pub fn parse_ports(s: &str) -> Result<Vec<PortMap>, String> {
    let port = |t: &str| match t.parse::<u16>() {
        Ok(p) if p >= 1 => Ok(p),
        _ => Err(format!("\"{t}\" is not a port 1–65535")),
    };
    let mut out: Vec<PortMap> = vec![];
    for tok in s.split(|c: char| c.is_whitespace() || c == ',').filter(|t| !t.is_empty()) {
        let (l, r) = tok.split_once(':').unwrap_or((tok, tok));
        let m = PortMap { local: port(l)?, remote: port(r)? };
        if out.iter().any(|o| o.local == m.local) {
            return Err(format!("local port {} listed twice", m.local));
        }
        out.push(m);
    }
    if out.is_empty() {
        return Err("add at least one port".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ports_parse() {
        let p = parse_ports("3000, 9002 8080:80").unwrap();
        assert_eq!(p, [PortMap { local: 3000, remote: 3000 }, PortMap { local: 9002, remote: 9002 }, PortMap { local: 8080, remote: 80 }]);
        assert!(parse_ports("").is_err() && parse_ports("0").is_err() && parse_ports("80 80:81").is_err() && parse_ports("x").is_err());
    }

    #[test]
    fn group_forward_ids_are_stable() {
        let g = Group { id: Uuid::new_v4(), name: "Pluto".into(), ssh_host: "pluto".into(), ssh_port: None, identity: None, extra_opts: vec![], ports: parse_ports("3000 80").unwrap(), auto_start: false, auto_reconnect: false };
        let (a, b) = (g.forwards(), g.forwards());
        assert_eq!(a[0].id, b[0].id);
        assert_ne!(a[0].id, a[1].id);
        assert_eq!(a[1].summary(), "L 80 → localhost:80 via pluto");
        assert_eq!(a[1].spec(), "80:localhost:80");
        let mut r = a[1].clone();
        r.kind = Kind::Remote;
        assert_eq!(r.spec(), "R 80:localhost:80");
        r.kind = Kind::Dynamic;
        r.bind_addr = Some("127.0.0.1".into());
        assert_eq!(r.spec(), "D 127.0.0.1:80");
    }

    #[test]
    fn local_address_and_url() {
        let g = Group { id: Uuid::new_v4(), name: "G".into(), ssh_host: "h".into(), ssh_port: None, identity: None, extra_opts: vec![], ports: parse_ports("8080:80 9443:443").unwrap(), auto_start: false, auto_reconnect: false };
        let f = g.forwards();
        assert_eq!((f[0].local_addr(), f[0].url()), ("localhost:8080".into(), "http://localhost:8080".into()));
        assert_eq!(f[1].url(), "https://localhost:9443");
        let mut x = f[0].clone();
        x.bind_addr = Some("10.0.0.5".into());
        assert_eq!(x.local_addr(), "10.0.0.5:8080");
    }

    #[test]
    fn group_expansion_maps_ports_and_inherits() {
        let mk = |ports: &str| Group { id: Uuid::new_v4(), name: "G".into(), ssh_host: "h".into(), ssh_port: Some(2222), identity: Some("/k".into()), extra_opts: vec!["-J".into(), "j".into()], ports: parse_ports(ports).unwrap(), auto_start: true, auto_reconnect: true };
        let (g1, g2) = (mk("8080:80"), mk("8080:80"));
        let f = &g1.forwards()[0];
        assert!(f.kind == Kind::Local && f.bind_port == 8080 && f.target_port == 80 && f.target_host == "localhost");
        assert!(f.ssh_port == Some(2222) && f.identity.as_deref() == Some(std::path::Path::new("/k")) && f.extra_opts == ["-J", "j"] && f.auto_start && f.auto_reconnect);
        assert_ne!(f.id, g2.forwards()[0].id); // same port in two groups must not collide
    }
}
