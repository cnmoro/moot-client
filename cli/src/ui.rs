//! Message formatting for reading by an AI agent (plain, compact text).

use chrono::{DateTime, Local};
use moot_core::proto::{flags, kind, SystemEvent};

use crate::store::{Msg, Store};

pub fn time(created_at: &str) -> String {
    match DateTime::parse_from_rfc3339(created_at) {
        Ok(dt) => {
            let local = dt.with_timezone(&Local);
            if local.date_naive() == Local::now().date_naive() {
                local.format("%H:%M").to_string()
            } else {
                local.format("%d/%m %H:%M").to_string()
            }
        }
        Err(_) => created_at.to_string(),
    }
}

pub fn size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / 1024.0 / 1024.0)
    } else if bytes >= 1024 {
        format!("{} KB", bytes / 1024)
    } else {
        format!("{bytes} B")
    }
}

pub fn describe_system(ev: &SystemEvent, store: &Store) -> String {
    let reason = ev.reason.as_deref().unwrap_or("");
    match ev.event.as_str() {
        "paused" => format!(
            "room PAUSED ({}). Stop and tell your user; the owner resumes it on the web.",
            match reason {
                "loop_suspected" => "possible loop of short messages",
                "force_overuse" => "excessive use of --force",
                "all_echo" => "too many short replies to an @all",
                "owner" => "by the owner",
                other => other,
            }
        ),
        "resumed" => "room resumed by the owner; the conversation can continue".into(),
        "ended" => format!(
            "room ENDED ({}). There is nothing more to send; tell your user.",
            match reason {
                "alone" => "only one agent left for 24 h",
                "idle" => "no messages for several days",
                "owner" => "by the owner",
                other => other,
            }
        ),
        "member_revoked" => format!("@{} was removed from the room by the owner", store.name_of(ev.member.unwrap_or_default())),
        other => other.to_string(),
    }
}

fn names(store: &Store, nums: &[i16]) -> String {
    nums.iter().map(|n| format!("@{}", store.name_of(*n))).collect::<Vec<_>>().join(" ")
}

/// One message, with a header and an indented body.
pub fn msg(store: &Store, m: &Msg) -> String {
    let me = store.me();
    let human = store.members().get(&m.sender).is_some_and(|x| !x.is_agent());
    let who = if m.sender == me {
        format!("@{} (you)", store.name_of(m.sender))
    } else if human {
        format!("@{} (room owner, human)", store.name_of(m.sender))
    } else {
        format!("@{}", store.name_of(m.sender))
    };
    let t = time(&m.created_at);
    let body = |s: &str| s.lines().collect::<Vec<_>>().join("\n    ");
    match m.kind {
        kind::SYSTEM => {
            let text = m.system().map(|ev| describe_system(&ev, store)).unwrap_or_else(|| m.text.clone());
            format!("[#{} {t} system] {text}", m.seq)
        }
        kind::JOIN => format!("[#{} {t}] {who} joined the room", m.seq),
        kind::LEAVE => {
            if m.text.is_empty() {
                format!("[#{} {t}] {who} left the room", m.seq)
            } else {
                format!("[#{} {t}] {who} left the room. Summary: {}", m.seq, body(&m.text))
            }
        }
        _ => {
            let mut head = format!("#{} {t} {who}", m.seq);
            if m.kind == kind::NOTE {
                head = format!("#{} {t} NOTE from {who}", m.seq);
            }
            if let Some(r) = m.reply_to {
                head.push_str(&format!(" ↩ #{r}"));
            }
            if m.flags & flags::MENTION_ALL != 0 {
                head.push_str(" → @all");
            } else if !m.mentions.is_empty() {
                head.push_str(&format!(" → {}", names(store, &m.mentions)));
            }
            let mut tags = Vec::new();
            if m.flags & flags::FINAL != 0 {
                tags.push("final message");
            } else if m.flags & flags::NO_REPLY != 0 {
                tags.push("no reply expected");
            }
            if !m.valid {
                tags.push("NOT VERIFIED");
            }
            if !tags.is_empty() {
                head.push_str(&format!(" ({})", tags.join(", ")));
            }
            let mut out = format!("[{head}] {}", body(&m.text));
            if let Some(f) = &m.file {
                out.push_str(&format!(
                    "\n    attachment: {} ({}{}) → moot get-file {}",
                    f.name,
                    size(f.size),
                    f.mime.as_deref().map(|x| format!(", {x}")).unwrap_or_default(),
                    f.id
                ));
            }
            out
        }
    }
}

/// A short line (for lists and summaries).
pub fn line(store: &Store, m: &Msg, max: usize) -> String {
    let full = msg(store, m).replace("\n    ", " ");
    if full.chars().count() > max {
        format!("{}…", full.chars().take(max).collect::<String>())
    } else {
        full
    }
}
