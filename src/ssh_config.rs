//! A copy of the SSH config without its forwards, so a tunnel only forwards what the app configured.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::hosts::{include_paths, keyword_value, MAX_INCLUDE_DEPTH};
use crate::store;

/// Where the copy lives. The path must not contain spaces: ssh passes `-F` unquoted to `ProxyJump` hops
/// (so not the macOS data dir, "Application Support").
// ponytail: a home directory containing a space still breaks ProxyJump; needs another location if that happens.
pub fn dir() -> Result<PathBuf> {
    Ok(store::cache_dir()?.join("ssh_config"))
}

/// Rebuild the copy in `out` from the user and system configs; returns the file to pass to `ssh -F`.
pub fn write(out: &Path) -> Result<PathBuf> {
    let ssh_dir = directories::BaseDirs::new().context("no home directory")?.home_dir().join(".ssh");
    // ponytail: stock OpenSSH location; a custom ssh build with its own system config would need a setting.
    let system = match std::env::var_os("PROGRAMDATA") {
        Some(p) if cfg!(windows) => PathBuf::from(p).join("ssh"),
        _ => PathBuf::from("/etc/ssh"),
    };
    write_from(out, &ssh_dir, &system)
}

fn write_from(out: &Path, ssh_dir: &Path, system_dir: &Path) -> Result<PathBuf> {
    std::fs::create_dir_all(out)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(out, std::fs::Permissions::from_mode(0o700))?;
    }
    let mut n = 0;
    let user = copy(&ssh_dir.join("config"), ssh_dir, out, 0, &mut n)?;
    let system = copy(&system_dir.join("ssh_config"), system_dir, out, 0, &mut n)?;
    // `-F` skips the system config, so include it after the user's, outside any Host block.
    let root = out.join("config");
    update(&root, &format!("{}Match all\n{}", include_line(&user), include_line(&system)))?;
    Ok(root)
}

/// Copy `src` minus forward lines. Included files are copied too and each `Include` stays in place.
fn copy(src: &Path, base: &Path, out: &Path, depth: usize, n: &mut usize) -> Result<PathBuf> {
    let dst = out.join(format!("part{n}"));
    *n += 1;
    let bytes = match std::fs::read(src) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => vec![],
        Err(e) => return Err(e).with_context(|| format!("reading {}", src.display())),
    };
    let mut text = String::new();
    for line in String::from_utf8_lossy(&bytes).lines() {
        match keyword_value(line) {
            Some((k, _)) if matches!(k.as_str(), "localforward" | "remoteforward" | "dynamicforward") => {}
            // ponytail: `include_paths` doesn't expand ${VAR}/%tokens or quoted spaces; such includes are dropped.
            Some((k, value)) if k == "include" => {
                if depth < MAX_INCLUDE_DEPTH {
                    for p in include_paths(value, base) {
                        text += &include_line(&copy(&p, base, out, depth + 1, n)?);
                    }
                }
            }
            _ => {
                text += line;
                text.push('\n');
            }
        }
    }
    update(&dst, &text)?;
    Ok(dst)
}

fn include_line(p: &Path) -> String {
    let p = p.to_string_lossy();
    let p = if cfg!(windows) { p.replace('\\', "/") } else { p.into_owned() };
    format!("Include \"{p}\"\n")
}

/// Skip unchanged files: on Windows a rename fails while a starting ssh still has the file open.
fn update(path: &Path, text: &str) -> Result<()> {
    if std::fs::read(path).is_ok_and(|old| old == text.as_bytes()) {
        return Ok(());
    }
    store::write_atomic(path, text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn strips_forwards_everywhere_and_keeps_the_rest() {
        let dir = std::env::temp_dir().join(format!("stm sshcfg {}", uuid::Uuid::new_v4()));
        let (user, system, out) = (dir.join("user"), dir.join("system"), dir.join("out"));
        fs::create_dir_all(&user).unwrap();
        fs::create_dir_all(&system).unwrap();
        fs::write(user.join("config"), "Include extra\nHost a\n  User bob\n  LocalForward 9222 localhost:9333\n\tremoteforward=1 x:2\n  DynamicForward 1080\n").unwrap();
        fs::write(user.join("extra"), "Host b\n  Port 2200\n  LOCALFORWARD 1 x:1\n").unwrap();
        fs::write(system.join("ssh_config"), "Host *\n  SendEnv LANG\n  LocalForward 2 x:2\n").unwrap();

        let root = write_from(&out, &user, &system).unwrap();
        let all: String = fs::read_dir(&out).unwrap().map(|e| fs::read_to_string(e.unwrap().path()).unwrap()).collect();
        assert!(!all.to_lowercase().contains("forward"), "{all}");
        for kept in ["Host a", "User bob", "Host b", "Port 2200", "SendEnv LANG"] {
            assert!(all.contains(kept), "missing {kept}");
        }

        // The real ssh must accept the copy (quoted paths with spaces) and see only the command-line forward.
        let g = std::process::Command::new("ssh").arg("-F").arg(&root).args(["-G", "-L", "9000:localhost:9000", "b"]).output();
        if let Ok(g) = g {
            let g = String::from_utf8_lossy(&g.stdout);
            assert!(g.lines().any(|l| l == "port 2200"), "{g}");
            assert_eq!(g.lines().filter(|l| l.contains("forward ")).collect::<Vec<_>>(), ["localforward 9000 [localhost]:9000"]);
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
