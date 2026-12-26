//! What a new user meets first: A21 to A24, A27 and A28 from SPEC.md. Each test name starts with its number.
mod common;
use common::*;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::path::Path;
use std::process::Output;

const BOTH: &[(&str, &str)] = &[("git", ""), ("claude", "2.1.357 (Claude Code)"), ("codex", "codex-cli 0.180.0")];

fn said(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

/// The command must fail, and its words must hold all of `parts`.
fn fails_with(o: &Output, parts: &[&str]) {
    assert_eq!(o.status.code(), Some(1), "{}", said(o));
    for p in parts {
        assert!(said(o).contains(p), "missing {p:?} in: {}", said(o));
    }
}

fn write(w: &World, file: &str, bytes: impl AsRef<[u8]>) {
    let p = w.repo.join(file);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, bytes).unwrap();
}

/// Every file of the project outside `.git`, plus Git's own ignore list.
fn snapshot(w: &World) -> Vec<(String, Vec<u8>)> {
    fn walk(dir: &Path, root: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        for e in std::fs::read_dir(dir).unwrap().flatten().filter(|e| e.file_name() != ".git") {
            if e.path().is_dir() { walk(&e.path(), root, out) } else { out.push((e.path().strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"), std::fs::read(e.path()).unwrap())) }
        }
    }
    let mut out = Vec::new();
    walk(&w.repo, &w.repo, &mut out);
    out.push(("exclude".into(), std::fs::read(w.repo.join(".git/info/exclude")).unwrap_or_default()));
    out.sort();
    out
}

fn doctor_line(o: &Output, name: &str) -> String {
    said(o).lines().find(|l| l.contains(&format!("{name}:"))).unwrap_or_else(|| panic!("no line for {name}: {}", said(o))).to_string()
}

/// Lets the time on the board go by, without waiting for it.
fn minutes_pass(w: &World, minutes: i64) {
    let db = rusqlite::Connection::open(w.repo.join(".git/lanewarden/board.db")).unwrap();
    db.busy_timeout(std::time::Duration::from_secs(60)).unwrap();
    db.execute("UPDATE claims SET created_at=created_at-?1, expires_at=expires_at-?1", [minutes * 60_000]).unwrap();
}

// ---- A21: messages with the exact next step ---------------------------------------------------------------------

#[test]
fn a21_outside_a_git_project() {
    let w = World::bare();
    let plain = w.tmp.path().join("no project");
    std::fs::create_dir(&plain).unwrap();
    for cmd in ["init", "doctor", "status", "dashboard", "uninstall"] {
        let o = w.cmd(&plain).arg(cmd).output().unwrap();
        fails_with(&o, &["not a Git repo", "git init"]);
    }
}

#[test]
fn a21_git_is_missing() {
    let w = World::new();
    for cmd in ["init", "doctor", "status"] {
        fails_with(&w.with_only(&[], &[cmd]), &["Git was not found", "https://git-scm.com", "new terminal"]);
    }
    // The agent goes on, and the person hears about it. Strict mode stops edits.
    let path = w.path_with(&[]);
    let tree = w.tmp.path().join("tree");
    git(&w.repo, &["worktree", "add", "-q", "-b", "other", tree.to_str().unwrap()]);
    let hook = |event: &str, dir: &Path| {
        let mut c = w.cmd(dir);
        let mut child = c.env("PATH", &path).args(["hook", "claude"]).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn().unwrap();
        let input = json!({"session_id": "a", "hook_event_name": event, "cwd": dir, "tool_name": "Edit", "tool_input": {"file_path": dir.join("src/cart.ts")}, "tool_use_id": "1", "prompt": "x"});
        child.stdin.take().unwrap().write_all(input.to_string().as_bytes()).unwrap();
        String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap()
    };
    let out = hook("SessionStart", &w.repo);
    assert!(out.contains("systemMessage") && out.contains("Git was not found"), "{out}");
    assert_eq!(hook("PreToolUse", &w.repo), "", "told once, not at every step");
    w.ok(&["config", "strict", "true"]);
    for dir in [&w.repo, &tree] {
        let out = hook("PreToolUse", dir);
        assert!(out.contains("\"deny\"") && out.contains("Git was not found"), "{out}");
    }
}

/// A new Mac has a program called `git` that only asks for Apple's tools.
#[cfg(unix)]
#[test]
fn a21_a_new_mac_without_git() {
    let w = World::new();
    let path = w.path_with(&[]);
    let git = std::env::split_paths(&path).next().unwrap().join("git");
    std::fs::write(&git, "#!/bin/sh\necho 'xcode-select: note: No developer tools were found, requesting install.' >&2\nexit 1\n").unwrap();
    std::fs::set_permissions(&git, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    fails_with(&w.cmd(&w.repo).env("PATH", path).arg("init").output().unwrap(), &["Git is not installed", "xcode-select --install", "new terminal"]);
}

/// The name of the computer decides whose code goes into a handoff. A Mac does not have it in its environment.
#[test]
fn a27_the_computer_always_has_a_name() {
    let w = World::new();
    let name = String::from_utf8(std::process::Command::new("hostname").output().unwrap().stdout).unwrap();
    let mut child = w.cmd(&w.repo).env_remove("COMPUTERNAME").env_remove("HOSTNAME").args(["hook", "claude"]).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::null()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(json!({"session_id": "a", "hook_event_name": "SessionStart", "cwd": w.repo}).to_string().as_bytes()).unwrap();
    assert!(child.wait().unwrap().success());
    assert_eq!(w.state()["agents"][0]["host"], name.trim());
    assert_ne!(name.trim(), "");
}

/// Takes away the right to write in a folder, and gives it back at the end.
struct ReadOnly(std::path::PathBuf);
impl ReadOnly {
    fn new(dir: &Path) -> Self {
        Self::set(dir, true);
        ReadOnly(dir.into())
    }
    fn set(dir: &Path, on: bool) {
        #[cfg(unix)]
        std::fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(if on { 0o555 } else { 0o755 })).unwrap();
        #[cfg(windows)]
        {
            // *S-1-1-0 is "Everyone" in every language.
            let args: &[&str] = if on { &["/deny", "*S-1-1-0:(OI)(CI)(WD,AD)"] } else { &["/remove:d", "*S-1-1-0"] };
            assert!(std::process::Command::new("icacls").arg(dir).args(args).output().unwrap().status.success());
        }
    }
}
impl Drop for ReadOnly {
    fn drop(&mut self) {
        Self::set(&self.0, false);
    }
}

#[test]
fn a21_a_folder_where_nothing_can_be_written() {
    let w = World::bare();
    let before = snapshot(&w);
    for dir in [w.repo.clone(), w.repo.join(".git")] {
        let lock = ReadOnly::new(&dir);
        fails_with(&w.with_only(BOTH, &["init"]), &["cannot be written", "Nothing was changed", "run `lanewarden init` again"]);
        drop(lock);
        assert_eq!(snapshot(&w), before, "a setup that failed leaves nothing behind");
        assert!(!w.repo.join(".git/lanewarden/config.json").exists());
    }
    w.ok(&["init", "--no-mcp"]);
}

#[test]
fn a21_a_broken_board() {
    let w = World::new();
    w.ok(&["status"]);
    let db = w.repo.join(".git/lanewarden/board.db");
    for f in ["board.db-wal", "board.db-shm"] {
        let _ = std::fs::remove_file(db.with_file_name(f));
    }
    std::fs::write(&db, "this is not a database, it is a broken file, long enough to be read as one").unwrap();
    for cmd in ["status", "doctor"] {
        fails_with(&w.run(&[cmd]), &["is broken", "Delete", "board.db", "new empty board"]);
    }
    let r = w.agent("claude", "a").edit("src/cart.ts");
    assert!(r.json["systemMessage"].as_str().unwrap().contains("lanewarden doctor"), "{r:?}");
    std::fs::remove_file(&db).unwrap();
    w.ok(&["status"]);
}

#[test]
fn a21_broken_settings_are_not_replaced_by_weaker_ones_in_silence() {
    let w = World::new();
    w.ok(&["config", "strict", "true"]);
    let file = w.repo.join(".git/lanewarden/config.json");
    let good = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, good.replacen('{', "{,", 1)).unwrap();
    for cmd in [&["status"][..], &["doctor"], &["config"], &["config", "strict"], &["leave"]] {
        fails_with(&w.run(cmd), &["config.json", "has a mistake", "lanewarden init"]);
    }
    assert_eq!(w.agent("claude", "a").edit("src/cart.ts").decision(), "deny", "strict mode was on, so it stays on");
    // Other ways to write the same, and the form that Windows PowerShell 5 writes with `>`.
    let tight = "{,\"strict\":true}";
    let utf16: Vec<u8> = [0xff, 0xfe].into_iter().chain(good.encode_utf16().flat_map(u16::to_le_bytes)).collect();
    for bytes in [tight.as_bytes(), &utf16] {
        std::fs::write(&file, bytes).unwrap();
        fails_with(&w.run(&["status"]), &["config.json", "has a mistake"]);
        assert_eq!(w.agent("claude", "a").edit("src/cart.ts").decision(), "deny", "{bytes:?}");
    }
    std::fs::write(&file, format!("\u{feff}{good}")).unwrap();
    w.ok(&["status"]);
    std::fs::write(&file, "{").unwrap();
    let r = w.agent("claude", "a").edit("src/cart.ts");
    assert!(r.decision() == "none" && r.json["systemMessage"].as_str().unwrap().contains("config.json"), "{r:?}");
    assert!(w.ok(&["init", "--no-mcp"]).contains("new settings"));
    w.ok(&["status"]);
}

#[test]
fn a21_broken_team_rules_are_reported() {
    let w = World::new();
    write(&w, ".lanewarden.json", r#"{"secret_paths": ["private/**"],}"#);
    fails_with(&w.run(&["doctor"]), &[".lanewarden.json", "has a mistake", "line 1"]);
    let a = w.agent("claude", "a");
    assert!(a.start().json["systemMessage"].as_str().unwrap().contains(".lanewarden.json"));
    assert_eq!(a.edit("src/cart.ts").decision(), "none");
    assert_eq!(w.agent("codex", "b").edit("src/cart.ts").decision(), "deny", "claims still work");
    w.ok(&["config", "strict", "true"]);
    assert_eq!(a.edit("src/cart.ts").decision(), "deny", "strict mode stops edits instead");
    write(&w, ".lanewarden.json", r#"{"secret_paths": ["private/**"]}"#);
    assert_eq!(a.edit("src/cart.ts").decision(), "none");
}

#[test]
fn a21_doctor_sees_that_the_program_was_moved() {
    let w = World::bare();
    let old = w.tmp.path().join("Downloads folder");
    std::fs::create_dir(&old).unwrap();
    let exe = old.join(format!("lanewarden{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(&*BIN, &exe).unwrap();
    assert!(std::process::Command::new(&exe).args(["init", "--no-mcp"]).current_dir(&w.repo).output().unwrap().status.success());
    std::fs::remove_file(&exe).unwrap();
    let o = w.with_only(BOTH, &["doctor"]);
    fails_with(&o, &["PROBLEM Claude Code", "PROBLEM Codex", "Downloads folder", "moved or deleted", "run `lanewarden init`"]);
    w.ok(&["init", "--no-mcp"]);
    assert!(w.with_only(BOTH, &["doctor"]).status.success());
}

#[test]
fn a21_doctor_tells_what_is_still_missing() {
    let w = World::new();
    let o = w.with_only(&[("git", "")], &["doctor"]);
    assert!(o.status.success(), "{}", said(&o));
    for (name, step) in [("Claude Code", "https://code.claude.com"), ("Codex", "https://github.com/openai/codex")] {
        let l = doctor_line(&o, name);
        assert!(l.starts_with("note") && l.contains("not found on this computer") && l.contains(step), "{l}");
    }
    let o = w.with_only(BOTH, &["doctor"]);
    let l = doctor_line(&o, "Codex");
    assert!(l.starts_with("note") && l.contains("/hooks") && l.contains("no Codex session"), "{l}");
    w.agent("codex", "x").start();
    w.agent("claude", "c").start();
    let o = w.with_only(BOTH, &["doctor"]);
    assert!(["Claude Code", "Codex"].iter().all(|n| doctor_line(&o, n).starts_with("ok")), "{}", said(&o));
}

#[test]
fn a21_init_names_the_tools_it_did_not_find() {
    let w = World::bare();
    let o = w.with_only(&[("git", "")], &["init"]);
    assert!(o.status.success(), "{}", said(&o));
    for part in ["Claude Code was not found", "https://code.claude.com", "Codex was not found", "https://github.com/openai/codex"] {
        assert!(said(&o).contains(part), "missing {part:?}: {}", said(&o));
    }
}

/// Claude Code before 2.1.139 does not know the form of our hooks, and would stop every instruction.
#[test]
fn a21_a_claude_code_that_is_too_old_is_not_connected() {
    let w = World::bare();
    let before = snapshot(&w);
    let old = [("git", ""), ("claude", "2.1.138 (Claude Code)")];
    fails_with(&w.with_only(&old, &["init"]), &["2.1.138", "too old", "2.1.139", "claude update"]);
    assert_eq!(snapshot(&w), before);
    w.ok(&["init", "--no-mcp"]);
    fails_with(&w.with_only(&old, &["doctor"]), &["PROBLEM Claude Code", "claude update"]);
    for new in ["2.1.139 (Claude Code)", "2.2.0 (Claude Code)", "3.0.1 (Claude Code)", "something else"] {
        assert!(w.with_only(&[("git", ""), ("claude", new)], &["doctor"]).status.success(), "{new}");
    }
}

/// Both tools read exit code 2 from a hook as "stop this step". A wrong call of our program must never mean that.
#[test]
fn a21_a_wrong_command_never_blocks_a_coding_tool() {
    let w = World::new();
    for args in [&[][..], &["hook"], &["no-such-command"], &["hook", "claude", "--no-such-flag"]] {
        assert_eq!(w.run(args).status.code(), Some(1), "{args:?}");
    }
    assert_eq!(w.run(&["--help"]).status.code(), Some(0));
}

// ---- A22: the person's own files --------------------------------------------------------------------------------

#[test]
fn a22_uninstall_gives_back_every_byte() {
    let w = World::bare();
    write(&w, ".claude/settings.local.json", "\u{feff}{\r\n    \"zeta\": 1,\r\n    \"hooks\": {\"Stop\": [{\"hooks\": [{\"type\": \"command\", \"command\": \"mine\"}]}]},\r\n    \"alpha\": {\"b\": 1, \"a\": 2}\r\n}");
    write(&w, ".codex/hooks.json", "{}\n");
    write(&w, ".codex/config.toml", "# mine\r\nmodel = \"x\"\r\n\r\n[mcp_servers.own]\r\ncommand = \"own\" # why\r\n");
    std::fs::write(w.repo.join(".git/info/exclude"), "/my-notes\r\n*.tmp").unwrap();
    let before = snapshot(&w);
    for round in 1..=2 {
        w.ok(&["init", "--no-mcp"]);
        w.ok(&["init", "--no-mcp"]); // an update runs it again
        assert_ne!(snapshot(&w), before);
        assert_eq!(w.agent("claude", "a").edit("src/cart.ts").decision(), "none");
        assert_eq!(w.agent("codex", "b").edit("src/cart.ts").decision(), "deny", "it works in round {round}");
        w.agent("claude", "a").end();
        w.ok(&["uninstall", "--no-mcp"]);
        assert_eq!(snapshot(&w), before, "round {round}");
    }
    assert_eq!(git(&w.repo, &["diff", "HEAD"]), "", "the project's own files are the same");
}

#[test]
fn a22_settings_that_name_lanewarden_come_back_too() {
    let w = World::bare();
    write(&w, ".claude/settings.local.json", "{ \"permissions\": { \"allow\": [\"Bash(lanewarden status)\"] } }");
    write(&w, ".codex/config.toml", "# lanewarden is not here yet\nmodel   =  \"x\"\n");
    let before = snapshot(&w);
    let tree = w.tmp.path().join("tree");
    git(&w.repo, &["worktree", "add", "-q", "-b", "other", tree.to_str().unwrap()]);
    w.ok(&["init", "--no-mcp"]);
    std::fs::remove_dir_all(&tree).unwrap();
    w.ok(&["uninstall", "--no-mcp"]);
    assert_eq!(snapshot(&w), before);
    assert!(!w.repo.join(".git/lanewarden/before").exists(), "no copies of settings stay");
}

/// The files of Git itself are no checkout, although `git worktree list` names them for a submodule.
#[test]
fn a03_init_leaves_the_inner_folder_of_a_submodule_alone() {
    let w = World::bare();
    let part = w.tmp.path().join("part");
    std::fs::create_dir(&part).unwrap();
    git(&part, &["init", "-q"]);
    git(&part, &["-c", "user.name=a", "-c", "user.email=a@example.com", "commit", "-q", "--allow-empty", "-m", "x"]);
    git(&w.repo, &["-c", "protocol.file.allow=always", "submodule", "add", "-q", part.to_str().unwrap(), "sub"]);
    let out = w.cmd(&w.repo.join("sub")).args(["init", "--no-mcp"]).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(w.repo.join("sub/.codex/hooks.json").exists());
    let inner = w.repo.join(".git/modules/sub");
    assert!(!inner.join(".claude").exists() && !inner.join(".codex").exists());
}

/// An invite link works only once, so it must not be used up when `init` cannot work here.
#[test]
fn a21_join_checks_this_computer_before_it_uses_the_link() {
    let w = World::bare();
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    server.set_nonblocking(true).unwrap();
    let link = format!("http://{}/#join=abc", server.local_addr().unwrap());
    fails_with(&w.with_only(&[("git", ""), ("claude", "2.1.100 (Claude Code)")], &["join", &link]), &["too old", "claude update"]);
    assert!(server.accept().is_err(), "nobody asked the server");
}

/// A project can come from a stranger. A program in it must not start because we look for Claude Code.
#[test]
fn a21_a_program_in_the_project_is_not_mistaken_for_a_tool() {
    let w = World::bare();
    for name in ["claude", "codex", "git"] {
        write(&w, &format!("{name}.cmd"), "@echo started > started.txt\r\n");
        write(&w, &format!("{name}.bat"), "@echo started > started.txt\r\n");
    }
    for tools in [&[("git", "")][..], &[("git", ""), ("claude", "2.1.357 (Claude Code)"), ("codex", "codex-cli 0.180.0")]] {
        for args in [&["init"][..], &["doctor"], &["uninstall"]] {
            w.with_only(tools, args);
        }
    }
    assert!(!w.repo.join("started.txt").exists());
}

#[test]
fn a21_uninstall_says_what_it_could_not_take_out() {
    let w = World::bare();
    w.ok(&["init", "--no-mcp"]);
    let out = w.with_only(&[("git", "")], &["uninstall"]);
    assert!(out.status.success() && String::from_utf8_lossy(&out.stdout).contains("claude mcp remove --scope local lanewarden"), "{out:?}");
}

/// On a Mac the name of the computer can change with the network.
#[test]
fn a08_a_handoff_has_the_code_when_the_computer_got_another_name() {
    let w = World::new();
    let a = w.agent("claude", "a");
    a.edit("src/cart.ts");
    write(&w, "src/cart.ts", "export const cart = 77;\n");
    let out = w.cmd(&w.repo).env("COMPUTERNAME", "at-home").env("HOSTNAME", "at-home").args(["handoff", &a.id()]).output().unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("+export const cart = 77;"), "{out:?}");
}

#[test]
fn a22_changes_made_in_between_are_kept() {
    let w = World::bare();
    write(&w, ".claude/settings.local.json", "{ \"permissions\": { \"allow\": [] } }");
    w.ok(&["init", "--no-mcp"]);
    let file = w.repo.join(".claude/settings.local.json");
    let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    v["permissions"]["allow"] = json!(["Bash(npm test)"]); // "Yes, and do not ask again" in Claude Code
    std::fs::write(&file, v.to_string()).unwrap();
    write(&w, ".codex/config.toml", std::fs::read_to_string(w.repo.join(".codex/config.toml")).unwrap() + "\n[mcp_servers.new]\ncommand = \"new\"\n");
    w.ok(&["uninstall", "--no-mcp"]);
    assert_eq!(serde_json::from_str::<Value>(&std::fs::read_to_string(&file).unwrap()).unwrap(), json!({"permissions": {"allow": ["Bash(npm test)"]}}));
    assert_eq!(std::fs::read_to_string(w.repo.join(".codex/config.toml")).unwrap().trim(), "[mcp_servers.new]\ncommand = \"new\"");
}

#[test]
fn a22_a_file_that_cannot_be_read_is_left_alone() {
    // Windows PowerShell 5 writes this form with `>`.
    let utf16: Vec<u8> = [0xff, 0xfe].into_iter().chain("model = \"mine\"\n".encode_utf16().flat_map(u16::to_le_bytes)).collect();
    for (file, bytes, why) in [
        (".codex/config.toml", &utf16[..], "UTF-8"),
        (".codex/config.toml", b"model = ", "has a mistake"),
        (".codex/hooks.json", &utf16, "UTF-8"),
        (".claude/settings.local.json", &utf16, "UTF-8"),
        (".claude/settings.local.json", br#"{"hooks": []}"#, "not in the usual form"),
        (".codex/hooks.json", br#"{"hooks": {"Stop": 1}}"#, "not a list"),
        (".git/info/exclude", b"caf\xe9/\n", "UTF-8"),
    ] {
        let w = World::bare();
        write(&w, file, bytes);
        let before = snapshot(&w);
        fails_with(&w.with_only(BOTH, &["init"]), &[file.rsplit('/').next().unwrap(), why, "Nothing was changed"]);
        assert_eq!(snapshot(&w), before, "{file}: {why}");
    }
}

#[cfg(unix)]
#[test]
fn a22_a_linked_settings_file_stays_a_link() {
    use std::os::unix::fs::PermissionsExt;
    let w = World::bare();
    let real = w.tmp.path().join("dotfiles.json");
    std::fs::write(&real, "{\"a\": 1}").unwrap();
    std::fs::set_permissions(&real, PermissionsExt::from_mode(0o640)).unwrap();
    std::fs::create_dir(w.repo.join(".claude")).unwrap();
    let link = w.repo.join(".claude/settings.local.json");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    w.ok(&["init", "--no-mcp"]);
    assert!(link.is_symlink() && std::fs::read_to_string(&real).unwrap().contains("PreToolUse"));
    w.ok(&["uninstall", "--no-mcp"]);
    assert!(link.is_symlink());
    assert_eq!((std::fs::read_to_string(&real).unwrap().as_str(), real.metadata().unwrap().permissions().mode() & 0o777), ("{\"a\": 1}", 0o640));
}

// ---- A03 and A23: the board stays the same board ----------------------------------------------------------------

/// Settings of both tools are not part of a Git worktree, so each worktree must be connected.
/// These files are usually personal. In some projects they are shared, and then our change must not travel to others.
#[test]
fn a21_init_warns_when_a_settings_file_is_in_git() {
    let w = World::bare();
    std::fs::create_dir(w.repo.join(".codex")).unwrap();
    std::fs::write(w.repo.join(".codex/config.toml"), "model = \"x\"\n").unwrap();
    git(&w.repo, &["add", "."]);
    git(&w.repo, &["commit", "-qm", "shared settings"]);
    let out = w.ok(&["init", "--no-mcp"]);
    assert!(out.contains("Note: .codex/config.toml is part of your project in Git") && out.contains("Do not commit"), "{out}");
    assert!(!out.contains("hooks.json is part"), "{out}");
}

#[test]
fn a03_init_connects_every_worktree() {
    let w = World::new();
    let tree = w.tmp.path().join("my other tree");
    git(&w.repo, &["worktree", "add", "-q", "-b", "other", tree.to_str().unwrap()]);
    fails_with(&w.with_only(BOTH, &["doctor"]), &["PROBLEM Worktrees", "my other tree", "lanewarden init"]);
    w.ok(&["init", "--no-mcp"]);
    for f in [".claude/settings.local.json", ".codex/hooks.json", ".codex/config.toml"] {
        assert!(tree.join(f).exists(), "{f}");
    }
    assert_eq!(git(&tree, &["status", "--porcelain"]), "", "our files must not show up in the user's commits");
    assert!(w.with_only(BOTH, &["doctor"]).status.success());
    // It also works from inside the worktree, and `uninstall` cleans up everywhere. A worktree that was deleted by hand is no problem.
    git(&w.repo, &["worktree", "add", "-q", "-b", "gone", w.tmp.path().join("gone").to_str().unwrap()]);
    std::fs::remove_dir_all(w.tmp.path().join("gone")).unwrap();
    assert!(w.cmd(&tree).args(["init", "--no-mcp"]).output().unwrap().status.success());
    assert!(w.with_only(BOTH, &["doctor"]).status.success());
    w.ok(&["uninstall", "--no-mcp"]);
    for dir in [&w.repo, &tree] {
        assert!(!dir.join(".claude").exists() && !dir.join(".codex").exists());
    }
}

#[test]
fn a23_claims_stay_after_the_first_commit_and_a_new_remote() {
    let w = World::bare();
    std::fs::remove_dir_all(w.repo.join(".git")).unwrap();
    git(&w.repo, &["init", "-q", "-b", "main"]);
    git(&w.repo, &["config", "user.name", "Riya"]);
    w.ok(&["init", "--no-mcp"]);
    let (a, b) = (w.agent("claude", "a"), w.agent("codex", "b"));
    a.prompt("Fix the cart total");
    a.edit("src/cart.ts");
    let d = w.dashboard();
    let token = d.redeem(&d.code, "Riya");
    git(&w.repo, &["add", "-A"]);
    git(&w.repo, &["commit", "-qm", "first"]);
    assert_eq!(b.edit("src/cart.ts").decision(), "deny", "after the first commit");
    git(&w.repo, &["remote", "add", "origin", "https://github.com/acme/shop.git"]);
    assert_eq!(b.edit("src/cart.ts").decision(), "deny", "after a remote was added");
    let s = w.state();
    assert_eq!((s["agents"].as_array().unwrap().len(), s["claims"].as_array().unwrap().len()), (2, 1), "{s}");
    let (_, open) = d.rpc(&token, s["project"]["id"].as_str().unwrap(), json!({"op": "state"}));
    assert_eq!(open["claims"].as_array().unwrap().len(), 1, "a dashboard that was already open shows the same board");
    assert_eq!(d.post("/v1/home", &token, json!({})).1["projects"][0]["id"], s["project"]["id"]);
}

// ---- A27: what leaves the computer -----------------------------------------------------------------------------

/// Every field that a team board gets, and the words in the README that tell people about it.
const SENT: &[(&str, &str)] = &[
    ("v", "version numbers"),
    ("project.id", "the project's Git address"),
    ("project.name", "the project's Git address"),
    ("me.key", "session numbers"),
    ("me.vendor", "tool and model names"),
    ("me.model", "tool and model names"),
    ("me.host", "the computer's name"),
    ("me.branch", "branch names"),
    ("me.worktree", "a code for the worktree"),
    ("me.claim_minutes", "claims"),
    ("req.op", "steps"),
    ("req.id", "steps"),
    ("req.files", "file names"),
    ("req.paths", "file names"),
    ("req.tasks", "claims"),
    ("req.mode", "claims"),
    ("req.reason", "claims"),
    ("req.minutes", "claims"),
    ("req.what", "claims"),
    ("req.agent", "session numbers"),
    ("req.from", "session numbers"),
    ("req.force", "claims"),
    ("req.text", "instructions to agents"),
    ("req.action", "approvals"),
    ("req.risk", "approvals"),
    ("req.why", "approvals"),
    ("req.here", "approvals"),
    ("req.fingerprint", "approvals"),
    ("req.detail", "commands"),
    ("req.command", "commands"),
    ("req.call_id", "steps"),
    ("req.ok", "test results"),
    ("req.test", "test results"),
    ("req.output", "the end of test output"),
    ("req.note", "notes"),
    ("req.note.summary", "summaries"),
    ("req.note.next_steps", "notes"),
    ("req.note.open_questions", "notes"),
    ("req.plan", "plans"),
    ("req.summary", "summaries"),
    ("req.usage", "token counts and cost"),
    ("req.usage.tokens_in", "token counts and cost"),
    ("req.usage.tokens_cached", "token counts and cost"),
    ("req.usage.tokens_out", "token counts and cost"),
    ("req.usage.cost_usd", "token counts and cost"),
    ("req.results", "test results"),
    ("req.git.branch", "branch names"),
    ("req.git.head", "commit numbers"),
    ("req.git.changed", "file names"),
    ("req.patch", "**Code:** only in a handoff"),
    ("req.branch", "branch names"),
    ("req.since", "steps"),
    ("code", "invite link"),
    ("name", "your Git name"),
    ("device", "the computer's name"),
];

fn fields(v: &Value, at: &str, out: &mut BTreeSet<String>) {
    for (k, x) in v.as_object().into_iter().flatten() {
        let name = if at.is_empty() { k.clone() } else { format!("{at}.{k}") };
        if x.is_object() { fields(x, &name, out) } else { out.extend([name]) }
    }
}

/// A stand-in for the team server. It answers like one and keeps what it was sent.
fn stand_in() -> (String, std::sync::mpsc::Receiver<(String, Value)>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (send, got) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for c in listener.incoming() {
            let mut c = c.unwrap();
            let (mut data, mut buf) = (Vec::new(), [0u8; 65536]);
            // The head says how long the message is, so there is nothing to wait for.
            let (head, body) = loop {
                let n = c.read(&mut buf).unwrap();
                data.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&data).to_string();
                let Some((head, body)) = text.split_once("\r\n\r\n") else { continue };
                let long: usize = head.to_lowercase().lines().find_map(|l| l.strip_prefix("content-length:").map(|n| n.trim().parse().unwrap())).unwrap_or(0);
                if body.len() >= long || n == 0 {
                    break (head.to_string(), body.to_string());
                }
            };
            let body: Value = serde_json::from_str(&body).unwrap();
            let answer = match body["req"]["op"].as_str() {
                None => json!({"token": "t", "name": "a", "role": "editor"}),
                Some("ask") => json!({"id": 1, "status": "pending"}),
                Some("agent" | "handoff" | "takeover") => json!({"agent": {"id": "c-1", "branch": "main", "host": "me"}, "events": [], "approvals": []}),
                Some(_) => json!({"id": "c-1", "status": "pending", "conflicts": [], "released": [], "agents": []}),
            }
            .to_string();
            send.send((head, body)).unwrap();
            let _ = write!(c, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}", answer.len());
        }
    });
    (url, got)
}

#[test]
fn a27_a_team_board_gets_exactly_what_the_readme_says() {
    let w = World::new();
    git(&w.repo, &["switch", "-qc", "work"]);
    let (url, got) = stand_in();
    w.ok(&["join", &format!("{url}/#join=x")]);
    w.ok(&["config", "approval_wait_secs", "1"]);
    let transcript = w.tmp.path().join("t.jsonl");
    std::fs::write(&transcript, json!({"message": {"id": "m", "model": "claude-opus-5-6", "usage": {"input_tokens": 5, "output_tokens": 5}}}).to_string()).unwrap();
    for vendor in ["claude", "codex"] {
        let a = w.agent(vendor, "s");
        a.start();
        a.prompt("Fix src/cart.ts");
        a.edit("src/cart.ts");
        std::fs::write(w.repo.join("src/cart.ts"), "PRIVATE CODE\n").unwrap();
        a.edited("src/cart.ts");
        a.bash("git push");
        a.send("PermissionRequest", json!({"tool_name": "Bash", "tool_input": {"command": "git push"}}));
        a.ran("npm test", false);
        a.send("PreToolUse", json!({"tool_name": "ExitPlanMode", "tool_input": {"plan": "1. x"}, "tool_use_id": "p"}));
        a.send("Stop", json!({"last_assistant_message": "done", "transcript_path": transcript}));
        a.send("StopFailure", json!({"error": "rate_limit"}));
        a.end();
    }
    for (tool, args) in [("status", json!({})), ("claim", json!({"files": ["src"], "task": "T-1", "reason": "r"})), ("release", json!({"what": ["src"]})), ("update", json!({"note": "n", "plan": "p"})), ("takeover", json!({"from": "c-2"}))] {
        let mut args = args;
        args["agent_id"] = json!("c-1");
        mcp_call(&w, tool, args);
    }
    w.ok(&["status"]);
    w.ok(&["claim", "src/auth.ts", "--minutes", "5"]);
    w.ok(&["release", "src/auth.ts"]);
    w.ok(&["packet"]);
    let before: Vec<_> = got.try_iter().collect();
    assert!(!before.iter().any(|(_, b)| b.to_string().contains("PRIVATE CODE")), "code went out without a handoff");
    mcp_call(&w, "handoff", json!({"agent_id": "c-1", "summary": "s", "next_steps": "n", "open_questions": "q"}));
    let after: Vec<_> = got.try_iter().collect();
    assert!(after.iter().any(|(_, b)| b["req"]["patch"].as_str().is_some_and(|p| p.contains("PRIVATE CODE"))), "a handoff holds the code that is not committed");

    let mut sent = BTreeSet::new();
    let mut heads = BTreeSet::new();
    for (head, body) in before.iter().chain(&after) {
        fields(body, "", &mut sent);
        heads.extend(head.lines().skip(1).map(|l| l.split(':').next().unwrap().to_lowercase()));
    }
    let known: BTreeSet<String> = SENT.iter().map(|(f, _)| f.to_string()).collect();
    assert_eq!(sent.difference(&known).collect::<Vec<_>>(), Vec::<&String>::new(), "these fields are sent, but not documented");
    assert_eq!(known.difference(&sent).collect::<Vec<_>>(), Vec::<&String>::new(), "these fields are documented, but this test did not see them");
    assert_eq!(heads.iter().map(String::as_str).collect::<Vec<_>>(), ["accept", "accept-encoding", "authorization", "content-length", "content-type", "host", "user-agent"]);
    let readme = include_str!("../README.md");
    let part = readme.split("## What leaves your computer").nth(1).unwrap().split("\n## ").next().unwrap();
    for (field, words) in SENT {
        assert!(part.contains(words), "the README does not tell people about {field}: {words:?}");
    }
}

/// The program has one place that opens a connection to another computer. A new one needs a new look at the README.
#[test]
fn a27_only_one_place_connects_to_another_computer() {
    let mut found = Vec::new();
    for e in std::fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("src")).unwrap().flatten().filter(|e| e.path().is_file()) {
        let text = std::fs::read_to_string(e.path()).unwrap();
        for word in ["ureq::", "TcpStream", "UdpSocket", "reqwest"] {
            found.extend(std::iter::repeat_n(format!("{} {word}", e.file_name().to_string_lossy()), text.matches(word).count()));
        }
    }
    assert_eq!(found, ["link.rs ureq::"; 2]);
}

// ---- A28: approvals and the end of a claim ----------------------------------------------------------------------

#[test]
fn a28_every_risky_kind_of_action_waits_for_a_person() {
    let w = World::new();
    for (vendor, session) in [("codex", "x"), ("claude", "c")] {
        let a = w.agent(vendor, session);
        for c in ["git push", "git merge side", "gh pr merge 1", "rm old.txt", "git reset --hard", "npm publish", "cargo publish", "npx vercel --prod", "gh release create v1", "gh pr comment 1 --body hi", "cat .env", "cat ~/.ssh/id_rsa", "echo x > .github/workflows/ci.yml"] {
            let r = a.bash(c);
            assert!(r.decision() == "deny" && r.reason().contains("needs approval from a person"), "{vendor}: {c}: {r:?}");
        }
        assert_eq!(w.state()["approvals"].as_array().unwrap().len(), 13);
        a.end();
    }
}

#[test]
fn a28_a_claim_ends_after_30_quiet_minutes() {
    let w = World::new();
    let (a, b) = (w.agent("claude", "a"), w.agent("codex", "b"));
    a.edit("src/cart.ts");
    minutes_pass(&w, 25);
    assert_eq!(b.edit("src/cart.ts").decision(), "deny", "25 quiet minutes");
    a.prompt("Still here");
    minutes_pass(&w, 25);
    assert_eq!(b.edit("src/cart.ts").decision(), "deny", "a sign of life starts the 30 minutes again");
    minutes_pass(&w, 6);
    assert_eq!(b.edit("src/cart.ts").decision(), "none", "31 quiet minutes");
    assert_eq!(a.edit("src/cart.ts").decision(), "deny", "now the other one has it");
}
