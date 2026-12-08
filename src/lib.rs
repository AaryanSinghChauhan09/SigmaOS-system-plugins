#![forbid(unsafe_code)]
// SPDX-License-Identifier: GPL-3.0-or-later
//! system-plugins — plugin manifest discovery and registry resolution.
//!
//! Real implementation inspired by plugin.d(5) conventions (distro
//! plugin drop-in dirs, e.g. NetworkManager dispatcher, PAM modules,
//! XDG autostart):
//! - Scan plugin dirs for `*.conf`/`*.plugin` manifests and executable
//!   scripts carrying `# SigmaOS-Plugin-*:` header keys.
//! - Manifest keys: Name, Version, API, Description, Depends, Conflicts,
//!   Provides, Entry.
//! - Registry resolves load order via topological sort of Depends and
//!   reports conflicts / missing deps / duplicate provides.
//!
//! Env: SIGMAOS_PLUGIN_DIRS (colon-separated; default
//! /etc/sigmaos/plugins:/usr/lib/sigmaos/plugins).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub enum PluginError {
    Io(std::io::Error),
    Parse(String),
}

impl fmt::Display for PluginError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "io: {e}"),
            Self::Parse(s) => write!(f, "parse: {s}"),
        }
    }
}
impl std::error::Error for PluginError {}
impl From<std::io::Error> for PluginError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

/// A discovered plugin manifest.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Manifest {
    pub name: String,
    pub version: String,
    pub api: String,
    pub description: String,
    /// plugin names this one requires
    pub depends: Vec<String>,
    /// plugin names that must not be loaded together
    pub conflicts: Vec<String>,
    /// capability names this plugin provides
    pub provides: Vec<String>,
    /// entry point (script path or symbol name)
    pub entry: String,
    /// source file the manifest was read from
    pub source: PathBuf,
}

impl Manifest {
    /// True when the mandatory fields are present.
    pub fn is_valid(&self) -> bool {
        !self.name.is_empty() && !self.entry.is_empty()
    }

    /// Semantic-ish version compare on dotted numeric components.
    /// Returns Ordering of self vs other.
    pub fn version_cmp(&self, other: &str) -> std::cmp::Ordering {
        fn parts(v: &str) -> Vec<u64> {
            v.split('.')
                .map(|p| {
                    p.chars()
                        .take_while(|c| c.is_ascii_digit())
                        .collect::<String>()
                })
                .map(|s| s.parse().unwrap_or(0))
                .collect()
        }
        let a = parts(&self.version);
        let b = parts(other);
        for i in 0..a.len().max(b.len()) {
            let (x, y) = (
                a.get(i).copied().unwrap_or(0),
                b.get(i).copied().unwrap_or(0),
            );
            match x.cmp(&y) {
                std::cmp::Ordering::Equal => {}
                o => return o,
            }
        }
        std::cmp::Ordering::Equal
    }
}

/// Parse a manifest file body. Supports `#`-comments and
/// `Key = value` / `Key: value`, lists separated by whitespace or commas.
pub fn parse_manifest(text: &str, source: &Path) -> Result<Manifest, PluginError> {
    let mut m = Manifest {
        source: source.to_path_buf(),
        ..Default::default()
    };
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once(['=', ':']) else {
            return Err(PluginError::Parse(format!(
                "{}: malformed line {line:?}",
                source.display()
            )));
        };
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim().to_string();
        match key.as_str() {
            "name" => m.name = val,
            "version" => m.version = val,
            "api" => m.api = val,
            "description" => m.description = val,
            "entry" => m.entry = val,
            "depends" | "requires" => m.depends = split_list(&val),
            "conflicts" => m.conflicts = split_list(&val),
            "provides" => m.provides = split_list(&val),
            // unknown keys ignored (forward compat)
            _ => {}
        }
    }
    Ok(m)
}

fn split_list(v: &str) -> Vec<String> {
    v.split(|c: char| c.is_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// Discover manifests under a directory (non-recursive, files ending
/// .conf/.plugin/.manifest plus executable scripts with a
/// `# SigmaOS-Plugin-Name:` header).
pub fn scan_dir(dir: &Path) -> Result<Vec<Manifest>, PluginError> {
    let mut out = Vec::new();
    let rd = match fs::read_dir(dir) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(e.into()),
    };
    for ent in rd.flatten() {
        let p = ent.path();
        if !p.is_file() {
            continue;
        }
        let ext = p.extension().and_then(|s| s.to_str()).unwrap_or("");
        let is_manifest = matches!(ext, "conf" | "plugin" | "manifest");
        let text = match fs::read_to_string(&p) {
            Ok(t) => t,
            Err(_) => continue,
        };
        if is_manifest {
            out.push(parse_manifest(&text, &p)?);
        } else {
            // script plugin: look for SigmaOS-Plugin-* headers
            let mut m = Manifest {
                source: p.clone(),
                ..Default::default()
            };
            let mut found = false;
            for line in text.lines().take(40) {
                let t = line.trim();
                if !t.starts_with('#') {
                    break; // headers must be in the comment preamble
                }
                if let Some(rest) = t.strip_prefix("# SigmaOS-Plugin-") {
                    let (k, v) = rest.split_once(':').unwrap_or((rest, ""));
                    let val = v.trim().to_string();
                    match k.trim().to_ascii_lowercase().as_str() {
                        "name" => {
                            m.name = val;
                            found = true;
                        }
                        "version" => m.version = val,
                        "description" => m.description = val,
                        "depends" => m.depends = split_list(&val),
                        "conflicts" => m.conflicts = split_list(&val),
                        "provides" => m.provides = split_list(&val),
                        _ => {}
                    }
                }
            }
            if found {
                // entry defaults to the script itself
                if m.entry.is_empty() {
                    m.entry = p.to_string_lossy().into_owned();
                }
                out.push(m);
            }
        }
    }
    Ok(out)
}

/// Scan all configured plugin dirs.
pub fn discover(dirs: &[PathBuf]) -> Result<Vec<Manifest>, PluginError> {
    let mut all = Vec::new();
    for d in dirs {
        all.extend(scan_dir(d)?);
    }
    Ok(all)
}

/// Default plugin search dirs (env override via colon-separated list).
pub fn default_dirs() -> Vec<PathBuf> {
    if let Ok(x) = std::env::var("SIGMAOS_PLUGIN_DIRS") {
        return x.split(':').map(PathBuf::from).collect();
    }
    vec![
        PathBuf::from("/etc/sigmaos/plugins"),
        PathBuf::from("/usr/lib/sigmaos/plugins"),
        PathBuf::from("/usr/local/lib/sigmaos/plugins"),
    ]
}

/// A plugin registry: resolved load order + diagnostics.
#[derive(Debug, Default)]
pub struct Registry {
    pub load_order: Vec<String>,
    pub warnings: Vec<String>,
    pub errors: Vec<String>,
}

/// Resolve a set of manifests into a load order.
/// - duplicates by name → error (keep first)
/// - depends missing → error
/// - conflicts present → error
/// - topological order honoring depends (stable by name)
pub fn resolve(manifests: &[Manifest]) -> Registry {
    let mut reg = Registry::default();
    let mut by_name: BTreeMap<&str, &Manifest> = BTreeMap::new();
    let mut provides: BTreeMap<&str, &str> = BTreeMap::new();

    for m in manifests {
        if !m.is_valid() {
            reg.warnings.push(format!(
                "{}: missing name/entry — skipped",
                m.source.display()
            ));
            continue;
        }
        if by_name.insert(m.name.as_str(), m).is_some() {
            reg.errors
                .push(format!("duplicate plugin name {:?}", m.name));
        }
        for cap in &m.provides {
            if let Some(other) = provides.insert(cap.as_str(), m.name.as_str()) {
                reg.warnings.push(format!(
                    "capability {cap:?} provided by both {other} and {}",
                    m.name
                ));
            }
        }
    }

    // dependency + conflict checks
    for m in manifests {
        if !m.is_valid() || by_name.get(m.name.as_str()) != Some(&m) {
            continue;
        }
        for d in &m.depends {
            // dep satisfied by plugin name or provided capability
            if !by_name.contains_key(d.as_str()) && !provides.contains_key(d.as_str()) {
                reg.errors
                    .push(format!("{}: missing dependency {d:?}", m.name));
            }
        }
        for c in &m.conflicts {
            if by_name.contains_key(c.as_str()) {
                reg.errors
                    .push(format!("{}: conflicts with loaded plugin {c:?}", m.name));
            }
        }
    }
    if !reg.errors.is_empty() {
        return reg;
    }

    // topo sort over the valid set (deps by name only; capability deps
    // are informational)
    let valid: BTreeSet<&str> = by_name.keys().copied().collect();
    let mut indeg: BTreeMap<&str, usize> = valid.iter().map(|n| (*n, 0)).collect();
    let mut edges: BTreeMap<&str, Vec<&str>> = BTreeMap::new(); // dep -> dependents
    for m in manifests {
        if !valid.contains(m.name.as_str()) {
            continue;
        }
        for d in &m.depends {
            if valid.contains(d.as_str()) {
                *indeg.get_mut(m.name.as_str()).unwrap() += 1;
                edges.entry(d.as_str()).or_default().push(m.name.as_str());
            }
        }
    }
    let mut ready: Vec<&str> = indeg
        .iter()
        .filter(|(_, &d)| d == 0)
        .map(|(&n, _)| n)
        .collect();
    ready.sort_unstable();
    while let Some(n) = ready.first().copied() {
        ready.remove(0);
        reg.load_order.push(n.to_string());
        if let Some(deps) = edges.get(n) {
            for &dep in deps {
                if let Some(d) = indeg.get_mut(dep) {
                    *d -= 1;
                    if *d == 0 {
                        // insert sorted
                        let pos = ready.partition_point(|&x| x < dep);
                        ready.insert(pos, dep);
                    }
                }
            }
        }
    }
    if reg.load_order.len() < valid.len() {
        reg.errors.push("dependency cycle detected".into());
        reg.load_order.clear();
    }
    reg
}

/// Render registry as text report.
pub fn render_report(reg: &Registry, manifests: &[Manifest]) -> String {
    let mut out = String::new();
    let by_name: BTreeMap<&str, &Manifest> = manifests
        .iter()
        .filter(|m| m.is_valid())
        .map(|m| (m.name.as_str(), m))
        .collect();
    out.push_str("== load order ==\n");
    for (i, n) in reg.load_order.iter().enumerate() {
        let m = by_name.get(n.as_str()).copied();
        let ver = m.map(|m| m.version.as_str()).unwrap_or("?");
        out.push_str(&format!("{:>3}. {:<24} v{:<10}\n", i + 1, n, ver));
    }
    for w in &reg.warnings {
        out.push_str(&format!("warn: {w}\n"));
    }
    for e in &reg.errors {
        out.push_str(&format!("err:  {e}\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_keys() {
        let t = "# comment\nName = net-filter\nVersion: 1.2.3\nDepends = base net core\nConflicts: old-filter\nProvides = firewall\nEntry = /usr/lib/x/filter.so\nDescription: packet filter\n";
        let m = parse_manifest(t, Path::new("/tmp/x.conf")).unwrap();
        assert_eq!(m.name, "net-filter");
        assert_eq!(m.version, "1.2.3");
        assert_eq!(m.depends, vec!["base", "net", "core"]);
        assert_eq!(m.conflicts, vec!["old-filter"]);
        assert_eq!(m.provides, vec!["firewall"]);
        assert_eq!(m.entry, "/usr/lib/x/filter.so");
    }

    #[test]
    fn version_cmp() {
        let cmp = |a: &str, b: &str| {
            Manifest {
                version: a.into(),
                ..Default::default()
            }
            .version_cmp(b)
        };
        assert_eq!(cmp("1.10.0", "1.9.9"), std::cmp::Ordering::Greater);
        assert_eq!(cmp("2.0", "2.0.1"), std::cmp::Ordering::Less);
        assert_eq!(cmp("1.0", "1.0"), std::cmp::Ordering::Equal);
    }

    #[test]
    fn resolve_orders_deps() {
        let mk = |n: &str, deps: &[&str]| Manifest {
            name: n.into(),
            version: "1".into(),
            entry: format!("/e/{n}"),
            depends: deps.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        };
        let ms = vec![
            mk("app", &["lib", "base"]),
            mk("lib", &["base"]),
            mk("base", &[]),
            mk("extra", &[]),
        ];
        let reg = resolve(&ms);
        assert!(reg.errors.is_empty(), "{:?}", reg.errors);
        let pos = |n: &str| reg.load_order.iter().position(|x| x == n).unwrap();
        assert!(pos("base") < pos("lib"));
        assert!(pos("lib") < pos("app"));
        assert!(pos("base") < pos("app"));
    }

    #[test]
    fn resolve_missing_dep() {
        let ms = vec![Manifest {
            name: "a".into(),
            entry: "/e/a".into(),
            depends: vec!["ghost".into()],
            ..Default::default()
        }];
        let reg = resolve(&ms);
        assert!(reg.errors.iter().any(|e| e.contains("ghost")));
        assert!(reg.load_order.is_empty());
    }

    #[test]
    fn resolve_conflict() {
        let mk = |n: &str, c: &[&str]| Manifest {
            name: n.into(),
            entry: format!("/e/{n}"),
            conflicts: c.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        };
        let ms = vec![mk("new", &["old"]), mk("old", &[])];
        let reg = resolve(&ms);
        assert!(reg.errors.iter().any(|e| e.contains("conflicts")));
    }

    #[test]
    fn resolve_cycle() {
        let mk = |n: &str, d: &str| Manifest {
            name: n.into(),
            entry: format!("/e/{n}"),
            depends: vec![d.into()],
            ..Default::default()
        };
        let reg = resolve(&[mk("a", "b"), mk("b", "a")]);
        assert!(reg.errors.iter().any(|e| e.contains("cycle")));
    }

    #[test]
    fn scan_dir_finds_both() {
        let tmp = std::env::temp_dir().join("sig-plugins-test");
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        fs::write(
            tmp.join("a.conf"),
            "Name = alpha\nVersion = 1.0\nEntry = /e/a\n",
        )
        .unwrap();
        fs::write(
            tmp.join("b.sh"),
            "#!/bin/sh\n# SigmaOS-Plugin-Name: beta\n# SigmaOS-Plugin-Version: 2.0\nexit 0\n",
        )
        .unwrap();
        let ms = scan_dir(&tmp).unwrap();
        assert_eq!(ms.len(), 2);
        let names: Vec<&str> = ms.iter().map(|m| m.name.as_str()).collect();
        assert!(names.contains(&"alpha") && names.contains(&"beta"));
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn malformed_line_errors() {
        let r = parse_manifest("just some words\n", Path::new("/x"));
        assert!(matches!(r, Err(PluginError::Parse(_))));
    }
}
