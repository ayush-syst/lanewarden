//! Connects and disconnects Claude Code and Codex. Only ever touches entries that call this program.
use crate::hook::TIMEOUT;
use crate::link::{Config, Link, rules, write_private};
use crate::repo::{Repo, command};
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

const EDITS: &str = "Edit|Write|MultiEdit|NotebookEdit";
/// The first Claude Code that understands `args` in a hook. An older one runs our program without them and stops every instruction.
const OLDEST_CLAUDE: [u32; 3] = [2, 1, 139];
pub const GET_CLAUDE: &str = "To use it, get it from https://code.claude.com and open a new terminal";
pub const GET_CODEX: &str = "To use it, get it from https://github.com/openai/codex and open a new terminal";

fn exe() -> Result<String> {
    let p = std::env::current_exe()?.to_string_lossy().replace('\\', "/");
    Ok(p.strip_prefix("//?/").map(String::from).unwrap_or(p))
}

fn claude_hooks(exe: &str) -> Value {
    let entry = |matcher: Option<String>, timeout: u64| {
        let mut e = json!({"hooks": [{"type": "command", "command": exe, "args": ["hook", "claude"], "timeout": timeout}]});
        if let Some(m) = matcher {
            e["matcher"] = json!(m);
        }
        json!([e])
    };
    json!({
        "SessionStart": entry(None, 30), "UserPromptSubmit": entry(None, 30), "Stop": entry(None, 60), "StopFailure": entry(None, 30), "SessionEnd": entry(None, 10),
        "PreToolUse": entry(Some(format!("{EDITS}|Read|Bash|PowerShell|ExitPlanMode")), TIMEOUT),
        "PermissionRequest": entry(Some(format!("{EDITS}|Read|Bash|PowerShell")), 30),
        "PostToolUse": entry(Some(format!("{EDITS}|Read|Bash|PowerShell")), 30),
        "PostToolUseFailure": entry(Some("Bash|PowerShell".into()), 30),
    })
}

/// Codex runs hooks through a shell: PowerShell on Windows, `sh` elsewhere.
fn codex_command(exe: &str) -> String {
    if cfg!(windows) { format!("& '{}' hook codex", exe.replace('\'', "''")) } else { format!("'{}' hook codex", exe.replace('\'', r"'\''")) }
}

fn codex_hooks(exe: &str) -> Value {
    let entry = |matcher: Option<&str>, timeout: u64| {
        let mut e = json!({"hooks": [{"type": "command", "command": codex_command(exe), "timeout": timeout}]});
        if let Some(m) = matcher {
            e["matcher"] = json!(m);
        }
        json!([e])
    };
    json!({
        "SessionStart": entry(None, 30), "UserPromptSubmit": entry(None, 30), "Stop": entry(None, 60), "SessionEnd": entry(None, 3),
        "PreToolUse": entry(Some("^(Bash|apply_patch|update_plan)$"), TIMEOUT),
        "PermissionRequest": entry(Some("^(Bash|apply_patch)$"), 30),
        "PostToolUse": entry(Some("^(Bash|apply_patch)$"), 30),
    })
}

/// True for an entry we wrote, wherever the program was installed at the time.
fn ours(entry: &Value) -> bool {
    entry["hooks"].as_array().is_some_and(|h| {
        !h.is_empty()
            && h.iter().all(|h| {
                let c = h["command"].as_str().unwrap_or("").to_lowercase();
                (c.contains("lanewarden") && c.contains(" hook ")) || (c.trim_end_matches(".exe").ends_with("lanewarden") && h["args"][0] == "hook")
            })
    })
}

/// The program that one of our entries starts.
fn program_in(entry: &Value) -> String {
    let command = entry["hooks"][0]["command"].as_str().unwrap_or("");
    match command.rsplit_once("' hook ") {
        Some((path, _)) => path.trim_start_matches("& ").trim_start_matches('\'').replace(if cfg!(windows) { "''" } else { r"'\''" }, "'"),
        None => command.into(),
    }
}

/// Text of a settings file, without the mark that some Windows programs put in front.
fn decode(bytes: &[u8]) -> Result<&str> {
    Ok(std::str::from_utf8(bytes).map_err(|_| anyhow!("is not saved as UTF-8 text"))?.trim_start_matches('\u{feff}'))
}

/// Puts our hooks into a settings file, or takes them out. What did not change stays as it is written.
fn put_hooks(text: &str, new: Option<Value>) -> Result<String> {
    let mut v: Value = if text.trim().is_empty() { json!({}) } else { serde_json::from_str(text).map_err(|e| anyhow!("has a mistake in it ({e})"))? };
    let before = v.clone();
    let root = v.as_object_mut().context("is not in the usual form")?;
    let mut hooks: Map<String, Value> = match root.remove("hooks") {
        None => Map::new(),
        Some(Value::Object(m)) => m,
        Some(_) => bail!("has a \"hooks\" part that is not in the usual form"),
    };
    for list in hooks.values_mut().filter_map(Value::as_array_mut) {
        list.retain(|e| !ours(e));
    }
    for (event, entries) in new.iter().flat_map(|n| n.as_object()).flatten() {
        let list = hooks.entry(event.clone()).or_insert_with(|| json!([]));
        let Some(list) = list.as_array_mut() else { bail!("has \"{event}\" hooks that are not a list") };
        list.extend(entries.as_array().into_iter().flatten().cloned());
    }
    hooks.retain(|_, l| l.as_array().is_none_or(|l| !l.is_empty()));
    if !hooks.is_empty() {
        root.insert("hooks".into(), Value::Object(hooks));
    }
    if v == before {
        return Ok(text.into());
    }
    Ok(if v == json!({}) { String::new() } else { serde_json::to_string_pretty(&v)? + "\n" })
}

fn claude_settings(text: &str, exe: Option<&str>) -> Result<String> {
    put_hooks(text, exe.map(claude_hooks))
}

fn codex_settings(text: &str, exe: Option<&str>) -> Result<String> {
    put_hooks(text, exe.map(codex_hooks))
}

/// Codex reads MCP servers from TOML. Comments and order in the person's file are kept.
fn codex_mcp(text: &str, exe: Option<&str>) -> Result<String> {
    let mut doc: toml_edit::DocumentMut = text.parse().map_err(|e| anyhow!("has a mistake in it ({e})"))?;
    match exe {
        Some(exe) => {
            let servers = doc.entry("mcp_servers").or_insert_with(|| {
                let mut t = toml_edit::Table::new();
                t.set_implicit(true);
                toml_edit::Item::Table(t)
            });
            let Some(servers) = servers.as_table_like_mut() else { bail!("has an mcp_servers part that is not in the usual form") };
            let mut t = toml_edit::Table::new();
            t["command"] = toml_edit::value(exe);
            t["args"] = toml_edit::value(toml_edit::Array::from_iter(["mcp"]));
            servers.insert("lanewarden", toml_edit::Item::Table(t));
        }
        None => {
            let servers = doc.get_mut("mcp_servers").and_then(|s| s.as_table_like_mut());
            let Some(servers) = servers.filter(|s| s.contains_key("lanewarden")) else { return Ok(text.into()) };
            servers.remove("lanewarden");
            if servers.is_empty() {
                doc.remove("mcp_servers");
            }
        }
    }
    let new = doc.to_string();
    Ok(if new.trim().is_empty() { String::new() } else { new })
}

/// Keeps our personal files out of `git status` without changing the project's own .gitignore.
fn exclude(text: &str, exe: Option<&str>) -> Result<String> {
    const LINES: [&str; 3] = ["/.claude/settings.local.json", "/.codex/hooks.json", "/.codex/config.toml"];
    const MARK: &str = "# added by lanewarden";
    let mut keep: Vec<&str> = Vec::new();
    let mut skip = 0;
    for l in text.lines() {
        if l == MARK {
            skip = LINES.len();
        } else if skip > 0 && LINES.contains(&l) {
            skip -= 1;
        } else {
            skip = 0;
            keep.push(l);
        }
    }
    if exe.is_none() && keep.len() == text.lines().count() {
        return Ok(text.into());
    }
    if exe.is_some() {
        keep.push(MARK);
        keep.extend(LINES);
    }
    Ok(keep.iter().map(|l| format!("{l}\n")).collect())
}

/// Takes the text of a file and gives it back with our part in it (`Some(program)`) or without it (`None`).
type Change = fn(&str, Option<&str>) -> Result<String>;

/// The hook files of a checkout, for Claude Code and for Codex.
fn hook_files(root: &Path) -> (PathBuf, PathBuf) {
    (root.join(".claude/settings.local.json"), root.join(".codex/hooks.json"))
}

fn files(repo: &Repo) -> Vec<(PathBuf, Change)> {
    let mut all: Vec<(PathBuf, Change)> = Vec::new();
    for root in repo.worktrees() {
        let (claude, codex) = hook_files(&root);
        all.extend([(claude, claude_settings as Change), (codex, codex_settings), (root.join(".codex/config.toml"), codex_mcp)]);
    }
    all.push((repo.common.join("info/exclude"), exclude));
    all
}

/// Where we keep the file as it was before us, so that `uninstall` can give back every byte.
fn original(repo: &Repo, file: &Path) -> PathBuf {
    repo.data_dir().join("before").join(hex::encode(&Sha256::digest(file.to_string_lossy().as_bytes())[..8]))
}

fn read(path: &Path) -> Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        other => Ok(Some(other.with_context(|| format!("{} cannot be read", path.display()))?)),
    }
}

/// What to write: a file and its new content, or `None` to delete it.
type Write = (PathBuf, Option<Vec<u8>>);

fn connect(repo: &Repo, exe: &str) -> Result<Vec<Write>> {
    let mut out = Vec::new();
    for (path, change) in files(repo) {
        let old = read(&path)?;
        let bytes = old.as_deref().unwrap_or_default();
        let new = decode(bytes).and_then(|t| Ok((change(t, Some(exe))?, change(t, None)? != t))).map_err(|e| anyhow!("{} {e}", path.display()))?;
        // A copy only when nothing of us is in the file yet.
        if !new.1 {
            out.push((original(repo, &path), old));
        }
        out.push((path, Some(new.0.into_bytes())));
    }
    Ok(out)
}

fn disconnect(repo: &Repo, exe: &str) -> Result<Vec<Write>> {
    let mut out = Vec::new();
    for (path, change) in files(repo) {
        let kept = original(repo, &path);
        if let Some(now) = read(&path)? {
            let before = read(&kept)?;
            let with_us = |b: &[u8]| decode(b).and_then(|t| change(t, Some(exe))).ok();
            let new = match before {
                // Nobody changed the file since `init`, so the person gets exactly the old one.
                Some(b) if with_us(&b).is_some_and(|x| Some(x) == with_us(&now)) => Some(b),
                _ => decode(&now).and_then(|t| change(t, None)).map(String::into_bytes).map(|b| Some(b).filter(|b| !b.is_empty())).map_err(|e| anyhow!("{} {e}", path.display()))?,
            };
            out.push((path, new));
        }
        out.push((kept, None));
    }
    out.push((repo.data_dir().join("config.json"), None));
    Ok(out)
}

fn put(path: &Path, new: Option<&[u8]>) -> Result<()> {
    // A link stays a link: change the file behind it.
    let path = &path.canonicalize().unwrap_or_else(|_| path.into());
    let Some(new) = new else {
        return match std::fs::remove_file(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        };
    };
    let rights = path.metadata().map(|m| m.permissions());
    write_private(path, new)?;
    if let Ok(r) = rights {
        std::fs::set_permissions(path, r)?;
    }
    Ok(())
}

/// Writes everything or, when one file does not work, nothing.
fn write_all(changes: Vec<Write>) -> Result<()> {
    let mut done: Vec<Write> = Vec::new();
    for (path, new) in changes {
        let old = read(&path)?;
        if old == new {
            continue;
        }
        if let Err(e) = put(&path, new.as_deref()) {
            for (path, old) in done.iter().rev() {
                let _ = put(path, old.as_deref());
                let _ = path.parent().map(std::fs::remove_dir); // only works when the folder is empty
            }
            return Err(e.context(format!("{} cannot be written. Check that you may change files in this folder", path.display())));
        }
        done.push((path, old));
    }
    Ok(())
}

/// The first line that a tool prints about its version. `None` when it is not on this computer.
fn version(program: &str) -> Option<String> {
    let out = run_tool(program, &["--version"]).ok().filter(|o| o.status.success())?;
    Some(String::from_utf8_lossy(&out.stdout).lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("installed").to_string())
}

/// What to do when this Claude Code is too old for our hooks.
fn too_old(version: &str) -> Option<String> {
    let numbers: Vec<u32> = version.split_whitespace().next()?.split('.').map_while(|n| n.parse().ok()).collect();
    (numbers.len() == 3 && numbers[..] < OLDEST_CLAUDE[..]).then(|| format!("Claude Code {} is too old. LaneWarden needs {} or newer. Run `claude update`", version.split_whitespace().next().unwrap_or(""), OLDEST_CLAUDE.map(|n| n.to_string()).join(".")))
}

fn run_tool(program: &str, args: &[&str]) -> std::io::Result<std::process::Output> {
    crate::repo::tool(program, |program| command(program).args(args).output())
}

pub fn init(repo: &Repo, mcp: bool) -> Result<()> {
    let exe = exe()?;
    let claude = version("claude");
    let mut notes = Vec::new();
    let mut plan = match claude.as_deref().and_then(too_old) {
        Some(old) => Err(anyhow!(old)),
        None => connect(repo, &exe),
    };
    let config = Config::load(repo);
    if config.as_ref().is_none_or(|c| !c.problem.is_empty()) {
        if config.is_some() {
            notes.push("The settings of LaneWarden had a mistake in them, so this project has new settings now. `lanewarden config` lists them. For a team board, run `lanewarden join` again.".to_string());
        }
        // Last, because the hooks do nothing without this file.
        let new = serde_json::to_string_pretty(&Config::default())?;
        plan = plan.map(|p| p.into_iter().chain([(repo.data_dir().join("config.json"), Some(new.into_bytes()))]).collect());
    }
    plan.and_then(write_all).map_err(|e| anyhow!("{e:#}.\nNothing was changed. Fix this, then run `lanewarden init` again."))?;

    if claude.is_none() {
        notes.push(format!("Claude Code was not found on this computer. {GET_CLAUDE}. Then run `lanewarden init` again."));
    } else if mcp {
        let _ = run_tool("claude", &["mcp", "remove", "--scope", "local", "lanewarden"]);
        if !run_tool("claude", &["mcp", "add", "--scope", "local", "lanewarden", "--", &exe, "mcp"]).is_ok_and(|o| o.status.success()) {
            notes.push(format!("Claude Code tools: run this yourself: claude mcp add --scope local lanewarden -- \"{exe}\" mcp"));
        }
    }
    if version("codex").is_none() {
        notes.push(format!("Codex was not found on this computer. {GET_CODEX}."));
    }
    let shared = crate::repo::git(&repo.root, &["ls-files", "--", ".claude/settings.local.json", ".codex"]).unwrap_or_default();
    for f in shared.lines().filter(|f| files(repo).iter().any(|(p, _)| *p == repo.root.join(f))) {
        notes.push(format!("{f} is part of your project in Git, and now it has a folder name of this computer in it. Do not commit this change. `lanewarden uninstall` takes it out."));
    }
    let trees = repo.worktrees();
    println!("Connected in {}.", repo.root.display());
    for t in &trees[1..] {
        println!("Also in      {}", t.display());
    }
    println!("\nClaude Code: start a new session. It appears on the board by itself.");
    println!("Codex:       start a new session, trust this folder, then type /hooks and allow the LaneWarden hooks once.");
    println!("             Codex skips them until you do.\n");
    println!("See the board:  lanewarden status   or   lanewarden dashboard");
    println!("New worktree?   Run lanewarden init again.");
    for n in notes {
        println!("\nNote: {n}");
    }
    Ok(())
}

pub fn uninstall(repo: &Repo, mcp: bool) -> Result<()> {
    disconnect(repo, &exe()?).and_then(write_all).map_err(|e| anyhow!("{e:#}.\nNothing was changed. Fix this, then run `lanewarden uninstall` again."))?;
    for d in repo.worktrees().iter().flat_map(|t| [t.join(".claude"), t.join(".codex")]) {
        let _ = std::fs::remove_dir(d); // only works when the folder is empty
    }
    let _ = std::fs::remove_dir_all(repo.data_dir().join("before")); // also copies for a worktree that is gone
    println!("Disconnected. Your own settings were kept. The board's history is still in {} and can be deleted by hand.", repo.data_dir().display());
    if mcp && run_tool("claude", &["mcp", "remove", "--scope", "local", "lanewarden"]).is_err() {
        println!("\nNote: Claude Code was not found, so its own list may still have the LaneWarden tools. To take them out: claude mcp remove --scope local lanewarden");
    }
    Ok(())
}

enum Mark {
    Good,
    /// Works, but a person still has to do something.
    Note,
    Bad,
}

pub fn doctor(repo: &Repo) -> Result<bool> {
    use Mark::*;
    let mut good = true;
    let mut say = |name: &str, mark: Mark, words: String| {
        good &= !matches!(mark, Bad);
        println!("{} {name}: {words}", match mark { Good => "ok     ", Note => "note   ", Bad => "PROBLEM" });
    };
    match Config::need(repo) {
        Ok(_) => say("Set up in this repo", Good, "yes".into()),
        Err(e) => say("Set up in this repo", Bad, e.to_string()),
    }
    let config = Config::load(repo).unwrap_or_default();
    let board = Link::open(repo, &config).and_then(|l| l.call(None, crate::api::Req::State));
    match &board {
        _ if !config.problem.is_empty() => {}
        Ok(_) if config.server.is_empty() => say("Board", Good, "working, on this computer only".into()),
        Ok(_) => say("Board", Good, format!("working, connected to {}", config.server)),
        Err(e) => say("Board", Bad, format!("{e:#}")),
    }
    match rules(repo) {
        Ok(_) if !repo.root.join(".lanewarden.json").exists() => {}
        Ok(_) => say("Team rules", Good, "in use".into()),
        Err(e) => say("Team rules", Bad, format!("{e:#}")),
    }
    let agents = board.as_ref().ok().and_then(|b| b["agents"].as_array()).cloned().unwrap_or_default();
    let hook = |file: &Path| -> Result<Option<String>> {
        let text = std::fs::read(file).unwrap_or_default();
        let v: Value = serde_json::from_str(decode(&text)?).unwrap_or_default();
        Ok(v["hooks"]["PreToolUse"].as_array().and_then(|l| l.iter().find(|e| ours(e))).map(program_in))
    };
    let (claude, codex) = hook_files(&repo.root);
    for (name, vendor, file, get, first) in [
        ("Claude Code", "claude", claude, GET_CLAUDE, "Start a new session in this folder"),
        ("Codex", "codex", codex, GET_CODEX, "Start Codex in this folder, trust the folder, then type /hooks and allow the LaneWarden hooks. Codex skips them until you do"),
    ] {
        let (mark, words) = match (hook(&file), version(vendor)) {
            (Err(e), _) => (Bad, format!("{} {e}", file.display())),
            (Ok(None), _) => (Bad, "not connected; run `lanewarden init`".into()),
            (Ok(Some(p)), _) if !Path::new(&p).is_file() => (Bad, format!("the program {p} was moved or deleted; run `lanewarden init`")),
            (_, None) => (Note, format!("connected, but {name} was not found on this computer. {get}")),
            (_, Some(v)) if vendor == "claude" && too_old(&v).is_some() => (Bad, too_old(&v).unwrap_or_default()),
            (_, Some(v)) if !agents.iter().any(|a| a["vendor"] == vendor) => (Note, format!("connected ({v}), but no {name} session was on the board in the last day. {first}")),
            (_, Some(v)) => (Good, format!("connected ({v})")),
        };
        say(name, mark, words);
    }
    let trees = repo.worktrees();
    let missing: Vec<String> = trees[1..].iter().filter(|t| { let (a, b) = hook_files(t); [a, b].iter().any(|f| !matches!(hook(f), Ok(Some(_)))) }).map(|t| t.display().to_string()).collect();
    if !missing.is_empty() {
        say("Worktrees", Bad, format!("LaneWarden does not see agents in {}; run `lanewarden init`", missing.join(" and ")));
    } else if trees.len() > 1 {
        say("Worktrees", Good, format!("all {} are connected", trees.len()));
    }
    Ok(good)
}
