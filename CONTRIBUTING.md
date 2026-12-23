# Send a change

Thank you. Small changes are the easiest to accept. For a big one, open an issue first, so you do not work for nothing.

1. Install [Rust](https://rustup.rs), Git and [Node.js](https://nodejs.org) (only for the scripts).
2. Write a test that fails without your change. `tests/acceptance.rs` runs the real program against real Git repositories in temporary folders. Copy a test that is close to yours.
3. Run `cargo test`. All tests must pass on Windows, macOS and Linux. GitHub runs them for you on the pull request.
4. If you add a package, run `node scripts/licences.mjs`.
5. Write in the pull request what a user will notice.

## Rules the program must keep

- It never makes Claude Code or Codex less safe, and never breaks a session when it fails itself.
- Agents cannot approve, take claims from others or change settings.
- Secrets are removed before anything is stored or sent.
- Nothing leaves the computer unless a person joined a team board or posted a packet.
- The words are honest. It prevents accidents. It is not a sandbox.

## Where things are

| File in `src/` | What it does |
|---|---|
| `hook.rs` | Answers Claude Code and Codex before and after each action |
| `policy.rs` | Decides which commands need a person |
| `board.rs`, `claims.rs` | The board: agents, claims, approvals, history |
| `mcp.rs` | The tools that agents get |
| `packet.rs` | The review packet and the handoff |
| `serve.rs`, `people.rs`, `web/` | The dashboard and its sign-in links |
| `link.rs` | Chooses between the board on this computer and a team board |
| `setup.rs` | `init`, `uninstall` and `doctor` |

## Licence of your change

The project is [MIT](LICENSE). By sending a change you agree that it is under the same licence and that you have the right to send it. The people behind LaneWarden also sell a separate team server that uses this code, so your change may become part of it.

If an AI wrote part of your change, that is fine. Read it, test it and be ready to explain it.

Be kind. We remove insults and spam.
