//! What we need to know about the Git repo we are running in.
use anyhow::{Result, anyhow, bail};
use sha2::{Digest, Sha256};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Debug, Clone)]
pub struct Repo {
    /// Shared by every worktree of the repo, and never committed. Our files live in its `lanewarden` folder.
    pub common: PathBuf,
    pub root: PathBuf,
    pub branch: String,
}

/// Runs a program without opening a console window on Windows.
pub fn command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(program);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000);
    c.stdin(Stdio::null());
    c
}

/// Starts a tool of the person. On Windows, tools from npm are `.cmd` files, which only start by their full path.
/// The command shell could find them too, but it looks in the project folder first, and a project is not trusted.
pub fn tool<T>(program: &str, start: impl Fn(&Path) -> std::io::Result<T>) -> std::io::Result<T> {
    match start(Path::new(program)) {
        Err(e) if cfg!(windows) && e.kind() == std::io::ErrorKind::NotFound => {
            let path = std::env::var_os("PATH").unwrap_or_default();
            let found = std::env::split_paths(&path).filter(|d| d.is_absolute()).flat_map(|d| ["cmd", "bat"].map(|x| d.join(format!("{program}.{x}")))).find(|f| f.is_file());
            found.map_or(Err(e), |f| start(&f))
        }
        other => other,
    }
}

/// The name of this computer. A Mac tells it only through `hostname`.
pub fn computer() -> String {
    ["COMPUTERNAME", "HOSTNAME"].iter().find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty())).unwrap_or_else(|| {
        command("hostname").output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
    })
}

pub fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let out = command("git").args(args).current_dir(dir).env("GIT_OPTIONAL_LOCKS", "0").env("LC_ALL", "C").output()?;
    if !out.status.success() {
        bail!("git {}: {}", args.first().unwrap_or(&""), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_string())
}

impl Repo {
    /// The repo that `dir` is in. An error says what the person can do.
    pub fn open(dir: &Path) -> Result<Repo> {
        let out = git(dir, &["rev-parse", "--path-format=absolute", "--git-common-dir", "--show-toplevel", "--git-dir"]).map_err(|e| {
            if e.downcast_ref::<std::io::Error>().is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
                anyhow!("Git was not found. Install it from https://git-scm.com, open a new terminal and try again")
            } else if e.to_string().contains("xcode-select") {
                // A new Mac has a `git` that only says this.
                anyhow!("Git is not installed on this Mac yet. Run `xcode-select --install`, open a new terminal and try again")
            } else if e.to_string().contains("not a git repository") {
                anyhow!("This folder is not a Git repo. Go to your project folder first. For a new project, run `git init` in it")
            } else {
                e.context("Git cannot use this folder")
            }
        })?;
        let lines: Vec<&str> = out.lines().collect();
        // A Git without this option (before 2.31) just prints it.
        let [common, root, git_dir] = lines[..] else { bail!("This version of Git is too old. Get a new one from https://git-scm.com, open a new terminal and try again") };
        let head = std::fs::read_to_string(Path::new(git_dir).join("HEAD")).unwrap_or_default();
        let branch = head.trim().strip_prefix("ref: refs/heads/").map_or_else(|| "(no branch)".to_string(), String::from);
        Ok(Repo { common: common.into(), root: root.into(), branch })
    }

    /// The same, found without the help of Git: enough to read our settings and to warn the person when Git does not work.
    pub fn without_git(dir: &Path) -> Option<Repo> {
        let root = dir.ancestors().find(|d| d.join(".git").exists())?;
        let git = root.join(".git");
        // In a second worktree `.git` is a file with `gitdir: /project/.git/worktrees/name`.
        let common = if git.is_dir() { git } else { Path::new(std::fs::read_to_string(git).ok()?.trim().strip_prefix("gitdir: ")?).ancestors().nth(2)?.into() };
        Some(Repo { common, root: root.into(), branch: String::new() })
    }

    /// This checkout and all the others of the same repo that still exist.
    pub fn worktrees(&self) -> Vec<PathBuf> {
        let list = git(&self.root, &["worktree", "list", "--porcelain"]).unwrap_or_default();
        let others = list.split("\n\n").filter(|t| !t.lines().any(|l| l == "bare")).filter_map(|t| t.lines().next()?.strip_prefix("worktree ")).map(PathBuf::from);
        let mut all = vec![self.root.clone()];
        // For a submodule Git also lists its own inner folder. That is no checkout, so it has no `.git` in it.
        all.extend(others.filter(|p| p.join(".git").exists() && real(p) != real(&self.root)));
        all
    }

    pub fn data_dir(&self) -> PathBuf {
        self.common.join("lanewarden")
    }

    /// The same repo gets the same id on every computer: the remote address, or the first commit when there is no remote.
    pub fn project(&self) -> crate::api::ProjectRef {
        let remote = git(&self.root, &["config", "--get", "remote.origin.url"]).ok().map(|u| clean_remote(&u)).filter(|u| !u.is_empty());
        let folder = self.common.parent().and_then(Path::file_name).map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "project".into());
        match remote {
            Some(id) => crate::api::ProjectRef { name: id.rsplit('/').next().unwrap_or(&folder).to_string(), id },
            None => {
                let first = git(&self.root, &["rev-list", "--max-parents=0", "HEAD"]).ok().and_then(|s| s.lines().last().map(String::from));
                let id = first.unwrap_or_else(|| hex::encode(Sha256::digest(self.common.to_string_lossy().as_bytes())));
                crate::api::ProjectRef { id, name: folder }
            }
        }
    }

    /// Turns a path from an agent into a repo path such as `src/cart.ts`. `None` when it is outside the repo.
    pub fn relative(&self, cwd: &Path, path: &str) -> Option<String> {
        let full = lexical(&cwd.join(unix_drive(path)));
        let root = lexical(&self.root);
        // Git reports the real folder, but a coding tool may have opened the project through a link.
        inside(&full, &root).or_else(|| inside(&real(&full), &real(&root)))
    }

    /// Changed and new files that are not committed yet.
    pub fn changed(&self) -> Vec<String> {
        let out = git(&self.root, &["status", "--porcelain=v1", "-z", "--no-renames"]).unwrap_or_default();
        out.split('\0').filter(|l| l.len() > 3).map(|l| l[3..].to_string()).take(300).collect()
    }

    pub fn state(&self) -> crate::api::GitState {
        crate::api::GitState { branch: self.branch.clone(), head: git(&self.root, &["rev-parse", "HEAD"]).unwrap_or_default(), changed: self.changed() }
    }

    /// All work that is not committed, including new files, as a patch. Empty when there is none or it is too large to send.
    pub fn patch(&self) -> String {
        const MAX: usize = 400_000;
        // Not trimmed: the last line of a patch can end in spaces that count.
        let diff = |args: &[&str]| command("git").args(["diff", "--binary", "--no-ext-diff"]).args(args).current_dir(&self.root).output().map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default();
        let mut out = diff(&["HEAD"]);
        for f in git(&self.root, &["ls-files", "--others", "--exclude-standard", "-z"]).unwrap_or_default().split('\0').filter(|f| !f.is_empty()).take(100) {
            // `git diff --no-index` answers 1 when files differ, so read the output whatever the exit code.
            out += &diff(&["--no-index", "--", "/dev/null", f]);
            if out.len() > MAX {
                return String::new();
            }
        }
        if out.len() > MAX || out.trim().is_empty() { String::new() } else { out }
    }
}

/// `https://user:token@github.com/Acme/Shop.git` and `git@github.com:acme/shop` both become `github.com/acme/shop`.
fn clean_remote(url: &str) -> String {
    let u = url.trim().trim_end_matches('/').trim_end_matches(".git");
    let (scheme, rest) = u.split_once("://").map_or((None, u), |(s, r)| (Some(s), r));
    if scheme == Some("file") || (scheme.is_none() && (!rest.contains(':') || rest.as_bytes().get(1) == Some(&b':'))) {
        return String::new(); // a folder on this computer says nothing about the project elsewhere
    }
    let rest = match rest.split_once('/') {
        Some((host, path)) => format!("{}/{path}", host.rsplit('@').next().unwrap_or(host)),
        None => rest.rsplit('@').next().unwrap_or(rest).to_string(),
    };
    if scheme.is_none() { rest.replacen(':', "/", 1) } else { rest }.to_lowercase()
}

/// Git Bash writes `C:\work` as `/c/work`.
fn unix_drive(path: &str) -> String {
    let b = path.as_bytes();
    if cfg!(windows) && b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b'/' { format!("{}:{}", b[1] as char, &path[2..]) } else { path.to_string() }
}

/// Removes `.` and `..` without touching the disk, because the file may not exist yet.
fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// The path without links. The last parts may not exist yet.
pub fn real(path: &Path) -> PathBuf {
    path.ancestors().find_map(|a| Some(a.canonicalize().ok()?.join(path.strip_prefix(a).ok()?))).unwrap_or_else(|| path.into())
}

fn inside(full: &Path, root: &Path) -> Option<String> {
    let (mut f, mut r) = (full.components(), root.components());
    loop {
        match (f.clone().next(), r.next()) {
            (_, None) => break,
            (Some(a), Some(b)) if same(a, b) => {
                f.next();
            }
            _ => return None,
        }
    }
    let rel: Vec<String> = f.map(|c| c.as_os_str().to_string_lossy().to_string()).collect();
    if rel.is_empty() { Some("**".into()) } else { Some(rel.join("/")) }
}

fn same(a: Component, b: Component) -> bool {
    use std::path::Prefix;
    if let (Component::Prefix(x), Component::Prefix(y)) = (a, b) {
        let drive = |p: Prefix| match p {
            Prefix::Disk(d) | Prefix::VerbatimDisk(d) => Some(d.to_ascii_uppercase()),
            _ => None,
        };
        if drive(x.kind()).is_some() && drive(x.kind()) == drive(y.kind()) {
            return true;
        }
    }
    // Windows and macOS ignore letter case in file names.
    if cfg!(any(windows, target_os = "macos")) { a.as_os_str().eq_ignore_ascii_case(b.as_os_str()) } else { a == b }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remotes_never_keep_passwords_and_match_across_styles() {
        for u in ["https://me:tok@github.com/Acme/Shop.git", "git@github.com:acme/shop.git", "ssh://git@github.com/acme/shop", "https://github.com/acme/shop/"] {
            assert_eq!(clean_remote(u), "github.com/acme/shop", "{u}");
        }
        for u in ["C:/work/shop", "/srv/shop", "file:///srv/shop", "../shop"] {
            assert_eq!(clean_remote(u), "", "{u}");
        }
    }

    #[test]
    fn paths_become_repo_paths() {
        let root = if cfg!(windows) { "C:\\work\\shop" } else { "/work/shop" };
        let r = Repo { common: root.into(), root: root.into(), branch: String::new() };
        let cwd = Path::new(root).join("src");
        assert_eq!(r.relative(&cwd, "a.ts").as_deref(), Some("src/a.ts"));
        assert_eq!(r.relative(&cwd, "../b.ts").as_deref(), Some("b.ts"));
        assert_eq!(r.relative(&cwd, "../../other/b.ts"), None);
        assert_eq!(r.relative(&cwd, &format!("{root}2/b.ts")), None);
        if cfg!(windows) {
            assert_eq!(r.relative(&cwd, "/c/Work/shop/src/a.ts").as_deref(), Some("src/a.ts"));
            assert_eq!(r.relative(&cwd, "c:/work/SHOP/src/a.ts").as_deref(), Some("src/a.ts"));
        }
    }
}
