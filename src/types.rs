//! Small types shared by the rules, the board and the messages.
use serde::{Deserialize, Serialize};

macro_rules! text_enum {
    ($(#[$m:meta])* $name:ident { $($var:ident = $text:literal),+ $(,)? } default $def:ident) => {
        $(#[$m])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum $name { $(#[serde(rename = $text)] $var),+ }
        impl $name {
            pub fn as_str(self) -> &'static str { match self { $($name::$var => $text),+ } }
            pub fn parse(s: &str) -> Option<Self> { match s { $($text => Some($name::$var),)+ _ => None } }
        }
        impl Default for $name { fn default() -> Self { $name::$def } }
        impl std::fmt::Display for $name { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(self.as_str()) } }
    };
}

text_enum!(
    /// What a person may do on a board.
    Role { Viewer = "viewer", Editor = "editor", Owner = "owner" } default Viewer
);
text_enum!(ClaimMode { Read = "read", Write = "write", Exclusive = "exclusive" } default Write);
text_enum!(
    /// Kinds of step a person can be asked about.
    ApprovalAction { Push = "push", Merge = "merge", Shell = "shell", Delete = "delete", Secret = "secret", Network = "network", Protected = "protected", Publish = "publish" } default Shell
);
text_enum!(Risk { Low = "low", Medium = "medium", High = "high" } default Medium);

#[derive(Debug, Clone, Default)]
pub struct Claim {
    /// Agent id, or `person:<id>`.
    pub holder: String,
    pub holder_label: String,
    pub pattern: String,
    pub mode: ClaimMode,
    pub reason: String,
    pub expires_at: i64,
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}
