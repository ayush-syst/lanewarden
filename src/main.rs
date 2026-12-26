//! Coordination and review layer for Claude Code and Codex.
use lanewarden::api::*;
use lanewarden::link::{Config, Link};
use lanewarden::repo::Repo;
use lanewarden::types::{ClaimMode, Role};
use lanewarden::{board, hook, link, mcp, packet, people, repo, say, serve, setup};
use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use serde_json::{Value, json};
use std::io::IsTerminal;

#[derive(Parser)]
#[command(name = "lanewarden", version, about = "See, separate and review every coding agent on your team.\nWorks inside Claude Code and Codex.")]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Connect Claude Code and Codex in this repo
    Init {
        /// Do not add the agent tools to Claude Code's own list
        #[arg(long)]
        no_mcp: bool,
    },
    /// Disconnect, and put the settings files back
    Uninstall {
        #[arg(long)]
        no_mcp: bool,
    },
    /// Check that everything works
    Doctor,
    /// Show agents, claims and requests
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Reserve files, folders or a task for yourself
    Claim {
        files: Vec<String>,
        #[arg(long)]
        task: Vec<String>,
        /// Why, so others understand
        #[arg(long, default_value = "")]
        why: String,
        /// How long, in minutes
        #[arg(long)]
        minutes: Option<i64>,
    },
    /// Free files or tasks. Leave empty to free everything you hold
    Release {
        what: Vec<String>,
        /// Free this agent's claims
        #[arg(long)]
        agent: Option<String>,
        /// Also free claims held by others
        #[arg(long)]
        force: bool,
    },
    /// Say yes to a waiting request
    Approve { id: i64 },
    /// Say no to a waiting request
    Reject {
        id: i64,
        #[arg(long, default_value = "")]
        why: String,
    },
    /// Offer an agent's work to others and print the packet
    Handoff { agent: String },
    /// Continue an agent's work in a new Claude Code or Codex session
    Takeover {
        agent: String,
        /// claude or codex
        #[arg(long = "with", default_value = "claude")]
        tool: String,
    },
    /// Write the review packet for this branch
    Packet {
        /// Branch to compare with
        #[arg(long)]
        base: Option<String>,
        /// Leave out the full list of instructions
        #[arg(long)]
        no_prompts: bool,
        /// Put it on this branch's GitHub pull request
        #[arg(long)]
        post: bool,
    },
    /// Open the dashboard in your browser
    Dashboard {
        #[arg(long)]
        no_open: bool,
        #[arg(long, default_value_t = 0)]
        port: u16,
    },
    /// Join your team's board with an invite link
    Join {
        /// The invite link
        link: String,
        #[arg(long)]
        name: Option<String>,
    },
    /// Go back to working alone in this repo
    Leave,
    /// Show or change a setting
    Config { key: Option<String>, value: Option<String> },
    #[command(hide = true)]
    Hook { vendor: String },
    #[command(hide = true)]
    Mcp,
}

fn main() {
    // Not `parse`: it ends with code 2 after a mistake, and for a coding tool that means "stop this step".
    let cli = Cli::try_parse().unwrap_or_else(|e| {
        let _ = e.print();
        std::process::exit(e.use_stderr().into())
    });
    if let Cmd::Hook { vendor } = &cli.command {
        // Whatever goes wrong in here must not stop the coding tool, so a crash also ends quietly.
        std::panic::set_hook(Box::new(|e| eprintln!("lanewarden: {e}")));
        let _ = std::panic::catch_unwind(|| hook::run(if vendor == "codex" { "codex" } else { "claude" }));
        return;
    }
    if let Err(e) = run(cli.command) {
        eprintln!("{}", board::visible(&format!("{e:#}")));
        std::process::exit(1);
    }
}

fn here() -> Result<Repo> {
    Repo::open(&std::env::current_dir()?)
}

fn ready() -> Result<(Repo, Config, Link)> {
    let repo = here()?;
    let config = Config::need(&repo)?;
    let link = Link::open(&repo, &config)?;
    Ok((repo, config, link))
}

/// In a file or a pipe a packet stays exact, so its patch can be applied. On a screen terminal codes are shown as text.
fn packet_out(text: &str) {
    if std::io::stdout().is_terminal() { println!("{}", board::no_codes(text)) } else { println!("{text}") }
}

/// Agents run commands without a terminal, so this keeps decisions with people.
fn person_at_terminal() -> Result<()> {
    if std::io::stdin().is_terminal() { Ok(()) } else { bail!("Only a person can decide this. Type the command in a terminal yourself, or use the dashboard.") }
}

fn decide(id: i64, approve: bool, note: String) -> Result<()> {
    person_at_terminal()?;
    let (_, _, link) = ready()?;
    let r = link.call(None, Req::Decide { id, approve, note })?;
    say!("Request {id}: {}.", text(&r, "status"));
    Ok(())
}

fn run(cmd: Cmd) -> Result<()> {
    match cmd {
        Cmd::Init { no_mcp } => setup::init(&here()?, !no_mcp),
        Cmd::Uninstall { no_mcp } => setup::uninstall(&here()?, !no_mcp),
        Cmd::Doctor => {
            if !setup::doctor(&here()?)? {
                std::process::exit(1);
            }
            Ok(())
        }
        Cmd::Status { json } => {
            let (_, _, link) = ready()?;
            let s = link.call(None, Req::State)?;
            if json { println!("{s}") } else { say!("{}", mcp::board_text(&s).trim_end()) }
            Ok(())
        }
        Cmd::Claim { files, task, why, minutes } => {
            let (repo, _, link) = ready()?;
            let cwd = std::env::current_dir()?;
            let files = files.iter().map(|f| repo.relative(&cwd, f).ok_or_else(|| Refusal(format!("{f} is not inside this project.")).into())).collect::<Result<Vec<_>>>()?;
            say!("{}", mcp::claim_text(&link.call(None, Req::Claim { files: mcp::folders(&repo.root, files), tasks: task, mode: ClaimMode::Write, reason: why, minutes })?)?);
            Ok(())
        }
        Cmd::Release { what, agent, force } => {
            let (_, _, link) = ready()?;
            let r = link.call(None, Req::Release { what, agent, force })?;
            let list: Vec<&str> = r["released"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            say!("{}", if list.is_empty() { "Nothing to release. Run `lanewarden status` to see who holds what.".to_string() } else { format!("Released: {}", list.join(", ")) });
            Ok(())
        }
        Cmd::Approve { id } => decide(id, true, String::new()),
        Cmd::Reject { id, why } => decide(id, false, why),
        Cmd::Handoff { agent } => {
            let (repo, _, link) = ready()?;
            packet_out(&packet::handoff(&offer(&repo, &link, &agent)?));
            Ok(())
        }
        Cmd::Takeover { agent, tool } => {
            person_at_terminal()?;
            if !["claude", "codex"].contains(&tool.as_str()) {
                bail!("Choose --with claude or --with codex.");
            }
            let (repo, _, link) = ready()?;
            offer(&repo, &link, &agent)?;
            let say = format!("Continue the work of agent {agent}. First call the lanewarden tool takeover with from={agent} and your own agent_id. Read the packet, tell me in two sentences where it stands, then carry on with the next step.");
            say!("Starting {tool} to continue {agent}.");
            let status = repo::tool(&tool, |program| std::process::Command::new(program).arg(&say).status());
            status.map(drop).with_context(|| format!("{tool} was not found on this computer. {}", if tool == "codex" { setup::GET_CODEX } else { setup::GET_CLAUDE }))
        }
        Cmd::Packet { base, no_prompts, post } => {
            let (repo, _, link) = ready()?;
            let (base, since) = packet::base(&repo, base.as_deref())?;
            let answer = link.call(None, Req::Branch { branch: repo.branch.clone(), since })?;
            let body = packet::review(&repo, &base, answer, !no_prompts)?;
            if post {
                person_at_terminal()?;
                say!("Posted to {}", packet::post(&repo, &body)?);
            } else {
                packet_out(&body);
            }
            Ok(())
        }
        Cmd::Dashboard { no_open, port } => {
            let (repo, config, link) = ready()?;
            if link.is_team() {
                let url = link.pair_link()?;
                say!("{}\nOpen this link within 15 minutes. It works once.\n{url}", config.server);
                if !no_open {
                    open(&url);
                }
                return Ok(());
            }
            let (board, _) = link::open_local(&repo)?;
            let code = people::new_code(&board, Role::Owner, Some("local"))?;
            serve::dashboard(board, link.project, port, move |url| {
                let url = format!("{url}/#join={code}");
                say!("Dashboard: {url}\nKeep this window open. Press Ctrl+C to stop.");
                if !no_open {
                    open(&url);
                }
            })
        }
        Cmd::Join { link, name } => {
            let repo = here()?;
            let (url, code) = link.split_once("/#join=").context("That is not an invite link. It looks like https://board.example.com/#join=...")?;
            let url = link::check_url(url)?;
            // Everything that can fail here comes before the link, which works only once, is used up.
            if Config::load(&repo).is_none() {
                setup::init(&repo, true)?;
            }
            let config = Config::need(&repo)?;
            let name = name.or_else(|| repo::git(&repo.root, &["config", "user.name"]).ok()).unwrap_or_default();
            let device = repo::computer();
            let r = link::post(&url, "/v1/redeem", None, &json!({"code": code, "name": name, "device": device}))?;
            link::save_token(&url, text(&r, "token"))?;
            Config { server: url.clone(), ..config }.save(&repo)?;
            say!("Joined {url} as {} ({}).\nThis repo now uses the team board: file names, instructions, commands and summaries from agents are sent there.", text(&r, "name"), text(&r, "role"));
            Ok(())
        }
        Cmd::Leave => {
            let repo = here()?;
            let config = Config::need(&repo)?;
            Config { server: String::new(), ..config }.save(&repo)?;
            say!("This repo uses its own board on this computer again.");
            Ok(())
        }
        Cmd::Config { key, value } => configure(key, value),
        Cmd::Mcp => mcp::run(),
        Cmd::Hook { .. } => Ok(()),
    }
}

/// Marks work as offered. The code itself is added only when the agent's own checkout is the one we are standing in.
fn offer(repo: &Repo, link: &Link, agent: &str) -> Result<Value> {
    let d = link.call(None, Req::Agent { id: agent.into() })?;
    // A board of one person is on this computer. Its name is not asked, because on a Mac it can change with the network.
    let mine = text(&d["agent"], "branch") == repo.branch && (!link.is_team() || text(&d["agent"], "host") == repo::computer());
    let (git, patch) = if mine { (repo.state(), mcp::safe_patch(repo)) } else { Default::default() };
    link.call(None, Req::Handoff { agent: agent.into(), note: HandoffNote::default(), git, patch })
}

fn configure(key: Option<String>, value: Option<String>) -> Result<()> {
    let repo = here()?;
    let config = Config::need(&repo)?;
    let mut v = serde_json::to_value(&config)?;
    let Some(key) = key else {
        for (k, x) in v.as_object().into_iter().flatten().filter(|(k, _)| *k != "server") {
            say!("{k} = {}", x.as_array().map_or_else(|| x.to_string().trim_matches('"').to_string(), |l| l.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(",")));
        }
        return Ok(());
    };
    let Some(old) = v.get(&key).filter(|_| key != "server") else { bail!("There is no setting called {key}. Run `lanewarden config` to see them all.") };
    let Some(value) = value else {
        say!("{old}");
        return Ok(());
    };
    let choices: &[&str] = match key.as_str() {
        "approvals" => &["auto", "here", "board"],
        "on_conflict" => &["block", "warn"],
        _ => &[],
    };
    if !choices.is_empty() && !choices.contains(&value.as_str()) {
        bail!("{key} can be: {}.", choices.join(", "));
    }
    let new = match old {
        Value::Array(_) => json!(value.split(',').map(str::trim).filter(|s| !s.is_empty()).collect::<Vec<_>>()),
        Value::String(_) => json!(value),
        _ => serde_json::from_str(&value).with_context(|| format!("{value} does not fit {key}"))?,
    };
    v[&key] = new;
    let config: Config = serde_json::from_value(v).with_context(|| format!("{value} does not fit {key}"))?;
    config.save(&repo)?;
    say!("{key} = {value}");
    Ok(())
}

fn open(url: &str) {
    let (program, args): (&str, &[&str]) = if cfg!(windows) { ("rundll32", &["url.dll,FileProtocolHandler"]) } else if cfg!(target_os = "macos") { ("open", &[]) } else { ("xdg-open", &[]) };
    let _ = repo::command(program).args(args).arg(url).spawn();
}
