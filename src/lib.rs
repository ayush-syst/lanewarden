//! LaneWarden: a shared board for Claude Code and Codex.
//!
//! The parts are public so that other programs can host the same board. They can change in any version.
pub mod api;
pub mod board;
pub mod claims;
pub mod hook;
pub mod link;
pub mod mcp;
pub mod packet;
pub mod people;
pub mod policy;
pub mod repo;
pub mod secrets;
pub mod serve;
pub mod setup;
pub mod types;
pub mod usage;

/// Prints text that may come from other people or agents, without the codes that control a terminal.
#[macro_export]
macro_rules! say {
    ($($a:tt)*) => { println!("{}", $crate::board::visible(&format!($($a)*))) };
}
