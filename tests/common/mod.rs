//! Runs the real program against real Git repos in temporary folders, the way Claude Code and Codex run it.
#![allow(dead_code)]
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::LazyLock;

/// The program under test. When another package reuses these helpers, the program is built first.
pub static BIN: LazyLock<PathBuf> = LazyLock::new(|| match option_env!("CARGO_BIN_EXE_lanewarden") {
    Some(p) => p.into(),
    None => {
        assert!(Command::new(env!("CARGO")).args(["build", "-q", "-p", "lanewarden"]).status().unwrap().success());
        let exe = format!("lanewarden{}", std::env::consts::EXE_SUFFIX);
        std::env::current_exe().unwrap().ancestors().map(|d| d.join(&exe)).find(|f| f.is_file()).unwrap()
    }
});

pub struct World {
    pub tmp: tempfile::TempDir,
    pub repo: PathBuf,
}

pub struct Server {
    child: Child,
    pub url: String,
    pub code: String,
}
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").args(["-c", "user.name=Riya", "-c", "user.email=riya@example.com", "-c", "commit.gpgsign=false"]).args(args).current_dir(dir).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

impl World {
    pub fn bare() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("shop");
        std::fs::create_dir_all(repo.join("src")).unwrap();
        std::fs::write(repo.join("src/cart.ts"), "export const cart = [];\n").unwrap();
        std::fs::write(repo.join("src/auth.ts"), "export const login = () => {};\n").unwrap();
        std::fs::write(repo.join("README.md"), "# Shop\n").unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.name", "Riya"]);
        git(&repo, &["config", "user.email", "riya@example.com"]);
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-qm", "first"]);
        World { tmp, repo }
    }

    /// A repo with the tool connected and approvals sent to the board, so tests can answer them.
    pub fn new() -> Self {
        let w = Self::bare();
        w.ok(&["init", "--no-mcp"]);
        w.ok(&["config", "approvals", "board"]);
        w.ok(&["config", "approval_wait_secs", "0"]);
        w
    }

    /// Another name for a folder. Windows makes this kind of link without special rights.
    pub fn link(&self, name: &str, to: &Path) -> PathBuf {
        let link = self.tmp.path().join(name);
        #[cfg(unix)]
        std::os::unix::fs::symlink(to, &link).unwrap();
        #[cfg(windows)]
        assert!(Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&link).arg(to).output().unwrap().status.success());
        link
    }

    pub fn cmd(&self, dir: &Path) -> Command {
        let mut c = Command::new(&*BIN);
        c.current_dir(dir).env("LANEWARDEN_HOME", self.tmp.path().join("home")).env("CLAUDE_CONFIG_DIR", self.tmp.path().join("claude")).env("CODEX_HOME", self.tmp.path().join("codex"));
        c.stdin(Stdio::null());
        c
    }

    pub fn run(&self, args: &[&str]) -> Output {
        self.cmd(&self.repo).args(args).output().unwrap()
    }

    pub fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(out.status.success(), "{args:?} failed: {}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).to_string()
    }

    pub fn state(&self) -> Value {
        serde_json::from_str(&self.ok(&["status", "--json"])).unwrap()
    }

    pub fn agent<'a>(&'a self, vendor: &'a str, session: &'a str) -> Agent<'a> {
        Agent { w: self, vendor, session, dir: self.repo.clone() }
    }

    pub fn dashboard(&self) -> Server {
        let mut c = self.cmd(&self.repo);
        c.args(["dashboard", "--no-open"]);
        self.start(c)
    }

    /// Starts a server on a free port and waits for the link it prints.
    pub fn start(&self, mut c: Command) -> Server {
        let mut child = c.args(["--port", "0"]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let (mut url, mut code) = (String::new(), String::new());
        while code.is_empty() {
            let line = lines.next().expect("server stopped early").unwrap();
            if let Some(i) = line.find("http://") {
                let link = line[i..].trim();
                let (u, c) = link.split_once("/#join=").unwrap_or((link, ""));
                url = u.trim_end_matches('/').to_string();
                code = c.to_string();
            }
        }
        std::thread::spawn(move || lines.for_each(drop));
        Server { child, url, code }
    }
}

impl Server {
    pub fn post(&self, path: &str, token: &str, body: Value) -> (u16, Value) {
        let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).build().into();
        let mut req = agent.post(format!("{}{path}", self.url)).header("content-type", "application/json");
        if !token.is_empty() {
            req = req.header("authorization", format!("Bearer {token}"));
        }
        let mut res = req.send(body.to_string()).unwrap();
        let text = res.body_mut().read_to_string().unwrap();
        (res.status().as_u16(), serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }
    pub fn get(&self, path: &str) -> (u16, String, String) {
        let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).build().into();
        let mut res = agent.get(format!("{}{path}", self.url)).call().unwrap();
        let headers = format!("{:?}", res.headers());
        (res.status().as_u16(), headers, res.body_mut().read_to_string().unwrap())
    }
    /// Uses a code and returns the access token.
    pub fn redeem(&self, code: &str, name: &str) -> String {
        let (status, v) = self.post("/v1/redeem", "", json!({"code": code, "name": name, "device": "test"}));
        assert_eq!(status, 200, "{v}");
        v["token"].as_str().unwrap().to_string()
    }
    pub fn rpc(&self, token: &str, project: &str, req: Value) -> (u16, Value) {
        self.post("/v1/rpc", token, json!({"v": 1, "project": {"id": project, "name": project}, "req": req}))
    }
}

/// A pretend coding-agent session that calls our hook exactly as the real tool does.
#[derive(Clone)]
pub struct Agent<'a> {
    pub w: &'a World,
    pub vendor: &'a str,
    pub session: &'a str,
    pub dir: PathBuf,
}

#[derive(Debug)]
pub struct Reply {
    pub code: i32,
    pub json: Value,
    pub stderr: String,
}
impl Reply {
    pub fn decision(&self) -> &str {
        self.json["hookSpecificOutput"]["permissionDecision"].as_str().unwrap_or("none")
    }
    pub fn reason(&self) -> &str {
        self.json["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap_or("")
    }
    pub fn context(&self) -> &str {
        self.json["hookSpecificOutput"]["additionalContext"].as_str().unwrap_or("")
    }
}

impl Agent<'_> {
    pub fn at(mut self, dir: &Path) -> Self {
        self.dir = dir.to_path_buf();
        self
    }
    pub fn raw(&self, input: &str) -> Reply {
        let mut child = self.w.cmd(&self.dir).args(["hook", self.vendor]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
        let out = child.wait_with_output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        let json = if text.trim().is_empty() { Value::Null } else { serde_json::from_str(&text).unwrap_or_else(|e| panic!("bad hook output {e}: {text}")) };
        Reply { code: out.status.code().unwrap_or(-1), json, stderr: String::from_utf8_lossy(&out.stderr).to_string() }
    }
    pub fn send(&self, event: &str, extra: Value) -> Reply {
        let mut v = json!({"session_id": self.session, "hook_event_name": event, "cwd": self.dir, "transcript_path": null, "permission_mode": "default", "model": if self.vendor == "claude" { "claude-opus-5-6" } else { "gpt-6.2-sol" }});
        v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        self.raw(&v.to_string())
    }
    pub fn start(&self) -> Reply {
        self.send("SessionStart", json!({"source": "startup"}))
    }
    pub fn prompt(&self, text: &str) -> Reply {
        self.send("UserPromptSubmit", json!({"prompt": text}))
    }
    /// Asks to edit a file with the tool this vendor really uses.
    pub fn edit(&self, file: &str) -> Reply {
        let (tool, input) = self.edit_call(file);
        self.send("PreToolUse", json!({"tool_name": tool, "tool_input": input, "tool_use_id": "t1"}))
    }
    fn edit_call(&self, file: &str) -> (&'static str, Value) {
        if self.vendor == "claude" {
            ("Edit", json!({"file_path": self.dir.join(file), "old_string": "a", "new_string": "b"}))
        } else {
            ("apply_patch", json!({"command": format!("*** Begin Patch\n*** Update File: {file}\n@@\n-a\n+b\n*** End Patch\n")}))
        }
    }
    pub fn edited(&self, file: &str) -> Reply {
        let (tool, input) = self.edit_call(file);
        self.send("PostToolUse", json!({"tool_name": tool, "tool_input": input, "tool_response": {}, "tool_use_id": "t1"}))
    }
    pub fn bash(&self, command: &str) -> Reply {
        self.send("PreToolUse", json!({"tool_name": "Bash", "tool_input": {"command": command}, "tool_use_id": "t2"}))
    }
    pub fn ran(&self, command: &str, ok: bool) -> Reply {
        if ok {
            self.send("PostToolUse", json!({"tool_name": "Bash", "tool_input": {"command": command}, "tool_response": {"stdout": "ok", "stderr": "", "interrupted": false}, "tool_use_id": "t2"}))
        } else {
            self.send("PostToolUseFailure", json!({"tool_name": "Bash", "tool_input": {"command": command}, "error": "Exit code 1\n1 test failed", "tool_use_id": "t2"}))
        }
    }
    pub fn stop(&self, said: &str) -> Reply {
        self.send("Stop", json!({"last_assistant_message": said, "stop_hook_active": false}))
    }
    pub fn end(&self) -> Reply {
        self.send("SessionEnd", json!({"reason": "other"}))
    }
    pub fn id(&self) -> String {
        let s = self.w.state();
        s["agents"].as_array().unwrap().iter().find(|a| a["session"] == format!("{}:{}", self.vendor, self.session)).unwrap_or_else(|| panic!("agent is not on the board: {s}"))["id"].as_str().unwrap().to_string()
    }
}

/// Sends exactly these bytes, to test what a browser or another website could send.
pub fn raw(s: &Server, head: &str, body: &str) -> String {
    let addr = s.url.trim_start_matches("http://");
    let mut c = std::net::TcpStream::connect(addr).unwrap();
    write!(c, "{}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", head.replace("{addr}", addr), body.len()).unwrap();
    let mut out = String::new();
    c.read_to_string(&mut out).unwrap();
    out
}

pub fn no_html_from_text(js: &str) {
    for bad in ["innerHTML", "outerHTML", "insertAdjacentHTML", "document.write", "eval(", "srcdoc"] {
        assert!(!js.contains(bad), "{bad}");
    }
}
