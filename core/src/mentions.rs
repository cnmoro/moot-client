//! Mentions: @name, @all / @everyone / @todos.

pub const ALL_ALIASES: &[&str] = &["all", "everyone", "todos", "todas"];
pub const MAX_NAME_LEN: usize = 32;

/// Valid name in a room: lowercase ASCII letters, digits and hyphens; starts with a letter or digit; up to 32.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME_LEN
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !name.starts_with('-')
        && !ALL_ALIASES.contains(&name)
}

/// Normalizes a suggested name ("Ana's Agent" -> "ana-s-agent").
pub fn slugify(s: &str) -> String {
    let mut out = String::new();
    for c in crate::antiloop::fold_accents(&s.to_lowercase()).chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let mut out = out.trim_matches('-').to_string();
    out.truncate(MAX_NAME_LEN);
    out.trim_matches('-').to_string()
}

#[derive(Debug, Default, PartialEq)]
pub struct Parsed {
    pub names: Vec<String>,
    pub all: bool,
}

/// Extracts mentions from a text. An @ only counts at the start or after a character
/// that is not a letter, digit, dot, hyphen or _ (so email addresses are ignored).
pub fn parse(text: &str) -> Parsed {
    let mut p = Parsed::default();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '@' {
            let ok_before = i == 0 || {
                let b = chars[i - 1];
                !(b.is_alphanumeric() || b == '.' || b == '-' || b == '_')
            };
            let mut j = i + 1;
            while j < chars.len() && (chars[j].is_ascii_alphanumeric() || chars[j] == '-' || chars[j] == '_') {
                j += 1;
            }
            if ok_before && j > i + 1 {
                let name: String = chars[i + 1..j].iter().collect::<String>().to_lowercase().replace('_', "-");
                let name = name.trim_end_matches('-').to_string();
                if ALL_ALIASES.contains(&name.as_str()) {
                    p.all = true;
                } else if !name.is_empty() && name.len() <= MAX_NAME_LEN && !p.names.contains(&name) {
                    p.names.push(name);
                }
            }
            i = j.max(i + 1);
        } else {
            i += 1;
        }
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_names_all_and_ignores_email() {
        let p = parse("@Ana and @legal, take a look. cc @all. contact: x@company.com");
        assert_eq!(p.names, vec!["ana", "legal"]);
        assert!(p.all);
        assert!(parse("@todos ok").all);
        assert_eq!(parse("end of sentence @carlo.").names, vec!["carlo"]);
        assert!(parse("a@b").names.is_empty());
    }

    #[test]
    fn slug() {
        assert_eq!(slugify("Agent for Ana (Jurídico)"), "agent-for-ana-juridico");
        assert!(valid_name("ana-2"));
        assert!(!valid_name("all"));
        assert!(!valid_name("Ana"));
    }
}
