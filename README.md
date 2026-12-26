# LaneWarden

**One board for Claude Code and Codex.** See what every coding agent is doing, stop two agents from changing the same file, and show reviewers how a change was made.

It works inside the tools you already use. There is no new editor and no account.

![Codex is stopped because Claude Code has the file. Then a push waits for a yes from a person. The agents are pretend.](docs/images/demo.gif)

```
Agents
  c-4543   working                Claude Code · Riya · branch fix/cart-total
           Fix the rounding error in the cart total
           about $0.94 at API list prices
  x-693b   needs approval         Codex · Sam · branch fix/cart-total
           Show a discount line in src/cart.ts
           note: git push origin fix/cart-total

Claims
  file src/cart.ts  held by c-4543 (Claude Code, run by Riya), 29 min left
```

![The dashboard with four agents, one waiting for an answer](docs/images/dashboard.png)

When Codex tried to edit the claimed file, it was told:

> src/cart.ts is claimed by c-4543 (Claude Code, run by Riya) working on "Fix the rounding error in the cart total". Do not change it another way. You can work on other files, wait until that session ends or releases it, or tell the person…

## Start

You need [Git](https://git-scm.com) 2.31 or newer, and Claude Code 2.1.139 or newer or Codex. Then choose your system and paste the lines into a terminal.

### Mac with an Apple chip

```sh
curl -fLO https://github.com/ayush-syst/lanewarden/releases/latest/download/lanewarden-macOS-ARM64.tar.gz
curl -fLO https://github.com/ayush-syst/lanewarden/releases/latest/download/checksums.txt
shasum -a 256 --ignore-missing -c checksums.txt
```

The last line must say `OK`. Then put the program where your terminal finds it. It asks for your Mac password:

```sh
tar -xzf lanewarden-macOS-ARM64.tar.gz ./lanewarden
sudo mkdir -p /usr/local/bin
sudo mv lanewarden /usr/local/bin/
lanewarden --version
```

### Windows

In PowerShell:

```powershell
curl.exe -fLO https://github.com/ayush-syst/lanewarden/releases/latest/download/lanewarden-Windows-X64.zip
curl.exe -fLO https://github.com/ayush-syst/lanewarden/releases/latest/download/checksums.txt
if ((Get-Content checksums.txt) -match (Get-FileHash lanewarden-Windows-X64.zip).Hash) { "OK" } else { "WRONG FILE" }
```

The last line must say `OK`. Then unpack the program and tell Windows where it is:

```powershell
$folder = "$env:LOCALAPPDATA\Programs\lanewarden"
Expand-Archive lanewarden-Windows-X64.zip $folder -Force
[Environment]::SetEnvironmentVariable("Path", "$([Environment]::GetEnvironmentVariable('Path', 'User'));$folder", "User")
```

Open a **new** terminal, so that it knows the new folder. `lanewarden --version` must answer there.

### Linux, a Mac with an Intel chip, or another computer

On Linux (x64, Ubuntu 24.04 or as new), do the same as on a Mac, with `lanewarden-Linux-X64.tar.gz` and `sha256sum` instead of `shasum -a 256`.

On other computers, build it with [Rust](https://rustup.rs). Rust also needs a C compiler. On a Mac you get it with `xcode-select --install`, and on Windows the Rust installer offers it.

```sh
cargo install --locked --git https://github.com/ayush-syst/lanewarden
```

### If your computer warns you

The programs are not signed yet. With the lines above, a Mac and most Windows computers show no warning. If you download with a browser:

- **Mac:** it says that it cannot check the program. Open **System Settings**, then **Privacy & Security**, and press **Open Anyway**. Do this only when the check above said `OK`.
- **Windows:** if you see "Windows protected your PC", press **More info**, then **Run anyway**. Do this only when the check above said `OK`.
- **Windows with Smart App Control:** it can block programs that are not signed, and it has no "run anyway". We do not advise you to switch it off for LaneWarden.

### Connect a project

```sh
cd your-project
lanewarden init
```

Start a new Claude Code or Codex session in that project. It shows up by itself.

**Codex users:** type `/hooks` once and allow the LaneWarden hooks. Codex skips them until you do.

**Git worktrees:** after you add one, run `lanewarden init` again. It connects all of them.

Is something wrong? Run `lanewarden doctor`. It says what to do. To disconnect a project, run `lanewarden uninstall` in it. Your own settings stay. To remove the program, delete the file.

## What it does

| | |
|---|---|
| **Board** | Every session with tool, person, branch, task, status and estimated cost. `lanewarden status` or `lanewarden dashboard` |
| **Claims** | A file is claimed when an agent first edits it, also across connected Git worktrees. The claim ends with the session, or after 30 quiet minutes. |
| **Warnings** | An agent is told at the start if its task touches claimed files or looks like another agent's task. |
| **Approvals** | Push, merge, delete, publish, posting on GitHub and reading key files wait for a person. A yes counts once, for that exact command in that folder. |
| **Handoff** | `lanewarden takeover c-4543 --with codex` continues the work in another tool, with the task, plan, changes, tests and claims. |
| **Review packet** | `lanewarden packet` writes who steered, the plan, files, test results and approvals. Add `--post` to put it on your GitHub pull request (needs the [`gh`](https://cli.github.com) tool). |

The agents also get these as tools (MCP): `status`, `claim`, `release`, `update`, `handoff`, `takeover`. There is no approve tool.

## Use it as a team

Everything above works for one person with several agents on one computer. It is free and open source.

To share one board between people, someone in your team runs a team server and sends you an invite link:

```sh
lanewarden join https://board.example.com/#join=...
```

The team server adds invites, roles and one dashboard for everyone. It is a separate, paid product and is not in this repository. We are looking for a few pilot teams. Open an issue if you want to be one.

## What leaves your computer

- **Used alone:** nothing. The board is in your project's `.git/lanewarden` folder.
- **With a team board:**
  - who and where: your Git name, the computer's name, the project's Git address and name, branch names, commit numbers, a code for the worktree
  - the agents: tool and model names, session numbers, token counts and cost, version numbers
  - the work: instructions to agents, file names, steps, commands, claims, approvals, test results, the end of test output, plans, summaries, notes
  - once, when you join: the code from the invite link
- **Code:** only in a handoff, when there is work that is not committed.
- Passwords and keys that it recognises are removed before anything is stored or sent. It cannot recognise every secret.

## Limits you should know

- **It prevents accidents. It is not a security sandbox.** A determined agent could get around it, for example with a script that writes files. Keep using the safety settings of Claude Code and Codex. This tool never loosens them.
- If the tool or the team server fails, your agents continue without it and you see a warning. `lanewarden config strict true` stops edits instead.
- Costs are estimates at API list prices. A subscription is billed differently.
- A test result that is not certain is shown as "not recorded", not as passed. This happens with `npm test | tail`, for example.
- It takes a moment around each edit: about 0.7 seconds on one Windows laptop, and less on a Mac. Git is slow to start on Windows.
- Tested with the real Claude Code 2.1.357 and Codex 0.180.0 on Windows, on a Mac with an Apple chip and on Linux. The Mac and Linux tests, and part of the Windows tests, ran on GitHub's computers. The AI answers were pretend ones, so no long real session was tested. If something is odd, please [tell us](https://github.com/ayush-syst/lanewarden/issues/new/choose).

## Settings

`lanewarden config` lists them. `lanewarden config <name> <value>` changes one.

| Name | Meaning |
|---|---|
| `approvals` | `here`: ask in the coding tool. `board`: ask on the board. `auto`: Claude Code asks in its own window when you work alone, everything else on the board. |
| `ask_for` | Which actions wait: `push,merge,delete,publish,secret,protected` |
| `on_conflict` | `block` or `warn` |
| `claim_minutes` | How long a quiet claim lasts |
| `strict` | `true` stops edits when the board cannot be reached |

Only people can change settings. Agents are stopped.

## Work on it

```sh
cargo test                                         # all tests
node scripts/demo.mjs                              # a board with pretend agents
node scripts/new-user-test.mjs public --here       # installs the public release and uses it like a new user
node scripts/real-tools-test.mjs <path to codex>   # the real Claude Code and Codex, with a pretend model
node scripts/licences.mjs                          # checks the licences of everything it uses
```

- [Show it to someone in five minutes](docs/DEMO.md)
- [Send a change](CONTRIBUTING.md)
- [Security: what it protects, and how to report a problem](SECURITY.md)

## Licence

[MIT](LICENSE). Release downloads also contain `THIRD-PARTY.txt` with the licences of the packages inside.

Claude Code is a product of Anthropic. Codex is a product of OpenAI. This project is independent and is not connected to either company.
