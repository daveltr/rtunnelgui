//! Export/import of forwards, groups and profiles, and forwards found in `~/.ssh/config`.

use std::collections::HashSet;
use std::path::Path;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::hosts::{include_paths, keyword_value, MAX_INCLUDE_DEPTH};
use crate::model::{Forward, Group, Kind, Profile};

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Bundle {
    pub forwards: Vec<Forward>,
    pub groups: Vec<Group>,
    pub profiles: Vec<Profile>,
}

#[derive(Debug, PartialEq, Default)]
pub struct Merged {
    pub added: usize,
    pub skipped: usize,
}

/// Add what is new. An item whose id already exists is the same item and is skipped;
/// a forward or group that only shares a name with an existing one is renamed.
pub fn merge(b: Bundle, forwards: &mut Vec<Forward>, groups: &mut Vec<Group>, profiles: &mut Vec<Profile>) -> Merged {
    let mut m = Merged::default();
    for mut f in b.forwards {
        if forwards.iter().any(|x| x.id == f.id) {
            m.skipped += 1;
            continue;
        }
        f.name = unique(&f.name, |n| forwards.iter().any(|x| x.name == n));
        forwards.push(f);
        m.added += 1;
    }
    for mut g in b.groups {
        if groups.iter().any(|x| x.id == g.id) {
            m.skipped += 1;
            continue;
        }
        g.name = unique(&g.name, |n| groups.iter().any(|x| x.name == n));
        groups.push(g);
        m.added += 1;
    }
    for p in b.profiles {
        if profiles.iter().any(|x| x.id == p.id) {
            m.skipped += 1;
        } else {
            profiles.push(p);
            m.added += 1;
        }
    }
    m
}

fn unique(name: &str, taken: impl Fn(&str) -> bool) -> String {
    let mut n = name.to_string();
    for i in 2.. {
        if !taken(&n) {
            break;
        }
        n = format!("{name} ({i})");
    }
    n
}

/// "[bind:]port" → (bind, port); "host:port" → (host, port). IPv6 in brackets.
fn split_hostport(s: &str) -> Option<(Option<String>, u16)> {
    let (host, port) = match s.rsplit_once(':') {
        Some((h, p)) => (Some(h.trim_matches(['[', ']']).to_string()).filter(|h| !h.is_empty()), p),
        None => (None, s),
    };
    Some((host, port.parse().ok().filter(|p| *p >= 1)?))
}

/// Forwards declared by `LocalForward`/`RemoteForward`/`DynamicForward` lines under concrete `Host` aliases.
/// Returns the `Include` values it saw.
fn parse_text(text: &str, out: &mut Vec<Forward>) -> Vec<String> {
    let mut includes = vec![];
    let mut alias: Option<String> = None; // first concrete alias of the current Host block
    for line in text.lines() {
        let Some((key, value)) = keyword_value(line) else { continue };
        let kind = match key.as_str() {
            "host" => {
                alias = value.split_whitespace().map(|a| a.trim_matches('"')).find(|a| !a.contains(['*', '?']) && !a.starts_with('!')).map(String::from);
                continue;
            }
            "match" => {
                alias = None; // Match blocks are ignored, as elsewhere
                continue;
            }
            "include" => {
                includes.push(value.to_string());
                continue;
            }
            "localforward" => Kind::Local,
            "remoteforward" => Kind::Remote,
            "dynamicforward" => Kind::Dynamic,
            _ => continue,
        };
        let Some(alias) = &alias else { continue };
        let mut parts = value.split_whitespace();
        let Some((bind_addr, bind_port)) = parts.next().and_then(split_hostport) else { continue };
        let (target_host, target_port) = if kind == Kind::Dynamic {
            (String::new(), 0)
        } else {
            match parts.next().and_then(split_hostport) {
                Some((Some(h), p)) => (h, p),
                _ => continue,
            }
        };
        out.push(Forward {
            id: Uuid::new_v4(),
            name: format!("{alias} :{bind_port}"),
            kind,
            bind_addr,
            bind_port,
            target_host,
            target_port,
            ssh_host: alias.clone(),
            ssh_port: None,
            identity: None,
            extra_opts: vec![],
            auto_start: false,
            auto_reconnect: false,
        });
    }
    includes
}

fn scan_file(path: &Path, ssh_dir: &Path, depth: usize, visited: &mut HashSet<std::path::PathBuf>, out: &mut Vec<Forward>) {
    let canon = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    if depth > MAX_INCLUDE_DEPTH || !visited.insert(canon) {
        return;
    }
    let Ok(text) = std::fs::read_to_string(path) else { return };
    for inc in parse_text(&text, out) {
        for p in include_paths(&inc, ssh_dir) {
            scan_file(&p, ssh_dir, depth + 1, visited, out);
        }
    }
}

/// Forwards declared in the user's SSH config (and its `Include`s).
pub fn from_ssh_config() -> Vec<Forward> {
    let Some(dirs) = directories::BaseDirs::new() else { return vec![] };
    let ssh_dir = dirs.home_dir().join(".ssh");
    let mut out = vec![];
    scan_file(&ssh_dir.join("config"), &ssh_dir, 0, &mut HashSet::new(), &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_config_forwards() {
        let mut out = vec![];
        let text = "Host pluto pluto2\n  HostName 10.0.0.1\n  LocalForward 8080 localhost:80\n  LocalForward 127.0.0.1:5433 db.internal:5432\n  RemoteForward 9000 localhost:3000\n  DynamicForward 1080\nHost *\n  LocalForward 1 x:1\nHost web\n  LocalForward bad\nInclude other\n";
        let inc = parse_text(text, &mut out);
        assert_eq!(inc, ["other"]);
        let got: Vec<_> = out.iter().map(|f| (f.ssh_host.as_str(), f.kind, f.bind_addr.as_deref(), f.bind_port, f.target_host.as_str(), f.target_port)).collect();
        assert_eq!(
            got,
            [
                ("pluto", Kind::Local, None, 8080, "localhost", 80),
                ("pluto", Kind::Local, Some("127.0.0.1"), 5433, "db.internal", 5432),
                ("pluto", Kind::Remote, None, 9000, "localhost", 3000),
                ("pluto", Kind::Dynamic, None, 1080, "", 0),
            ]
        );
        assert_eq!(out[0].name, "pluto :8080");
    }

    #[test]
    fn merge_skips_same_id_and_renames_name_clash() {
        let mut out = vec![];
        parse_text("Host a\n LocalForward 80 h:80\n", &mut out);
        let mut forwards = out.clone();
        let mut again = out[0].clone();
        again.id = Uuid::new_v4(); // different id, same name
        let b = Bundle { forwards: vec![out[0].clone(), again], groups: vec![], profiles: vec![] };
        let m = merge(b, &mut forwards, &mut vec![], &mut vec![]);
        assert_eq!(m, Merged { added: 1, skipped: 1 });
        assert_eq!(forwards[1].name, "a :80 (2)");
    }
}
