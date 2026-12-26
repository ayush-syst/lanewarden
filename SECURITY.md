# Security

## Report a problem

Please do not open a public issue for a security problem. On GitHub, open the **Security** tab and choose **Report a vulnerability**. Only the maintainers can read it.

Tell us what you did, what happened, and the version (`lanewarden --version`). Please do not send real passwords, keys or customer data. We try to answer within 5 working days. We do not pay rewards.

Only the newest version gets fixes.

## What it protects against

LaneWarden prevents **accidents** between coding agents: two agents in one file, a push nobody looked at, an agent that reads a key file.

**It is not a sandbox.** An agent runs with your rights. A determined agent, or hidden instructions in a file that an agent reads, can get around it, for example with a script that writes files. Keep using the permission and sandbox settings of Claude Code and Codex. LaneWarden can stop or ask. It says yes only after a person approved that exact command, and it never changes the settings of those tools.

These are bugs, and we want to hear about them:

- An agent can approve its own request, change the settings or release another agent's claim.
- One yes works for a second command or in another folder.
- A page on the internet can read or change the board of a person who has the dashboard open.
- Text from an agent runs as code in the dashboard or controls the terminal.
- A key in a common format is stored or sent without being hidden.
- `lanewarden uninstall` breaks or loses your own settings.

These are known limits, not bugs:

- A command that hides what it does well enough is not recognised.
- A secret in an unusual format is not recognised.
- If the tool fails, agents continue without it. `lanewarden config strict true` stops edits instead.

## What it stores and sends

- The board is a file in your project's `.git/lanewarden` folder. It has instructions to agents, commands, file names, the end of test output and summaries. Anyone who can read your project folder can read it. While a project is connected, the folder also has a copy of your old settings files, so that `lanewarden uninstall` can give them back.
- Used alone, the program sends nothing. It has no usage tracking and does not look for updates.
- `lanewarden packet --post` uses the `gh` tool to write a comment on your pull request. Only a person at a terminal can run it.
- `lanewarden join` connects the project to your team's server. The [README](README.md#what-leaves-your-computer) lists what is sent. The access token is in `.lanewarden/credentials.json` in your home folder.
- The dashboard listens on `127.0.0.1` only and needs the link that `lanewarden dashboard` prints.
