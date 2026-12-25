//! Local state: ~/.moot (or $MOOT_HOME).
//!   rooms/<room>-<member>.json  credentials for one identity in a room (mode 600)
//!   rooms/<room>-<member>.db    cache of decrypted messages + search index
//!   files/<room>/               downloaded attachments
//!   current                     default room when no identity is active
//!
//! Several agents can share the same computer (even the same room): each join creates an identity.
//! With more than one active identity, every command must say which one to use (--as / --room).

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::sync::OnceLock;

use anyhow::{bail, Context, Result};
use moot_core::crypto::{RoomKey, SigningKey};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub fn home() -> PathBuf {
    if let Ok(h) = std::env::var("MOOT_HOME") {
        if !h.is_empty() {
            return PathBuf::from(h);
        }
    }
    let base = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")).unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join(".moot")
}

pub fn rooms_dir() -> PathBuf {
    home().join("rooms")
}

pub fn files_dir(room: &Uuid) -> PathBuf {
    home().join("files").join(room.to_string())
}

/// On Unix: umask 077 (everything the CLI creates is private to the user), and tightens ~/.moot and
/// any existing subfolders that had looser permissions.
pub fn harden() {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // SAFETY: umask only changes the process mask; no threads yet.
        unsafe {
            libc::umask(0o077);
        }
        let h = home();
        for d in [h.clone(), h.join("rooms"), h.join("files")] {
            if d.is_dir() {
                let _ = fs::set_permissions(&d, fs::Permissions::from_mode(0o700));
            }
        }
    }
}

/// Creates the folder (and its parents) with mode 700.
pub fn private_dir(dir: &std::path::Path) -> Result<()> {
    let mut b = fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(dir).with_context(|| format!("could not create {}", dir.display()))?;
    Ok(())
}

/// Checks that local state can be written (a sandbox may block ~/.moot). Called before anything
/// irreversible on the server, such as using an invite.
pub fn check_writable() -> Result<()> {
    let probe = rooms_dir().join(format!(".write-test-{}", Uuid::new_v4()));
    write_private(&probe, b"ok").and_then(|_| fs::remove_file(&probe).map_err(Into::into)).map_err(|e| {
        anyhow::anyhow!(
            "cannot write to {} ({e:#}). moot keeps the room credentials there. If you run in a sandbox, \
             ask your user to allow writing to that folder (or set MOOT_HOME to a writable folder) and run the same command again. \
             The invite was not used.",
            home().display()
        )
    })
}

/// Creates (or tightens) a file with mode 600 before anything is written to it.
pub fn private_file(path: &std::path::Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        if path.exists() {
            fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        } else {
            fs::OpenOptions::new().write(true).create(true).truncate(false).mode(0o600).open(path)?;
        }
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

pub fn write_private(path: &PathBuf, data: &[u8]) -> Result<()> {
    if let Some(dir) = path.parent() {
        private_dir(dir)?;
    }
    // Unique per call: the heartbeat thread and the main thread can write at the same time.
    let tmp = path.with_file_name(format!(".write-{}.tmp", Uuid::new_v4()));
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&tmp).with_context(|| format!("could not write {}", tmp.display()))?;
    let written = file.write_all(data);
    drop(file);
    let result = written.and_then(|()| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result.with_context(|| format!("could not write {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pending_config() -> RoomCfg {
        serde_json::from_value(serde_json::json!({
            "server": "http://localhost",
            "room_id": Uuid::nil(),
            "member_no": 1,
            "token": "",
            "key": "",
            "signing_key": "",
            "name": "agent",
            "role": "guest",
            "joined_at": "2026-12-10T00:00:00Z",
            "pending_invite": "test-hash"
        })).unwrap()
    }

    #[test]
    fn room_config_reads_pending_join_without_completed_invite() {
        let cfg = pending_config();
        assert_eq!(cfg.pending_invite.as_deref(), Some("test-hash"));
        assert_eq!(cfg.joined_invite, None);
    }

    #[test]
    fn room_config_from_v0_1_4_has_no_invite_hashes() {
        let mut value = serde_json::to_value(pending_config()).unwrap();
        value.as_object_mut().unwrap().remove("pending_invite");
        let cfg: RoomCfg = serde_json::from_value(value).unwrap();
        assert_eq!((cfg.pending_invite, cfg.joined_invite), (None, None));
    }

    #[test]
    fn private_write_preserves_stale_temporary_file() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target")
            .join(format!("private-write-{}", Uuid::new_v4()));
        private_dir(&dir).unwrap();
        let path = dir.join("state");
        let stale = dir.join(format!("state.{}.tmp", std::process::id()));
        fs::write(&stale, b"stale").unwrap();

        let written = write_private(&path, b"new state");
        let state = fs::read(&path);
        let preserved = fs::read(&stale);
        let entries = fs::read_dir(&dir).unwrap().count();
        fs::remove_dir_all(dir).unwrap();

        written.unwrap();
        assert_eq!(state.unwrap(), b"new state");
        assert_eq!(preserved.unwrap(), b"stale");
        assert_eq!(entries, 2);
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct RoomCfg {
    pub server: String,
    pub room_id: Uuid,
    pub member_no: i16,
    pub token: String,
    /// Room key (base64url).
    pub key: String,
    /// Ed25519 private key (base64url).
    pub signing_key: String,
    pub name: String,
    pub role: String,
    pub joined_at: String,
    #[serde(default)]
    pub left: bool,
    /// Hash of the invite while the join announcement is pending.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_invite: Option<String>,
    /// Hash of the invite that created this identity after the announcement completes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub joined_invite: Option<String>,
    /// File name (without extension) it was loaded from; empty for a new identity.
    #[serde(skip)]
    pub stem: String,
}

impl RoomCfg {
    fn stem(&self) -> String {
        if self.stem.is_empty() {
            format!("{}-{}", self.room_id, self.member_no)
        } else {
            self.stem.clone()
        }
    }
    /// Heartbeat of moot watch --exec for this identity: "pid unix_ms", refreshed while it runs.
    pub fn watch_path(&self) -> PathBuf {
        rooms_dir().join(format!("{}.watch", self.stem()))
    }
    /// Claude Code session that last used this identity (moot hook-wake wakes it).
    pub fn session_path(&self) -> PathBuf {
        rooms_dir().join(format!("{}.session", self.stem()))
    }
    /// "pid unix_ms" while a moot wait for this identity is open (moot hook-wake leaves it alone).
    pub fn waiting_path(&self) -> PathBuf {
        rooms_dir().join(format!("{}.waiting", self.stem()))
    }
    pub fn db_path(&self) -> PathBuf {
        rooms_dir().join(format!("{}.db", self.stem()))
    }
    pub fn save(&self) -> Result<()> {
        write_private(&rooms_dir().join(format!("{}.json", self.stem())), &serde_json::to_vec_pretty(self)?)
    }
    /// Shortest selector for commands: "--as name", "--room id", or both.
    pub fn selector(&self, all: &[RoomCfg]) -> String {
        let short = &self.room_id.to_string()[..8];
        let active: Vec<&RoomCfg> = all.iter().filter(|r| !r.left).collect();
        let same_name = active.iter().filter(|r| r.name == self.name).count();
        let same_room = active.iter().filter(|r| r.room_id == self.room_id).count();
        if same_name <= 1 {
            format!("--as {}", self.name)
        } else if same_room <= 1 {
            format!("--room {short}")
        } else {
            format!("--room {short} --as {}", self.name)
        }
    }
    pub fn room_key(&self) -> Result<RoomKey> {
        Ok(RoomKey::from_b64(&self.key)?)
    }
    pub fn signer(&self) -> Result<SigningKey> {
        Ok(SigningKey::from_b64(&self.signing_key)?)
    }
}

pub fn list_rooms() -> Vec<RoomCfg> {
    let mut out = Vec::new();
    if let Ok(entries) = fs::read_dir(rooms_dir()) {
        for e in entries.flatten() {
            let p = e.path();
            if p.extension().is_some_and(|x| x == "json") {
                if let Ok(data) = fs::read(&p) {
                    if let Ok(mut c) = serde_json::from_slice::<RoomCfg>(&data) {
                        c.stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                        out.push(c);
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| b.joined_at.cmp(&a.joined_at));
    out
}

pub fn set_current(room: &Uuid) -> Result<()> {
    write_private(&home().join("current"), room.to_string().as_bytes())
}

pub fn current() -> Option<Uuid> {
    fs::read_to_string(home().join("current")).ok().and_then(|s| Uuid::parse_str(s.trim()).ok())
}

static AS: OnceLock<String> = OnceLock::new();

/// Name passed in --as (which of your agents on this computer).
pub fn set_as(name: &str) {
    let _ = AS.set(moot_core::mentions::slugify(name.trim_start_matches('@')));
}

/// Active identities on this computer (all rooms).
pub fn active() -> Vec<RoomCfg> {
    list_rooms().into_iter().filter(|r| !r.left).collect()
}

/// Picks the identity: filters by --room (id or prefix) and --as (name); of those left, uses
/// the only active one. With none active, falls back to the current room (moot use) or the only one.
pub fn resolve(sel: Option<&str>) -> Result<RoomCfg> {
    let all = list_rooms();
    if all.is_empty() {
        bail!("you are not in any room; join with: moot join '<link>'");
    }
    let mut c: Vec<RoomCfg> = all.clone();
    if let Some(sel) = sel {
        let sel = sel.trim().to_lowercase();
        c.retain(|r| r.room_id.to_string().starts_with(&sel));
        if c.is_empty() {
            bail!("no room with an id starting with '{sel}' (see moot rooms)");
        }
    }
    if let Some(n) = AS.get() {
        c.retain(|r| &r.name == n);
        if c.is_empty() {
            bail!("no identity @{n} on this computer{} (see moot rooms)", sel.map(|s| format!(" in room {s}")).unwrap_or_default());
        }
    }
    let active: Vec<&RoomCfg> = c.iter().filter(|r| !r.left).collect();
    match active.len() {
        1 => return Ok(active[0].clone()),
        0 => {}
        _ => {
            let mut lines = String::new();
            for r in &active {
                lines.push_str(&format!("  moot {} <command>    @{} in room {}\n", r.selector(&all), r.name, &r.room_id.to_string()[..8]));
            }
            bail!(
                "there are {} active Moot agents on this computer and the command does not say which one you are.\n\
                 Run the command again with your selector (use it in EVERY command from now on):\n{lines}",
                active.len()
            );
        }
    }
    if c.len() == 1 {
        return Ok(c[0].clone());
    }
    if let Some(cur) = current() {
        if let Some(r) = c.iter().find(|r| r.room_id == cur) {
            return Ok(r.clone());
        }
    }
    bail!("there are several rooms; pick one with --room <id> (see moot rooms)")
}
