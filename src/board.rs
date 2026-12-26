//! The board: agents, claims, approvals and handoffs in one SQLite file.
use crate::api::*;
use anyhow::Result;
use crate::claims::{find_conflict, normalize, overlaps};
use crate::secrets;
use crate::types::{Claim, ClaimMode, Role, now_ms};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const MINUTE: i64 = 60_000;
/// How long to wait while another program uses the board file.
const WAIT: std::time::Duration = std::time::Duration::from_secs(5);
/// An approval is only good for a while, so an old "yes" cannot be used days later.
const APPROVAL_LIFE: i64 = 4 * 60 * MINUTE;
const MAX_TEXT: usize = 8_000;

const SCHEMA: &str = "
CREATE TABLE projects(id TEXT PRIMARY KEY, name TEXT NOT NULL, created_at INTEGER NOT NULL);
CREATE TABLE agents(
  project TEXT NOT NULL REFERENCES projects(id), id TEXT NOT NULL, session TEXT NOT NULL, vendor TEXT NOT NULL, model TEXT,
  member TEXT NOT NULL, person TEXT NOT NULL, host TEXT NOT NULL, branch TEXT NOT NULL, worktree TEXT NOT NULL,
  title TEXT NOT NULL DEFAULT '', status TEXT NOT NULL DEFAULT 'working', note TEXT NOT NULL DEFAULT '', summary TEXT NOT NULL DEFAULT '', plan TEXT NOT NULL DEFAULT '',
  tokens_in INTEGER NOT NULL DEFAULT 0, tokens_cached INTEGER NOT NULL DEFAULT 0, tokens_out INTEGER NOT NULL DEFAULT 0, cost_usd REAL,
  offered_at INTEGER, taken_by TEXT, took_from TEXT, started_at INTEGER NOT NULL, seen_at INTEGER NOT NULL, ended_at INTEGER,
  PRIMARY KEY(project, id), UNIQUE(project, session));
CREATE TABLE events(
  seq INTEGER PRIMARY KEY AUTOINCREMENT, project TEXT NOT NULL, agent TEXT, person TEXT NOT NULL, at INTEGER NOT NULL,
  kind TEXT NOT NULL, branch TEXT NOT NULL DEFAULT '', text TEXT NOT NULL DEFAULT '', data TEXT NOT NULL DEFAULT '{}');
CREATE INDEX events_by_agent ON events(project, agent, seq);
CREATE TABLE claims(
  id INTEGER PRIMARY KEY, project TEXT NOT NULL, holder TEXT NOT NULL, member TEXT NOT NULL, kind TEXT NOT NULL, pattern TEXT NOT NULL,
  mode TEXT NOT NULL, reason TEXT NOT NULL, created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL, UNIQUE(project, holder, kind, pattern));
CREATE TABLE approvals(
  id INTEGER PRIMARY KEY AUTOINCREMENT, project TEXT NOT NULL, agent TEXT NOT NULL, action TEXT NOT NULL, risk TEXT NOT NULL, why TEXT NOT NULL, detail TEXT NOT NULL,
  fingerprint TEXT NOT NULL, call_id TEXT NOT NULL, status TEXT NOT NULL, decided_by TEXT, note TEXT NOT NULL DEFAULT '',
  created_at INTEGER NOT NULL, decided_at INTEGER, used_at INTEGER);
CREATE TABLE handoffs(id INTEGER PRIMARY KEY, project TEXT NOT NULL, agent TEXT NOT NULL, person TEXT NOT NULL, at INTEGER NOT NULL, note TEXT NOT NULL, git TEXT NOT NULL, patch TEXT NOT NULL);
CREATE TABLE members(id TEXT PRIMARY KEY, name TEXT NOT NULL, role TEXT NOT NULL, created_at INTEGER NOT NULL, removed_at INTEGER);
CREATE TABLE tokens(hash TEXT PRIMARY KEY, member TEXT NOT NULL REFERENCES members(id), device TEXT NOT NULL, created_at INTEGER NOT NULL, used_at INTEGER NOT NULL);
CREATE TABLE codes(hash TEXT PRIMARY KEY, role TEXT, member TEXT, expires_at INTEGER NOT NULL);
";

/// The signed-in person.
#[derive(Debug, Clone)]
pub struct Who {
    pub member: String,
    pub name: String,
    pub role: Role,
}

pub struct Board {
    db: Mutex<Connection>,
    path: PathBuf,
}

fn busy(e: &anyhow::Error) -> bool {
    e.downcast_ref::<rusqlite::Error>().and_then(|e| e.sqlite_error_code()) == Some(rusqlite::ErrorCode::DatabaseBusy)
}

/// Adds the next step for the person when the board file itself is the problem.
fn explain(path: &Path, e: anyhow::Error) -> anyhow::Error {
    use rusqlite::ErrorCode::*;
    match e.downcast_ref::<rusqlite::Error>().and_then(|e| e.sqlite_error_code()) {
        Some(NotADatabase | DatabaseCorrupt) => anyhow::anyhow!("The board file is broken. Delete {} and run the command again. You get a new empty board. The old history is lost", path.display()),
        Some(CannotOpen | ReadOnly | PermissionDenied) => e.context(format!("The board file {} cannot be written. Check that you may change files in this folder", path.display())),
        _ => e,
    }
}

/// The agent behind a request, as stored on the board.
struct Actor {
    id: String,
    title: String,
    branch: String,
    worktree: String,
    minutes: i64,
}

impl Board {
    pub fn open(path: &Path) -> Result<Self> {
        // Several agents can make a new board file at the same moment. SQLite then says "locked" at once, without the
        // usual wait, and an agent without a board would edit freely. So wait here and try again.
        let end = std::time::Instant::now() + WAIT;
        loop {
            match Self::open_file(path) {
                Err(e) if busy(&e) && std::time::Instant::now() < end => std::thread::sleep(std::time::Duration::from_millis(20)),
                other => return other.map_err(|e| explain(path, e)),
            }
        }
    }

    fn open_file(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let db = Connection::open(path)?;
        db.busy_timeout(WAIT)?;
        db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON;")?;
        let mut board = Board { db: Mutex::new(db), path: path.into() };
        board.migrate()?;
        Ok(board)
    }

    fn migrate(&mut self) -> Result<()> {
        let db = self.db.get_mut().map_err(|_| anyhow::anyhow!("board lock"))?;
        let version = |c: &Connection| c.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0));
        if version(db)? == 0 {
            // Another process may be creating the file right now, so look again once we hold the lock.
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if version(&tx)? == 0 {
                tx.execute_batch(SCHEMA)?;
                tx.pragma_update(None, "user_version", 1)?;
            }
            tx.commit()?;
        }
        match version(db)? {
            1 => Ok(()),
            v => anyhow::bail!("this board was made by a newer version of the tool (format {v}); please update"),
        }
    }

    pub fn tx<T>(&self, f: impl FnOnce(&Transaction) -> Result<T>) -> Result<T> {
        let mut db = self.db.lock().unwrap_or_else(|e| e.into_inner());
        let run = || {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let out = f(&tx)?;
            tx.commit()?;
            Ok(out)
        };
        run().map_err(|e| explain(&self.path, e))
    }

    /// The project that a board on this computer is about: the newest one in the file.
    pub fn project(&self) -> Result<Option<String>> {
        self.tx(|tx| Ok(tx.query_row("SELECT id FROM projects ORDER BY created_at DESC, rowid DESC LIMIT 1", [], |r| r.get(0)).optional()?))
    }

    /// Runs one request. Everything happens in a single database transaction, so two agents can never both win a claim.
    pub fn handle(&self, who: &Who, env: Envelope) -> Result<Value> {
        if env.v != VERSION {
            return refuse(format!("This tool and the team server have different versions ({} and {VERSION}). Update the older one.", env.v));
        }
        if env.project.id.is_empty() || env.project.id.len() > 300 {
            return refuse("The project is missing.");
        }
        // Clean the text again here, in case an old tool did not.
        let mut raw = serde_json::to_value(&env.req)?;
        secrets::redact_json(&mut raw);
        let req: Req = serde_json::from_value(raw)?;
        let edits = !matches!(req, Req::State | Req::Agent { .. } | Req::Branch { .. } | Req::Poll { .. });
        if edits && who.role == Role::Viewer {
            return refuse(format!("Your role ({}) can look but not change anything. Ask an owner to change your role.", who.role));
        }
        self.tx(|tx| {
            let now = now_ms();
            let project = env.project.id.as_str();
            if edits {
                tx.execute("INSERT INTO projects VALUES(?1, ?2, ?3) ON CONFLICT(id) DO NOTHING", params![project, clip(&env.project.name, 200), now])?;
            }
            let actor = match &env.me {
                Some(me) => Some(touch(tx, project, who, me, &req, now)?),
                None => None,
            };
            Ctx { tx, project, who, actor, now }.run(req, &env.project)
        })
    }
}

/// Adds or refreshes the agent row, and keeps its claims alive while it is active.
fn touch(tx: &Transaction, project: &str, who: &Who, me: &Me, req: &Req, now: i64) -> Result<Actor> {
    let found = tx
        .query_row("SELECT id, member, title, branch, worktree, vendor FROM agents WHERE project=?1 AND (session=?2 OR id=?2)", params![project, me.key], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?, r.get::<_, String>(5)?))
        })
        .optional()?;
    let (id, title, branch, worktree) = match found {
        Some((_, member, ..)) if member != who.member => return refuse("That agent belongs to someone else."),
        Some((id, _, title, branch, worktree, _)) => {
            let branch = if me.branch.is_empty() { branch } else { me.branch.clone() };
            let worktree = if me.worktree.is_empty() { worktree } else { me.worktree.clone() };
            tx.execute(
                "UPDATE agents SET seen_at=?3, branch=?4, worktree=?5, model=COALESCE(?6, model), ended_at=CASE WHEN ?7 THEN ended_at ELSE NULL END WHERE project=?1 AND id=?2",
                params![project, id, now, clip(&branch, 200), clip(&worktree, 400), me.model, matches!(req, Req::End)],
            )?;
            (id, title, branch, worktree)
        }
        None if me.vendor.is_empty() => return refuse(format!("There is no agent called {} on the board. Use the id shown at the start of this session.", me.key)),
        None => {
            let hash = hex::encode(Sha256::digest(me.key.as_bytes()));
            let letter = if me.vendor == "codex" { 'x' } else { 'c' };
            let mut len = 4;
            let id = loop {
                let id = format!("{letter}-{}", &hash[..len]);
                if tx.query_row("SELECT 1 FROM agents WHERE project=?1 AND id=?2", params![project, id], |_| Ok(())).optional()?.is_none() {
                    break id;
                }
                len += 1;
            };
            tx.execute(
                "INSERT INTO agents(project, id, session, vendor, model, member, person, host, branch, worktree, started_at, seen_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?11)",
                params![project, id, clip(&me.key, 200), me.vendor, me.model, who.member, who.name, clip(&me.host, 100), clip(&me.branch, 200), clip(&me.worktree, 400), now],
            )?;
            (id, String::new(), me.branch.clone(), me.worktree.clone())
        }
    };
    let minutes = me.claim_minutes.clamp(0, 24 * 60);
    tx.execute("UPDATE claims SET expires_at=MAX(expires_at, ?3) WHERE project=?1 AND holder=?2 AND expires_at>?4", params![project, id, now + minutes * MINUTE, now])?;
    Ok(Actor { id, title, branch, worktree, minutes })
}

struct Ctx<'a> {
    tx: &'a Transaction<'a>,
    project: &'a str,
    who: &'a Who,
    actor: Option<Actor>,
    now: i64,
}

struct Held {
    claim: Claim,
    kind: String,
}

impl Ctx<'_> {
    fn me(&self) -> Result<&Actor> {
        self.actor.as_ref().ok_or_else(|| Refusal("Only an agent session can do this.".into()).into())
    }

    /// People act for themselves; agents are never allowed here.
    fn person(&self, what: &str) -> Result<()> {
        if self.actor.is_some() { refuse(format!("Only a person can {what}.")) } else { Ok(()) }
    }

    fn holder(&self) -> String {
        self.actor.as_ref().map_or_else(|| format!("person:{}", self.who.member), |a| a.id.clone())
    }

    fn log(&self, kind: &str, text: &str, data: Value) -> Result<()> {
        let (agent, branch) = self.actor.as_ref().map_or((None, ""), |a| (Some(a.id.as_str()), a.branch.as_str()));
        self.log_for(agent, branch, kind, text, data)
    }

    fn log_for(&self, agent: Option<&str>, branch: &str, kind: &str, text: &str, data: Value) -> Result<()> {
        self.tx.execute(
            "INSERT INTO events(project, agent, person, at, kind, branch, text, data) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
            params![self.project, agent, self.who.name, self.now, kind, branch, clip(text, MAX_TEXT), data.to_string()],
        )?;
        Ok(())
    }

    fn set(&self, id: &str, status: &str, note: &str) -> Result<()> {
        self.tx.execute("UPDATE agents SET status=?3, note=?4 WHERE project=?1 AND id=?2", params![self.project, id, status, clip(note, 500)])?;
        Ok(())
    }

    fn claims(&self) -> Result<Vec<Held>> {
        let mut q = self.tx.prepare_cached(
            "SELECT c.holder, c.kind, c.pattern, c.mode, c.reason, c.expires_at, a.vendor, a.person, a.title, m.name FROM claims c
             LEFT JOIN agents a ON a.project=c.project AND a.id=c.holder LEFT JOIN members m ON m.id=c.member WHERE c.project=?1 AND c.expires_at>?2 ORDER BY c.id",
        )?;
        let rows = q.query_map(params![self.project, self.now], |r| {
            let holder: String = r.get(0)?;
            let vendor: Option<String> = r.get(6)?;
            let person: Option<String> = r.get(7)?;
            let title: Option<String> = r.get(8)?;
            let label = match vendor {
                Some(v) => format!("{holder} ({}, run by {}){}", vendor_name(&v), person.unwrap_or_default(), title.filter(|t| !t.is_empty()).map(|t| format!(" working on \"{t}\"")).unwrap_or_default()),
                None => r.get::<_, Option<String>>(9)?.unwrap_or_else(|| "a teammate".into()),
            };
            Ok(Held {
                kind: r.get(1)?,
                claim: Claim { holder, holder_label: label, pattern: r.get(2)?, mode: ClaimMode::parse(&r.get::<_, String>(3)?).unwrap_or_default(), reason: r.get(4)?, expires_at: r.get(5)? },
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    fn conflict(&self, held: &[Held], holder: &str, kind: &str, wanted: &str, mode: ClaimMode) -> Option<Conflict> {
        let c = if kind == "file" {
            find_conflict(held.iter().filter(|h| h.kind == "file").map(|h| &h.claim), holder, wanted, mode, self.now)
        } else {
            held.iter().find(|h| h.kind == "task" && h.claim.holder != holder && task_key(&h.claim.pattern) == task_key(wanted)).map(|h| &h.claim)
        }?;
        Some(Conflict { wanted: wanted.into(), pattern: c.pattern.clone(), kind: kind.into(), holder: c.holder.clone(), label: c.holder_label.clone(), person: String::new(), reason: c.reason.clone(), expires_at: c.expires_at })
    }

    fn agent_row(&self, id: &str) -> Result<Value> {
        let sql = format!("SELECT {AGENT_COLUMNS} FROM agents WHERE project=?1 AND id=?2");
        match self.tx.query_row(&sql, params![self.project, id], agent_json).optional()? {
            Some(v) => Ok(v),
            None => refuse(format!("There is no agent called {id} on this project's board. Run `status` to see the ids.")),
        }
    }

    fn run(&self, req: Req, project: &ProjectRef) -> Result<Value> {
        match req {
            Req::Start => {
                let me = self.me()?;
                self.set(&me.id, "working", "")?;
                self.log("start", "", json!({}))?;
                Ok(json!({"id": me.id, "briefing": self.briefing(&me.id)?}))
            }
            Req::Prompt { text, paths } => self.prompt(&text, &paths),
            Req::Claim { files, tasks, mode, reason, minutes } => self.claim(&files, &tasks, mode, &reason, minutes),
            Req::Release { what, agent, force } => self.release(&what, agent.as_deref(), force),
            Req::Ask { action, risk, why, detail, fingerprint, here, call_id } => {
                let me = self.me()?;
                let mut detail = visible(&detail.replace("\r\n", "\n"));
                let hidden = detail.chars().count().saturating_sub(MAX_TEXT);
                if hidden > 0 {
                    detail = format!("{}\n[{hidden} more characters are not shown. Look at the command in the agent's own window before you approve it.]", clip(&detail, MAX_TEXT));
                }
                let old = self
                    .tx
                    .query_row(
                        "SELECT id, status, note, used_at, COALESCE(decided_at, created_at), COALESCE(decided_by, '') FROM approvals WHERE project=?1 AND agent=?2 AND fingerprint=?3 AND status IN ('pending','approved','rejected') ORDER BY id DESC LIMIT 1",
                        params![self.project, me.id, fingerprint],
                        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, Option<i64>>(3)?, r.get::<_, i64>(4)?, r.get::<_, String>(5)?)),
                    )
                    .optional()?;
                if let Some((id, status, note, used, at, by)) = old {
                    let fresh = |life: i64| at + life > self.now;
                    match status.as_str() {
                        "approved" if used.is_none() && fresh(APPROVAL_LIFE) => {
                            self.tx.execute("UPDATE approvals SET used_at=?2 WHERE id=?1", params![id, self.now])?;
                            self.set(&me.id, "working", "")?;
                            return Ok(json!({"id": id, "status": "approved", "by": by}));
                        }
                        "rejected" if fresh(10 * MINUTE) => return Ok(json!({"id": id, "status": "rejected", "note": note, "by": by})),
                        "pending" if fresh(APPROVAL_LIFE) => return Ok(json!({"id": id, "status": "pending"})),
                        _ => {}
                    }
                }
                self.tx.execute(
                    "INSERT INTO approvals(project, agent, action, risk, why, detail, fingerprint, call_id, status, created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                    params![self.project, me.id, action.as_str(), risk.as_str(), why, detail, fingerprint, call_id, if here { "asked_here" } else { "pending" }, self.now],
                )?;
                let id = self.tx.last_insert_rowid();
                self.set(&me.id, "needs_approval", &detail)?;
                self.log("approval_asked", &detail, json!({"approval": id, "action": action, "risk": risk}))?;
                Ok(json!({"id": id, "status": if here { "asked_here" } else { "pending" }}))
            }
            Req::Poll { id } => {
                let row = self.tx.query_row("SELECT status, note, COALESCE(decided_by, '') FROM approvals WHERE project=?1 AND id=?2", params![self.project, id], |r| {
                    Ok(json!({"id": id, "status": r.get::<_, String>(0)?, "note": r.get::<_, String>(1)?, "by": r.get::<_, String>(2)?}))
                });
                row.optional()?.map_or_else(|| refuse(format!("There is no request number {id}.")), Ok)
            }
            Req::JustApproved { fingerprint } => {
                let me = self.me()?;
                let yes = self
                    .tx
                    .query_row("SELECT 1 FROM approvals WHERE project=?1 AND agent=?2 AND fingerprint=?3 AND status='approved' AND used_at>?4", params![self.project, me.id, fingerprint, self.now - 2 * MINUTE], |_| Ok(()))
                    .optional()?
                    .is_some();
                Ok(json!({"approved": yes}))
            }
            Req::Decide { id, approve, note } => {
                self.person("approve or reject a request")?;
                let (status, agent, detail, at) = match self
                    .tx
                    .query_row("SELECT status, agent, detail, created_at FROM approvals WHERE project=?1 AND id=?2", params![self.project, id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, i64>(3)?)))
                    .optional()?
                {
                    Some(row) => row,
                    None => return refuse(format!("There is no request number {id}.")),
                };
                if status != "pending" {
                    return refuse(format!("Request {id} is not waiting any more ({}).", status.replace('_', " ")));
                }
                if at + APPROVAL_LIFE < self.now {
                    self.tx.execute("UPDATE approvals SET status='expired' WHERE id=?1", [id])?;
                    return Ok(json!({"id": id, "status": "expired"}));
                }
                let status = if approve { "approved" } else { "rejected" };
                self.tx.execute("UPDATE approvals SET status=?2, decided_by=?3, note=?4, decided_at=?5 WHERE id=?1", params![id, status, self.who.name, clip(&note, 1000), self.now])?;
                let branch: String = self.tx.query_row("SELECT branch FROM agents WHERE project=?1 AND id=?2", params![self.project, agent], |r| r.get(0)).optional()?.unwrap_or_default();
                self.log_for(Some(&agent), &branch, status, &detail, json!({"approval": id, "note": note}))?;
                Ok(json!({"id": id, "status": status}))
            }
            Req::Did { paths, command, ok, test, output, call_id } => {
                let me = self.me()?;
                self.tx.execute(
                    "UPDATE approvals SET status='approved', decided_by=?4, decided_at=?5, used_at=?5, note='answered in the coding tool' WHERE project=?1 AND agent=?2 AND call_id=?3 AND status='asked_here'",
                    params![self.project, me.id, call_id, self.who.name, self.now],
                )?;
                self.set(&me.id, "working", "")?;
                match &command {
                    Some(c) => self.log(if test { "test" } else { "command" }, c, json!({"ok": ok, "output": clip(&output, 2000), "paths": paths, "call_id": call_id}))?,
                    None if ok != Some(false) && !paths.is_empty() => self.log("edit", &paths.join(", "), json!({"paths": paths}))?,
                    None => {}
                }
                Ok(json!({}))
            }
            Req::Waiting { note } => {
                self.set(&self.me()?.id, "needs_approval", &note)?;
                Ok(json!({}))
            }
            Req::TurnEnd { summary, usage, git, results } => {
                let me = self.me()?;
                for (call, ok) in results.iter().take(500) {
                    self.tx.execute(
                        "UPDATE events SET data=json_set(data, '$.ok', json(?4)) WHERE project=?1 AND agent=?2 AND kind IN ('test','command') AND json_extract(data, '$.call_id')=?3 AND json_extract(data, '$.ok') IS NULL",
                        params![self.project, me.id, call, ok.to_string()],
                    )?;
                }
                self.tx.execute("UPDATE approvals SET status='not_run' WHERE project=?1 AND agent=?2 AND status='asked_here'", params![self.project, me.id])?;
                self.tx.execute("UPDATE agents SET status='waiting', note='', summary=CASE WHEN ?3='' THEN summary ELSE ?3 END WHERE project=?1 AND id=?2 AND taken_by IS NULL", params![self.project, me.id, clip(&summary, MAX_TEXT)])?;
                if let Some(u) = usage {
                    self.tx.execute("UPDATE agents SET tokens_in=?3, tokens_cached=?4, tokens_out=?5, cost_usd=?6 WHERE project=?1 AND id=?2", params![self.project, me.id, u.tokens_in as i64, u.tokens_cached as i64, u.tokens_out as i64, u.cost_usd])?;
                }
                self.log("turn", &summary, json!({"head": git.head, "changed": git.changed}))?;
                // A script can change files without telling us. Files changed here but claimed in another checkout will clash later.
                let mut warnings = Vec::new();
                for h in self.claims()?.iter().filter(|h| h.kind == "file" && h.claim.holder != me.id && h.claim.mode != ClaimMode::Read) {
                    let elsewhere = self.tx.query_row("SELECT worktree FROM agents WHERE project=?1 AND id=?2", params![self.project, h.claim.holder], |r| r.get::<_, String>(0)).optional()?.is_none_or(|w| w != me.worktree);
                    if let Some(f) = git.changed.iter().find(|f| elsewhere && overlaps(&h.claim.pattern, f)) {
                        warnings.push(format!("{f} was changed here, but it is claimed by {}. This will probably clash when the branches are merged.", h.claim.holder_label));
                    }
                }
                Ok(json!({"warnings": warnings}))
            }
            Req::Blocked { reason } => {
                let me = self.me()?;
                self.set(&me.id, "blocked", &reason)?;
                self.log("blocked", &reason, json!({}))?;
                Ok(json!({}))
            }
            Req::End => {
                let me = self.me()?;
                self.tx.execute("UPDATE agents SET status='done', note='', ended_at=?3 WHERE project=?1 AND id=?2 AND status<>'handed_over'", params![self.project, me.id, self.now])?;
                self.tx.execute("DELETE FROM claims WHERE project=?1 AND holder=?2", params![self.project, me.id])?;
                self.tx.execute("UPDATE approvals SET status='cancelled' WHERE project=?1 AND agent=?2 AND status IN ('pending','asked_here')", params![self.project, me.id])?;
                self.log("end", "", json!({}))?;
                Ok(json!({}))
            }
            Req::Update { note, plan } => {
                let me = self.me()?;
                if let Some(n) = &note {
                    self.tx.execute("UPDATE agents SET note=?3 WHERE project=?1 AND id=?2", params![self.project, me.id, clip(n, 500)])?;
                    self.log("note", n, json!({}))?;
                }
                if let Some(p) = &plan {
                    self.tx.execute("UPDATE agents SET plan=?3 WHERE project=?1 AND id=?2", params![self.project, me.id, clip(p, MAX_TEXT)])?;
                    self.log("plan", p, json!({}))?;
                }
                Ok(json!({"id": me.id}))
            }
            Req::Handoff { agent, note, git, patch } => {
                let id = if agent.is_empty() { self.me()?.id.clone() } else { agent };
                if self.actor.as_ref().is_some_and(|a| a.id != id) {
                    return refuse("An agent can only hand off its own work.");
                }
                self.agent_row(&id)?;
                // A person asking for the packet must not wipe out the note or the code the agent left earlier.
                let last = self.tx.query_row("SELECT note, git, patch FROM handoffs WHERE project=?1 AND agent=?2 ORDER BY id DESC LIMIT 1", params![self.project, id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))).optional()?;
                let empty = note.summary.is_empty() && note.next_steps.is_empty() && note.open_questions.is_empty();
                let (note, git, patch) = match last {
                    Some((n, g, p)) => (if empty { n } else { serde_json::to_string(&note)? }, if git.head.is_empty() { g } else { serde_json::to_string(&git)? }, if git.head.is_empty() { p } else { patch }),
                    None => (serde_json::to_string(&note)?, serde_json::to_string(&git)?, patch),
                };
                self.tx.execute("INSERT INTO handoffs(project, agent, person, at, note, git, patch) VALUES(?1,?2,?3,?4,?5,?6,?7)", params![self.project, id, self.who.name, self.now, note, git, patch])?;
                self.tx.execute("UPDATE agents SET offered_at=?3 WHERE project=?1 AND id=?2", params![self.project, id, self.now])?;
                self.log_for(Some(&id), "", "handoff", "", json!({}))?;
                self.detail(&id)
            }
            Req::Takeover { from } => self.takeover(&from),
            Req::State => self.state(project),
            Req::Agent { id } => self.detail(&id),
            Req::Branch { branch, since } => {
                let ids: Vec<String> = self
                    .tx
                    .prepare("SELECT DISTINCT agent FROM events WHERE project=?1 AND branch=?2 AND at>=?3 AND agent IS NOT NULL AND kind NOT IN ('start','end') ORDER BY agent")?
                    .query_map(params![self.project, branch, since], |r| r.get(0))?
                    .collect::<Result<_, _>>()?;
                let agents = ids.iter().map(|id| self.on_branch(id, &branch, since)).collect::<Result<Vec<_>>>()?;
                Ok(json!({"agents": agents}))
            }
        }
    }

    fn briefing(&self, me: &str) -> Result<String> {
        let mut out = String::new();
        let mut q = self.tx.prepare("SELECT id, vendor, person, branch, title, status FROM agents WHERE project=?1 AND id<>?2 AND ended_at IS NULL AND taken_by IS NULL AND seen_at>?3 ORDER BY seen_at DESC LIMIT 12")?;
        let rows = q.query_map(params![self.project, me, self.now - 12 * 60 * MINUTE], |r| {
            Ok(format!("- {} ({}, run by {}, branch {}): {} [{}]\n", r.get::<_, String>(0)?, vendor_name(&r.get::<_, String>(1)?), r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?, r.get::<_, String>(5)?.replace('_', " ")))
        })?;
        for r in rows {
            out.push_str(&r?);
        }
        let held = self.claims()?;
        let others: Vec<_> = held.iter().filter(|h| h.claim.holder != me).collect();
        if !others.is_empty() {
            out.push_str("Claimed by others:\n");
            for h in others.iter().take(30) {
                out.push_str(&format!("- {} {} by {}\n", h.kind, h.claim.pattern, h.claim.holder_label));
            }
        }
        Ok(out)
    }

    fn prompt(&self, text: &str, paths: &[String]) -> Result<Value> {
        let me = self.me()?;
        let has_title = !me.title.is_empty();
        let title = title_of(text);
        if !has_title {
            self.tx.execute("UPDATE agents SET title=?3 WHERE project=?1 AND id=?2", params![self.project, me.id, title])?;
        }
        self.set(&me.id, "working", "")?;
        self.log("prompt", text, json!({}))?;
        let held = self.claims()?;
        let lower = text.to_lowercase();
        let mut warnings = Vec::new();
        for h in held.iter().filter(|h| h.claim.holder != me.id) {
            let hit = if h.kind == "task" { mentions(&lower, &task_key(&h.claim.pattern)) } else { h.claim.mode != ClaimMode::Read && paths.iter().any(|p| overlaps(&h.claim.pattern, p) || h.claim.pattern.to_lowercase().ends_with(&format!("/{}", p.to_lowercase()))) };
            if hit {
                warnings.push(format!("{} {} is claimed by {}.", if h.kind == "task" { "Task" } else { "File" }, h.claim.pattern, h.claim.holder_label));
            }
        }
        if !has_title {
            let mut q = self.tx.prepare("SELECT id, vendor, person, title FROM agents WHERE project=?1 AND id<>?2 AND ended_at IS NULL AND taken_by IS NULL AND title<>'' AND seen_at>?3")?;
            let rows = q.query_map(params![self.project, me.id, self.now - 12 * 60 * MINUTE], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?)))?;
            for r in rows {
                let (id, vendor, person, other) = r?;
                if similar(&title, &other) >= 0.6 {
                    warnings.push(format!("{id} ({}, run by {person}) is already on a similar task: \"{other}\".", vendor_name(&vendor)));
                }
            }
        }
        if !warnings.is_empty() {
            self.log("overlap", &warnings.join(" "), json!({}))?;
        }
        Ok(json!({"id": me.id, "warnings": warnings}))
    }

    fn claim(&self, files: &[String], tasks: &[String], mode: ClaimMode, reason: &str, minutes: Option<i64>) -> Result<Value> {
        let holder = self.holder();
        let minutes = minutes.or(self.actor.as_ref().map(|a| a.minutes)).unwrap_or(8 * 60).clamp(0, 24 * 60);
        let mut wanted = Vec::new();
        for f in files.iter().take(200) {
            wanted.push(("file", normalize(f).map_err(|e| Refusal(e.to_string()))?));
        }
        for t in tasks.iter().take(20).filter(|t| !t.trim().is_empty()) {
            wanted.push(("task", clip(t.trim(), 200)));
        }
        if wanted.is_empty() {
            return refuse("Say which files or which task to claim.");
        }
        let held = self.claims()?;
        // All or nothing: holding half of what you need while waiting for the rest is how two agents get stuck on each other.
        let conflicts: Vec<Conflict> = wanted.iter().filter_map(|(kind, w)| self.conflict(&held, &holder, kind, w, mode)).collect();
        if !conflicts.is_empty() {
            for c in &conflicts {
                self.log("collision", &format!("{} is held by {}", c.wanted, c.label), json!({"wanted": c.wanted, "holder": c.holder}))?;
            }
            return Ok(json!({"granted": [], "conflicts": conflicts}));
        }
        for (kind, w) in &wanted {
            let new = self.tx.execute(
                "INSERT INTO claims(project, holder, member, kind, pattern, mode, reason, created_at, expires_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)
                 ON CONFLICT(project, holder, kind, pattern) DO UPDATE SET expires_at=MAX(expires_at, excluded.expires_at), mode=CASE WHEN mode='exclusive' THEN mode ELSE excluded.mode END WHERE claims.expires_at>?8",
                params![self.project, holder, self.who.member, kind, w, mode.as_str(), clip(reason, 300), self.now, self.now + minutes * MINUTE],
            )?;
            if new == 0 {
                // The row was there but had run out: take it afresh.
                self.tx.execute("UPDATE claims SET created_at=?5, expires_at=?6, mode=?7, reason=?8 WHERE project=?1 AND holder=?2 AND kind=?3 AND pattern=?4", params![self.project, holder, kind, w, self.now, self.now + minutes * MINUTE, mode.as_str(), clip(reason, 300)])?;
            }
            if !held.iter().any(|h| h.claim.holder == holder && h.claim.pattern == *w && h.kind == *kind) {
                self.log("claim", w, json!({"kind": kind, "mode": mode}))?;
            }
        }
        Ok(json!({"granted": wanted.iter().map(|w| &w.1).collect::<Vec<_>>(), "conflicts": []}))
    }

    fn release(&self, what: &[String], agent: Option<&str>, force: bool) -> Result<Value> {
        let own = self.holder();
        let mut released = Vec::new();
        let names: Vec<String> = what.iter().map(|w| normalize(w).unwrap_or_else(|_| w.clone())).collect();
        for h in self.claims()? {
            let c = &h.claim;
            let named = what.is_empty() || names.iter().any(|n| n.eq_ignore_ascii_case(&c.pattern) || n.trim_end_matches("/**").eq_ignore_ascii_case(c.pattern.trim_end_matches("/**"))) || what.iter().any(|w| task_key(w) == task_key(&c.pattern));
            let target = match agent {
                Some(a) => c.holder == a,
                None => c.holder == own || (force && !what.is_empty()),
            };
            if !named || !target {
                continue;
            }
            if c.holder != own {
                self.person("release someone else's claim")?;
                let member: String = self.tx.query_row("SELECT member FROM claims WHERE project=?1 AND holder=?2 AND kind=?3 AND pattern=?4", params![self.project, c.holder, h.kind, c.pattern], |r| r.get(0))?;
                if member != self.who.member && self.who.role != Role::Owner {
                    return refuse(format!("{} belongs to {}. Only that person or a workspace owner can release it.", c.pattern, c.holder_label));
                }
            }
            self.tx.execute("DELETE FROM claims WHERE project=?1 AND holder=?2 AND kind=?3 AND pattern=?4", params![self.project, c.holder, h.kind, c.pattern])?;
            self.log("release", &c.pattern, json!({"holder": c.holder, "by_other": c.holder != own}))?;
            released.push(c.pattern.clone());
        }
        Ok(json!({"released": released}))
    }

    fn takeover(&self, from: &str) -> Result<Value> {
        let me = self.me()?;
        let old = self.agent_row(from)?;
        if from == me.id {
            return refuse("You already have this work.");
        }
        if let Some(by) = old["taken_by"].as_str() {
            return refuse(format!("{from} was already taken over by {by}."));
        }
        if old["offered_at"].is_null() {
            return refuse(format!("Nobody has offered the work of {from} yet. Ask the person to run `handoff {from}` first, or press Hand off on the dashboard."));
        }
        // Move the claims. Where the new agent already holds the same one, just drop the old copy.
        self.tx.execute("DELETE FROM claims WHERE project=?1 AND holder=?2 AND EXISTS(SELECT 1 FROM claims n WHERE n.project=claims.project AND n.holder=?3 AND n.kind=claims.kind AND n.pattern=claims.pattern)", params![self.project, from, me.id])?;
        self.tx.execute("UPDATE claims SET holder=?3, member=?4, expires_at=?5 WHERE project=?1 AND holder=?2", params![self.project, from, me.id, self.who.member, self.now + me.minutes * MINUTE])?;
        self.tx.execute("UPDATE agents SET status='handed_over', note=?3, taken_by=?4 WHERE project=?1 AND id=?2", params![self.project, from, format!("taken over by {}", me.id), me.id])?;
        self.tx.execute(
            "UPDATE agents SET took_from=?3, title=CASE WHEN ?4='' THEN title ELSE ?4 END, plan=CASE WHEN plan='' THEN ?5 ELSE plan END WHERE project=?1 AND id=?2",
            params![self.project, me.id, from, text(&old, "title"), text(&old, "plan")],
        )?;
        self.log("takeover", from, json!({"from": from}))?;
        self.detail(from)
    }

    fn detail(&self, id: &str) -> Result<Value> {
        let agent = self.agent_row(id)?;
        let events = self.events("agent=?2 ORDER BY seq DESC LIMIT 1000", id)?;
        let approvals = self.approvals("agent=?2", id)?;
        let handoff = self
            .tx
            .query_row("SELECT person, at, note, git, patch FROM handoffs WHERE project=?1 AND agent=?2 ORDER BY id DESC LIMIT 1", params![self.project, id], |r| {
                Ok(json!({"person": r.get::<_, String>(0)?, "at": r.get::<_, i64>(1)?, "note": parse(&r.get::<_, String>(2)?), "git": parse(&r.get::<_, String>(3)?), "patch": r.get::<_, String>(4)?}))
            })
            .optional()?;
        let claims: Vec<Value> = self.claims()?.iter().filter(|h| h.claim.holder == id).map(claim_json).collect();
        Ok(json!({"agent": agent, "events": events, "approvals": approvals, "handoff": handoff, "claims": claims}))
    }

    /// What an agent did on one branch. Its work on other branches may be private, so it is left out.
    fn on_branch(&self, id: &str, branch: &str, since: i64) -> Result<Value> {
        let mut d = self.detail(id)?;
        let mut kept = Vec::new();
        // An instruction and a plan also count when the same turn then moved to this branch, for example by making it.
        let mut turn_here = false;
        for e in self.events("agent=?2 ORDER BY seq DESC LIMIT 5000", id)?.into_iter().rev() {
            let kind = text(&e, "kind");
            if kind == "turn" {
                turn_here = false;
            }
            let here = text(&e, "branch") == branch && e["at"].as_i64() >= Some(since) && !matches!(kind, "start" | "end");
            turn_here |= here;
            let keep = here || (turn_here && matches!(kind, "prompt" | "plan"));
            if kind == "prompt" {
                turn_here = false;
            }
            if keep {
                kept.push(e);
            }
        }
        kept.reverse();
        let last = |kind: &str| kept.iter().rev().filter(|e| e["kind"] == kind).map(|e| text(e, "text")).find(|t| !t.is_empty()).unwrap_or("").to_string();
        d["agent"]["plan"] = json!(last("plan"));
        d["agent"]["summary"] = json!(last("turn"));
        let asked: Vec<&Value> = kept.iter().filter(|e| e["kind"] == "approval_asked").map(|e| &e["data"]["approval"]).collect();
        if let Some(all) = d["approvals"].as_array_mut() {
            all.retain(|p| asked.contains(&&p["id"]));
        }
        d["handoff"] = Value::Null;
        d["events"] = json!(kept);
        Ok(d)
    }

    /// Oldest first.
    fn events(&self, filter: &str, arg: &str) -> Result<Vec<Value>> {
        let mut q = self.tx.prepare(&format!("SELECT seq, agent, person, at, kind, branch, text, data FROM events WHERE project=?1 AND {filter}"))?;
        let mut rows: Vec<Value> = q
            .query_map(params![self.project, arg], |r| {
                Ok(json!({"seq": r.get::<_, i64>(0)?, "agent": r.get::<_, Option<String>>(1)?, "person": r.get::<_, String>(2)?, "at": r.get::<_, i64>(3)?, "kind": r.get::<_, String>(4)?, "branch": r.get::<_, String>(5)?, "text": r.get::<_, String>(6)?, "data": parse(&r.get::<_, String>(7)?)}))
            })?
            .collect::<Result<_, _>>()?;
        rows.reverse();
        Ok(rows)
    }

    fn approvals(&self, filter: &str, arg: &str) -> Result<Vec<Value>> {
        let mut q = self.tx.prepare(&format!("SELECT id, agent, action, risk, why, detail, status, decided_by, note, created_at, decided_at FROM approvals WHERE project=?1 AND {filter} ORDER BY id"))?;
        let rows = q.query_map(params![self.project, arg], |r| {
            Ok(json!({"id": r.get::<_, i64>(0)?, "agent": r.get::<_, String>(1)?, "action": r.get::<_, String>(2)?, "risk": r.get::<_, String>(3)?, "why": r.get::<_, String>(4)?, "detail": r.get::<_, String>(5)?, "status": r.get::<_, String>(6)?,
                "decided_by": r.get::<_, Option<String>>(7)?, "note": r.get::<_, String>(8)?, "created_at": r.get::<_, i64>(9)?, "decided_at": r.get::<_, Option<i64>>(10)?}))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    fn state(&self, project: &ProjectRef) -> Result<Value> {
        let day = self.now - 24 * 60 * MINUTE;
        let mut q = self.tx.prepare(&format!("SELECT {AGENT_COLUMNS} FROM agents WHERE project=?1 AND seen_at>?2 ORDER BY ended_at IS NOT NULL, seen_at DESC LIMIT 200"))?;
        let agents: Vec<Value> = q.query_map(params![self.project, day], agent_json)?.collect::<Result<_, _>>()?;
        let claims: Vec<Value> = self.claims()?.iter().map(claim_json).collect();
        let approvals = self.approvals("status='pending' AND created_at>?2", &(self.now - APPROVAL_LIFE).to_string())?;
        let events = self.events("kind<>?2 ORDER BY seq DESC LIMIT 60", "")?;
        let stopped: i64 = self.tx.query_row("SELECT COUNT(*) FROM events WHERE project=?1 AND kind='collision' AND at>?2", params![self.project, day], |r| r.get(0))?;
        Ok(json!({"now": self.now, "project": project, "you": {"name": self.who.name, "role": self.who.role}, "agents": agents, "claims": claims, "approvals": approvals, "events": events, "collisions_stopped": stopped}))
    }
}

const AGENT_COLUMNS: &str = "id, session, vendor, model, person, host, branch, title, status, note, summary, plan, tokens_in, tokens_cached, tokens_out, cost_usd, offered_at, taken_by, took_from, started_at, seen_at, ended_at, worktree";

fn agent_json(r: &Row) -> rusqlite::Result<Value> {
    let worktree: String = r.get(22)?;
    Ok(json!({
        "id": r.get::<_, String>(0)?, "session": r.get::<_, String>(1)?, "vendor": r.get::<_, String>(2)?, "model": r.get::<_, Option<String>>(3)?, "person": r.get::<_, String>(4)?,
        "host": r.get::<_, String>(5)?, "branch": r.get::<_, String>(6)?, "title": r.get::<_, String>(7)?, "status": r.get::<_, String>(8)?, "note": r.get::<_, String>(9)?,
        "summary": r.get::<_, String>(10)?, "plan": r.get::<_, String>(11)?, "tokens_in": r.get::<_, i64>(12)?, "tokens_cached": r.get::<_, i64>(13)?, "tokens_out": r.get::<_, i64>(14)?,
        "cost_usd": r.get::<_, Option<f64>>(15)?, "offered_at": r.get::<_, Option<i64>>(16)?, "taken_by": r.get::<_, Option<String>>(17)?, "took_from": r.get::<_, Option<String>>(18)?,
        "started_at": r.get::<_, i64>(19)?, "seen_at": r.get::<_, i64>(20)?, "ended_at": r.get::<_, Option<i64>>(21)?, "worktree": worktree,
    }))
}

fn claim_json(h: &Held) -> Value {
    let c = &h.claim;
    json!({"holder": c.holder, "label": c.holder_label, "kind": h.kind, "pattern": c.pattern, "mode": c.mode, "reason": c.reason, "expires_at": c.expires_at})
}

fn parse(s: &str) -> Value {
    serde_json::from_str(s).unwrap_or(Value::Null)
}

pub fn vendor_name(vendor: &str) -> &str {
    match vendor {
        "claude" => "Claude Code",
        "codex" => "Codex",
        other => other,
    }
}

/// Shows characters that could hide or reorder text, such as terminal codes, so people see what is really there.
pub fn visible(s: &str) -> String {
    escape(s, |c| matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}'))
}

/// Shows terminal codes only. For a packet, whose text was made visible before and whose patch must stay as it is.
pub fn no_codes(s: &str) -> String {
    escape(s, |_| false)
}

fn escape(s: &str, also: impl Fn(char) -> bool) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s.chars().peekable();
    while let Some(c) = rest.next() {
        let line_end = c == '\n' || (c == '\r' && rest.peek() == Some(&'\n'));
        if (c.is_control() && c != '\t' && !line_end) || also(c) { out.extend(c.escape_unicode()) } else { out.push(c) }
    }
    out
}

pub fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max { s.to_string() } else { s.chars().take(max.saturating_sub(1)).chain(['…']).collect() }
}

fn title_of(prompt: &str) -> String {
    clip(prompt.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or(""), 120)
}

/// `Fix SHOP-12: cart` and `shop-12` are the same task.
fn task_key(name: &str) -> String {
    static ISSUE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"(?i)\b[a-z][a-z0-9]+-\d+\b|#\d+\b").expect("valid pattern"));
    ISSUE.find(name).map(|m| m.as_str()).unwrap_or(name).trim().to_lowercase()
}

/// Whole-word search, so task `SHOP-1` is not found in `SHOP-12`.
fn mentions(text: &str, key: &str) -> bool {
    !key.is_empty() && text.match_indices(key).any(|(i, _)| !text[..i].ends_with(|c: char| c.is_alphanumeric()) && !text[i + key.len()..].starts_with(|c: char| c.is_alphanumeric()))
}

/// Share of meaningful words two task titles have in common, 0 to 1.
fn similar(a: &str, b: &str) -> f64 {
    const FILLER: &[&str] = &["the", "a", "an", "in", "on", "of", "to", "for", "and", "please", "with", "is", "it", "this", "that", "can", "you", "we", "my", "our"];
    let words = |s: &str| -> std::collections::BTreeSet<String> { s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty() && !FILLER.contains(w)).map(String::from).collect() };
    let (a, b) = (words(a), words(b));
    if a.len() < 2 || b.len() < 2 {
        return 0.0;
    }
    a.intersection(&b).count() as f64 / a.union(&b).count() as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Without the second try, one of eight was refused in every round.
    #[test]
    fn a04_many_programs_can_make_a_new_board_at_the_same_moment() {
        let dir = tempfile::tempdir().unwrap();
        for round in 0..10 {
            let path = dir.path().join(format!("{round}/board.db"));
            let gate = std::sync::Barrier::new(8);
            std::thread::scope(|s| {
                for _ in 0..8 {
                    s.spawn(|| {
                        gate.wait();
                        Board::open(&path).unwrap().project().unwrap();
                    });
                }
            });
        }
    }

    #[test]
    fn task_names() {
        assert_eq!(task_key("Fix SHOP-12: cart"), "shop-12");
        assert!(mentions("do shop-12 now", "shop-12"));
        assert!(!mentions("do shop-123 now", "shop-12"));
        assert!(similar("Fix the rounding error in the cart total", "fix rounding error in cart total") > 0.9);
        assert!(similar("Fix login", "Write docs") < 0.1);
    }
}
