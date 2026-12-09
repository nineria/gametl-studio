//! Log redaction (gametl/secrets.py): every message and log line passes through `redact`.
use regex::Regex;
use std::sync::LazyLock;

static KEY_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"sk-or-[A-Za-z0-9_\-]{8,}|sk-[A-Za-z0-9_\-]{20,}|Bearer\s+[A-Za-z0-9_\-.]{12,}").unwrap()
});

pub fn redact(text: &str) -> String {
    let mut out = KEY_PATTERN.replace_all(text, "[REDACTED]").into_owned();
    if let Ok(key) = std::env::var("OPENROUTER_API_KEY")
        && key.chars().count() > 8
    {
        out = out.replace(&key, "[REDACTED]");
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn keys_are_hidden() {
        assert_eq!(super::redact("key sk-or-v1-abcdef123456 ok"), "key [REDACTED] ok");
        assert_eq!(super::redact("Authorization: Bearer abcdefghijklmnop"), "Authorization: [REDACTED]");
        assert_eq!(super::redact("sk-short"), "sk-short");
    }
}
