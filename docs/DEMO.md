# Demo guide

Two ways to show the tool. Start with the first. It needs no accounts and costs nothing.

## A. Pretend agents (2 minutes to prepare, 5 minutes to show)

Build once:

```powershell
cargo build --release
```

Then start the demo:

```powershell
node scripts/demo.mjs
```

It makes a small pretend project in a temporary folder and opens the dashboard. Four pretend agents are on the board. They use the real tool, but no AI runs.

| Show | Say |
|---|---|
| The black window, first lines | "Codex tried to edit the cart file. Claude Code was already in it. Codex was stopped and told who has it." |
| The dashboard, **Agents** | "Two tools, three people, one board. Nobody typed any of this in." |
| The red box | "Codex wants to push. It waits for a person. An agent cannot press this button." Press **Reject**, write a reason. |
| Click "Fix the rounding error in the cart total" | "The plan, what it did, and the failed test before the good one." |
| **Hand off this work** | "Riya goes home. Sam continues in another tool with everything Riya's agent knew." |
| The black window, the `packet` command | "This goes on the pull request. A reviewer sees who steered, what was tested and who approved." |

To run the packet command, open a second window, go to the demo folder that was printed, and paste the printed command.

Press Ctrl+C in the black window to stop. You can delete the temporary folder.

**Say honestly:** these agents are pretend. The estimated costs are made up from pretend numbers.

## B. Real agents (uses your own Claude Code and Codex accounts)

1. Pick a project that does not matter, or a copy.
2. Run `lanewarden init` in it. Then run `lanewarden dashboard`.
3. Start Claude Code there. Say: *"Add a comment at the top of README.md that explains this project. Then wait."*
4. Start Codex in a second window. Type `/hooks` and allow the LaneWarden hooks. Say: *"Add a table of contents to README.md."*
5. Codex is stopped and says who has the file.
6. Close Claude Code. Ask Codex to try again. Now it works, because the claim ended.

## If something goes wrong

- Run `lanewarden doctor`. It says what is missing.
- Codex does not appear: type `/hooks` in Codex and allow the hooks.
- An old claim is in the way: press **Release** on the dashboard.

## Questions people will ask

- **"Is this not what Git does?"** Git tells you about the conflict after both agents did the work. This tells the second agent before it starts.
- **"I use worktrees."** Good. Worktrees keep the folders apart, but the same file changed twice still has to be merged. Claims work across worktrees. Run `lanewarden init` again after you add one.
- **"Can an agent get around it?"** Yes, if it tries hard. It prevents accidents. It is not a sandbox.
- **"Do you see our code?"** Used alone, nothing leaves the computer. A team board gets file names, instructions, commands and summaries. The README has the full list. Code goes there only in a handoff of work that is not committed.
