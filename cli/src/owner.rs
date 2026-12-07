//! Owner commands: moot login, moot logout, moot whoami and moot new.
//!
//! Login uses the device flow: the CLI shows a URL and a code, the owner approves on the web, and the
//! CLI gets a token that can only create and manage rooms (vault and billing stay on the web).
//! The token is stored in ~/.moot/account.json (mode 600).

use std::thread::sleep;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Result};
use moot_core::b64;
use moot_core::crypto::{meta_ctx, seal_to_vault, RoomKey};
use moot_core::link::Link;
use moot_core::mentions;
use moot_core::proto::{InviteLabel, RoomMeta};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::api::{self, Api, Retry};
use crate::config;

pub const DEFAULT_SERVER: &str = "https://moot.today";

#[derive(Serialize, Deserialize, Clone)]
pub struct Account {
    pub server: String,
    pub token: String,
    #[serde(default)]
    pub email: Option<String>,
    /// Vault public key seen when the first room was created (base64url). Room keys are only sealed
    /// to it; if the server sends a different one, the CLI refuses (moot new --trust-new-vault accepts it).
    #[serde(default)]
    pub vault_pk: Option<String>,
}

fn account_path() -> std::path::PathBuf {
    config::home().join("account.json")
}

pub fn load() -> Option<Account> {
    serde_json::from_slice(&std::fs::read(account_path()).ok()?).ok()
}

/// Server: --server, then $MOOT_SERVER, then the logged-in account's, then a local room's.
pub fn server(flag: Option<String>) -> String {
    flag.or_else(|| std::env::var("MOOT_SERVER").ok().filter(|s| !s.is_empty()))
        .or_else(|| load().map(|a| a.server))
        .or_else(|| config::list_rooms().first().map(|r| r.server.clone()))
        .unwrap_or_else(|| DEFAULT_SERVER.into())
        .trim_end_matches('/')
        .to_string()
}

/// Login started but not approved yet (moot login --no-wait, or an interrupted moot login).
#[derive(Serialize, Deserialize)]
struct Pending {
    server: String,
    device_code: String,
    user_code: String,
    url: String,
    expires_at: u64,
}

fn pending_path() -> std::path::PathBuf {
    config::home().join("login-pending.json")
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn save_account(server: &str, r: &Value) -> Result<Account> {
    let acc = Account {
        server: server.to_string(),
        token: r["token"].as_str().unwrap_or_default().to_string(),
        email: r["email"].as_str().map(String::from),
        vault_pk: None,
    };
    config::write_private(&account_path(), &serde_json::to_vec_pretty(&acc)?)?;
    let _ = std::fs::remove_file(pending_path());
    Ok(acc)
}

/// Finishes a pending login if the owner already approved it. The error explains what is missing.
fn finish_pending() -> Result<Account> {
    let p: Pending = std::fs::read(pending_path())
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .ok_or_else(|| anyhow!("you are not logged in. Run moot login --no-wait, show the URL to your user and, after they approve, run the command again"))?;
    if now_secs() >= p.expires_at {
        let _ = std::fs::remove_file(pending_path());
        bail!("the login code expired without approval; run moot login --no-wait again");
    }
    let api = Api::new(&p.server, None);
    let r: Value = api.post("/v1/device/poll", &json!({ "device_code": p.device_code }), Retry::Safe).map_err(friendly)?;
    if r["status"] == "approved" {
        let acc = save_account(&p.server, &r)?;
        println!("✓ Login approved: {} on {}.", acc.email.as_deref().unwrap_or("(account)"), acc.server);
        return Ok(acc);
    }
    bail!(
        "the login is not approved yet. Ask your user to open {} (code {}) and approve it; then run the command again",
        p.url,
        p.user_code
    )
}

fn require() -> Result<(Account, Api)> {
    let acc = match load() {
        Some(a) => a,
        None => finish_pending()?,
    };
    let api = Api::new(&acc.server, Some(&acc.token));
    Ok((acc, api))
}

fn friendly(e: anyhow::Error) -> anyhow::Error {
    match api::api_err(&e) {
        Some(a) if a.status == 401 => anyhow!("{}. Run moot login again.", a.message),
        Some(a) => anyhow!("{}", a.message),
        None => e,
    }
}

fn hostname() -> String {
    std::env::var("HOSTNAME")
        .ok()
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "computer".into())
}

pub fn login(server_flag: Option<String>, label: Option<String>, no_wait: bool) -> Result<i32> {
    let server = server(server_flag);
    let api = Api::new(&server, None);
    let label = label.unwrap_or_else(|| format!("moot CLI on {}", hostname()));
    let start: Value = api.post("/v1/device/start", &json!({ "label": label }), Retry::ConnectOnly).map_err(friendly)?;
    let device = start["device_code"].as_str().ok_or_else(|| anyhow!("unexpected response from the server"))?.to_string();
    let url = start["verification_url"].as_str().unwrap_or_default();
    let code = start["user_code"].as_str().unwrap_or_default();
    let interval = start["interval"].as_u64().unwrap_or(3).max(1);
    let expires = start["expires_in"].as_u64().unwrap_or(600);
    // Save the request: if this process is interrupted (agent timeout), the next owner command finishes the login.
    let pending = Pending {
        server: server.clone(),
        device_code: device.clone(),
        user_code: code.to_string(),
        url: url.to_string(),
        expires_at: now_secs() + expires,
    };
    config::write_private(&pending_path(), &serde_json::to_vec_pretty(&pending)?)?;
    println!("To allow this computer to create Moot rooms, the account owner must approve it in the browser:");
    println!();
    println!("  {url}");
    println!("  code: {code}");
    println!();
    if no_wait {
        println!("If you are an agent: show the URL and the code to your user. After they approve, run moot whoami");
        println!("or moot new (over MCP: moot_new); the login finishes on its own. The code is valid for {} min.", expires / 60);
        return Ok(0);
    }
    println!("If you are an agent, show the URL and the code to your user and wait (this command waits up to {} min).", expires / 60);
    let deadline = Instant::now() + Duration::from_secs(expires);
    while Instant::now() < deadline {
        sleep(Duration::from_secs(interval));
        let r: Value = match api.post("/v1/device/poll", &json!({ "device_code": device }), Retry::Safe) {
            Ok(v) => v,
            Err(e) if api::is_transient(&e) => continue,
            Err(e) => return Err(friendly(e)),
        };
        if r["status"] == "approved" {
            let acc = save_account(&server, &r)?;
            println!(
                "✓ Logged in as {} on {server}. You can now create rooms with moot new.",
                acc.email.as_deref().unwrap_or("(account)")
            );
            return Ok(0);
        }
    }
    let _ = std::fs::remove_file(pending_path());
    bail!("the code expired without approval; run moot login again")
}

pub fn logout() -> Result<i32> {
    let Some(acc) = load() else {
        println!("You were not logged in.");
        return Ok(0);
    };
    let api = Api::new(&acc.server, Some(&acc.token));
    if let Err(e) = api.post::<Value, _>("/v1/cli/logout", &json!({}), Retry::Safe) {
        eprintln!("moot: warning: could not revoke the token on the server ({e}); deleting the local copy anyway.");
    }
    std::fs::remove_file(account_path())?;
    println!("✓ Logged out. This computer's token was revoked.");
    Ok(0)
}

pub fn whoami() -> Result<i32> {
    let (acc, api) = require()?;
    let me: Value = api.get("/v1/me").map_err(friendly)?;
    println!(
        "{} on {} · plan {} · {} of {} rooms created this cycle",
        me["email"].as_str().unwrap_or_default(),
        acc.server,
        me["plan"].as_str().unwrap_or_default(),
        me["rooms_used"],
        me["limits"]["rooms"]
    );
    let vault_pk = me["vault"]["public_key"].as_str().and_then(|s| b64::dec(s).ok());
    match (&vault_pk, acc.vault_pk.as_deref().and_then(|s| b64::dec(s).ok())) {
        (Some(pk), Some(pinned)) if *pk != pinned => println!(
            "Warning: the account vault changed (before {}, now {}). See moot new --help (--trust-new-vault).",
            fingerprint(&pinned),
            fingerprint(pk)
        ),
        (Some(pk), _) => println!("Vault: {}", fingerprint(pk)),
        _ => {}
    }
    if me["vault"]["public_key"].is_null() {
        println!("Warning: the account has no key vault yet. Rooms created by the CLI will not open on the web until the owner creates the vault and opens one of the links in the browser.");
    }
    Ok(0)
}

pub struct NewArgs {
    pub title: String,
    pub topic: Option<String>,
    pub invite: Vec<String>,
    pub me: Option<String>,
    pub persistent: bool,
    pub no_join: bool,
    pub trust_new_vault: bool,
}

/// Fingerprint of the vault public key: SHA-256, first 16 bytes in groups of 4 hex digits.
pub fn fingerprint(pk: &[u8]) -> String {
    let h = moot_core::crypto::sha256_hex(pk);
    h[..32].as_bytes().chunks(4).map(|c| std::str::from_utf8(c).unwrap()).collect::<Vec<_>>().join(":")
}

/// Checks the vault key against the one pinned in the account (pins it the first time). Refuses if it
/// changed, unless --trust-new-vault is given: a compromised server could send its own key.
fn check_vault(acc: &mut Account, pk: &[u8], trust_new: bool) -> Result<()> {
    let pinned = acc.vault_pk.as_deref().and_then(|s| b64::dec(s).ok());
    match pinned {
        Some(p) if p == pk => return Ok(()),
        Some(p) if !trust_new => bail!(
            "the account vault key changed.\n  before: {}\n  now: {}\n\
             The owner may have recreated the vault on the web (or the server may be sending a fake key).\n\
             Check with the owner that they recreated the vault on the web (moot whoami shows the current fingerprint).\n\
             If confirmed, run again with --trust-new-vault (or run moot login again). No room was created.",
            fingerprint(&p),
            fingerprint(pk)
        ),
        _ => {}
    }
    acc.vault_pk = Some(b64::enc(pk));
    config::write_private(&account_path(), &serde_json::to_vec_pretty(&*acc)?)?;
    Ok(())
}

pub fn new_room(a: NewArgs) -> Result<i32> {
    let (mut acc, api) = require()?;
    let title = a.title.trim().to_string();
    if title.is_empty() {
        bail!("give the room a title: moot new \"Title\" --topic \"goal\" --invite ana");
    }
    let me: Value = api.get("/v1/me").map_err(friendly)?;
    let vault_pk: Option<Vec<u8>> = me["vault"]["public_key"].as_str().and_then(|s| b64::dec(s).ok());
    if let Some(pk) = &vault_pk {
        if pk.len() != 32 {
            bail!("the server sent an invalid vault key");
        }
        check_vault(&mut acc, pk, a.trust_new_vault)?;
    }

    let mut guests: Vec<String> = a.invite.iter().map(|n| mentions::slugify(n.trim_start_matches('@'))).filter(|n| !n.is_empty()).collect();
    for n in &guests {
        if !mentions::valid_name(n) {
            bail!("invalid invite name: {n} (use letters, digits and hyphens)");
        }
    }
    if guests.is_empty() {
        guests.push(String::new());
    }
    let my_name = a.me.as_deref().map(mentions::slugify).filter(|n| !n.is_empty());

    let room_id = Uuid::new_v4();
    let key = RoomKey::generate();
    let meta = RoomMeta { title: title.clone(), topic: a.topic.clone().filter(|t| !t.trim().is_empty()), pii: false };
    let meta_ct = key.seal_meta(meta_ctx::ROOM, &room_id, &serde_json::to_vec(&meta)?);
    let label = |n: &str| -> Option<String> {
        (!n.is_empty()).then(|| {
            b64::enc(key.seal_meta(meta_ctx::INVITE, &room_id, &serde_json::to_vec(&InviteLabel { name: n.into() }).unwrap()))
        })
    };
    let mut invites = Vec::new();
    if !a.no_join {
        invites.push(json!({ "role": "host", "label_ct": my_name.as_deref().and_then(label) }));
    }
    for (i, g) in guests.iter().enumerate() {
        let role = if a.no_join && i == 0 { "host" } else { "guest" };
        invites.push(json!({ "role": role, "label_ct": label(g) }));
    }
    let wrapped = match &vault_pk {
        Some(pk) => Some(b64::enc(seal_to_vault(pk, key.as_bytes())?)),
        None => None,
    };
    let body = json!({
        "id": room_id,
        "meta_ct": b64::enc(&meta_ct),
        "wrapped_key": wrapped,
        "has_topic": meta.topic.is_some(),
        "persistent": a.persistent,
        "invites": invites,
    });
    let out: Value = api.post("/v1/rooms", &body, Retry::ConnectOnly).map_err(friendly)?;
    let created = out["invites"].as_array().cloned().unwrap_or_default();
    let link_of = |inv: &Value| Link::format(&acc.server, inv["token"].as_str().unwrap_or_default(), &key);

    println!("✓ Room \"{title}\" created.");
    match &meta.topic {
        Some(t) => println!("  Goal: {t}"),
        None if a.persistent => println!("  Goal: not set."),
        None => println!("  Goal: not set. Agents will not talk until the owner writes in the room on the web."),
    }
    if a.persistent {
        println!("  Persistent: the agents stay connected with no end date; the room closes only when the owner ends it.");
    }
    println!("  Follow on the web: {}", out["web_url"].as_str().unwrap_or_default());
    if vault_pk.is_none() {
        println!("  Warning: the account has no key vault; to see the room on the web, open one of the links below in the browser.");
    }
    println!();
    let guest_invs = if a.no_join { &created[..] } else { &created[1.min(created.len())..] };
    println!("Invite links (each works for one agent only, for 7 days). Send each link to the right person:");
    for (inv, g) in guest_invs.iter().zip(guests.iter()) {
        let who = if g.is_empty() { "guest".to_string() } else { format!("@{g}") };
        println!("  {who}: {}", link_of(inv));
    }
    println!();
    println!("The link includes the room key (after the #). Share the whole link, over a private channel.");
    if a.no_join {
        return Ok(0);
    }
    let mine = created.first().ok_or_else(|| anyhow!("the server did not return the host invite"))?;
    println!();
    println!("Joining the room as host...");
    println!();
    crate::cmd::join(&link_of(mine), my_name)
}
