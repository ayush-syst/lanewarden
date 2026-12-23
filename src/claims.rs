//! File claims: who may touch which files. Patterns use `*`, `?` and `**`; everything else is literal,
//! so route folders such as `app/[id]/page.tsx` work.
use crate::types::{Claim, ClaimMode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadPath(pub String);

impl std::fmt::Display for BadPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}
impl std::error::Error for BadPath {}

/// Cleans a repo-relative path or pattern. Rejects anything that could point outside the repo.
pub fn normalize(path: &str) -> Result<String, BadPath> {
    let p = path.trim().replace('\\', "/");
    let bad = |why: &str| Err(BadPath(format!("\"{path}\" {why}")));
    if p.is_empty() || p.contains('\0') || p.len() > 1024 {
        return bad("is not a valid file path");
    }
    if p.starts_with('/') || p.starts_with('~') || p.as_bytes().get(1) == Some(&b':') {
        return bad("must be inside the project folder");
    }
    let dir = p.ends_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in p.split('/') {
        match part {
            "" | "." => {}
            ".." => return bad("must not contain \"..\""),
            // Windows ignores trailing dots and spaces, so "a.ts." would be a second name for "a.ts".
            _ if part.trim_end_matches(['.', ' ']).is_empty() => return bad("is not a valid file path"),
            _ => parts.push(part.trim_end_matches(['.', ' '])),
        }
    }
    if dir || parts.is_empty() {
        parts.push("**");
    }
    if parts.len() > 64 {
        return bad("is too deep");
    }
    Ok(parts.join("/"))
}

/// True when some file could match both patterns. Ignores letter case, because Windows and macOS do.
/// A plain name also covers everything inside it, so `src` meets `src/main.rs`.
pub fn overlaps(a: &str, b: &str) -> bool {
    let (a, b) = (a.to_lowercase(), b.to_lowercase());
    let inside = |outer: &str, inner: &str| inner.strip_prefix(outer).is_some_and(|rest| rest.starts_with('/'));
    inside(&a, &b) || inside(&b, &a) || segments_meet(&a.split('/').collect::<Vec<_>>(), &b.split('/').collect::<Vec<_>>())
}

fn segments_meet(a: &[&str], b: &[&str]) -> bool {
    meet(a.len(), b.len(), |i| a[i] == "**", |j| b[j] == "**", |i, j| {
        let (x, y): (Vec<char>, Vec<char>) = (a[i].chars().collect(), b[j].chars().collect());
        meet(x.len(), y.len(), |i| x[i] == '*', |j| y[j] == '*', |i, j| x[i] == y[j] || x[i] == '?' || y[j] == '?')
    })
}

/// Do two wildcard sequences have a common match? `star_*` marks "any number of items".
fn meet(n: usize, m: usize, star_a: impl Fn(usize) -> bool, star_b: impl Fn(usize) -> bool, same: impl Fn(usize, usize) -> bool) -> bool {
    let mut t = vec![vec![false; m + 1]; n + 1];
    for i in (0..=n).rev() {
        for j in (0..=m).rev() {
            t[i][j] = if i == n && j == m {
                true
            } else if i < n && star_a(i) {
                t[i + 1][j] || (j < m && t[i][j + 1])
            } else if j < m && star_b(j) {
                t[i][j + 1] || (i < n && t[i + 1][j])
            } else {
                i < n && j < m && same(i, j) && t[i + 1][j + 1]
            };
        }
    }
    t[0][0]
}

pub fn modes_conflict(a: ClaimMode, b: ClaimMode) -> bool {
    use ClaimMode::*;
    !matches!((a, b), (Read, Read) | (Read, Write) | (Write, Read))
}

/// The first live claim, held by someone else, that blocks `holder` from claiming `pattern`.
pub fn find_conflict<'a>(claims: impl IntoIterator<Item = &'a Claim>, holder: &str, pattern: &str, mode: ClaimMode, now: i64) -> Option<&'a Claim> {
    claims
        .into_iter()
        .find(|c| c.holder != holder && c.expires_at > now && modes_conflict(c.mode, mode) && overlaps(&c.pattern, pattern))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlap_table() {
        for (a, b, want) in [
            ("src/a.ts", "src/a.ts", true),
            ("src/a.ts", "SRC/A.ts", true),
            ("src/a.ts", "src/b.ts", false),
            ("src/**", "src/deep/x/y.rs", true),
            ("src/*.ts", "src/a.ts", true),
            ("src/*.ts", "src/deep/a.ts", false),
            ("src/*.ts", "src/a*", true),
            ("src/*.ts", "src/*.rs", false),
            ("**/*.md", "docs/**", true),
            ("src", "src/main.rs", true),
            ("src", "src2/main.rs", false),
            ("app/[id]/page.tsx", "app/[id]/page.tsx", true),
            ("app/[id]/page.tsx", "app/i/page.tsx", false),
            ("**", "anything/at/all", true),
            ("a/**/z", "a/z", true),
            ("a/?.ts", "a/bc.ts", false),
            ("**/.env", "src/a.ts", false),
            ("**/*.ts", "Makefile", false),
        ] {
            assert_eq!(overlaps(a, b), want, "{a} vs {b}");
            assert_eq!(overlaps(b, a), want, "{b} vs {a}");
        }
    }

    #[test]
    fn hostile_paths_are_rejected() {
        for p in ["", "/etc/passwd", "../x", "a/../../x", "C:\\Windows", "~/x", "a\0b", "..\\..\\x", ".. /x"] {
            assert!(normalize(p).is_err(), "{p:?} should be rejected");
        }
        assert_eq!(normalize(".\\src\\a.ts").unwrap(), "src/a.ts");
        assert_eq!(normalize("src/a.ts. ").unwrap(), "src/a.ts");
        assert_eq!(normalize("src/").unwrap(), "src/**");
    }

    #[test]
    fn many_wildcards_stay_fast() {
        let a = vec!["**"; 60].join("/") + "/x";
        let b = vec!["**"; 60].join("/") + "/y";
        assert!(!overlaps(&a, &b));
    }

    #[test]
    fn expired_and_own_claims_do_not_block() {
        let mut c = Claim { holder: "run1".into(), pattern: "src/**".into(), mode: ClaimMode::Write, expires_at: 100, ..Default::default() };
        assert!(find_conflict([&c], "run2", "src/a.ts", ClaimMode::Write, 50).is_some());
        assert!(find_conflict([&c], "run1", "src/a.ts", ClaimMode::Write, 50).is_none());
        assert!(find_conflict([&c], "run2", "src/a.ts", ClaimMode::Write, 100).is_none());
        assert!(find_conflict([&c], "run2", "src/a.ts", ClaimMode::Read, 50).is_none());
        c.mode = ClaimMode::Exclusive;
        assert!(find_conflict([&c], "run2", "src/a.ts", ClaimMode::Read, 50).is_some());
    }
}
