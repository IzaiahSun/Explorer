//! Reads the hosts in ~/.ssh/config (and files it includes), the way ssh resolves them:
//! for each setting the first value from a matching Host block wins.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Default)]
pub struct SshHost {
    /// The name after `Host`, which ssh (and sshfs, sftp) accept directly.
    pub alias: String,
    pub hostname: String,
    pub user: String,
    pub port: u16,
    pub identity_file: String,
    /// Reached through another host (ProxyJump / ProxyCommand).
    pub via: String,
}

impl SshHost {
    /// "user@hostname:port", for showing next to the alias.
    pub fn describe(&self) -> String {
        let mut s = String::new();
        if !self.user.is_empty() {
            s.push_str(&self.user);
            s.push('@');
        }
        s.push_str(if self.hostname.is_empty() { &self.alias } else { &self.hostname });
        if self.port != 0 && self.port != 22 {
            s.push_str(&format!(":{}", self.port));
        }
        if !self.via.is_empty() {
            s.push_str(&format!("，经由 {}", self.via));
        }
        s
    }
}

struct Block {
    patterns: Vec<String>,
    /// (lower-case key, value), in file order.
    settings: Vec<(String, String)>,
}

pub fn config_path() -> PathBuf {
    crate::config::home().join(".ssh").join("config")
}

/// Every concrete host (no wildcards) in ~/.ssh/config.
pub fn hosts() -> Vec<SshHost> {
    let mut blocks = vec![];
    read_file(&config_path(), &mut blocks, 0);
    resolve(&blocks)
}

/// Hosts from config text (used by tests; `Include` is not followed).
#[cfg(test)]
fn hosts_from_text(text: &str) -> Vec<SshHost> {
    let mut blocks = vec![];
    parse(text, Path::new("/nonexistent"), &mut blocks, 99);
    resolve(&blocks)
}

fn resolve(blocks: &[Block]) -> Vec<SshHost> {
    let mut aliases: Vec<String> = vec![];
    for b in blocks {
        for p in &b.patterns {
            if !p.contains(['*', '?', '!']) && !aliases.contains(p) {
                aliases.push(p.clone());
            }
        }
    }
    aliases
        .into_iter()
        .map(|alias| {
            let get = |key: &str| -> String {
                blocks
                    .iter()
                    .filter(|b| matches(&b.patterns, &alias))
                    .find_map(|b| b.settings.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone()))
                    .unwrap_or_default()
            };
            let via = {
                let j = get("proxyjump");
                if j.is_empty() && !get("proxycommand").is_empty() { "ProxyCommand".to_string() } else { j }
            };
            SshHost {
                hostname: get("hostname").replace("%h", &alias),
                user: get("user"),
                port: get("port").parse().unwrap_or(22),
                identity_file: get("identityfile"),
                via,
                alias,
            }
        })
        .collect()
}

fn read_file(path: &Path, blocks: &mut Vec<Block>, depth: usize) {
    if depth > 8 {
        return;
    }
    if let Ok(text) = std::fs::read_to_string(path) {
        parse(&text, path, blocks, depth);
    }
}

fn parse(text: &str, path: &Path, blocks: &mut Vec<Block>, depth: usize) {
    // Settings before the first Host line apply to every host.
    blocks.push(Block { patterns: vec!["*".into()], settings: vec![] });
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = match line.find(|c: char| c.is_whitespace() || c == '=') {
            Some(i) => (&line[..i], line[i..].trim_start_matches(|c: char| c.is_whitespace() || c == '=').trim()),
            None => (line, ""),
        };
        let key = key.to_lowercase();
        let value = value.trim_matches('"').to_string();
        match key.as_str() {
            "host" => blocks.push(Block { patterns: value.split_whitespace().map(|s| s.trim_matches('"').to_string()).collect(), settings: vec![] }),
            // Match blocks need a running ssh to evaluate; never apply them.
            "match" => blocks.push(Block { patterns: vec![], settings: vec![] }),
            "include" => {
                for pattern in value.split_whitespace() {
                    let p = crate::config::expand_tilde(pattern);
                    let p = if p.is_absolute() { p } else { path.parent().unwrap_or(Path::new("/")).join(p) };
                    for f in expand_glob(&p) {
                        read_file(&f, blocks, depth + 1);
                    }
                }
            }
            _ => {
                if let Some(b) = blocks.last_mut() {
                    b.settings.push((key, value));
                }
            }
        }
    }
}

/// `Include` paths may use * and ? in the file name.
fn expand_glob(p: &Path) -> Vec<PathBuf> {
    let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    if !name.contains(['*', '?']) {
        return vec![p.to_path_buf()];
    }
    let dir = p.parent().unwrap_or(Path::new("/"));
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| rd.flatten().map(|e| e.path()).filter(|f| f.file_name().map(|n| glob(&name, &n.to_string_lossy())).unwrap_or(false)).collect())
        .unwrap_or_default();
    out.sort();
    out
}

/// Whether a Host line's patterns select `alias` (a `!pattern` match rules it out).
fn matches(patterns: &[String], alias: &str) -> bool {
    let mut hit = false;
    for p in patterns {
        if let Some(neg) = p.strip_prefix('!') {
            if glob(neg, alias) {
                return false;
            }
        } else if glob(p, alias) {
            hit = true;
        }
    }
    hit
}

fn glob(pattern: &str, text: &str) -> bool {
    fn go(p: &[char], t: &[char]) -> bool {
        match (p.first(), t.first()) {
            (None, None) => true,
            (Some('*'), _) => go(&p[1..], t) || (!t.is_empty() && go(p, &t[1..])),
            (Some('?'), Some(_)) => go(&p[1..], &t[1..]),
            (Some(a), Some(b)) if a.eq_ignore_ascii_case(b) => go(&p[1..], &t[1..]),
            _ => false,
        }
    }
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    go(&p, &t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_hosts_like_ssh() {
        let text = "
User root
Host web prod-*
    HostName 10.0.0.5
    Port 2222
Host db
    HostName=db.internal
    ProxyJump web
    IdentityFile ~/.ssh/db_key
Host *.example.com !secret.example.com
    User admin
Host *
    User fallback
    IdentityFile ~/.ssh/id_ed25519
";
        let hs = hosts_from_text(text);
        let names: Vec<&str> = hs.iter().map(|h| h.alias.as_str()).collect();
        assert_eq!(names, ["web", "db"]);
        assert_eq!((hs[0].hostname.as_str(), hs[0].port, hs[0].user.as_str()), ("10.0.0.5", 2222, "root"));
        assert_eq!((hs[1].via.as_str(), hs[1].identity_file.as_str(), hs[1].port), ("web", "~/.ssh/db_key", 22));
        assert!(matches(&["*.example.com".into(), "!secret.example.com".into()], "a.example.com"));
        assert!(!matches(&["*.example.com".into(), "!secret.example.com".into()], "secret.example.com"));
    }
}
