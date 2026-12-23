//! Messages between the command line, the hooks and the board. The same messages work on a local file and on a team server.
use crate::types::{ApprovalAction, ClaimMode, Risk};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Version of these messages. A server and a tool with different versions refuse to talk instead of guessing.
pub const VERSION: u32 = 1;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProjectRef {
    pub id: String,
    pub name: String,
}

/// The agent session a message comes from. Absent when a person is acting.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Me {
    /// `claude:<session id>` or a board id such as `c-7f3a`.
    pub key: String,
    pub vendor: String,
    pub model: Option<String>,
    pub host: String,
    pub branch: String,
    pub worktree: String,
    pub claim_minutes: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Usage {
    pub tokens_in: u64,
    pub tokens_cached: u64,
    pub tokens_out: u64,
    pub cost_usd: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GitState {
    pub branch: String,
    pub head: String,
    pub changed: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct HandoffNote {
    pub summary: String,
    pub next_steps: String,
    pub open_questions: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Req {
    Start,
    Prompt {
        text: String,
        paths: Vec<String>,
    },
    Claim {
        #[serde(default)]
        files: Vec<String>,
        #[serde(default)]
        tasks: Vec<String>,
        #[serde(default)]
        mode: ClaimMode,
        #[serde(default)]
        reason: String,
        #[serde(default)]
        minutes: Option<i64>,
    },
    Release {
        /// Empty means everything the caller holds.
        what: Vec<String>,
        #[serde(default)]
        agent: Option<String>,
        #[serde(default)]
        force: bool,
    },
    Ask {
        action: ApprovalAction,
        risk: Risk,
        why: String,
        detail: String,
        fingerprint: String,
        /// The coding tool shows its own question, so the board only records it.
        here: bool,
        call_id: String,
    },
    Poll {
        id: i64,
    },
    /// Was this exact action approved in the last two minutes?
    JustApproved {
        fingerprint: String,
    },
    Decide {
        id: i64,
        approve: bool,
        #[serde(default)]
        note: String,
    },
    Did {
        paths: Vec<String>,
        command: Option<String>,
        /// `None` when the coding tool did not say how it ended.
        ok: Option<bool>,
        test: bool,
        output: String,
        call_id: String,
    },
    Waiting {
        note: String,
    },
    TurnEnd {
        summary: String,
        usage: Option<Usage>,
        git: GitState,
        /// Results that were only known later: (call id, did it work).
        #[serde(default)]
        results: Vec<(String, bool)>,
    },
    Blocked {
        reason: String,
    },
    End,
    Update {
        note: Option<String>,
        plan: Option<String>,
    },
    Handoff {
        /// Whose work. Empty means the caller's own.
        #[serde(default)]
        agent: String,
        note: HandoffNote,
        git: GitState,
        patch: String,
    },
    Takeover {
        from: String,
    },
    State,
    Agent {
        id: String,
    },
    Branch {
        branch: String,
        since: i64,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Envelope {
    pub v: u32,
    pub project: ProjectRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub me: Option<Me>,
    pub req: Req,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Conflict {
    pub wanted: String,
    pub pattern: String,
    pub kind: String,
    pub holder: String,
    pub label: String,
    pub person: String,
    pub reason: String,
    pub expires_at: i64,
}

/// A problem to show to the person or agent, as opposed to a bug or a broken disk.
#[derive(Debug)]
pub struct Refusal(pub String);
impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Refusal {}

pub fn refuse<T>(message: impl Into<String>) -> anyhow::Result<T> {
    Err(Refusal(message.into()).into())
}

/// Reads a text field out of a JSON object, or "" when it is missing.
pub fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}
