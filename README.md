<img src="assets/logo.svg" width="96" alt="">

# Leadpane

Run and watch teams of Claude Code agents in one terminal window. Claude runs in a pane on the left, and every agent it starts opens its own small pane beside it: its task, what it is doing now, the commands it ran, the files it changed and its answer.

One small program for Windows.

![The main agent on the left asks which colour the Pay button should have. The designer, who wants to know, has a yellow box. Five other agents go on working.](docs/screenshot.png)

*A scripted demo.*

## Install it

Choose one. They all give you the same program.

| Way | You need | To update |
|---|---|---|
| [1. One line in PowerShell](#1-one-line-in-powershell) | Nothing else | Run the line again |
| [2. Download the program](#2-download-the-program) | Nothing else | Download it again |
| [3. Let Cargo build it](#3-let-cargo-build-it) | Rust | Run the command again |
| [4. Clone the repository](#4-clone-the-repository) | Git and Rust | `git pull`, then install again |

### 1. One line in PowerShell

```powershell
irm https://raw.githubusercontent.com/aarya008/leadpane/main/install.ps1 | iex
```

This runs [install.ps1](install.ps1), which you can read first. It downloads the newest release, checks it against its checksum, puts it in `%LOCALAPPDATA%\Programs\Leadpane` and adds that folder to your path. It needs no admin rights. To remove Leadpane, delete that folder and take it out of your path.

### 2. Download the program

Download `leadpane.exe` from the [releases page](../../releases/latest) and put it in any folder. Open Windows Terminal in that folder and run `.\leadpane.exe`. The program is not signed, so Windows may warn you the first time.

### 3. Let Cargo build it

```powershell
cargo install --locked --git https://github.com/aarya008/leadpane
```

You need [Rust](https://rustup.rs) 1.88 or newer. On Windows, its installer also offers the C++ build tools from Microsoft, which are a large download. `cargo uninstall leadpane` removes Leadpane.

### 4. Clone the repository

```powershell
git clone https://github.com/aarya008/leadpane
cd leadpane
cargo install --locked --path .
```

This needs the same as way 3. Choose it if you want to read or change the code.

## Start it

You need Claude Code installed and signed in. [Claude Code works](https://code.claude.com/docs/en/setup) with a Pro, Max, Ultra, Team or Enterprise plan, with a Console account that pays for the API, or through a provider such as Amazon Bedrock. The free Claude plan does not include it. Leadpane needs no account of its own, and tells you on the start screen if Claude Code is not signed in.

The window opens empty. Press `Alt+N`, choose one of your projects or paste a folder, and prompt Claude as usual.

With ways 1, 3 and 4 you can type `leadpane` in any folder:

```
leadpane               Open the start screen
leadpane new [folder]  Open them and start Claude in a folder
leadpane list          Print open sessions and their agents
```

## Keys

| Key | What it does |
|---|---|
| Alt+arrows | Move between panes and the session list |
| Alt+1 to 9 | Go to a pane by its number |
| Alt+U | Go to the session that needs you, or that finished last |
| Alt+Z | Make one pane fill the screen, and back |
| Alt+M on an agent | Change its effort or model |
| Alt+N | Start Claude in a project |
| Tab after Alt+N | Switch team mode on or off |
| Alt+W | Close a session opened here |
| Alt+A | Show everything that is open, in all projects |
| Alt+E | Show or hide agents from before your last prompt |
| Alt+S | Show or hide the session list |
| Alt+H | Show the keys |
| Alt+Q | Quit |
| Enter in the list | Continue a closed session here |

All other keys go to Claude when its pane is selected. In an agent's pane, type in the box at the bottom and press Enter to send that agent a message. The mouse works too. Hold Shift while you drag to select text to copy.

## Team mode

Claude decides by itself when to start an agent, and often does the whole job alone. You can always ask for a team in your prompt. To make it the rule for a session, press `Tab` in the window that `Alt+N` opens. Claude is then told to split every larger job between up to five agents, and to do small ones itself. The pane shows `Team mode` at the bottom.

It is off unless you switch it on, because every agent uses more of your Claude plan. It cannot be switched in a session that is running. If you quit Leadpane and continue the conversation later, team mode is off there.

## When an agent needs you

Agents cannot ask you anything themselves. When one needs a decision, missing information or your approval, it stops and hands its question to the main agent. The main agent asks you in the main pane, the bell rings, and the agent that asked gets a yellow box. Answer in the main pane. The main agent passes your answer to the same agent, which goes on with its work.

Requests for permission work the same way. When an agent finishes, it reports to the main agent and gets a green box, which stays until your next prompt.

Each agent has its own colour behind its name. It is chosen at random, and never yellow, green or red, which always mean a state.

To make this work, Leadpane starts Claude with a short extra instruction (`RULE` in `src/transcript.rs`). Team mode adds a second one (`TEAM`).

## Effort, model and Claude's other commands

The main pane is Claude Code itself, so everything works there as usual: `/model`, `/effort`, your skills, `@` for files, `Shift+Tab` for the permission mode.

Each agent's pane shows the model and effort it really runs on. To change them, select the pane and press `Alt+M`. Claude Code sets both only when an agent starts, so the main agent stops this one and starts a new one on the same task. The files it changed stay, but the new agent does not remember the old one's conversation. This needs Claude Code 2.1.292 or newer.

## What the marks mean

| Mark | Meaning |
|---|---|
| Yellow triangle | Needs you |
| Blue dot | Working |
| Blue ring | Waiting for its agents |
| Green ring | Ready for a prompt |
| Green dot | Finished |
| Red square | Failed |
| Gray ring | Stopped or closed |

`new` beside a session means that it asked for you or finished while you were not looking.

## How it gets your attention

The terminal bell rings when a session needs you, and when one finishes while you are elsewhere. In Windows Terminal the taskbar button also turns yellow when a session needs you, and fills up when one has finished. It stays quiet about sessions in other terminals until you show the session list. Press `Alt+U` to go there.

## What it does with your data

- It runs the Claude Code that you installed. Claude Code does the sign-in itself, and Leadpane never asks for your password or keys.
- It reads the history that Claude Code keeps in `.claude/projects` in your user folder, and runs `claude agents --json --all` every few seconds to learn which sessions are open. When it starts, it runs `claude auth status --json` to learn whether you are signed in, and uses nothing else from the answer. It also checks whether your Claude settings name a gateway token, because Claude Code reports that as signed out. It writes no files and does not change your Claude Code settings.
- It sends nothing over the internet itself.

## Limits

- Sessions that you started in another terminal are shown but cannot be prompted here. Close them there, then press Enter on them here to continue.
- A message to one agent goes through its main agent, which passes it on. It can wait while the main agent is busy, and it uses a little of your Claude plan.
- A conversation that began before version 0.6.0, or outside Leadpane, keeps its old instructions when you continue it. Its agents may guess instead of asking.
- Quitting closes the Claude sessions that were opened here. Their conversations are kept.
- Claude Code's history format can change between versions. If agents stop showing up after an update, that is the first place to look.

## Work on the code

```
cargo test
cargo build --release
```

The program is then in `target\release`. It runs on a PC without the Visual C++ runtime.

| File | Job |
|---|---|
| `src/transcript.rs` | Turns one history file into events |
| `src/store.rs` | Follows the files, joins them into projects, sessions and agents |
| `src/live.rs` | Asks Claude Code which sessions are open |
| `src/term.rs` | A real terminal inside a pane |
| `src/keys.rs` | Sends key presses to that terminal |
| `src/app.rs` | Layout, focus and what each key does |
| `src/ui.rs` | Draws the screen |
| `build.rs` | Puts the icon in the Windows program. `rc /fo assets/icon.res assets/icon.rc` makes it anew |

## Help out

See [CONTRIBUTING.md](CONTRIBUTING.md). To report a security problem, see [SECURITY.md](SECURITY.md).

## Credits

Inspired by [cmux](https://github.com/manaflow-ai/cmux). No cmux code is used. Not affiliated with cmux or Anthropic.

[MIT license](LICENSE). The libraries inside the program have their own, listed in [THIRD-PARTY-LICENSES.txt](THIRD-PARTY-LICENSES.txt).
