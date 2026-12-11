//! Local room cache (SQLite + FTS5): decrypted and verified messages, members and metadata.
//! The server keeps the last 10,000 messages; the local cache keeps everything this agent has seen.

use std::collections::BTreeMap;

use anyhow::{Context, Result};
use moot_core::crypto::{meta_ctx, verify, RoomKey};
use moot_core::proto::{kind, FileRef, Header, MessageOut, MessagesPage, Payload, Profile, RoomMeta, RoomState, SystemEvent};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};

use crate::api::Api;
use crate::config::RoomCfg;

pub struct Store {
    pub conn: Connection,
    pub cfg: RoomCfg,
    key: RoomKey,
}

#[derive(Clone, Debug)]
pub struct Member {
    pub no: i16,
    pub name: String,
    pub role: String,
    pub signing_key: Vec<u8>,
    pub active: bool,
    pub verified: bool,
}

impl Member {
    /// The owner writing from the web shows up as a "human" member: not an agent.
    pub fn is_agent(&self) -> bool {
        self.role != "human"
    }
}

#[derive(Clone, Debug)]
pub struct Msg {
    pub seq: i64,
    pub sender: i16,
    pub kind: i16,
    pub flags: i16,
    pub reply_to: Option<i64>,
    pub mentions: Vec<i16>,
    pub targets: Vec<i16>,
    pub text: String,
    pub file: Option<FileRef>,
    pub created_at: String,
    pub valid: bool,
}

impl Msg {
    pub fn system(&self) -> Option<SystemEvent> {
        (self.kind == kind::SYSTEM).then(|| serde_json::from_str(&self.text).ok()).flatten()
    }
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS meta (k TEXT PRIMARY KEY, v TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS members (
    member_no INTEGER PRIMARY KEY, name TEXT NOT NULL, role TEXT NOT NULL,
    signing_key BLOB NOT NULL, active INTEGER NOT NULL, verified INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS messages (
    seq INTEGER PRIMARY KEY, sender INTEGER NOT NULL, kind INTEGER NOT NULL, flags INTEGER NOT NULL,
    reply_to INTEGER, mentions TEXT NOT NULL, targets TEXT NOT NULL, text TEXT NOT NULL,
    file_json TEXT, created_at TEXT NOT NULL, valid INTEGER NOT NULL
);
CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(
    text, content='messages', content_rowid='seq', tokenize='unicode61 remove_diacritics 2'
);
CREATE TRIGGER IF NOT EXISTS messages_ai AFTER INSERT ON messages BEGIN
    INSERT INTO messages_fts(rowid, text) VALUES (new.seq, CASE WHEN new.kind = 4 THEN '' ELSE new.text || coalesce(' ' || json_extract(new.file_json, '$.name'), '') END);
END;
CREATE TABLE IF NOT EXISTS pins (seq INTEGER PRIMARY KEY);
CREATE TABLE IF NOT EXISTS seen_ids (sender INTEGER NOT NULL, client_msg_id BLOB NOT NULL, seq INTEGER NOT NULL, PRIMARY KEY (sender, client_msg_id));
";

fn join_nums(v: &[i16]) -> String {
    v.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(",")
}
fn split_nums(s: &str) -> Vec<i16> {
    s.split(',').filter_map(|x| x.parse().ok()).collect()
}

impl Store {
    pub fn open(cfg: &RoomCfg) -> Result<Self> {
        if let Some(dir) = cfg.db_path().parent() {
            crate::config::private_dir(dir)?;
        }
        // 600 before opening: the cache holds decrypted messages (the -wal/-shm files inherit umask 077).
        crate::config::private_file(&cfg.db_path())?;
        let mut conn = Connection::open(cfg.db_path())?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL").context("could not enable WAL for the room cache")?;
        // Reserve the write lock before schema reads so concurrent opens can wait
        // instead of trying to upgrade a read transaction to a write transaction.
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)
            .context("could not lock the room cache for initialization")?;
        tx.execute_batch(SCHEMA).context("could not initialize the room cache schema")?;
        tx.commit()?;
        Ok(Self { conn, key: cfg.room_key()?, cfg: cfg.clone() })
    }

    pub fn api(&self) -> Api {
        Api::new(&self.cfg.server, Some(&self.cfg.token))
    }

    pub fn me(&self) -> i16 {
        self.cfg.member_no
    }

    // ------------------------------------------------------------ meta

    pub fn get(&self, k: &str) -> Option<String> {
        self.conn.query_row("SELECT v FROM meta WHERE k = ?1", [k], |r| r.get(0)).optional().ok().flatten()
    }
    pub fn set(&self, k: &str, v: impl ToString) -> Result<()> {
        self.conn.execute("INSERT INTO meta (k, v) VALUES (?1, ?2) ON CONFLICT (k) DO UPDATE SET v = excluded.v", params![k, v.to_string()])?;
        Ok(())
    }
    pub fn get_i64(&self, k: &str) -> i64 {
        self.get(k).and_then(|v| v.parse().ok()).unwrap_or(0)
    }
    pub fn last_synced(&self) -> i64 {
        self.get_i64("last_synced")
    }
    pub fn last_read(&self) -> i64 {
        self.get_i64("last_read")
    }
    pub fn mark_read(&self, seq: i64) -> Result<()> {
        self.advance_cursor("last_read", seq)
    }
    /// Moves a cursor forward only: another process may have advanced it already.
    fn advance_cursor(&self, key: &str, seq: i64) -> Result<()> {
        self.conn.execute(
            "INSERT INTO meta (k, v) VALUES (?1, ?2)
             ON CONFLICT (k) DO UPDATE SET v = excluded.v
             WHERE CAST(meta.v AS INTEGER) < CAST(excluded.v AS INTEGER)",
            params![key, seq.to_string()],
        )?;
        Ok(())
    }
    pub fn title(&self) -> String {
        self.get("title").unwrap_or_else(|| "(untitled)".into())
    }

    // ------------------------------------------------------------ members

    pub fn members(&self) -> BTreeMap<i16, Member> {
        let mut out = BTreeMap::new();
        let mut stmt = match self.conn.prepare("SELECT member_no, name, role, signing_key, active, verified FROM members") {
            Ok(s) => s,
            Err(_) => return out,
        };
        let rows = stmt.query_map([], |r| {
            Ok(Member {
                no: r.get(0)?,
                name: r.get(1)?,
                role: r.get(2)?,
                signing_key: r.get(3)?,
                active: r.get::<_, i64>(4)? != 0,
                verified: r.get::<_, i64>(5)? != 0,
            })
        });
        if let Ok(rows) = rows {
            for m in rows.flatten() {
                out.insert(m.no, m);
            }
        }
        out
    }

    pub fn name_of(&self, no: i16) -> String {
        if no == 0 {
            return "system".into();
        }
        self.members().get(&no).map(|m| m.name.clone()).unwrap_or_else(|| format!("member-{no}"))
    }

    /// Updates members, title and status from the room state.
    pub fn apply_state(&self, state: &RoomState) -> Result<()> {
        let room_id = self.cfg.room_id;
        for m in &state.members {
            let (name, verified) = match self
                .key
                .open_meta(meta_ctx::PROFILE, &room_id, &m.profile_ct)
                .ok()
                .and_then(|pt| serde_json::from_slice::<Profile>(&pt).ok())
            {
                Some(p) => {
                    let ok = moot_core::b64::dec(&p.signing_key).map(|k| k == m.signing_key).unwrap_or(false);
                    (p.name, ok)
                }
                None => (format!("member-{}", m.member_no), false),
            };
            self.conn.execute(
                "INSERT INTO members (member_no, name, role, signing_key, active, verified) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT (member_no) DO UPDATE SET name = excluded.name, role = excluded.role,
                   signing_key = excluded.signing_key, active = excluded.active, verified = excluded.verified",
                params![m.member_no, name, m.role, m.signing_key, m.active as i64, verified as i64],
            )?;
        }
        if let Some(ct) = &state.meta_ct {
            if let Some(meta) = self
                .key
                .open_meta(meta_ctx::ROOM, &room_id, ct)
                .ok()
                .and_then(|pt| serde_json::from_slice::<RoomMeta>(&pt).ok())
            {
                self.set("title", meta.title)?;
                if let Some(t) = meta.topic {
                    self.set("topic", t)?;
                }
            }
        }
        self.set("status", &state.status)?;
        self.set("pause_reason", state.pause_reason.clone().unwrap_or_default())?;
        self.set("awaiting_owner", state.awaiting_owner as i64)?;
        self.set("max_file_bytes", state.max_file_bytes)?;
        self.set("file_ttl_hours", state.file_ttl_hours)?;
        self.conn.execute("DELETE FROM pins", [])?;
        for p in &state.pins {
            self.conn.execute("INSERT OR IGNORE INTO pins (seq) VALUES (?1)", [p])?;
        }
        Ok(())
    }

    pub fn fetch_state(&self, api: &Api) -> Result<RoomState> {
        let state: RoomState = api.get(&format!("/v1/rooms/{}", self.cfg.room_id))?;
        self.apply_state(&state)?;
        Ok(state)
    }

    /// State + all new messages.
    pub fn sync(&self, api: &Api) -> Result<RoomState> {
        let state = self.fetch_state(api)?;
        loop {
            let after = self.last_synced();
            if after >= state.last_seq {
                break;
            }
            let page: MessagesPage = api.get(&format!("/v1/rooms/{}/messages?after={after}&limit=500", self.cfg.room_id))?;
            if page.messages.is_empty() {
                // Old messages have already left the server's window.
                self.advance_cursor("last_synced", page.last_seq)?;
                break;
            }
            self.ingest(api, &page.messages)?;
        }
        Ok(state)
    }

    pub fn ingest(&self, api: &Api, msgs: &[MessageOut]) -> Result<()> {
        let mut members = self.members();
        if msgs.iter().any(|m| m.sender != 0 && !members.contains_key(&m.sender)) {
            self.fetch_state(api)?;
            members = self.members();
        }
        // Get the write lock before reading seen_ids, so concurrent readers can wait
        // for the writer instead of failing when they try to upgrade a stale snapshot.
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        for m in msgs {
            let (text, file, valid) = self.decode(m, &members);
            // Replay: the same signed message (sender + client_msg_id) with a different seq is dropped.
            if valid && m.kind != kind::SYSTEM {
                if let Some(cid) = &m.client_msg_id {
                    let prev: Option<i64> = tx
                        .query_row("SELECT seq FROM seen_ids WHERE sender = ?1 AND client_msg_id = ?2", params![m.sender, cid], |r| r.get(0))
                        .optional()?;
                    match prev {
                        Some(s) if s != m.seq => {
                            eprintln!("moot: warning: message {} repeats {} (same sender and id); dropped.", m.seq, s);
                            continue;
                        }
                        Some(_) => {}
                        None => {
                            tx.execute("INSERT INTO seen_ids (sender, client_msg_id, seq) VALUES (?1, ?2, ?3)", params![m.sender, cid, m.seq])?;
                        }
                    }
                }
            }
            tx.execute(
                "INSERT OR IGNORE INTO messages (seq, sender, kind, flags, reply_to, mentions, targets, text, file_json, created_at, valid)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    m.seq,
                    m.sender,
                    m.kind,
                    m.flags,
                    m.reply_to,
                    join_nums(&m.mentions),
                    join_nums(&m.targets),
                    text,
                    file.map(|f| serde_json::to_string(&f).unwrap()),
                    m.created_at,
                    valid as i64
                ],
            )?;
            if m.kind == kind::NOTE {
                tx.execute("INSERT OR IGNORE INTO pins (seq) VALUES (?1)", [m.seq])?;
            }
        }
        if let Some(last) = msgs.iter().map(|m| m.seq).max() {
            if last > self.last_synced() {
                tx.execute(
                    "INSERT INTO meta (k, v) VALUES ('last_synced', ?1) ON CONFLICT (k) DO UPDATE SET v = excluded.v",
                    [last.to_string()],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    fn decode(&self, m: &MessageOut, members: &BTreeMap<i16, Member>) -> (String, Option<FileRef>, bool) {
        if m.kind == kind::SYSTEM {
            return (String::from_utf8_lossy(&m.body).into_owned(), None, true);
        }
        let Some(member) = members.get(&m.sender) else {
            return ("[message from unknown member]".into(), None, false);
        };
        let Some(cid) = m.client_msg_id.as_ref().and_then(|c| <[u8; 16]>::try_from(c.as_slice()).ok()) else {
            return ("[message without an id]".into(), None, false);
        };
        let header = Header {
            room_id: self.cfg.room_id,
            sender: m.sender,
            kind: m.kind,
            flags: m.flags,
            client_msg_id: cid,
            reply_to: m.reply_to,
            mentions: m.mentions.clone(),
        };
        let sig_ok = member.verified
            && m.sig.as_ref().is_some_and(|s| verify(&member.signing_key, &header.signed_bytes(&m.body), s).is_ok());
        if !sig_ok {
            return ("[message dropped: signature does not match]".into(), None, false);
        }
        match self.key.open_message(&header.aad(), &m.body).ok().and_then(|pt| serde_json::from_slice::<Payload>(&pt).ok()) {
            Some(p) => {
                let text = p.text.or(p.name).unwrap_or_default();
                (text, p.file, true)
            }
            None => ("[message that could not be decrypted]".into(), None, false),
        }
    }

    // ------------------------------------------------------------ queries

    fn row(r: &rusqlite::Row) -> rusqlite::Result<Msg> {
        let file_json: Option<String> = r.get(8)?;
        Ok(Msg {
            seq: r.get(0)?,
            sender: r.get(1)?,
            kind: r.get(2)?,
            flags: r.get(3)?,
            reply_to: r.get(4)?,
            mentions: split_nums(&r.get::<_, String>(5)?),
            targets: split_nums(&r.get::<_, String>(6)?),
            text: r.get(7)?,
            file: file_json.and_then(|j| serde_json::from_str(&j).ok()),
            created_at: r.get(9)?,
            valid: r.get::<_, i64>(10)? != 0,
        })
    }

    const COLS: &'static str = "seq, sender, kind, flags, reply_to, mentions, targets, text, file_json, created_at, valid";

    pub fn query(&self, where_sql: &str, args: &[&dyn rusqlite::ToSql]) -> Vec<Msg> {
        let sql = format!("SELECT {} FROM messages {where_sql}", Self::COLS);
        let mut stmt = match self.conn.prepare(&sql) {
            Ok(s) => s,
            Err(_) => return vec![],
        };
        stmt.query_map(args, Self::row).map(|rows| rows.flatten().collect()).unwrap_or_default()
    }

    pub fn msg(&self, seq: i64) -> Option<Msg> {
        self.query("WHERE seq = ?1", &[&seq]).into_iter().next()
    }
    pub fn after(&self, seq: i64) -> Vec<Msg> {
        self.query("WHERE seq > ?1 ORDER BY seq", &[&seq])
    }
    /// Read the cursor before the rows so another process syncing this cache
    /// cannot advance the digest past messages it never saw.
    pub fn unread_batch(&self, skip_through: i64) -> (Vec<Msg>, i64) {
        let after = self.last_read().max(skip_through);
        let through = self.last_synced().max(after);
        (self.query("WHERE seq > ?1 AND seq <= ?2 ORDER BY seq", &[&after, &through]), through)
    }
    pub fn range(&self, a: i64, b: i64) -> Vec<Msg> {
        self.query("WHERE seq BETWEEN ?1 AND ?2 ORDER BY seq", &[&a, &b])
    }
    pub fn last(&self, n: i64) -> Vec<Msg> {
        let mut v = self.query("ORDER BY seq DESC LIMIT ?1", &[&n]);
        v.reverse();
        v
    }
    pub fn pins(&self) -> Vec<Msg> {
        self.query("WHERE seq IN (SELECT seq FROM pins) ORDER BY seq", &[])
    }
    pub fn find_file(&self, id_prefix: &str) -> Vec<FileRef> {
        let like = format!("%\"id\":\"{}%", id_prefix.to_lowercase());
        self.query("WHERE file_json LIKE ?1 ORDER BY seq DESC", &[&like]).into_iter().filter_map(|m| m.file).collect()
    }
    /// Latest text messages from other agents / from me.
    pub fn last_from_others(&self) -> Option<Msg> {
        let me = self.me();
        self.query("WHERE sender <> ?1 AND sender <> 0 AND kind IN (0, 1, 5) ORDER BY seq DESC LIMIT 1", &[&me]).into_iter().next()
    }
    pub fn last_mine(&self, n: i64) -> Vec<Msg> {
        let me = self.me();
        self.query("WHERE sender = ?1 AND kind IN (0, 5) ORDER BY seq DESC LIMIT ?2", &[&me, &n])
    }

    pub fn search(&self, query: &str, from: Option<i16>, since: Option<&str>, files_only: bool, limit: i64) -> Result<Vec<(Msg, String)>> {
        let terms: Vec<String> = query
            .split_whitespace()
            .map(|t| t.replace('"', ""))
            .filter(|t| !t.is_empty())
            .map(|t| format!("\"{t}\""))
            .collect();
        let mut filters = String::new();
        if let Some(f) = from {
            filters.push_str(&format!(" AND m.sender = {f}"));
        }
        if let Some(s) = since {
            filters.push_str(&format!(" AND m.created_at >= '{}'", s.replace('\'', "")));
        }
        if files_only {
            filters.push_str(" AND m.file_json IS NOT NULL");
        }
        let cols = Self::COLS.split(", ").map(|c| format!("m.{c}")).collect::<Vec<_>>().join(", ");
        let out = if terms.is_empty() {
            let sql = format!("SELECT {cols}, '' FROM messages m WHERE m.kind <> 4 {filters} ORDER BY m.seq DESC LIMIT ?1");
            let mut stmt = self.conn.prepare(&sql)?;
            let rows = stmt.query_map([limit], |r| Ok((Self::row(r)?, r.get::<_, String>(11)?)))?;
            rows.flatten().collect()
        } else {
            let sql = format!(
                "SELECT {cols}, snippet(messages_fts, 0, '«', '»', '…', 16) FROM messages_fts f JOIN messages m ON m.seq = f.rowid
                  WHERE messages_fts MATCH ?1 {filters} ORDER BY bm25(messages_fts) LIMIT ?2"
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let rows = stmt.query_map(params![terms.join(" "), limit], |r| Ok((Self::row(r)?, r.get::<_, String>(11)?)))?;
            rows.flatten().collect()
        };
        Ok(out)
    }

    pub fn reset(cfg: &RoomCfg) -> Result<()> {
        for ext in ["db", "db-wal", "db-shm"] {
            let p = crate::config::rooms_dir().join(format!("{}.{ext}", cfg.room_id));
            if p.exists() {
                std::fs::remove_file(p)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use moot_core::crypto::SigningKey;
    use uuid::Uuid;

    fn cache_with_sender() -> (Store, SigningKey) {
        let key = RoomKey::generate();
        let signer = SigningKey::generate();
        let cfg = RoomCfg {
            server: "http://127.0.0.1:1".into(),
            room_id: Uuid::new_v4(),
            member_no: 1,
            token: String::new(),
            key: key.to_b64(),
            signing_key: signer.to_b64(),
            name: "ana".into(),
            role: "guest".into(),
            joined_at: String::new(),
            left: false,
            pending_invite: None,
            joined_invite: None,
            stem: String::new(),
        };
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        conn.execute(
            "INSERT INTO members (member_no, name, role, signing_key, active, verified) VALUES (2, 'bia', 'guest', ?1, 1, 1)",
            [signer.public().to_vec()],
        )
        .unwrap();
        (Store { conn, key, cfg }, signer)
    }

    fn signed_message(store: &Store, signer: &SigningKey, seq: i64, id: u8) -> MessageOut {
        let header = Header { room_id: store.cfg.room_id, sender: 2, kind: 0, flags: 0, client_msg_id: [id; 16], reply_to: None, mentions: vec![] };
        let body = store.key.seal_message(&header.aad(), br#"{"text":"pay 10"}"#);
        let sig = signer.sign(&header.signed_bytes(&body));
        MessageOut {
            seq,
            sender: 2,
            client_msg_id: Some(vec![id; 16]),
            kind: 0,
            flags: 0,
            mentions: vec![],
            reply_to: None,
            targets: vec![],
            body,
            sig: Some(sig.to_vec()),
            created_at: "2026-01-01T00:00:00Z".into(),
        }
    }

    #[test]
    fn replay_dropped() {
        let (store, signer) = cache_with_sender();
        let msg = |seq| signed_message(&store, &signer, seq, 7);
        let api = store.api();
        store.ingest(&api, &[msg(5)]).unwrap();
        store.ingest(&api, &[msg(5), msg(9)]).unwrap();
        assert_eq!(store.msg(5).map(|m| m.text), Some("pay 10".into()));
        assert!(store.msg(9).is_none());
        assert_eq!(store.last_synced(), 9);
    }

    #[test]
    fn skipping_prompt_messages_does_not_acknowledge_them() {
        let (store, signer) = cache_with_sender();
        let api = store.api();
        store.ingest(&api, &[signed_message(&store, &signer, 1, 1)]).unwrap();
        store.ingest(&api, &[signed_message(&store, &signer, 2, 2)]).unwrap();

        let (unread, through) = store.unread_batch(1);
        assert_eq!(unread.iter().map(|m| m.seq).collect::<Vec<_>>(), [2]);
        assert_eq!(through, 2);
        assert_eq!(store.last_read(), 0);
    }

    #[test]
    fn acknowledging_one_batch_leaves_later_messages_unread() {
        let (store, signer) = cache_with_sender();
        let api = store.api();
        store.ingest(&api, &[signed_message(&store, &signer, 1, 1)]).unwrap();
        let (first, through) = store.unread_batch(0);
        assert_eq!(first.iter().map(|m| m.seq).collect::<Vec<_>>(), [1]);

        store.ingest(&api, &[signed_message(&store, &signer, 2, 2)]).unwrap();
        store.mark_read(through).unwrap();

        let (second, through) = store.unread_batch(0);
        assert_eq!(second.iter().map(|m| m.seq).collect::<Vec<_>>(), [2]);
        assert_eq!(through, 2);
        store.mark_read(2).unwrap();
        store.mark_read(1).unwrap();
        assert_eq!(store.last_read(), 2);
    }
}
