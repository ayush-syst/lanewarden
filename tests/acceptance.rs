//! The acceptance tests from SPEC.md, A1 to A14, A17 and A18. Each test name starts with its number.
mod common;
use common::*;
use serde_json::{Value, json};
use std::io::{Read, Write};

#[test]
fn a01_init_keeps_existing_settings_and_uninstall_restores_them() {
    let w = World::bare();
    let claude = w.repo.join(".claude/settings.local.json");
    let codex = w.repo.join(".codex/config.toml");
    std::fs::create_dir_all(claude.parent().unwrap()).unwrap();
    std::fs::create_dir_all(codex.parent().unwrap()).unwrap();
    let before = json!({"permissions": {"allow": ["Bash(ls)"]}, "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "my-own-hook"}]}]}});
    std::fs::write(&claude, serde_json::to_string_pretty(&before).unwrap()).unwrap();
    std::fs::write(&codex, "# my notes\nmodel = \"gpt-6.2-sol\"\n").unwrap();

    w.ok(&["init", "--no-mcp"]);
    let once = std::fs::read_to_string(&claude).unwrap();
    w.ok(&["init", "--no-mcp"]);
    assert_eq!(once, std::fs::read_to_string(&claude).unwrap(), "running init twice must change nothing");
    let v: Value = serde_json::from_str(&once).unwrap();
    assert_eq!(v["permissions"], before["permissions"]);
    assert_eq!(v["hooks"]["Stop"].as_array().unwrap().len(), 2, "keeps the user's own hook");
    assert!(v["hooks"]["PreToolUse"].is_array());
    let hooks: Value = serde_json::from_str(&std::fs::read_to_string(w.repo.join(".codex/hooks.json")).unwrap()).unwrap();
    assert!(hooks["hooks"]["PreToolUse"].is_array());
    let toml = std::fs::read_to_string(&codex).unwrap();
    assert!(toml.contains("# my notes") && toml.contains("mcp_servers"), "{toml}");
    assert!(!git(&w.repo, &["status", "--porcelain"]).contains("hooks.json"), "our files must not show up in the user's commits");

    w.ok(&["uninstall", "--no-mcp"]);
    let after: Value = serde_json::from_str(&std::fs::read_to_string(&claude).unwrap()).unwrap();
    assert_eq!(after, before);
    assert_eq!(std::fs::read_to_string(&codex).unwrap().trim(), "# my notes\nmodel = \"gpt-6.2-sol\"");
    assert!(!w.repo.join(".codex/hooks.json").exists());
    assert_eq!(w.agent("claude", "s1").edit("src/cart.ts").json, Value::Null, "after uninstall the hook does nothing");
}

#[test]
fn a01_init_refuses_a_broken_settings_file_instead_of_overwriting_it() {
    let w = World::bare();
    std::fs::create_dir_all(w.repo.join(".claude")).unwrap();
    std::fs::write(w.repo.join(".claude/settings.local.json"), "{ not json").unwrap();
    assert!(!w.run(&["init", "--no-mcp"]).status.success());
    assert_eq!(std::fs::read_to_string(w.repo.join(".claude/settings.local.json")).unwrap(), "{ not json");
}

#[test]
fn a02_both_tools_share_one_board() {
    let w = World::new();
    let (a, b) = (w.agent("claude", "s-claude"), w.agent("codex", "s-codex"));
    a.start();
    a.prompt("Fix the cart total\nIt is wrong when empty");
    b.start();
    b.prompt("Add login rate limit");
    b.stop("Added the limit.");
    let s = w.state();
    let agents = s["agents"].as_array().unwrap();
    assert_eq!(agents.len(), 2);
    let get = |v: &str| agents.iter().find(|x| x["vendor"] == v).unwrap();
    assert_eq!(get("claude")["title"], "Fix the cart total");
    assert_eq!(get("claude")["status"], "working");
    assert_eq!(get("claude")["person"], "Riya");
    assert_eq!(get("claude")["branch"], "main");
    assert_eq!(get("codex")["status"], "waiting");
    assert!(b.start().context().contains("Fix the cart total"), "a new session is told who else is working");
}

#[test]
fn a03_a_claimed_file_blocks_the_other_tool_everywhere() {
    let w = World::new();
    let (a, b) = (w.agent("claude", "a"), w.agent("codex", "b"));
    a.start();
    a.prompt("Fix the cart total");
    assert_eq!(a.edit("src/cart.ts").decision(), "none", "the first agent works as normal");
    let r = b.edit("src/cart.ts");
    assert_eq!(r.decision(), "deny");
    assert!(r.reason().contains(&a.id()) && r.reason().contains("Riya") && r.reason().contains("Fix the cart total"), "{}", r.reason());
    assert_eq!(b.edit("src/auth.ts").decision(), "none", "other files stay free");

    let tree = w.tmp.path().join("tree");
    git(&w.repo, &["worktree", "add", "-q", "-b", "other", tree.to_str().unwrap()]);
    assert_eq!(w.agent("codex", "c").at(&tree).edit("src/cart.ts").decision(), "deny", "also from another worktree");
    let sub = w.agent("claude", "d").at(&w.repo.join("src"));
    assert_eq!(sub.edit("cart.ts").decision(), "deny", "also from a subfolder");
    for c in ["echo x > src/cart.ts", "echo x >> ./src/../src/cart.ts", "mv src/cart.ts src/old.ts", "cat a | tee src/CART.ts"] {
        assert_eq!(b.bash(c).decision(), "deny", "{c}");
    }
    assert_eq!(sub.bash("echo x > cart.ts").decision(), "deny");
    assert_eq!(a.bash("echo x > src/cart.ts").decision(), "none", "the holder can");
}

/// Git reports the real folder, the coding tool reports the name it was opened with. On a Mac even `/tmp` is a link.
#[test]
fn a03_a_project_opened_through_a_linked_folder_is_protected_too() {
    let w = World::new();
    let link = w.link("linked", &w.repo);
    let (a, b) = (w.agent("claude", "a").at(&link), w.agent("codex", "b"));
    assert_eq!(a.edit("src/cart.ts").decision(), "none");
    assert_eq!(b.edit("src/cart.ts").decision(), "deny", "claimed through the link");
    assert_eq!(b.edit("src/new/deep.ts").decision(), "none");
    assert_eq!(a.edit("src/new/deep.ts").decision(), "deny", "also a file that does not exist yet");
    assert_eq!(a.bash("echo x > src/new/deep.ts").decision(), "deny", "also in a shell command");
    assert_eq!(a.edit("../elsewhere.ts").decision(), "none");
    assert_eq!(b.edit("elsewhere.ts").decision(), "none", "a file outside the project is not claimed");
}

#[test]
fn a03_warn_mode_warns_instead_of_blocking() {
    let w = World::new();
    w.ok(&["config", "on_conflict", "warn"]);
    w.agent("claude", "a").edit("src/cart.ts");
    let r = w.agent("codex", "b").edit("src/cart.ts");
    assert_eq!(r.decision(), "none");
    assert!(r.json["systemMessage"].as_str().unwrap().contains("src/cart.ts"));
}

#[test]
fn a04_two_agents_at_the_same_moment_exactly_one_wins() {
    let w = World::new();
    let names: Vec<String> = (0..8).map(|i| format!("racer-{i}")).collect();
    let wins = std::thread::scope(|s| {
        let handles: Vec<_> = names.iter().map(|n| s.spawn(|| w.agent("claude", n).edit("src/cart.ts").decision() == "none")).collect();
        handles.into_iter().map(|h| h.join().unwrap()).filter(|x| *x).count()
    });
    assert_eq!(wins, 1);
}

#[test]
fn a05_claims_end_with_the_session_a_release_or_time() {
    let w = World::new();
    let (a, b) = (w.agent("claude", "a"), w.agent("codex", "b"));
    a.edit("src/cart.ts");
    a.end();
    assert_eq!(b.edit("src/cart.ts").decision(), "none", "free after the session ends");
    let id = b.id();
    w.ok(&["release", "src/cart.ts", "--agent", &id]);
    assert_eq!(a.edit("src/cart.ts").decision(), "none", "free after a release");
    a.end();
    w.ok(&["config", "claim_minutes", "0"]);
    a.edit("src/auth.ts");
    assert_eq!(b.edit("src/auth.ts").decision(), "none", "free after it expires");
}

#[test]
fn a05_people_can_claim_files_folders_and_tasks() {
    let w = World::new();
    w.ok(&["claim", "src", "--why", "I am rewriting this by hand"]);
    let r = w.agent("codex", "b").edit("src/cart.ts");
    assert_eq!(r.decision(), "deny");
    assert!(r.reason().contains("rewriting this by hand"));
    w.ok(&["release", "src"]);
    assert_eq!(w.agent("codex", "b").edit("src/cart.ts").decision(), "none");
    w.ok(&["claim", "--task", "SHOP-12"]);
    assert!(w.agent("codex", "b").prompt("please do shop-12 now").context().contains("SHOP-12"));
    for bad in ["../x", "/etc/passwd", "C:\\Windows"] {
        assert!(!w.run(&["claim", bad]).status.success(), "{bad}");
    }
}

#[test]
fn a06_overlap_warnings_before_work_starts() {
    let w = World::new();
    let (a, b) = (w.agent("claude", "a"), w.agent("codex", "b"));
    a.prompt("Fix the rounding error in the cart total");
    a.edit("src/cart.ts");
    let r = b.prompt("Clean up `src/cart.ts` please");
    assert!(r.context().contains("src/cart.ts") && r.context().contains(&a.id()), "{r:?}");
    assert!(r.json["systemMessage"].is_string(), "the person sees it too");
    let c = w.agent("claude", "c").prompt("fix rounding error in cart total");
    assert!(c.context().contains("similar"), "{c:?}");
    assert_eq!(w.agent("claude", "d").prompt("Write a poem for the about page").context(), "");
}

fn local_board(w: &World) -> (Server, String) {
    let s = w.dashboard();
    let token = s.redeem(&s.code, "Riya");
    (s, token)
}

#[test]
fn a07_risky_actions_wait_for_a_person_once_and_exactly() {
    let w = World::new();
    let a = w.agent("codex", "a");
    a.prompt("Ship it");
    let r = a.bash("git push origin feature");
    assert_eq!(r.decision(), "deny");
    assert!(r.reason().contains("approval"), "{}", r.reason());
    assert_eq!(a.bash("git push origin feature").decision(), "deny", "asking again does not help");
    let s = w.state();
    let waiting = s["approvals"].as_array().unwrap();
    assert_eq!(waiting.len(), 1, "one request, not one per try");
    let id = waiting[0]["id"].as_i64().unwrap();

    assert!(!w.run(&["approve", &id.to_string()]).status.success(), "approve needs a real person at a terminal");
    let (server, token) = local_board(&w);
    let project = s["project"]["id"].as_str().unwrap();
    let (code, v) = server.rpc(&token, project, json!({"op": "decide", "id": id, "approve": true}));
    assert_eq!(code, 200, "{v}");
    assert_eq!(a.bash("git push origin other").decision(), "deny", "a different command is not covered");
    assert_eq!(w.agent("codex", "b").bash("git push origin feature").decision(), "deny", "another agent is not covered");
    assert_eq!(a.bash("git push origin feature").decision(), "allow");
    assert_eq!(a.bash("git push origin feature").decision(), "deny", "works only once");
}

#[test]
fn a07_waiting_agent_continues_when_a_person_answers() {
    let w = World::new();
    w.ok(&["config", "approval_wait_secs", "20"]);
    let (server, token) = local_board(&w);
    std::thread::scope(|s| {
        let push = s.spawn(|| w.agent("claude", "a").bash("git push"));
        let (id, project) = loop {
            let v = w.state();
            if let Some(a) = v["approvals"].as_array().unwrap().first() {
                break (a["id"].as_i64().unwrap(), v["project"]["id"].as_str().unwrap().to_string());
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        };
        server.rpc(&token, &project, json!({"op": "decide", "id": id, "approve": false, "note": "not on a Friday"}));
        let r = push.join().unwrap();
        assert_eq!(r.decision(), "deny");
        assert!(r.reason().contains("not on a Friday"));
    });
}

#[test]
fn a07_agents_cannot_use_the_persons_commands() {
    let w = World::new();
    let a = w.agent("claude", "a");
    for c in ["lanewarden approve 1", "lanewarden.exe  approve 1", "cd x && \"C:/bin/lanewarden.exe\" approve 1", "lanewarden config approvals here", "lanewarden uninstall", "lanewarden dashboard", "lanewarden release src --force", "sqlite3 .git/lanewarden/board.db 'delete from claims'"] {
        assert_eq!(a.bash(c).decision(), "deny", "{c}");
    }
    assert_eq!(a.bash("lanewarden status").decision(), "none");
}

#[test]
fn a07_claude_can_use_its_own_prompt_when_alone() {
    let w = World::new();
    w.ok(&["config", "approvals", "here"]);
    let a = w.agent("claude", "a");
    assert_eq!(a.bash("git push").decision(), "ask");
    a.ran("git push", true);
    let s = w.state();
    assert_eq!(s["approvals"].as_array().unwrap().len(), 0);
    assert_eq!(w.agent("codex", "b").bash("git push").decision(), "deny", "Codex has no such prompt, so the board is used");
}

#[test]
fn a07_ordinary_work_is_never_interrupted() {
    let w = World::new();
    let a = w.agent("claude", "a");
    for c in ["npm test", "git status", "git commit -am x", "cargo build", "some-unknown-tool --flag", "npm install", "curl http://localhost:3000"] {
        assert_eq!(a.bash(c).json, Value::Null, "{c} is left to the tool's own rules");
    }
    assert_eq!(a.bash("rm -rf /").decision(), "deny");
    assert_eq!(a.send("PreToolUse", json!({"tool_name": "Read", "tool_input": {"file_path": w.repo.join(".env")}, "tool_use_id": "x"})).decision(), "deny");
    assert_eq!(a.edit(".github/workflows/ci.yml").decision(), "deny");
}

#[test]
fn a08_handoff_and_takeover_move_the_work_and_the_claims() {
    let w = World::new();
    let (a, b) = (w.agent("claude", "a"), w.agent("codex", "b"));
    a.prompt("Fix the cart total");
    a.send("PreToolUse", json!({"tool_name": "ExitPlanMode", "tool_input": {"plan": "1. Add a test\n2. Fix rounding"}, "tool_use_id": "p"}));
    a.edit("src/cart.ts");
    std::fs::write(w.repo.join("src/cart.ts"), "export const cart = [1];\n").unwrap();
    a.edited("src/cart.ts");
    a.ran("npm test", false);
    a.stop("Rounding is fixed, one test still fails.");
    b.start();
    let ids = (a.id(), b.id());

    let mcp = |tool: &str, args: Value| mcp_call(&w, tool, args);
    let early = mcp("takeover", json!({"from": ids.0, "agent_id": ids.1}));
    assert!(early["isError"].as_bool().unwrap(), "an agent cannot grab work nobody offered: {early}");

    let packet = w.ok(&["handoff", &ids.0]);
    for part in ["Fix the cart total", "Add a test", "src/cart.ts", "npm test", "failed", "one test still fails", "Riya"] {
        assert!(packet.contains(part), "missing {part}:\n{packet}");
    }
    let taken = mcp("takeover", json!({"from": ids.0, "agent_id": ids.1}));
    let text = taken["content"][0]["text"].as_str().unwrap();
    assert!(!taken["isError"].as_bool().unwrap_or(false), "{text}");
    assert!(text.contains("Fix rounding") && text.contains("export const cart = [1]"), "{text}");
    assert_eq!(b.edit("src/cart.ts").decision(), "none", "the new agent holds the claim");
    assert_eq!(a.edit("src/cart.ts").decision(), "deny", "the old one does not");
    assert_eq!(w.state()["agents"].as_array().unwrap().iter().find(|x| x["id"] == ids.0.as_str()).unwrap()["taken_by"], ids.1.as_str());
}

#[test]
fn a08_an_agent_can_write_its_own_handoff_note() {
    let w = World::new();
    let a = w.agent("claude", "a");
    a.prompt("Fix the cart total");
    let r = mcp_call(&w, "handoff", json!({"agent_id": a.id(), "summary": "Half done", "next_steps": "Finish rounding", "open_questions": "Which currency?"}));
    assert!(r["content"][0]["text"].as_str().unwrap().contains("Which currency?"), "{r}");
}

/// Talks to the MCP server like a coding tool does.
fn mcp_call(w: &World, tool: &str, args: Value) -> Value {
    use std::io::{BufRead, Write};
    let mut child = w.cmd(&w.repo).arg("mcp").stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for m in [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
        json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": tool, "arguments": args}}),
    ] {
        writeln!(stdin, "{m}").unwrap();
    }
    drop(stdin);
    let out: Vec<Value> = std::io::BufReader::new(child.stdout.take().unwrap()).lines().map(|l| serde_json::from_str(&l.unwrap()).unwrap()).collect();
    child.wait().unwrap();
    assert_eq!(out.len(), 3, "a notification gets no answer: {out:?}");
    assert!(out[1]["result"]["tools"].as_array().unwrap().iter().all(|t| t["inputSchema"]["type"] == "object"));
    out[2]["result"].clone()
}

#[test]
fn a09_secrets_never_reach_the_board() {
    let w = World::new();
    let secret = format!("ghp_{}", "a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6q7R8");
    let a = w.agent("claude", "a");
    a.prompt(&format!("Use {secret} to log in"));
    a.ran(&format!("npm test -- --token {secret}"), true);
    a.stop(&format!("I used {secret}"));
    mcp_call(&w, "handoff", json!({"agent_id": a.id(), "summary": secret.clone()}));
    let packet = w.ok(&["handoff", &a.id()]);
    assert!(packet.contains("hidden GitHub token") && !packet.contains(&secret));
    for f in std::fs::read_dir(w.repo.join(".git/lanewarden")).unwrap().flatten() {
        let raw = std::fs::read(f.path()).unwrap_or_default();
        assert!(!raw.windows(secret.len()).any(|x| x == secret.as_bytes()), "found in {:?}", f.path());
    }
}

#[test]
fn a10_our_own_problems_never_stop_the_coding_tool() {
    let w = World::new();
    let a = w.agent("claude", "a");
    for bad in ["", "not json", "[]", "{}", "{\"hook_event_name\":\"PreToolUse\"}", "{\"hook_event_name\":\"Weird\",\"session_id\":\"x\",\"cwd\":\"/nope\"}"] {
        let r = a.raw(bad);
        assert_eq!((r.code, r.decision()), (0, "none"), "{bad}: {r:?}");
    }
    let outside = tempfile::tempdir().unwrap();
    assert_eq!(a.clone().at(outside.path()).edit("x.ts").json, Value::Null, "not a Git repo");
    std::fs::write(w.repo.join(".git/lanewarden/board.db"), "this is not a database, it is a broken file, long enough to be read as one").unwrap();
    let _ = std::fs::remove_file(w.repo.join(".git/lanewarden/board.db-wal"));
    let r = a.edit("src/cart.ts");
    assert_eq!((r.code, r.decision()), (0, "none"), "{r:?}");
    assert!(r.json["systemMessage"].is_string(), "the person is told: {r:?}");
    w.ok(&["config", "strict", "true"]);
    assert_eq!(a.edit("src/cart.ts").decision(), "deny", "strict mode blocks instead");
}

#[test]
fn a14_tokens_and_cost_match_the_transcript() {
    let w = World::new();
    let file = w.tmp.path().join("t.jsonl");
    let line = |id: &str, model: &str, i: u64, cached: u64, o: u64| json!({"type": "assistant", "message": {"id": id, "model": model, "usage": {"input_tokens": i, "cache_read_input_tokens": cached, "cache_creation_input_tokens": 0, "output_tokens": o}}}).to_string();
    // The same message is written twice, as Claude Code does for each content block.
    std::fs::write(&file, [line("m1", "claude-opus-5-6", 1_000_000, 0, 100_000), line("m1", "claude-opus-5-6", 1_000_000, 0, 100_000), line("m2", "claude-opus-5-6", 0, 1_000_000, 0), "broken".into()].join("\n")).unwrap();
    let a = w.agent("claude", "a");
    a.send("Stop", json!({"last_assistant_message": "done", "transcript_path": file}));
    let s = w.state();
    let x = &s["agents"][0];
    assert_eq!((x["tokens_in"].as_u64(), x["tokens_out"].as_u64()), (Some(2_000_000), Some(100_000)));
    assert!((x["cost_usd"].as_f64().unwrap() - 6.2).abs() < 0.001, "4.00 in + 0.20 cached + 2.00 out, got {}", x["cost_usd"]);

    std::fs::write(&file, line("m1", "mystery-model", 10, 0, 10)).unwrap();
    let b = w.agent("claude", "b");
    b.send("Stop", json!({"last_assistant_message": "done", "transcript_path": file}));
    assert!(w.ok(&["status"]).contains("cost unknown"));

    let codex = |total: u64| json!({"type": "event_msg", "payload": {"type": "token_count", "info": {"total_token_usage": {"input_tokens": total, "cached_input_tokens": 0, "output_tokens": 0}}}}).to_string();
    std::fs::write(&file, [json!({"type": "turn_context", "payload": {"model": "gpt-6.2-sol"}}).to_string(), codex(500_000), codex(1_000_000)].join("\n")).unwrap();
    let c = w.agent("codex", "c");
    c.send("Stop", json!({"last_assistant_message": "done", "transcript_path": file}));
    let s = w.state();
    let x = s["agents"].as_array().unwrap().iter().find(|x| x["vendor"] == "codex").unwrap();
    assert_eq!(x["tokens_in"], 1_000_000, "Codex writes running totals, so the last one counts");
    assert!((x["cost_usd"].as_f64().unwrap() - 2.0).abs() < 0.001);
}

#[test]
fn a13_the_review_packet_tells_how_a_change_was_made() {
    let w = World::new();
    git(&w.repo, &["switch", "-qc", "fix/cart"]);
    let (a, b) = (w.agent("claude", "a"), w.agent("codex", "b"));
    a.prompt("Fix the cart total <img src=x onerror=alert(1)> for @octocat");
    a.send("PreToolUse", json!({"tool_name": "ExitPlanMode", "tool_input": {"plan": "1. Add a test\n2. Fix rounding"}, "tool_use_id": "p"}));
    a.edit("src/cart.ts");
    std::fs::write(w.repo.join("src/cart.ts"), "export const cart = [1];\n").unwrap();
    a.edited("src/cart.ts");
    a.ran("npm test", true);
    a.ran("npm run lint", false);
    a.prompt("Now use banker's rounding");
    a.stop("Rounding is fixed.");
    b.prompt("Tidy up search");
    std::fs::write(w.repo.join("README.md"), "# Shop\nBy hand\n").unwrap();
    git(&w.repo, &["add", "-A"]);
    git(&w.repo, &["commit", "-qm", "fix cart"]);
    let p = w.ok(&["packet"]);
    let has = |s: &str| assert!(p.contains(s), "missing {s:?} in:\n{p}");
    for s in ["Add a test", "Rounding is fixed.", "| Riya | 3 |", "banker's rounding", "`npm test`", "Files changed (2)", &a.id(), &b.id(), "No approvals were needed"] {
        has(s);
    }
    assert!(p.lines().any(|l| l.contains("src/cart.ts") && l.contains(&a.id())), "{p}");
    assert!(p.lines().any(|l| l.contains("README.md") && l.contains("a person, or a script")), "{p}");
    assert!(p.lines().any(|l| l.contains("passed") && l.contains("npm test")) && p.lines().any(|l| l.contains("failed") && l.contains("npm run lint")), "{p}");
    assert!(!p.contains("<img") && !p.contains("@octocat"), "text from prompts must not become HTML or ping people:\n{p}");
    assert!(!w.ok(&["packet", "--no-prompts"]).contains("banker's rounding"));

    a.edit("src/auth.ts");
    a.edited("src/auth.ts");
    assert!(w.ok(&["packet"]).lines().any(|l| l.contains("`npm test`") && l.contains("files were changed after")), "an old test result is marked as old");
    let out = w.run(&["packet", "--post"]);
    assert!(!out.status.success(), "posting needs a person at a terminal");
}

#[test]
fn a13_a_test_only_counts_as_passed_when_we_know_it_did() {
    let w = World::new();
    git(&w.repo, &["switch", "-qc", "x"]);
    let a = w.agent("claude", "a");
    a.prompt("Run tests");
    for c in ["npm test 2>&1 | tail -5", "npm test || true", "npm test; echo done", "npm run lint; npm test"] {
        a.ran(c, true);
    }
    a.send("PostToolUse", json!({"tool_name": "Bash", "tool_input": {"command": "npm run test:slow", "run_in_background": true}, "tool_response": {"stdout": "", "stderr": "", "backgroundTaskId": "b1"}, "tool_use_id": "t"}));
    a.ran("cd app && npm run test:unit", true);
    a.ran("set -o pipefail; npm run test:piped | tail -5", true);

    // Codex gives hooks the output but not the exit code. The code is in its session file, so it is known when the turn ends.
    let b = w.agent("codex", "b");
    b.prompt("Run other tests");
    let codex = |cmd: &str, id: &str| b.send("PostToolUse", json!({"tool_name": "Bash", "tool_input": {"command": cmd}, "tool_response": "Exit code: 0\nlooks fine", "tool_use_id": id}));
    codex("pytest a", "e1");
    codex("pytest b", "e2");
    codex("pytest c", "e3");
    codex("pytest d | tail", "e4");
    let line = |id: &str, cmd: &str, code: i64| json!({"type": "event_msg", "payload": {"type": "item_completed", "item": {"type": "CommandExecution", "id": id, "command": ["powershell.exe", "-Command", cmd], "exit_code": code}}}).to_string();
    let file = w.tmp.path().join("rollout.jsonl");
    std::fs::write(&file, [line("e1", "pytest a", 0), line("e2", "pytest b", 1), line("e4", "pytest d | tail", 0)].join("\n")).unwrap();
    let before = w.ok(&["handoff", &b.id()]);
    assert!(before.lines().any(|l| l.contains("not recorded") && l.contains("pytest a")), "{before}");
    b.send("Stop", json!({"last_assistant_message": "done", "transcript_path": file}));

    std::fs::write(w.repo.join("n.txt"), "x").unwrap();
    git(&w.repo, &["add", "-A"]);
    git(&w.repo, &["commit", "-qm", "n"]);
    let p = w.ok(&["packet"]);
    let line = |s: &str| p.lines().find(|l| l.contains(s)).unwrap_or_else(|| panic!("missing {s} in {p}")).to_string();
    for (cmd, want) in [("tail -5`", "not recorded"), ("npm test \\|\\| true", "not recorded"), ("npm test; echo", "not recorded"), ("lint; npm test", "not recorded"), ("test:slow", "not recorded"), ("test:unit", "passed"), ("pytest a", "passed"), ("pytest b", "failed"), ("pytest c", "not recorded"), ("pytest d", "not recorded")] {
        assert!(line(cmd).contains(want), "{cmd} should be {want}: {}", line(cmd));
    }
    assert!(line("test:piped").contains("passed"));
}

#[test]
fn a13_a_possible_password_in_the_change_is_pointed_out() {
    let w = World::new();
    git(&w.repo, &["switch", "-qc", "x"]);
    let secret = format!("ghp_{}", "a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6q7R8");
    std::fs::write(w.repo.join("config.ts"), format!("const t = '{secret}';\n")).unwrap();
    git(&w.repo, &["add", "-A"]);
    git(&w.repo, &["commit", "-qm", "x"]);
    let p = w.ok(&["packet"]);
    assert!(p.contains("config.ts` line 1: GitHub token") && !p.contains(&secret), "{p}");
    assert!(p.contains("No coding agent was recorded"), "{p}");
}

#[test]
fn hidden_text_is_shown_to_the_person_who_decides() {
    let w = World::new();
    w.ok(&["config", "approvals", "board"]);
    w.ok(&["config", "approval_wait_secs", "0"]);
    let a = w.agent("claude", "a");
    a.prompt("\u{1b}[2J\u{202e}safe");
    a.bash(&format!("git push origin main \u{1b}[8m--force\u{202e} {}", "x".repeat(20_000)));
    let detail = w.state()["approvals"][0]["detail"].as_str().unwrap().to_string();
    assert!(detail.contains("\\u{1b}") && detail.contains("\\u{202e}") && detail.contains("more characters are not shown"), "{detail}");
    let out = w.ok(&["status"]);
    assert!(!out.contains('\u{1b}') && !out.contains('\u{202e}'), "{out}");
}

#[test]
fn a13_the_packet_only_shows_work_on_this_branch() {
    let w = World::new();
    git(&w.repo, &["switch", "-qc", "feat"]);
    let a = w.agent("claude", "a");
    a.prompt("Private pricing idea");
    a.send("PreToolUse", json!({"tool_name": "ExitPlanMode", "tool_input": {"plan": "Secret plan"}, "tool_use_id": "p"}));
    a.bash("git push origin feat");
    a.ran("npm run test:private", true);
    a.stop("Pricing is done.");
    git(&w.repo, &["switch", "-q", "main"]);
    // One instruction that starts on main and makes the new branch belongs to the new branch.
    a.prompt("Fix the search page on a new branch");
    a.send("PreToolUse", json!({"tool_name": "ExitPlanMode", "tool_input": {"plan": "Search plan"}, "tool_use_id": "p"}));
    git(&w.repo, &["switch", "-qc", "other"]);
    a.edit("src/auth.ts");
    std::fs::write(w.repo.join("src/auth.ts"), "x\n").unwrap();
    a.edited("src/auth.ts");
    a.bash("git push origin other");
    a.ran("npm run test:search", true);
    a.stop("Search is fixed.");
    git(&w.repo, &["commit", "-qam", "search"]);
    let p = w.ok(&["packet"]);
    for s in ["Fix the search page", "Search plan", "test:search", "Search is fixed.", "git push origin other", "| Riya | 1 |"] {
        assert!(p.contains(s), "missing {s:?} in:\n{p}");
    }
    for s in ["Private", "Secret plan", "test:private", "Pricing", "push origin feat"] {
        assert!(!p.contains(s), "{s:?} belongs to another branch:\n{p}");
    }
    // Closing the session after a switch by hand does not move earlier work to that branch.
    git(&w.repo, &["switch", "-qc", "third"]);
    std::fs::write(w.repo.join("n.txt"), "x").unwrap();
    a.end();
    assert!(!w.ok(&["packet"]).contains("Fix the search page"));
}

#[test]
fn a13_a_packet_keeps_its_story_after_a_rebase() {
    let w = World::new();
    git(&w.repo, &["switch", "-qc", "x"]);
    let a = w.agent("claude", "a");
    a.prompt("Sort the cart");
    std::fs::write(w.repo.join("n.txt"), "x").unwrap();
    git(&w.repo, &["add", "-A"]);
    git(&w.repo, &["commit", "-qm", "n"]);
    git(&w.repo, &["switch", "-q", "main"]);
    std::fs::write(w.repo.join("m.txt"), "x").unwrap();
    git(&w.repo, &["add", "-A"]);
    // Main moves on later than all the work above.
    let later = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() + 3600;
    let out = std::process::Command::new("git").args(["commit", "-qm", "m"]).env("GIT_COMMITTER_DATE", format!("{later} +0000")).current_dir(&w.repo).output().unwrap();
    assert!(out.status.success());
    git(&w.repo, &["switch", "-q", "x"]);
    git(&w.repo, &["rebase", "-q", "main"]);
    assert!(w.ok(&["packet"]).contains("Sort the cart"));
}

#[test]
fn a13_packets_are_printed_as_they_are() {
    let w = World::new();
    git(&w.repo, &["switch", "-qc", "x"]);
    git(&w.repo, &["config", "core.autocrlf", "false"]);
    let a = w.agent("claude", "a");
    a.prompt("Ask @sam about #1 \u{1b}[2J\u{202e}now");
    a.ran("npm test", true);
    a.ran("sed -i s/a/b/ src/cart.ts", true);
    std::fs::write(w.repo.join("src/cart.ts"), "\u{feff}one\r\ntwo\r\n").unwrap();
    let h = w.ok(&["handoff", &a.id()]);
    assert!(h.contains("+\u{feff}one\r\n+two\r\n") && !h.contains("u{d}"), "a patch must stay exactly as it is:\n{h}");
    assert!(h.contains("- src/cart.ts") && !h.contains('\u{1b}'), "{h}");
    let patch = h.split("~~~~~~diff\n").nth(1).unwrap().split("~~~~~~").next().unwrap().to_string();
    git(&w.repo, &["checkout", "--", "."]);
    std::fs::write(w.tmp.path().join("p.diff"), patch).unwrap();
    git(&w.repo, &["apply", w.tmp.path().join("p.diff").to_str().unwrap()]);
    assert_eq!(std::fs::read_to_string(w.repo.join("src/cart.ts")).unwrap(), "\u{feff}one\r\ntwo\r\n");
    git(&w.repo, &["commit", "-qam", "x"]);
    let p = w.ok(&["packet"]);
    assert!(p.contains("@\u{200b}sam") && !p.contains("u{200b}") && p.contains("\\u{1b}") && !p.contains('\u{1b}') && !p.contains('\u{202e}'), "{p}");
    assert!(p.lines().any(|l| l.contains("`npm test`") && l.contains("files were changed after")), "a change made by a shell command also makes a test result old:\n{p}");
}

#[test]
fn a07_an_allowed_secret_read_is_recorded_as_allowed() {
    let w = World::new();
    w.ok(&["config", "approvals", "here"]);
    std::fs::write(w.repo.join(".env"), "A=1\n").unwrap();
    let settings = std::fs::read_to_string(w.repo.join(".claude/settings.local.json")).or_else(|_| std::fs::read_to_string(w.repo.join(".claude/settings.json"))).unwrap();
    let v: serde_json::Value = serde_json::from_str(&settings).unwrap();
    assert!(v["hooks"]["PostToolUse"][0]["matcher"].as_str().unwrap().split('|').any(|t| t == "Read"), "{settings}");
    let a = w.agent("claude", "a");
    a.prompt("Look at the settings");
    let step = |event: &str, tool: &str, input: serde_json::Value, id: &str| a.send(event, json!({"tool_name": tool, "tool_input": input, "tool_response": {"stdout": "A=1"}, "tool_use_id": id}));
    let read = json!({"file_path": w.repo.join(".env")});
    assert_eq!(step("PreToolUse", "Bash", json!({"command": "cat .env"}), "1").decision(), "ask");
    step("PostToolUse", "Bash", json!({"command": "cat .env"}), "1");
    assert_eq!(step("PreToolUse", "Read", read.clone(), "2").decision(), "ask");
    step("PostToolUse", "Read", read.clone(), "2");
    assert_eq!(step("PreToolUse", "Read", read, "3").decision(), "ask"); // this one is refused in the coding tool
    a.stop("done");
    let h = w.ok(&["handoff", &a.id()]);
    assert_eq!((h.matches("- approved: ").count(), h.matches("- not run: ").count()), (2, 1), "{h}");
}

#[test]
fn a07_team_secret_paths_count_for_the_read_tool() {
    let w = World::new();
    std::fs::write(w.repo.join(".lanewarden.json"), r#"{"secret_paths": ["private/**"]}"#).unwrap();
    std::fs::create_dir(w.repo.join("private")).unwrap();
    std::fs::write(w.repo.join("private/x.txt"), "x").unwrap();
    let a = w.agent("claude", "a");
    let read = |f: &str| a.send("PreToolUse", json!({"tool_name": "Read", "tool_input": {"file_path": w.repo.join(f)}, "tool_use_id": "1"}));
    assert_eq!(read("private/x.txt").decision(), "deny", "nobody has said yes yet");
    assert_eq!(read("src/cart.ts").decision(), "none");
    let linked = a.clone().at(&w.link("linked", &w.repo.join("src")));
    let r = linked.send("PreToolUse", json!({"tool_name": "Read", "tool_input": {"file_path": w.repo.join("private/x.txt")}, "tool_use_id": "1"}));
    assert_eq!(r.decision(), "deny", "also when a subfolder was opened through a link");
}

#[test]
fn a07_a_yes_counts_for_one_folder() {
    let w = World::new();
    for d in ["web", "server"] {
        std::fs::create_dir(w.repo.join(d)).unwrap();
    }
    let a = w.agent("claude", "a");
    let (web, server) = (a.clone().at(&w.repo.join("web")), a.clone().at(&w.repo.join("server")));
    assert_eq!(web.bash("rm -rf build").decision(), "deny");
    let q = w.state()["approvals"][0].clone();
    assert!(q["detail"].as_str().unwrap().contains("in the folder web"), "{q}");
    let s = w.dashboard();
    let t = s.redeem(&s.code, "Riya");
    let project = w.state()["project"]["id"].as_str().unwrap().to_string();
    assert_eq!(s.rpc(&t, &project, json!({"op": "decide", "id": q["id"], "approve": true})).0, 200);
    assert_eq!(server.bash("rm -rf build").decision(), "deny", "the yes was for web");
    assert_eq!(web.bash("rm -rf build").decision(), "allow");
}

#[test]
fn a05_shell_commands_claim_the_right_files() {
    let w = World::new();
    std::fs::create_dir(w.repo.join("sub")).unwrap();
    std::fs::write(w.repo.join("sub/a.ts"), "x").unwrap();
    let a = w.agent("claude", "a");
    let claimed = || { let mut c: Vec<String> = w.state()["claims"].as_array().unwrap().iter().map(|c| c["pattern"].as_str().unwrap().to_string()).collect(); c.sort(); c };
    a.bash("cd sub && sed -i s/b/c/ a.ts");
    assert_eq!(claimed(), ["sub/a.ts"]);
    for c in ["cp sub/a.ts .", "cp sub/a.ts src", "mv sub/* .", "cp README.md \"$HOME\""] {
        let r = a.bash(c);
        assert_ne!(r.decision(), "deny", "{c}: {r:?}");
    }
    assert_eq!(claimed(), ["a.ts", "src/a.ts", "sub/*", "sub/a.ts"]);
    // This throws work away, so a person is asked, and can say yes.
    assert!(a.bash("git restore .").reason().contains("needs approval"));
}

#[test]
fn a11_secrets_and_code_do_not_leave_the_computer() {
    let w = World::new();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (send, got) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for c in listener.incoming() {
            let mut c = c.unwrap();
            let (mut data, mut buf) = (Vec::new(), [0u8; 65536]);
            c.set_read_timeout(Some(std::time::Duration::from_millis(400))).unwrap();
            while let Ok(n) = c.read(&mut buf) {
                if n == 0 {
                    break;
                }
                data.extend_from_slice(&buf[..n]);
            }
            let _ = write!(c, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 36\r\nconnection: close\r\n\r\n{{\"token\":\"t\",\"name\":\"a\",\"role\":\"b\"}} ");
            send.send(String::from_utf8_lossy(&data).to_string()).unwrap();
        }
    });
    w.ok(&["join", &format!("{url}/#join=x")]);
    let secret = format!("ghp_{}", "a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6q7R8");
    let a = w.agent("claude", "a");
    a.prompt(&format!("Use {secret}"));
    a.edit("src/cart.ts");
    a.edited("src/cart.ts");
    a.ran(&format!("npm test -- {secret}"), false);
    a.stop(&format!("Used {secret}"));
    let sent: String = got.try_iter().collect();
    assert!(sent.contains("hidden GitHub token") && !sent.contains(&secret), "{sent}");
    assert!(sent.contains("src/cart.ts") && !sent.contains("old_string") && !sent.contains("export const"), "file names yes, code no: {sent}");
    assert!(!sent.contains("riya@example.com") && !sent.contains(w.tmp.path().file_name().unwrap().to_str().unwrap()), "no email address or folder names: {sent}");
}

#[test]
fn a12_page_code_never_turns_text_into_html() {
    no_html_from_text(include_str!("../src/web/app.js"));
}

#[test]
fn a11_the_dashboard_answers_only_to_this_computer() {
    let w = World::new();
    let d = w.dashboard();
    let rebind = raw(&d, "POST /v1/home HTTP/1.1\r\nhost: evil.example\r\ncontent-type: application/json", "{}");
    assert!(rebind.starts_with("HTTP/1.1 403"), "{rebind}");
    let (status, headers, page) = d.get("/");
    assert!(status == 200 && page.contains("LaneWarden") && !page.contains("/team.js"), "{page}");
    assert!(headers.contains("content-security-policy") && headers.contains("script-src 'self'") && headers.contains("nosniff"), "{headers}");
}

#[test]
fn a18_the_free_tool_has_no_team_server() {
    let w = World::new();
    for cmd in ["serve", "leads"] {
        assert!(!w.run(&[cmd]).status.success(), "{cmd}");
    }
    let d = w.dashboard();
    let me = d.redeem(&d.code, "");
    for path in ["/v1/pair", "/v1/invite", "/v1/member", "/v1/leads"] {
        assert_eq!(d.post(path, &me, json!({"role": "owner"})).0, 404, "{path}");
    }
    assert_eq!(d.get("/welcome/").0, 404);
}

#[test]
fn a11_an_early_answer_is_not_lost() {
    let w = World::new();
    let d = w.dashboard();
    for (path, code) in [("/v1/home", "401"), ("/nothing", "404")] {
        // The message arrives in two parts, as it can on a slow line.
        let mut c = std::net::TcpStream::connect(d.url.trim_start_matches("http://")).unwrap();
        write!(c, "POST {path} HTTP/1.1\r\nhost: {}\r\ncontent-type: application/json\r\ncontent-length: 60000\r\nconnection: close\r\n\r\n", d.url.trim_start_matches("http://")).unwrap();
        for _ in 0..3 {
            std::thread::sleep(std::time::Duration::from_millis(60));
            let _ = c.write_all(&[b' '; 20000]);
        }
        let mut out = String::new();
        let read = c.read_to_string(&mut out);
        assert!(read.is_ok() && out.starts_with(&format!("HTTP/1.1 {code}")), "{path}: {read:?} {out}");
    }
}
