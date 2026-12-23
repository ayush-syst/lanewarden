//! Connects and disconnects Claude Code and Codex. Only ever touches entries that call this program.
use crate::hook::TIMEOUT;
use crate::link::{Config, Link, write_private};
use crate::repo::{Repo, command};
use anyhow::{Context, Result, bail};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

const EDITS: &str = "Edit|Write|MultiEdit|NotebookEdit";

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

fn read_json(path: &Path) -> Result<Value> {
    match std::fs::read_to_string(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(json!({})),
        Err(e) => Err(e.into()),
        Ok(t) if t.trim().is_empty() => Ok(json!({})),
        Ok(t) => {
            let v: Value = serde_json::from_str(&t).with_context(|| format!("{} has a mistake in it, so it was left alone. Fix it and try again", path.display()))?;
            if v.is_object() { Ok(v) } else { bail!("{} does not look like a settings file, so it was left alone", path.display()) }
        }
    }
}

/// Removes our entries, then adds `new` ones. An empty file that only we used is deleted.
fn put_hooks(path: &Path, new: Option<Value>) -> Result<()> {
    let mut v = read_json(path)?;
    let before = v.clone();
    let root = v.as_object_mut().context("settings are not an object")?;
    let mut hooks: Map<String, Value> = match root.remove("hooks") {
        None => Map::new(),
        Some(Value::Object(m)) => m,
        Some(_) => bail!("the \"hooks\" part of {} is not in the usual form, so it was left alone", path.display()),
    };
    for list in hooks.values_mut().filter_map(Value::as_array_mut) {
        list.retain(|e| !ours(e));
    }
    for (event, entries) in new.iter().flat_map(|n| n.as_object()).flatten() {
        let list = hooks.entry(event.clone()).or_insert_with(|| json!([]));
        let Some(list) = list.as_array_mut() else { bail!("the \"{event}\" hooks in {} are not a list, so the file was left alone", path.display()) };
        list.extend(entries.as_array().into_iter().flatten().cloned());
    }
    hooks.retain(|_, l| l.as_array().is_none_or(|l| !l.is_empty()));
    if !hooks.is_empty() {
        root.insert("hooks".into(), Value::Object(hooks));
    }
    if root.is_empty() {
        if path.exists() {
            std::fs::remove_file(path)?;
        }
        return Ok(());
    }
    if v != before { write_private(path, &(serde_json::to_string_pretty(&v)? + "\n")) } else { Ok(()) }
}

/// Codex reads MCP servers from TOML. Comments and order in the person's file are kept.
fn put_codex_mcp(path: &Path, exe: Option<&str>) -> Result<()> {
    let old = std::fs::read_to_string(path).unwrap_or_default();
    let mut doc: toml_edit::DocumentMut = old.parse().with_context(|| format!("{} has a mistake in it, so it was left alone", path.display()))?;
    match exe {
        Some(exe) => {
            let servers = doc.entry("mcp_servers").or_insert_with(|| {
                let mut t = toml_edit::Table::new();
                t.set_implicit(true);
                toml_edit::Item::Table(t)
            });
            let Some(servers) = servers.as_table_like_mut() else { bail!("mcp_servers in {} is not in the usual form", path.display()) };
            let mut t = toml_edit::Table::new();
            t["command"] = toml_edit::value(exe);
            t["args"] = toml_edit::value(toml_edit::Array::from_iter(["mcp"]));
            servers.insert("lanewarden", toml_edit::Item::Table(t));
        }
        None => {
            if let Some(s) = doc.get_mut("mcp_servers").and_then(|s| s.as_table_like_mut()) {
                s.remove("lanewarden");
                if s.is_empty() {
                    doc.remove("mcp_servers");
                }
            }
        }
    }
    let new = doc.to_string();
    if new.trim().is_empty() {
        if path.exists() {
            std::fs::remove_file(path)?;
        }
    } else if new != old {
        write_private(path, &new)?;
    }
    Ok(())
}

/// Keeps our personal files out of `git status` without changing the project's own .gitignore.
fn exclude(repo: &Repo, on: bool) -> Result<()> {
    const LINES: [&str; 3] = ["/.claude/settings.local.json", "/.codex/hooks.json", "/.codex/config.toml"];
    const MARK: &str = "# added by lanewarden";
    let path = repo.common.join("info/exclude");
    let old = std::fs::read_to_string(&path).unwrap_or_default();
    let mut keep: Vec<&str> = Vec::new();
    let mut skip = 0;
    for l in old.lines() {
        if l == MARK {
            skip = LINES.len();
        } else if skip > 0 && LINES.contains(&l) {
            skip -= 1;
        } else {
            skip = 0;
            keep.push(l);
        }
    }
    let mut new = keep.join("\n");
    if on {
        new += &format!("{}{MARK}\n{}", if new.is_empty() { "" } else { "\n" }, LINES.join("\n"));
    }
    if !new.is_empty() {
        new.push('\n');
    }
    if new != old { write_private(&path, &new) } else { Ok(()) }
}

fn files(repo: &Repo) -> (PathBuf, PathBuf, PathBuf) {
    (repo.root.join(".claude/settings.local.json"), repo.root.join(".codex/hooks.json"), repo.root.join(".codex/config.toml"))
}

fn has(program: &str) -> bool {
    run_tool(program, &["--version"]).is_ok_and(|o| o.status.success())
}

/// Tools installed with npm are `.cmd` files on Windows, which only start through the command shell.
fn run_tool(program: &str, args: &[&str]) -> std::io::Result<std::process::Output> {
    match command(program).args(args).output() {
        Err(e) if cfg!(windows) && e.kind() == std::io::ErrorKind::NotFound => command("cmd").args(["/c", program]).args(args).output(),
        other => other,
    }
}

pub fn init(repo: &Repo, mcp: bool) -> Result<()> {
    let exe = exe()?;
    let (claude, codex, codex_toml) = files(repo);
    // Check every file first, so a problem in one does not leave the setup half done.
    read_json(&claude)?;
    read_json(&codex)?;
    put_codex_mcp(&codex_toml, Some(&exe))?;
    put_hooks(&claude, Some(claude_hooks(&exe)))?;
    put_hooks(&codex, Some(codex_hooks(&exe)))?;
    exclude(repo, true)?;
    if Config::load(repo).is_none() {
        Config::default().save(repo)?;
    }
    let mut notes = Vec::new();
    if mcp {
        if has("claude") {
            let _ = run_tool("claude", &["mcp", "remove", "--scope", "local", "lanewarden"]);
            let added = std::env::current_dir().and_then(|_| run_tool("claude", &["mcp", "add", "--scope", "local", "lanewarden", "--", &exe, "mcp"]));
            if !added.is_ok_and(|o| o.status.success()) {
                notes.push(format!("Claude Code tools: run this yourself: claude mcp add --scope local lanewarden -- \"{exe}\" mcp"));
            }
        } else {
            notes.push("Claude Code was not found on this computer. Install it and run `lanewarden init` again.".into());
        }
    }
    println!("Connected in {}.\n", repo.root.display());
    println!("Claude Code: start a new session. It appears on the board by itself.");
    println!("Codex:       start a new session, trust this folder, then type /hooks and allow the LaneWarden hooks once.");
    println!("             Codex skips them until you do.\n");
    println!("See the board:  lanewarden status   or   lanewarden dashboard");
    for n in notes {
        println!("\nNote: {n}");
    }
    Ok(())
}

pub fn uninstall(repo: &Repo, mcp: bool) -> Result<()> {
    let (claude, codex, codex_toml) = files(repo);
    put_hooks(&claude, None)?;
    put_hooks(&codex, None)?;
    put_codex_mcp(&codex_toml, None)?;
    exclude(repo, false)?;
    for d in [".claude", ".codex"] {
        let _ = std::fs::remove_dir(repo.root.join(d)); // only works when the folder is empty
    }
    if mcp {
        let _ = run_tool("claude", &["mcp", "remove", "--scope", "local", "lanewarden"]);
    }
    let _ = std::fs::remove_file(repo.data_dir().join("config.json"));
    println!("Disconnected. Your own settings were kept. The board's history is still in {} and can be deleted by hand.", repo.data_dir().display());
    Ok(())
}

pub fn doctor(repo: &Repo) -> Result<bool> {
    let mut good = true;
    let mut check = |name: &str, ok: Result<String>| {
        let (mark, words) = match ok {
            Ok(w) => ("ok     ", w),
            Err(e) => {
                good = false;
                ("PROBLEM", format!("{e:#}"))
            }
        };
        println!("{mark} {name}: {words}");
    };
    let config = Config::load(repo);
    check("Set up in this repo", config.as_ref().map(|_| "yes".to_string()).context("no; run `lanewarden init`"));
    let config = config.unwrap_or_default();
    check("Board", Link::open(repo, &config).and_then(|l| l.call(None, crate::api::Req::State)).map(|_| if config.server.is_empty() { "working, on this computer only".into() } else { format!("working, connected to {}", config.server) }));
    let (claude, codex, _) = files(repo);
    for (name, path, program) in [("Claude Code", claude, "claude"), ("Codex", codex, "codex")] {
        let hooked = read_json(&path).map(|v| v["hooks"]["PreToolUse"].as_array().is_some_and(|l| l.iter().any(ours)));
        check(
            name,
            hooked.and_then(|h| {
                if !h {
                    bail!("not connected; run `lanewarden init`")
                }
                Ok(format!("connected{}", if has(program) { "" } else { " (but the program itself was not found on this computer)" }))
            }),
        );
    }
    Ok(good)
}
