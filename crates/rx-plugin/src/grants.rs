//! The grant store: what the user allowed or denied each plugin, and how scopes match.

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use rx_script::{Capability, ScriptId};
use serde::{Deserialize, Serialize};

use crate::trust::today;

/// Grantee of all scripts that are not plugins. No plugin id, because those contain a dot.
pub const LOCAL_SCRIPTS: &str = "local-scripts";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Decision {
    Allow,
    Deny,
}

/// One decision of the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    pub capability: Capability,
    pub decision: Decision,
    /// Date of the decision, e.g. `2026-12-03`.
    pub decided: String,
    /// The only script run a "once" decision is valid for; `None` means always. "Once" decisions
    /// are never saved.
    #[serde(skip)]
    pub run: Option<ScriptId>,
}

/// Decisions per grantee: a plugin id or [`LOCAL_SCRIPTS`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantStore {
    #[serde(default)]
    grantees: BTreeMap<String, Vec<Grant>>,
}

impl GrantStore {
    /// Reads a JSON file written by [`save`](Self::save). A missing file is an empty store.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, GrantError> {
        match fs::read_to_string(path) {
            Ok(text) => Ok(serde_json::from_str(&text)?),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error.into()),
        }
    }

    /// Writes the lasting decisions as JSON and creates missing directories.
    pub fn save(&self, path: impl AsRef<Path>) -> Result<(), GrantError> {
        let path = path.as_ref();
        let mut lasting = self.clone();
        lasting.retain(|grant| grant.run.is_none());
        let text = serde_json::to_string_pretty(&lasting)?;
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        // Replaced in one step, so that a crash cannot leave half a file.
        let temp = path.with_extension("tmp");
        fs::write(&temp, text)?;
        fs::rename(&temp, path)?;
        Ok(())
    }

    /// Stores a decision, for one script run or (`None`) always. It replaces older decisions it
    /// covers.
    pub fn record(
        &mut self,
        grantee: &str,
        capability: Capability,
        decision: Decision,
        run: Option<ScriptId>,
    ) {
        let grants = self.grantees.entry(grantee.into()).or_default();
        grants.retain(|old| old.run != run || !covers(&capability, &old.capability));
        grants.push(Grant {
            capability,
            decision,
            decided: today(),
            run,
        });
    }

    /// The newest decision that covers `requested` and is valid for this script run.
    pub fn decision(
        &self,
        grantee: &str,
        run: ScriptId,
        requested: &Capability,
    ) -> Option<Decision> {
        self.grants(grantee)
            .iter()
            .rev()
            .filter(|grant| grant.run.is_none_or(|id| id == run))
            .find(|grant| covers(&grant.capability, requested))
            .map(|grant| grant.decision)
    }

    /// Plugin ids (and [`LOCAL_SCRIPTS`]) with decisions.
    pub fn grantees(&self) -> impl Iterator<Item = &str> {
        self.grantees.keys().map(String::as_str)
    }

    /// The decisions for one grantee, oldest first.
    pub fn grants(&self, grantee: &str) -> &[Grant] {
        self.grantees.get(grantee).map_or(&[], Vec::as_slice)
    }

    /// Forgets the decisions (allowed or denied) about exactly this capability, so the user is
    /// asked again. `false` if there were none.
    pub fn revoke(&mut self, grantee: &str, capability: &Capability) -> bool {
        let before = self.grants(grantee).len();
        if let Some(grants) = self.grantees.get_mut(grantee) {
            grants.retain(|grant| grant.capability != *capability);
        }
        let removed = self.grants(grantee).len() < before;
        self.retain(|_| true);
        removed
    }

    /// Forgets everything about a grantee, e.g. when its plugin is removed.
    pub fn revoke_all(&mut self, grantee: &str) -> bool {
        self.grantees.remove(grantee).is_some()
    }

    /// Forgets "once" decisions of script runs that ended.
    pub fn retain_runs(&mut self, running: impl Fn(ScriptId) -> bool) {
        self.retain(|grant| grant.run.is_none_or(&running));
    }

    fn retain(&mut self, keep: impl Fn(&Grant) -> bool) {
        self.grantees.retain(|_, grants| {
            grants.retain(&keep);
            !grants.is_empty()
        });
    }
}

/// Whether `granted` includes everything `requested` asks for.
///
/// - Hosts: `example.com` is that host, `*.example.com` its subdomains but not `example.com`.
/// - Paths: the granted path and everything below it. Relative paths cover nothing. Symbolic links
///   are not followed here: see [`resolve`].
pub fn covers(granted: &Capability, requested: &Capability) -> bool {
    use Capability::{FsRead, FsWrite, NetHttp};
    match (granted, requested) {
        (NetHttp { hosts: granted }, NetHttp { hosts: requested }) => {
            let covered = |host: &String| granted.iter().any(|pattern| host_matches(pattern, host));
            !requested.is_empty() && requested.iter().all(covered)
        }
        (FsRead { scope: granted }, FsRead { scope: requested })
        | (FsWrite { scope: granted }, FsWrite { scope: requested }) => {
            match (normalize(granted), normalize(requested)) {
                (Some(granted), Some(requested)) => requested.starts_with(granted),
                _ => false,
            }
        }
        _ => granted == requested,
    }
}

/// The capability with symbolic links in its path resolved, as far as the path exists. Without
/// this, a link inside a granted directory would lead out of it.
pub fn resolve(capability: &Capability) -> Capability {
    let real = |path: &Path| {
        if !path.is_absolute() {
            return path.to_path_buf();
        }
        path.ancestors()
            .find_map(|dir| {
                let real = fs::canonicalize(dir).ok()?;
                let rest = path.strip_prefix(dir).ok()?;
                normalize(&real.join(rest))
            })
            .unwrap_or_else(|| path.to_path_buf())
    };
    match capability {
        Capability::FsRead { scope } => Capability::FsRead { scope: real(scope) },
        Capability::FsWrite { scope } => Capability::FsWrite { scope: real(scope) },
        other => other.clone(),
    }
}

fn host_matches(pattern: &str, host: &str) -> bool {
    let clean = |text: &str| text.trim_end_matches('.').to_ascii_lowercase();
    let (pattern, host) = (clean(pattern), clean(host));
    match pattern.strip_prefix("*.") {
        Some(domain) => host
            .strip_suffix(domain)
            .and_then(|rest| rest.strip_suffix('.'))
            .is_some_and(|subdomain| !subdomain.is_empty()),
        None => !host.is_empty() && pattern == host,
    }
}

/// An absolute path without `.` and `..`.
fn normalize(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            part => out.push(part),
        }
    }
    Some(out)
}

/// Any error while reading or writing the grant store.
#[derive(Debug, thiserror::Error)]
pub enum GrantError {
    #[error("grant store I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("grant store JSON: {0}")]
    Json(#[from] serde_json::Error),
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUN: ScriptId = ScriptId(1);
    const OTHER_RUN: ScriptId = ScriptId(2);

    fn net(hosts: &[&str]) -> Capability {
        Capability::NetHttp {
            hosts: hosts.iter().map(|host| host.to_string()).collect(),
        }
    }

    fn read(path: &str) -> Capability {
        Capability::FsRead { scope: path.into() }
    }

    fn write(path: &str) -> Capability {
        Capability::FsWrite { scope: path.into() }
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rx-grants-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn hosts_match_exactly_or_by_subdomain() {
        for (granted, requested, expected) in [
            ("example.com", "example.com", true),
            ("Example.COM", "eXample.com.", true),
            ("example.com", "www.example.com", false),
            ("*.example.com", "www.example.com", true),
            ("*.example.com", "a.b.Example.com", true),
            ("*.example.com", "example.com", false),
            ("*.example.com", ".example.com", false),
            ("*.example.com", "evil-example.com", false),
            ("*.example.com", "example.com.evil.net", false),
            ("example.com", "*.example.com", false),
            ("*.example.com", "*.example.com", true),
            ("", "", false),
        ] {
            let result = covers(&net(&[granted]), &net(&[requested]));
            assert_eq!(result, expected, "{granted} covers {requested}");
        }
    }

    #[test]
    fn every_requested_host_must_be_granted() {
        let granted = net(&["example.com", "*.example.com"]);
        assert!(covers(&granted, &net(&["example.com", "www.example.com"])));
        assert!(!covers(&granted, &net(&["example.com", "other.net"])));
        assert!(!covers(&granted, &net(&[])));
        assert!(!covers(&net(&[]), &net(&["example.com"])));
    }

    #[cfg(unix)]
    #[test]
    fn paths_match_at_or_below_the_scope() {
        for (granted, requested, expected) in [
            ("/data", "/data", true),
            ("/data/", "/data/a/b.txt", true),
            ("/data", "/database", false),
            ("/data/a", "/data", false),
            ("/data", "/data/../etc/passwd", false),
            ("/data", "/tmp/.././data/a", true),
            ("/", "/etc", true),
            ("data", "data/a", false),
            ("/data", "data", false),
        ] {
            let result = covers(&read(granted), &read(requested));
            assert_eq!(result, expected, "{granted} covers {requested}");
        }
    }

    #[test]
    fn kinds_do_not_cover_each_other() {
        assert!(covers(&Capability::CameraWrite, &Capability::CameraWrite));
        assert!(!covers(&Capability::CameraWrite, &Capability::CameraFiles));
        assert!(!covers(&write("/data"), &read("/data")));
        assert!(!covers(&read("/data"), &write("/data")));
    }

    #[cfg(unix)]
    #[test]
    fn links_do_not_lead_out_of_a_scope() {
        let dir = temp_dir("links");
        fs::create_dir_all(dir.join("inside")).unwrap();
        fs::create_dir_all(dir.join("outside")).unwrap();
        std::os::unix::fs::symlink(dir.join("outside"), dir.join("inside/link")).unwrap();
        let granted = resolve(&read(dir.join("inside").to_str().unwrap()));
        let new_file = resolve(&read(dir.join("inside/new/file").to_str().unwrap()));
        let link = resolve(&read(dir.join("inside/link/new").to_str().unwrap()));
        assert!(covers(&granted, &new_file));
        assert!(!covers(&granted, &link));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn once_is_valid_for_one_run() {
        let mut store = GrantStore::default();
        let cap = Capability::CameraWrite;
        assert_eq!(store.decision("a.b", RUN, &cap), None);
        store.record("a.b", cap.clone(), Decision::Allow, Some(RUN));
        assert_eq!(store.decision("a.b", RUN, &cap), Some(Decision::Allow));
        assert_eq!(store.decision("a.b", OTHER_RUN, &cap), None);
        assert_eq!(store.decision("a.c", RUN, &cap), None);
        store.retain_runs(|id| id != RUN);
        assert_eq!(store, GrantStore::default());
    }

    #[test]
    fn the_newest_decision_counts() {
        let mut store = GrantStore::default();
        let www = net(&["www.example.com"]);
        store.record("a.b", net(&["*.example.com"]), Decision::Allow, None);
        store.record("a.b", www.clone(), Decision::Deny, None);
        assert_eq!(store.decision("a.b", RUN, &www), Some(Decision::Deny));
        let other = net(&["api.example.com"]);
        assert_eq!(store.decision("a.b", RUN, &other), Some(Decision::Allow));

        store.record("a.b", net(&["*.example.com"]), Decision::Allow, None);
        assert_eq!(store.decision("a.b", RUN, &www), Some(Decision::Allow));
        assert_eq!(store.grants("a.b").len(), 1);
    }

    #[test]
    fn revoked_grants_are_undecided() {
        let mut store = GrantStore::default();
        store.record("a.b", Capability::CameraWrite, Decision::Allow, None);
        store.record("a.b", Capability::Process, Decision::Deny, None);
        assert!(store.revoke("a.b", &Capability::CameraWrite));
        assert!(!store.revoke("a.b", &Capability::CameraWrite));
        assert_eq!(store.decision("a.b", RUN, &Capability::CameraWrite), None);
        assert_eq!(store.grants("a.b").len(), 1);
        assert!(store.revoke_all("a.b"));
        assert_eq!(store.grantees().count(), 0);
    }

    #[test]
    fn saves_lasting_decisions() {
        let dir = temp_dir("save");
        let path = dir.join("config/grants.json");
        assert_eq!(GrantStore::load(&path).unwrap(), GrantStore::default());

        let mut store = GrantStore::default();
        store.record("a.b", read("/data"), Decision::Allow, None);
        store.record(LOCAL_SCRIPTS, net(&["a.example"]), Decision::Deny, None);
        let lasting = store.clone();
        store.record("a.b", Capability::CameraWrite, Decision::Allow, Some(RUN));
        store.save(&path).unwrap();
        store.save(&path).unwrap();
        assert_eq!(GrantStore::load(&path).unwrap(), lasting);

        fs::write(&path, "{").unwrap();
        assert!(matches!(GrantStore::load(&path), Err(GrantError::Json(_))));
        fs::remove_dir_all(dir).unwrap();
    }
}
