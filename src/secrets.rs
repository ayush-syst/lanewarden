//! Finds passwords and keys in text, so they can be hidden from logs and blocked from merging.
use regex::Regex;
use std::borrow::Cow;
use std::sync::LazyLock;

struct Rule {
    name: &'static str,
    re: Regex,
}

static RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    [
        ("private key", r"-----BEGIN [A-Z ]*PRIVATE KEY-----(?:[\s\S]*?-----END [A-Z ]*PRIVATE KEY-----)?"),
        ("AWS access key", r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b"),
        ("GitHub token", r"\b(?:gh[pousr]_[A-Za-z0-9]{30,}|github_pat_[A-Za-z0-9_]{40,})\b"),
        ("GitLab token", r"\bglpat-[A-Za-z0-9_\-]{20,}"),
        ("Slack token", r"\bxox[abeprs]-[A-Za-z0-9\-]{10,}"),
        ("Slack webhook", r"https://hooks\.slack\.com/services/[A-Za-z0-9/]{20,}"),
        ("Stripe key", r"\b(?:sk|rk)_(?:live|test)_[A-Za-z0-9]{16,}\b|\bwhsec_[A-Za-z0-9+/=]{16,}"),
        ("Anthropic key", r"\bsk-ant-[A-Za-z0-9_\-]{20,}"),
        ("OpenAI key", r"\bsk-(?:proj-|svcacct-)?[A-Za-z0-9_\-]{32,}"),
        ("Google API key", r"\bAIza[0-9A-Za-z_\-]{35}"),
        ("npm token", r"\bnpm_[A-Za-z0-9]{36}\b"),
        ("Linear key", r"\blin_(?:api|wh)_[A-Za-z0-9]{20,}"),
        ("password in a URL", r"\b[a-z][a-z0-9+.\-]*://[^\s/:@]+:[^\s/@]{3,}@"),
        ("sign-in header", r"(?i)\bauthorization:\s*(?:bearer|basic)\s+[A-Za-z0-9._~+/=\-]{12,}"),
    ]
    .into_iter()
    .map(|(name, re)| Rule { name, re: Regex::new(re).expect("rule is a valid pattern") })
    .collect()
});

/// `password = "..."` style lines. The value must look random, so examples and variable names do not match.
static ASSIGNED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\b([a-z0-9_\-]*(?:password|passwd|secret|token|api_?key|access_?key|private_?key)[a-z0-9_\-]*)["']?\s*(?::|=|=>)\s*["']?([A-Za-z0-9+/_\-.=]{16,})"#).expect("valid pattern")
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub rule: &'static str,
    pub line: usize,
}

fn looks_random(value: &str) -> bool {
    let mut counts = [0u32; 256];
    value.bytes().for_each(|b| counts[b as usize] += 1);
    let n = value.len() as f64;
    let entropy: f64 = counts.iter().filter(|c| **c > 0).map(|c| (*c as f64 / n, *c)).map(|(p, _)| -p * p.log2()).sum();
    entropy > 3.5 && value.bytes().any(|b| b.is_ascii_digit()) && value.bytes().any(|b| b.is_ascii_alphabetic())
}

fn spans(text: &str) -> Vec<(usize, usize, &'static str)> {
    let mut out: Vec<_> = RULES.iter().flat_map(|r| r.re.find_iter(text).map(|m| (m.start(), m.end(), r.name))).collect();
    out.extend(ASSIGNED.captures_iter(text).filter_map(|c| c.get(2)).filter(|m| looks_random(m.as_str())).map(|m| (m.start(), m.end(), "password or key")));
    out.sort_by_key(|s| (s.0, std::cmp::Reverse(s.1)));
    let mut end = 0;
    out.retain(|s| {
        let keep = s.0 >= end;
        if keep {
            end = s.1;
        }
        keep
    });
    out
}

pub fn scan(text: &str) -> Vec<Finding> {
    spans(text).into_iter().map(|(start, _, rule)| Finding { rule, line: text[..start].matches('\n').count() + 1 }).collect()
}

/// Secrets on lines a diff adds, as (file, line in the new file, rule).
pub fn scan_diff(patch: &str) -> Vec<(String, usize, &'static str)> {
    let (mut file, mut line, mut added, mut lines) = (String::new(), 0usize, String::new(), Vec::new());
    let mut out = Vec::new();
    let mut flush = |file: &str, added: &mut String, lines: &mut Vec<usize>| {
        for f in scan(added) {
            out.push((file.to_string(), lines.get(f.line - 1).copied().unwrap_or(0), f.rule));
        }
        added.clear();
        lines.clear();
    };
    for l in patch.lines() {
        if l.starts_with("diff --git ") {
            flush(&file, &mut added, &mut lines);
        } else if let Some(p) = l.strip_prefix("+++ ") {
            file = p.strip_prefix("b/").unwrap_or(p).to_string();
        } else if let Some(h) = l.strip_prefix("@@ ") {
            line = h.split('+').nth(1).and_then(|s| s.split([',', ' ']).next()).and_then(|s| s.parse().ok()).unwrap_or(1);
        } else if let Some(text) = l.strip_prefix('+') {
            added.push_str(text);
            added.push('\n');
            lines.push(line);
            line += 1;
        } else if l.starts_with(' ') {
            line += 1;
        }
    }
    flush(&file, &mut added, &mut lines);
    out
}

pub fn redact(text: &str) -> Cow<'_, str> {
    let spans = spans(text);
    if spans.is_empty() {
        return Cow::Borrowed(text);
    }
    let (mut out, mut at) = (String::with_capacity(text.len()), 0);
    for (start, end, rule) in spans {
        out.push_str(&text[at..start]);
        out.push_str(&format!("[hidden {rule}]"));
        at = end;
    }
    out.push_str(&text[at..]);
    Cow::Owned(out)
}

/// Redacts every string inside a JSON value.
pub fn redact_json(value: &mut serde_json::Value) {
    use serde_json::Value::*;
    match value {
        String(s) => {
            if let Cow::Owned(clean) = redact(s) {
                *s = clean;
            }
        }
        Array(items) => items.iter_mut().for_each(redact_json),
        Object(map) => map.values_mut().for_each(redact_json),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Built at run time so this file does not itself contain anything that looks like a key.
    fn samples() -> Vec<String> {
        vec![
            format!("AKIA{}", "ABCDEFGHIJKLMNOP"),
            format!("ghp_{}", "a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6q7R8"),
            format!("xoxb-{}", "1234567890-abcdefghij"),
            format!("sk_live_{}", "a1b2c3d4e5f6g7h8i9"),
            format!("sk-ant-{}", "api03-abcdefghijklmnopqrstuvwx"),
            format!("postgres://admin:{}@db/x", "hunter22"),
            format!("DB_PASSWORD=\"{}\"", "x9Kq27LmZp41Vt8s"),
            format!("Authorization: Bearer {}", "abcdef0123456789abcdef"),
        ]
    }

    #[test]
    fn finds_and_hides_every_sample() {
        for s in samples() {
            let text = format!("line one\nvalue {s} end");
            assert_eq!(scan(&text).first().map(|f| f.line), Some(2), "{s}");
            let secret = s.rsplit(['=', ' ', ':']).next().unwrap().trim_matches('"').split('@').next().unwrap();
            assert!(!redact(&text).contains(secret), "{s} leaked: {}", redact(&text));
        }
    }

    #[test]
    fn ordinary_code_is_left_alone() {
        for s in ["let token = getTokenFromSessionStorage();", "password: string;", "const secret = process.env.MY_SECRET_NAME_HERE", "api_key = your_api_key_goes_here", "https://example.com/a:b@c", "sha256-abc"] {
            assert_eq!(redact(s), s);
        }
    }

    #[test]
    fn diff_scan_reports_only_added_lines() {
        let key = &samples()[0];
        let diff = format!("diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1,2 +1,3 @@\n ok\n-old {key}\n+new\n+k {key}\n");
        assert_eq!(scan_diff(&diff), vec![("x".to_string(), 3, "AWS access key")]);
    }
}
