//! Settings, and the connection to the board: a local file when alone, a team server when joined.
use crate::api::*;
use crate::board::{Board, Who};
use crate::repo::{Repo, git};
use anyhow::{Context, Result, bail};
use crate::policy::Policy;
use crate::secrets;
use crate::types::{ApprovalAction, Role};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Settings for one repo on this computer, in `.git/lanewarden/config.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Team server address. Empty means working alone.
    pub server: String,
    /// `here`: the coding tool asks. `board`: the dashboard asks. `auto`: `here` when alone, `board` in a team.
    pub approvals: String,
    /// Kinds of action that need a yes.
    pub ask_for: Vec<ApprovalAction>,
    /// `block` or `warn` when a file is claimed by someone else.
    pub on_conflict: String,
    pub claim_minutes: i64,
    /// How long an agent waits for an answer before it is told to come back later.
    pub approval_wait_secs: u64,
    /// Block actions when the board cannot be reached.
    pub strict: bool,
    /// Set when the file could not be understood. Then nothing works until a person repairs it.
    #[serde(skip)]
    pub problem: String,
}

impl Default for Config {
    fn default() -> Self {
        use ApprovalAction::*;
        Config { server: String::new(), approvals: "auto".into(), ask_for: vec![Push, Merge, Delete, Publish, Secret, Protected], on_conflict: "block".into(), claim_minutes: 30, approval_wait_secs: 300, strict: false, problem: String::new() }
    }
}

impl Config {
    pub fn load(repo: &Repo) -> Option<Config> {
        let file = repo.data_dir().join("config.json");
        let read = std::fs::read(&file);
        if read.as_ref().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
            return None;
        }
        let bytes = read.as_deref().unwrap_or_default();
        let parsed = match &read {
            Ok(b) => serde_json::from_slice(b.strip_prefix(b"\xef\xbb\xbf").unwrap_or(b)).map_err(|e| e.to_string()),
            Err(e) => Err(e.to_string()),
        };
        Some(parsed.unwrap_or_else(|e| Config {
            // A typing mistake must not switch strict mode off, also not in a file with two bytes for each letter.
            strict: String::from_utf8_lossy(bytes).replace(|c: char| c == '\0' || c.is_whitespace(), "").contains("\"strict\":true"),
            problem: format!("{} has a mistake in it ({e}). Repair it, or run `lanewarden init` to get new settings", file.display()),
            ..Config::default()
        }))
    }
    /// For a person who wants to see or change settings.
    pub fn need(repo: &Repo) -> Result<Config> {
        let config = Config::load(repo).context("Not set up in this repo yet. Run `lanewarden init`.")?;
        if config.problem.is_empty() { Ok(config) } else { bail!(config.problem) }
    }
    pub fn save(&self, repo: &Repo) -> Result<()> {
        std::fs::create_dir_all(repo.data_dir())?;
        write_private(&repo.data_dir().join("config.json"), serde_json::to_string_pretty(self)?)
    }
}

/// Team rules that travel with the repo. Agents need a yes to change this file.
pub fn rules(repo: &Repo) -> Result<Policy> {
    let file = repo.root.join(".lanewarden.json");
    match std::fs::read_to_string(&file) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Policy::default()),
        Err(e) => Err(e.into()),
        Ok(t) => serde_json::from_str(t.trim_start_matches('\u{feff}')).map_err(anyhow::Error::from),
    }
    .map_err(|e| anyhow::anyhow!("{} has a mistake in it, so the rules in it are off ({e}). Repair the file", file.display()))
}

/// Folder in the person's home for sign-in tokens.
pub fn home() -> Result<PathBuf> {
    if let Some(p) = std::env::var_os("LANEWARDEN_HOME") {
        return Ok(p.into());
    }
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).context("this computer has no home folder set")?;
    Ok(Path::new(&home).join(".lanewarden"))
}

pub fn write_private(path: &Path, text: impl AsRef<[u8]>) -> Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    // Write a new file and swap it in, so a crash never leaves half a file.
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    {
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        std::io::Write::write_all(&mut o.open(&tmp)?, text.as_ref())?;
    }
    std::fs::rename(&tmp, path).inspect_err(|_| drop(std::fs::remove_file(&tmp)))?;
    Ok(())
}

fn tokens() -> BTreeMap<String, String> {
    home().ok().and_then(|h| std::fs::read_to_string(h.join("credentials.json")).ok()).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

pub fn save_token(server: &str, token: &str) -> Result<()> {
    let mut all = tokens();
    all.insert(server.into(), token.into());
    write_private(&home()?.join("credentials.json"), serde_json::to_string_pretty(&all)?)
}

enum Target {
    Local(Box<Board>, Who),
    Team { url: String, token: String },
}

pub struct Link {
    target: Target,
    pub project: ProjectRef,
}

pub fn local_who(repo: &Repo) -> Who {
    let name = git(&repo.root, &["config", "user.name"]).ok().filter(|n| !n.is_empty()).unwrap_or_else(|| "You".into());
    Who { member: "local".into(), name, role: Role::Owner }
}

/// Opens the file for a repo that is used alone, and makes sure the person exists in it.
pub fn open_local(repo: &Repo) -> Result<(Board, Who)> {
    let board = Board::open(&repo.data_dir().join("board.db"))?;
    let who = local_who(repo);
    crate::people::ensure_local(&board, &who)?;
    Ok((board, who))
}

impl Link {
    pub fn open(repo: &Repo, config: &Config) -> Result<Link> {
        if !config.problem.is_empty() {
            bail!(config.problem.clone());
        }
        let mut project = repo.project();
        let target = if config.server.is_empty() {
            let (board, who) = open_local(repo)?;
            // A first commit or a new remote address changes the name that `project` finds. The board in this folder stays the same one.
            project.id = board.project()?.unwrap_or(project.id);
            Target::Local(Box::new(board), who)
        } else {
            let token = tokens().get(&config.server).cloned().with_context(|| format!("not signed in to {}; run `lanewarden join` again", config.server))?;
            Target::Team { url: config.server.clone(), token }
        };
        Ok(Link { target, project })
    }

    pub fn is_team(&self) -> bool {
        matches!(self.target, Target::Team { .. })
    }

    pub fn call(&self, me: Option<&Me>, req: Req) -> Result<Value> {
        // Hide keys and passwords before anything leaves this program.
        let mut raw = serde_json::to_value(&req)?;
        secrets::redact_json(&mut raw);
        let env = Envelope { v: VERSION, project: self.project.clone(), me: me.cloned(), req: serde_json::from_value(raw)? };
        match &self.target {
            Target::Local(board, who) => board.handle(who, env),
            Target::Team { url, token } => post(url, "/v1/rpc", Some(token), &serde_json::to_value(&env)?),
        }
    }

    /// A single-use link that opens the dashboard already signed in.
    pub fn pair_link(&self) -> Result<String> {
        match &self.target {
            Target::Local(..) => bail!("use the local dashboard"),
            Target::Team { url, token } => Ok(format!("{url}/#join={}", text(&post(url, "/v1/pair", Some(token), &json!({}))?, "code"))),
        }
    }
}

pub fn post(url: &str, path: &str, token: Option<&str>, body: &Value) -> Result<Value> {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_connect(Some(Duration::from_secs(3))).timeout_global(Some(Duration::from_secs(8))).http_status_as_error(false).max_redirects(0).build().into();
    let mut req = agent.post(format!("{url}{path}"));
    if let Some(t) = token {
        req = req.header("authorization", format!("Bearer {t}"));
    }
    let mut res = req.send_json(body).with_context(|| format!("cannot reach {url}"))?;
    let status = res.status().as_u16();
    let v: Value = res.body_mut().read_json().with_context(|| format!("{url} did not answer like a team server (status {status})"))?;
    match status {
        200 => Ok(v),
        // The server is broken, which is our problem and not a "no" to the person.
        500.. => bail!("{url} has a problem (status {status})"),
        _ => refuse(if text(&v, "error").is_empty() { "The team server refused this.".to_string() } else { text(&v, "error").to_string() }),
    }
}

/// Only plain `http` to this same computer is allowed, because anything else would send the token in the open.
pub fn check_url(url: &str) -> Result<String> {
    let url = url.trim().trim_end_matches('/').to_string();
    let local = ["http://127.0.0.1", "http://localhost", "http://[::1]"].iter().any(|p| url.strip_prefix(p).is_some_and(|r| r.is_empty() || r.starts_with(':')));
    if (url.starts_with("https://") || local) && !url.contains(['@', ' ', '#', '?']) { Ok(url) } else { refuse(format!("{url} is not a safe server address. It must start with https://")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_only_sent_over_safe_addresses() {
        for ok in ["https://board.example.com", "http://127.0.0.1:8787", "http://localhost:1/"] {
            assert!(check_url(ok).is_ok(), "{ok}");
        }
        for bad in ["http://board.example.com", "http://localhost.evil.com", "http://127.0.0.1@evil.com", "ftp://x", "https://a@b"] {
            assert!(check_url(bad).is_err(), "{bad}");
        }
    }
}
