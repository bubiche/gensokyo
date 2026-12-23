# gensokyo

Several Claude Code sessions side by side, one shown at a time. Each session is a **resident**
of the shrine: a sidebar lists them all with what each is doing, the one you pick fills the rest
of the screen, and a resident that needs you — a permission prompt, a question, a finished turn
nobody has read — turns gold and rings. Prompts can be cast at several residents at once
(**spell cards**) and fired on a schedule (**rituals**), and a resident can run helpers of its
own and report back.

One Rust binary: a daemon that owns every resident's terminal, and a client that draws the
shrine. It needs macOS on Apple silicon and is made for iTerm2; other terminals mostly work.

## TL;DR: what it adds to Claude Code

- **Every session in one place.** A sidebar shows each one's state, model, context, branch and
  tags; the one you pick fills the screen. Closing the terminal leaves them all running.
- **It tells you who needs you.** A permission prompt, a question or a finished turn nobody has
  read turns that session gold and rings; `Ctrl-] a` goes to the next one.
- **Sessions survive the daemon.** After a crash, a logout or a restart of the Mac, each session
  comes back into its own conversation (at login, with the login agent on). A session running an
  older Claude Code is restarted on the new one once it is idle.
- **One prompt to many.** Spell cards type a saved prompt into several sessions at once, skipping
  any with a dialog open or a prompt half typed.
- **Work on a schedule.** Rituals are prompts on a cron schedule. Each run is a fresh session, a
  standing one or a headless `claude -p`, with a memory file kept between runs. A probe can make
  a ritual fire only when something changed, such as a PR's CI turning red, and send that
  to the session working on the branch. Asking a session sets one up.
- **Sessions that run sessions.** A session can summon helpers, each in a git worktree of its
  own, then brief them, wait on them and read their reports.
- **Roles** are standing instructions (reviewer, implementer, debugger, …) that last through a
  `/clear` or a `/compact`.
- **The Mac stays awake while sessions work**, and sleeps once the work is done.
- **Codex too.** `gensokyo new --agent codex` runs OpenAI's Codex as a resident or a helper, or
  for a ritual, followed and read as Claude Code is.
- **Everything is a command** (`list --json`, `new`, `wait`, `read`, `tag`, …), for your scripts
  and for the sessions themselves.

## Requirements

- macOS on Apple silicon, and Claude Code (`claude` on `PATH`). This release was tested on
  2.1.357; nothing checks the version.
- Optional: OpenAI's Codex, for [Codex residents](#codex): tested on 0.154; an older one may
  refuse the flags it is started with.
- iTerm2 3.5 or newer is the terminal it is made for. Terminal.app works without the kitty
  keyboard protocol, so Shift+Enter and a few other chords are not told apart there.
- For the PR watcher only: `gh`, logged in, and `jq` (macOS 15 and later ship it), and a
  claude.ai login for the page.
- To build it yourself: Rust (the version in `.tool-versions`), Zig **0.16.0** exactly (the
  pinned Ghostty builds with nothing else; `zig version` says which you have), and git.

## Installing

```sh
curl -fsSL https://github.com/bubiche/gensokyo/releases/latest/download/install.sh | sh
```

That downloads the latest release, checks it against the release's `SHA256SUMS`, unpacks it
into `~/.gensokyo` and links `~/.local/bin/gensokyo` (it says so if that is not on your `PATH`).
Options go after `sh -s --`: `--version 0.2.0`, `--dir DIR`, `--bin-dir DIR` (or
`GENSOKYO_VERSION`, `GENSOKYO_DIR`, `GENSOKYO_BIN_DIR`). Nothing is written anywhere else.

- `gensokyo doctor` says which binary, `claude` and `codex` are in use, whether the daemon and
  the login agent are running, how much the state dir holds and its largest files, and what looks
  wrong.
- `gensokyo login setup` starts the daemon at every login, so rituals fire on a day you never open a
  terminal, and launchd starts it again if it crashes. It takes this shell's `PATH`, which is how
  the daemon finds `claude` and `codex`: run it again after either moves. Only that `PATH`,
  `CLAUDE_CONFIG_DIR`, `CODEX_HOME` and gensokyo's own location variables carry over (the agent's
  file is readable by anyone), so a variable such as `ANTHROPIC_BASE_URL` or a proxy set in your
  shell does not reach residents once launchd starts the daemon; `doctor` names any `ANTHROPIC_*`,
  `OPENAI_*` or proxy variable it sees. `gensokyo login` says whether it is on; `gensokyo login
  remove` turns it off. A daemon `gensokyo quit` stopped stays stopped until the next login or the
  next `gensokyo`.
- `gensokyo update` swaps `~/.gensokyo` for the latest release (`--check` only says whether there
  is one, `--version` picks one). The running daemon keeps the old binary until `gensokyo
  restart`.
- `gensokyo uninstall`, with the daemon stopped (`gensokyo quit` first), lists the install, its
  link, the login agent and your config and state, and asks once before removing them
  (`--keep-data` keeps the config and state, `--yes` doesn't ask). With the binary already gone,
  `curl -fsSL …/releases/latest/download/uninstall.sh | sh` lists what is left, and
  `sh -s -- --yes` removes it. Claude Code's own settings and sessions are never touched.

## The shrine

`gensokyo` with no command opens the shrine, starting the daemon if it is not running. The
daemon keeps running after the client leaves: closing the terminal or detaching (`Ctrl-] d`)
leaves every resident as it was, and `gensokyo` again shows them.

![The shrine: five residents in the sidebar, Cirno on Codex beside four on Claude Code, and Reimu's Claude Code session on screen](docs/shrine.svg)

Keys go to the resident on screen, except the **leader**, `Ctrl-]`, and the key after it. The
sidebar's foot says so (` ^] then a key `), and once the leader is pressed the sidebar lists
what comes next:

| `Ctrl-]` then | |
|---|---|
| `n` / `c` | summon a resident / cast a spell card |
| `b` / `r` | banish the one on screen / recall a departed one |
| `t` | the timetable of rituals |
| `x` | close the one on screen (asks first; `/exit`; a departed one leaves the sidebar) |
| `u` | renew everyone behind the installed Claude Code (asks first; below) |
| `j` / `k` | the next / previous resident in the sidebar |
| `a` | the next resident that needs you |
| `1`–`9` | the resident in that slot |
| `[` | scroll back through the resident's scrollback |
| `/` | search back through the resident's scrollback |
| `y` | copy the resident's last answer |
| `m` | mouse capture on or off |
| `w` | keep the Mac awake while residents work, on or off (below) |
| `d` | detach: the client leaves, the residents keep running |
| `q` | quit: every resident `/exit`s and the daemon stops |
| `h` | the history: every message and notice, newest first |
| `?` | help, with the glyphs |
| `Ctrl-]` | send the resident a `Ctrl-]` of its own |

With nobody on screen, or a departed resident on screen, the keys work without the leader.
The wheel scrolls back through a resident's scrollback too. Scrolled back, `j`/`k` or the
arrows move a row, `b`/`f`, Space or PgUp/PgDn a screen, `g` or Home goes to the top, and `q`,
`G`, End or Esc back to the live screen; anything else you type goes back to the live screen
and on to the resident. A resident's scrollback is its own, so two clients showing it scroll
together.

`/` searches back through the scrollback and `?` forward toward the live screen: type the text
on the box's bottom edge and press Enter. The view jumps to the match and highlights it; `n`
finds the next one the same way and `N` the other way. When there are no more, the view stays
and a message says so. A lowercase search ignores case, and any capital makes case count. Each
screen row is searched on its own, so text that wraps onto the next row isn't found. While a
search is on, `n` and `N` stay with it even when the match is on the live screen; Esc or `q`
ends it. A full-screen program's alternate screen has no scrollback to search.

In a dialog, Enter does the main thing, Esc goes back one stage, and `y`/`n` answer the
yes-or-no ones.

What the shrine has to say (a cast's reply, an error, a ritual's notice) shows above the
sidebar's buttons for a few seconds, and one too long for its five rows ends in `^] h`.
`Ctrl-] h` is the history: every message since the client opened and the daemon's last 20
notices, newest first, each in full with how long ago it came. `j`/`k`, the arrows and
PgUp/PgDn scroll it; Esc, `q` or `h` close it. A client that opens after a notice no client
was there for shows it once (after several, how many).

Everything is also a click: the sidebar's lines focus a resident, and every button carries the
key that does the same thing (`[summon n]`). `[mouse: shrine m]` turns mouse capture off, which
hands selection back to iTerm2; with it on, a drag in the resident's screen selects text and
copies it on release with `pbcopy` (`GENSOKYO_COPY` names another command), and a double click
copies a word. Held past the screen's top or bottom edge, the drag moves through the scrollback a
row at a time (the wheel moves faster), and the selection stays on its text while output comes.
Lines the terminal wrapped are copied joined; the resident's own line breaks stay, and each
line's trailing blanks go. Each client's selection is its own. A resident that turned the mouse
on for itself gets the clicks and drags instead. `Ctrl-] y` copies the resident's last answer
(what `gensokyo read` reports), or says why there is none. The links Claude prints (http, https
and file ones) stay links, so iTerm2 opens them with a Cmd-click, and the tab's title names the
resident on screen and what Claude titled its task; the old title comes back when the client
leaves.

A resident that has left — `/exit`, a banish, a crash — stays in the sidebar as departed, with
`[recall r]` and `[close x]`. Recall brings it back into its own conversation with the flags it
was summoned with; `Ctrl-] r` lists everyone who has departed, this run or an earlier one.
`Ctrl-] q` asks every resident to `/exit` and stops the daemon; the next `gensokyo` offers them
all back under recall. Each of these is also a command, for scripts (below).

Claude Code updates itself on disk while a session runs, and the session keeps the version it
started with until it starts again. A resident behind the `claude` installed now is marked `⇡`
in the sidebar (and in `list`), and a `[renew u]` button appears. Renewing starts each
of them again on the new version, into its own conversation, keeping its name, slot and lead,
and on the screen it was on (its scrollback starts afresh). Each one waits until it rests (no
turn running, no dialog, nothing half typed) and has been quiet for two seconds, so nothing is
cut short; it shows `↻` until then, and keys wait the moment it goes. What lives only in the
session is lost: background tasks, a Monitor, a `/loop`. A ritual run that is only kept
until it has rested a while is left to end on its own. `gensokyo renew Marisa` renews one
resident whether or not it is behind, which also picks up changed settings, plugins and MCP
servers.

When the daemon itself crashes, the next one (launchd's, or the next `gensokyo`'s) brings
everyone back into their own conversations, their turns cut off, and the first client to open
is told so (and it stays in the history). A second crash within 10 minutes of that leaves them
departed, to recall by hand.

`gensokyo quit` is the only stop that leaves residents departed. Any other — a logout or a
restart of the Mac (launchd's SIGTERM), a `kill` of the daemon, Ctrl-C on one run in the
foreground — asks each to `/exit` as `quit` does, but writes down who was here first, and the
next daemon brings them all back into their own conversations, in their slots. With the login
agent on, that happens at login, before you open the shrine; the first client is told who came
back and whose turn the stop cut off.

While a resident is in a turn, or a ritual runs headless, the daemon keeps the Mac from
idle-sleeping (`caffeinate -i`), and lets it sleep 30 seconds after the work is done. A
permission prompt, a question or a finished turn waiting for you holds nothing, and neither does
a ritual waiting for its time. The display still sleeps and the screen still locks, and a closed
lid still sleeps the Mac. The sidebar's `[awake: on w]` says so, and reads `on, holding` while
it holds the Mac; `Ctrl-] w` turns it off or on, and `gensokyo awake` says whom it holds the Mac
for. The setting is kept in the config (`KEEP_AWAKE=off`).

## When a resident needs you

Every Claude Code resident is launched with `--settings` carrying a few hooks and a status line
(they merge with your own; nothing in `~/.claude` is written). The hooks tell the daemon what a
resident is doing, and its sidebar line shows it: `●` busy, `✦` a permission prompt or a finished
turn you have not seen, `✧` a question it asked. A resident that needs you is gold. When there are
more than the sidebar has room for, it keeps the one on screen in view and says how many are above
and below (gold when one of those needs you; a click shows it). When it is not the one on screen in
a focused terminal, the shrine rings the bell and posts an iTerm2 notification (OSC 9).
`~/.config/gensokyo/config` can set `NOTIFY_BELL=off` or `NOTIFY_DESKTOP=off`.

![Marisa on screen at a permission prompt, gold in the sidebar with Sakuya and Youmu](docs/needs-you.svg)

Here Marisa, on screen, waits on a permission prompt, Sakuya has asked a question, and Youmu has
finished a turn nobody has read; Reimu is resting and Cirno has departed.

The status line reports feed the rest: each sidebar line shows the model and the context used, the
title over the screen has the directory, branch, model, effort, permission mode, cache hit rate
(`cold` once the cache has expired, so the next message writes it all again) and cost, and the
sidebar's foot has the account's 5-hour and weekly usage, the freshest any resident has heard (a
window past its reset is left off until one hears again). The context is a percent of what Claude
Code compacts at (of the model's own window with auto-compact off, or before 2.1.336): how close
the session is to compacting. It turns yellow from 70% and red from 90%; a usage bar does too, and
turns yellow from half used if it is ahead of the clock, on course to run out before it resets. The
directory is where Claude works now, which follows it into a worktree or a subdirectory,
and its branch is on a dim line under each resident in the sidebar while they all fit, cut
in its middle when long, and left off when it only repeats the name.
`BRANCH_PREFIX=you/` in the config leaves that prefix off there. Its tags follow the branch on
that line, and in full in the title. The one on screen is drawn whole while there is room: its
name and its dim line wrap over up to three rows instead of being cut. `gensokyo tag Reimu
pr=#123 ci=green` sets tags, `ci=` removes one and `--clear` all, and `gensokyo tag Reimu` lists
them. A resident has at most 4, kept through a resume or a restart; a key is up to 12 of `a-z`,
`0-9`, `_` and `-`, and a value up to 24 letters, digits and `_.:/#@-`, so a tag is never free
text.
Inside the resident, gensokyo draws its own one-line status line; `STATUSLINE=user` in the
config runs your own `statusLine` command instead, with the same input.

**Away from the Mac.** With `REMOTE_CONTROL=on` in the config, every Claude Code resident starts
with Claude Code's Remote Control, under its own name: the Claude app on your phone and
claude.ai/code list it, and a prompt or an answer can be given there while it stays in the shrine.
Once it has had a prompt, a recall, a renew or a comeback keeps its link, which `list --json` gives
as `remote`. It is off by default, since whoever holds your claude.ai login can then type into every
resident; it needs that login (not an API key), a Claude Code that takes `--remote-control` (2.1.306
does; an older one may refuse the flag, and the resident not start), and the Mac awake and online.
The setting is read at each launch, so `gensokyo renew Marisa` brings it to a resident already
running, and `doctor` says whether it is on. A ritual's runs of their own (`target: new`) don't take
it, so claude.ai is not filled with them; a persistent ritual's session does. Nor do headless runs
and cloud sessions. Claude Code's own `/remote-control` turns it on in one resident until that one
starts again. On the web, a permission prompt's main button is "Always allow", which lasts the
session; "Allow once" is under its arrow.

## Spell cards

A **spell card** is a prompt in a file. `Ctrl-] c` asks which card, then who gets it —
everyone, everyone who needs you, everyone resting, everyone an error cut off, or one resident,
starting on the one on screen — and types it into each one's prompt as if you had typed it
there. Five ship with gensokyo:

| Card | Its summary |
|---|---|
| `Spirit Sign "Status Report"` | three lines from every resident: what you are on, where it stands, what is next |
| `Border Sign "Sync Up"` | every resident tells the others what it is on, and raises any overlap with the one it affects |
| `Review Sign "Second Opinion"` | another resident reviews your uncommitted diff, and you iterate until it says LGTM |
| `Time Sign "Wrap Up"` | summarize the session, leave the tree clean, then go quiet |
| `Revival Sign "Carry On"` | whoever an error cut off mid-turn checks what landed, then carries on (cast it at failed) |

![The cast dialog over the shrine, asking which spell card](docs/cast.svg)

Your own go in `~/.config/gensokyo/spellcards/<name>.md`, and a card of yours shadows a shipped
one of the same name. The name is letters, digits, `.`, `_` and `-`, starting with a letter or
digit. A little frontmatter is optional; the rest is the prompt:

```markdown
---
title: Moon Sign "Test It"
summary: run the tests and say only whether they pass
peer: required
---
Run the test suite in {cwd} and tell me in one line whether it passes. Then ask {peer}
whether it agrees, and say that its reply must come back to you as a SendMessage
addressed to {self}.
```

`{self}` is the resident's own name, `{cwd}` its directory, `{residents}` the other live
residents (or `nobody`), and `{peer}` the resident you pick after the target. A card with
`peer: required` is a **pair card**: it goes to one resident, and the shrine asks whom it talks
to. A frontmatter line that means nothing (`pear: required`) keeps the card from being cast,
and the picker says why.

Residents talk to each other with `SendMessage`, and Claude Code keeps no thread of an
exchange, so a card that asks for an answer has to say that **the answer comes back as a
`SendMessage` addressed to `{self}`**. Told only what the reply should look like, the resident
asked writes it into its own screen, where the one waiting never sees it.

Casting never types into a resident that has something open — a permission dialog, a
question of its own, the trust dialog of a new directory — because the Enter after the card
would answer the dialog. Nor into one where you have half typed a prompt: the card would go in
with it, as one prompt, until you send that or clear it with Ctrl-C (a line emptied with
Backspace still counts, since gensokyo doesn't read it, and so may a plan's feedback or other
words typed at a dialog, if no arrow or Tab came first or they have a number in them). Nor into one that another card or a
ritual's prompt is still going into, until its prompt is in. A busy resident still takes a
card, which Claude Code queues; if a dialog opens over the card before its Enter, the Enter is
held and the card stays in the input line, unsent. Those residents are named
and left out, and a card that does not show up in a resident's prompt is reported as not sent:

```
$ gensokyo broadcast status-report all
cast Spirit Sign "Status Report" on Reimu and Sakuya; Marisa has a dialog waiting for you; left out
```

From a shell, `gensokyo broadcast` alone lists the cards; the targets are `all`, `awaiting`,
`idle`, `failed` or residents by name, slot or id, and `--with Sanae` names a pair card's peer.
`failed` is everyone whose last turn ended on an error (the Mac slept, the login lapsed) and
who has had nothing since: no prompt, no `/clear`. The result says what stopped each one, as
Claude Code named it, so one whose login lapsed shows as that and not as a stall worth casting
at again:

```
$ gensokyo broadcast carry-on failed
cast Revival Sign "Carry On" on 3 residents; Reimu, Marisa and Sakuya stopped on rate_limit; Mystia has a prompt half typed into it (Ctrl-C there clears it); left out
```

## Roles

A **role** is a paragraph added to a resident's system prompt when it is summoned: a standing
way of working that `/clear` and `/compact` keep, where a first prompt is gone after either.
The summon dialog asks for one after the name, with the arrow keys, and for words of your own
to go with it ("focus on the SQL layer"); either, both or neither. Five ship with gensokyo:

| Role | It |
|---|---|
| `reviewer` | reviews a diff, branch or PR, changes nothing, and reports a verdict (`LGTM`, `LGTM with nits`, `CHANGES NEEDED` or `BLOCKED`) on its first line, then confirmed findings, each graded, with file, line and a failing case |
| `implementer` | makes the change asked for and only that, tests it, and reports what changed and how it was checked |
| `debugger` | reproduces the failure, finds the cause, fixes it with a test that fails without the fix |
| `researcher` | answers a question with evidence and changes nothing |
| `chief-of-staff` | coordinates instead of coding: hands work to helpers in the roles above, checks it, and keeps you briefed |

Your own go in `~/.config/gensokyo/roles/<name>.md`, and one of yours shadows a shipped one of
the same name. The file is the text as it stands, after an optional `---` block. Its words join
the system prompt after gensokyo's own paragraph and before yours, and add to Claude Code's own
system prompt rather than replacing it. From a shell, `gensokyo new --role reviewer
--system-prompt "…"` does the same, and `--role` also takes a file by its path.

A role of yours whose block says `ledger: resident` keeps a **ledger**: a file in
`~/.local/state/gensokyo/ledgers/` for each resident name and project, so two residents in one
repository keep two, and one summoned again under the same name, in any worktree of it, finds
its own. It holds only what is in flight (helpers still out and where they work, decisions and
commands waiting on you, what the next step needs), done work shrinks to a line, and a task
tracker you keep elsewhere is named there, not copied. Its system prompt names the file, which
it may read and edit without asking, and after a `/compact` or `/clear` it is told to read it
again. No shipped role keeps one, and a helper never does.

A resident keeps the system prompt it started with: Claude Code records it with the
conversation, so a recall brings the same one back even if the file has changed since, until
the conversation is compacted. The role file is looked up again at a recall; if it has gone, a
conversation still comes back with the prompt it recorded, and one with nothing to resume is
refused. A lead can summon its helpers in a role, and a
ritual's runs take one with `role:` (below).

## Rituals

A ritual is standing work on a schedule: a markdown file that says when to run, where, and what
to ask. The daemon's clock checks the schedules every twenty seconds, and a ritual that has come
round is summoned as a resident of its own, which you can watch, take over or ignore. The
resident on screen keeps the focus.

```
~/.config/gensokyo/rituals/slack-morning.md

---
name: slack-morning          # the file's name
description: Morning Slack triage
schedule: "3 9 * * 1-5"     # five cron fields, local time; or @hourly … @yearly, "every 30m", "every 2h"
cwd: ~/dev/mozart
model: haiku
allowed_tools: ["Read", "Grep"]
enabled: true
---
Check Slack for anything addressed to me since your last run, summarize what
needs a reply, and list the open questions.
```

The shortest way to one is to ask a resident: *"every weekday at 9:05 check Slack for messages
to me and summarize them"*. Its `gensokyo-ritual` skill says back what it is about to schedule,
where, and what it will need permission for, and writes the file once you agree. It arrives
paused: resume it with `gensokyo ritual enable` or the timetable, both of which show what each
run may do without asking (mode, tools, MCP config, probe). "Pause that" and "what have I got
scheduled?" work the same way.

- **`target`**: `new` (the default) is a fresh session per fire. `persistent` keeps one session
  for the ritual: the first fire starts it and every later fire is typed into it, recalling it
  first if it has left. `target: <name>` types the prompt into a resident you run yourself.
  `target: branch` (with `when`) types into whichever resident works on a branch, below.
  A fire that cannot be delivered says so in the journal and as a notification.
- **`deliver`** (with `persistent` or a resident's name): `idle`, the default, holds a fire until
  its resident is idle: its turn over (10 s since it was last heard from), no dialog or question
  open, nothing half typed into it. Whether it is on screen makes no difference. A newer fire takes
  the place of one still held, and 4 h after the first of them the fire is dropped, with what held
  it; the journal says `held`, then `sent` or `not sent`. When what holds it is yours to clear (a
  dialog, or text typed and not sent), a notification says so. Text typed and not sent counts until
  a prompt goes in, Ctrl-C with no turn running and no dialog open, `/clear`, or the Enter that runs
  a `/` or `!` command. Fires for one resident go in one at a time, each after the turn the last one
  started. A resident that has not come up within a minute (not yet seen by Claude Code's session
  list, or, for Codex, its title, as at the trust dialog) is given up on. `deliver: now` types it in
  at once, mid-turn too, where Claude Code queues it, and gives up on a dialog instead of waiting.
- **`model`**, **`effort`**, **`mode`** (the permission mode), **`allowed_tools`** and
  **`mcp_config`** (a file of MCP servers, as `claude --mcp-config` takes) are what a run starts
  with. A ritual that reads Slack or mail needs its MCP server: a claude.ai connector, the
  `cwd`'s own Claude Code setup, or `mcp_config`.
- **`role`** (with `target: new` or `persistent`): a role for every run's system prompt, by name
  or a file's full path, as [Roles](#roles) describes. A persistent ritual's session keeps the
  role it was started with, as it keeps its model.
- **`agent: codex`** (with `target: new` or `persistent`): its runs are Codex, as
  [Codex](#codex) describes.
- **`headless: true`** (with `target: new`): no resident at all; the run is a `claude -p` (for
  Codex, `codex exec`) in the background, what it said goes to a log beside the ritual's notes, and
  a run still going after an hour is stopped. Nobody is there to answer a permission prompt, so what
  it needs goes in `allowed_tools` (for Codex, its `mode`); the log names any tool it was refused
  (for Codex, only in what the run says).
- **`worktree`** (with `target: new`): every run works in that worktree of `cwd`'s repository,
  made the first time as `new --worktree` makes one, and in the same subdirectory as `cwd`. One
  checkout for all its runs, so not with `overlap: parallel`.
- **`keep`** (with `target: new`): how long a finished run's resident stays, `2h` by default
  (`30m`, `1d`); idle time, so typing in it starts the count again. `keep: forever` leaves it to
  you.
- **`overlap`** (with `target: new`): a fire while the last run is still going is skipped;
  `parallel` runs a second one beside it and `queue` runs it as soon as the first is done (one
  deep, dropped after an hour).
- **`catch_up`**: a fire missed while the machine slept or the daemon was down is made up once,
  for the newest miss within a week; `catch_up: false` makes up nothing.
- **`when`**: a probe, which turns the schedule into a polling interval. Each fire runs the
  probe first, in the ritual's `cwd` with a 60 s limit, and starts a run only when its output
  differs from what it printed for the last run that started. Output that has not changed
  starts nothing and goes in no journal. A probe that fails (a non-zero exit, the limit, over
  256 KB of output) starts one run, and its recovery another. The run reads the output from
  `probe.out` in the ritual's directory, and why it failed from `probe.err`; neither goes into
  the prompt (but see `target: branch`). The probe finds its own last output through
  `GENSOKYO_PROBE_LAST`. A probe runs outside Claude's permissions, so it must be an executable
  in the config dir's `probes/` or the shipped `share/probes/`, named without a path (`when:
  gh-prs`, or `when: "my-probe --flag"` with arguments), and not a link out of there. That only holds while no resident can write
  those directories: keep them outside every resident's `cwd` if it runs with edits accepted.
- **`target: branch`**: its probe prints one JSON object, `{"<repo>:<branch>": {facts}}`, the
  repo as the path of `origin`'s URL (`owner/repo`, matched ignoring case), and each branch's
  facts go to the resident working on that branch of that repo, a worktree or a `cd` included
  (`list --json` `here`). A fork or a renamed repo has its own path, so a key reaches only a
  clone whose `origin` is that repo. The prompt is the ritual's body with `{branch}`, `{key}`,
  `{facts}` (`ci: FAILURE@1a2b3c4, threads: 3`) and any `{_name}` filled in. A branch is told
  only when one of its facts is new, and then all of them are listed, the new ones first: the
  same facts again are not news, a fact going away sends nothing, and its return does. A held
  fire for a branch that has left the output is dropped. A fact named `_name` is context, never
  news. This is the one place a probe's output reaches a prompt, so a value must be a short
  token (letters, digits, `_.:/#@-`, at most 200) and a name lowercase; anything else is left
  out, each journaled once. Tokens can still spell words, so a probe passes only what it works
  out itself (states, counts, hashes, numbers), never a name or label someone else chose. A
  probe that cannot find out exits non-zero rather than print a partial or empty answer: a
  branch missing from it has its next facts all new. Nothing ships for it; the ritual skill has
  a GitHub-PR probe to copy.
- **`quiet: true`** (with `target: new`): its runs' finished turns neither ring nor turn gold.
  Their permission prompts still do.

A ritual whose settings don't fit together (a `headless` one with `target: persistent`, a
`cwd` its agent was never trusted in) does not fire, and `gensokyo ritual` and the timetable
say why. A run that stopped at the trust dialog would sit there, and every later fire would skip
itself as still going.

**Watching your pull requests.** Ask a resident to *"watch my PRs"*. It publishes a private
page on claude.ai, and adds a ritual on the shipped `gh-prs` probe, which asks GitHub every five
minutes. When something has changed, a short quiet haiku run copies the new list to the page,
and an open page redraws by itself, on the phone too. The page groups your open pull requests by
what each needs from you: failing checks, changes requested or conflicts first, then ready to
merge, then waiting on others. The list carries the day's date, so there is one run a day even
when nothing changed, and a page whose date is two days old says it has not been checked since.
While GitHub can't be reached the probe prints the last list as it was, which starts nothing.

Every fire of `new` or `persistent` names the ritual's own `memory.md` in its prompt, so a fresh
session per run still knows what it handled last time; every run may write it. A resident named
by `target` gets the prompt alone.

By hand, or to see what is there:

```sh
gensokyo ritual                      # what is scheduled, when each fires next, and why one is not firing
gensokyo ritual new nightly-checks   # a commented template in $EDITOR; it arrives paused
gensokyo ritual add --name standup --schedule "0 9 * * 1-5" --cwd ~/dev/x --prompt-file - <<'EOF'
…
EOF
gensokyo ritual run nightly-checks   # fire it now, to see what it stops to ask
gensokyo ritual log nightly-checks   # its fires, skips and complaints (-n N, --all), and the newest headless log
gensokyo ritual disable slack-morning  # and enable
gensokyo ritual remove standup       # the file, its notes and its journal, for good
```

`ritual add` takes every setting above as a flag (`gensokyo help ritual add`); it is what the
skill runs. `gensokyo ritual list --json` is the listing for scripts.

`Ctrl-] t` is the **timetable**: every ritual with when it fires next; pick one for its
schedule, its last run, what each run may do without asking, what is wrong with it if
anything, and run now, pause or resume, and remove (which asks). The ritual that fires next is
always on the sidebar's `⏲` line.

Three examples ship paused in `share/rituals/`: `slack-morning`, `nightly-checks` and
`inbox-zero`. `gensokyo ritual edit slack-morning` makes a copy of yours and opens it; each
names a directory that is not on your machine, which is the line to change first. A shipped
example can't be removed, only disabled; removing your copy brings the paused original back.
Run a new ritual by hand once before leaving it to the clock, and add what it asks permission for to
its `allowed_tools` (for a Codex one, widen its `mode`): each fire is a fresh session, and an answer
given to one does not carry over.

Rituals fire only while the daemon runs, and on a machine that is awake. A laptop whose lid was
shut through a fire makes it up at the next tick after it wakes. A run keeps the Mac awake while
it goes (`Ctrl-] w`); a ritual waiting for its time does not.

## Cloud sessions

A **cloud session** is Claude Code working on a task on claude.ai, on a branch of a GitHub
repository, while you do something else. gensokyo starts one with `claude --cloud` and keeps it
in the sidebar as `☁ name`. It has no process and no screen here: claude.ai runs it, and its
link takes you there.

```sh
gensokyo new --cloud --prompt "fix the flaky login test"   # from the branch here, as pushed
gensokyo new --cloud --worktree flaky --prompt-file task.md   # a new branch, pushed first
gensokyo new --cloud --env env_01… --prompt "…"           # another environment than CLOUD_ENV
```

- **The repository.** Origin must be on github.com. Behind an SSH host alias
  (`git@github.com-me:…`) claude.ai gets a copy with no remote, so the session could not push:
  gensokyo refuses and says how to set a plain fetch URL (pushes may keep the alias).
- **The branch.** The session starts from origin's copy of your branch, so the branch must be
  pushed, with origin where yours is. With `--worktree`, its new branch is pushed for it first. The
  session works on a `claude/…` branch of its own.
- **In the shrine.** In the summon dialog, the role list's last entry is "a cloud session": what
  you type is its task. `close` takes it out of the sidebar; the session goes on at claude.ai
  (archive it there). A restart, a logout or a crash bring it back; quit leaves it departed,
  and `resume` brings it back.
- **Followed.** The daemon reads the session's log with a courier: every 40 s while it starts or
  works (every minute after five), and every 10 minutes once quiet for half an hour (hourly a
  day after its last event). A turn that leaves a command or a watch running in the background
  keeps it working until that work is back (or half an hour passes with no word of it). An
  idle one is not read, as each read costs a little of your plan: `cloud say` reads it again,
  and so does putting it on screen or coming back to the terminal with it there (once a minute
  at most), in case you went on with it on the web. A turn that ends is told with its link and
  counted as a resident's, so `gensokyo wait` and `gensokyo read` work on it. The answer is the
  log's, which cuts it at about 2000 characters: the rest is on claude.ai. A session archived
  or deleted there departs. A session waits its turn while three couriers are out.
- **On screen.** Its pane says `starting`, `working` or `idle`, and shows its link, the
  repository, `base → branch` (`?` until its branch is found: the `claude/…` branch on origin
  whose newest commit carries its `Claude-Session:` line), and the last answer. Enter or a
  click on the link opens it in the browser, `s` says something to it, `x` closes it.
- **By name.** `gensokyo cloud say NAME "…"` is its next turn, `gensokyo cloud log NAME` a page
  of its log, `gensokyo new --teleport NAME` takes it over here.
- **As a helper.** A lead in `auto` or `bypassPermissions` mode (a cloud session runs its tools
  unasked) may start one as its helper, counted with its others. It waits on it and reads it (with
  its link) as any helper, and says more to it with `cloud say`, not `say`; it can say nothing to
  anyone else's session or a routine's run. Its log and taking it over stay yours.

## Cloud routines

A Claude Code **routine** is a prompt that claude.ai runs on its own schedule, in a cloud session,
with the GitHub repositories and claude.ai connectors it is given. It runs while the Mac is off,
but nothing on the Mac is within its reach. It reports through what it does: a Slack message, a
PR comment. gensokyo makes routines, watches them and links you to their runs. What a run read
reaches a resident only when you take the run over (`new --teleport`): then its whole
conversation is the resident's, to act on.

```sh
gensokyo cloud watch on              # off until you say: each look is a short haiku `claude -p`
gensokyo cloud                       # the routines, their next runs and newest run's link
gensokyo cloud add digest --schedule "0 9 * * 1-5" --prompt-file p.md --connector Slack
gensokyo cloud show digest           # its schedule, model, repos, connectors, environment, prompt
gensokyo cloud resume digest         # shows it, asks, then starts it; also pause, run
gensokyo cloud open [digest]         # its newest run in the browser, to read or continue
gensokyo cloud say digest "and the PRs?"  # its newest run's next turn; told when it ends
gensokyo cloud log digest            # a page of its newest run's log
gensokyo new --teleport digest       # its newest run's conversation, as a resident here
```

- **The watch.** With it on, the daemon lists the routines hourly and after each one's time.
  Their runs show in the timetable as `☁` rows, and a turn that ends rings with its link. A
  run neither idle nor heard from for a day is `stale`: looked at no more until you say
  something to it or its routine fires again, and its end, found then, rings nothing.
- **Couriers.** Every call to claude.ai is a courier: a `claude -p` given only the
  `RemoteTrigger` tool and a hook that allows that one call. The reply is read from the tool's
  own result. gensokyo holds no token.
- **What `add` makes.**
  - The schedule is cron in local time. It is turned into the one UTC cron that keeps it all
    year, or refused when there is none.
  - The routine arrives **paused**, with exactly the connectors named.
  - Every tool of each connector runs unasked, writes too.
- **The config.** `add` needs the cloud environment, `--env env_…` or `CLOUD_ENV=env_…` in the
  config, and a `CLOUD_CONNECTOR_<name>=<uuid> <url>` line for each connector. Claude Code's
  `/schedule`, outside gensokyo, lists both. A name already on claude.ai is refused.
- **Residents.**
  - They make routines through the `gensokyo-cloud` skill, and may show and pause them.
  - Resuming, running, saying something to a run, reading its log and taking it over are
    yours.
  - `RemoteTrigger` is turned off for residents, and for any `claude` a resident starts by
    name.
- **Taking a run over.** `new --teleport`, or in the summon dialog the role list's last
  entry, "a cloud run, taken over", copies a run's conversation into a resident here,
  in the directory you summon it in (a checkout of the run's repository, for one that has
  one). The run goes on by itself on claude.ai. The resident has a resident's tools, hooks and
  system prompt (a role and words of your own too, from the command line), not the run's:
  each of its launches builds the system prompt afresh (`--system-prompt-snapshot off`), so
  its role file must still be there. Recalled before anything was copied, it copies the run then.
- **Deleting** a routine, or editing one, is done on the web, at claude.ai/code/routines.

## Helpers

Ask a resident to *"get a couple of helpers to …"* and its `gensokyo-lead` skill summons other
residents for the parts, briefs each, waits on them in the background, reads their reports and
closes them; a follow-up is `gensokyo say <helper> "<words>"`, for a Claude Code helper and a
Codex one alike. A resident it summons is its **helper**, and it the helper's **lead**; the sidebar
draws helpers under their lead on a tree line (`├`, `└`), and `j`/`k` go through them in that
order.

**Worktrees.** `gensokyo new <dir> --worktree <name>` summons into
`<repo>/.claude/worktrees/<name>` under the main checkout (from inside another worktree too),
where Claude Code keeps its own, on branch `<name>` (with
`BRANCH_PREFIX` from the config in front, or `--branch`). An existing worktree of that name is
reused. A branch only the remote has is checked out tracking it, to review a pull request (a
single-branch clone gets it added to `origin`'s fetched branches); a new
one starts from the remote's default branch, fetched first, or `--base`. A new worktree gets
the files git ignores that a `.worktreeinclude` at the repository's top names (`.gitignore`'s
syntax, the file Claude Code reads for its own worktrees), cloned on APFS from the main checkout: a
vendored dependency, an `.env`. Nothing is copied that the new branch does not ignore too, over
what it has, through a link, or into a reused worktree, and what was left out is in the summon's
note. Started from a
subdirectory of the repository, the resident works in the same one inside the worktree. A
branch checked out elsewhere is refused, and so is a worktree whose directory is gone or whose
checkout was cut off, with the git command that clears it. The summon dialog asks for a worktree after the role
when the directory is in a git repository; leaving it empty works right there. gensokyo never
removes a worktree: `git worktree remove` is yours. It does not use `claude --worktree`, whose
`/exit` stops at a keep-or-remove question. A lead's skill gives each helper its own this way.

A lead has at most 10 live helpers (`HELPERS=` in the config), its cloud sessions counted, and
a helper can't summon, though it keeps Claude Code's own subagents. A helper's finished turn is quiet while its lead waits on
it or is busy, since the lead will read it; it rings once the lead's turn ends without having
done so. Its permission prompts and questions always ring: only you can answer them. A helper
whose lead has left for good is closed after two hours idle (a cloud session once its turn
ends); a lead recalled before then keeps it.

## Codex

OpenAI's Codex can be a resident too: `gensokyo new ~/dev/x --agent codex`, from a shell (the
summon dialog starts Claude Code). It runs `$GENSOKYO_CODEX`, else the first `codex` on `PATH`,
else the ChatGPT app's: `/Applications/ChatGPT.app/Contents/Resources/codex-cli/bin/codex`, or
`Resources/codex` in older versions of the app. `-m` reaches it as `-m`, and `-e` as
`-c model_reasoning_effort=…` (one word). It takes no `--allowed-tools`, and is never a cloud
session or a run taken over. Its hooks, gensokyo's words and its mode go in as flags; nothing in
`~/.codex` is written. The permission mode becomes Codex's sandbox and approvals:

| `-p` | Codex runs with |
|---|---|
| `plan`, `default` | `-s read-only -a on-request` |
| `acceptEdits` | `-s workspace-write -a on-request` |
| `auto` | `--approve-for-me` (sandbox from its config): Codex's reviewer answers its requests |
| `bypassPermissions` | `--dangerously-bypass-approvals-and-sandbox` |

With none, Codex's own config decides (a helper takes its lead's). Codex's sandbox keeps git's own
files read-only, so outside `bypassPermissions` a Codex resident is told to leave its changes
uncommitted, and a lead commits its helper's work.

- **Trust.** A lead's Codex helper, and a Codex ritual's resident, need a directory Codex
  trusts: `[projects."<dir>"] trust_level = "trusted"` in `$CODEX_HOME/config.toml` (`~/.codex`
  by default), for it, or for the main checkout it lies inside (no directory above counts), as
  Codex writes once you trust it there.
- **Hooks.** Every resident's launch passes `--dangerously-bypass-hook-trust`, with gensokyo's hooks
  as `-c hooks.<Event>=…`, so Codex does not hold them for review. Any other hook Codex has enabled
  then runs unreviewed too. `notify` is left alone. `gensokyo doctor` lists what it found:
  `hooks.json`, `[hooks]` in `config.toml`, and enabled plugins that declare hooks; a project's
  `.codex/` is not read.
- **What it is told.** gensokyo's paragraph, then a role and your words, as its
  `developer_instructions`: its name, and for a helper who its lead is and that its last message
  is its report, since it can message nobody. It gets none of the skills, so it is not set up to
  lead helpers, and it can't be a pair card's peer.
- **In the shrine.** Its state comes from its hooks and its terminal title; an approval is a
  permission prompt, counted in `needs`. Its sidebar line has its model, by Codex's name, and its
  context. It has no status line, cost or cache rate, and adds nothing to the usage bars. `wait`,
  `read` and `close` work as for Claude Code; `renew` does not.
- **`say`** runs `codex queue`: Codex takes the words as its next prompt once its turn is over.
  It refuses before the first prompt (Codex names its thread then), and after an interrupted
  turn until someone types in its pane.
- **Coming back.** A recall, and the comeback after a crash or a stop, resume the same thread
  (`codex resume`) while Codex still keeps it under `$CODEX_HOME/sessions/`, and otherwise start
  afresh under the same name. A resumed thread keeps the instructions it started with. Words
  queued for its thread that had not run yet go in once it is up, unless its last turn was
  interrupted.
- **Rituals.** `agent: codex` (`ritual add --agent codex`); a headless run is `codex exec`. A run
  writes its notes, so its mode must be `acceptEdits`, `auto` or `bypassPermissions`.
  `allowed_tools`, `mcp_config` and a resident or `branch` as target are refused.

## What residents are told

Almost nothing, on purpose: a resident's context window is your budget. Each Claude Code one is
launched, without touching `~/.claude`, with `--plugin-dir share/plugin` and a short
`--append-system-prompt`: the name it lives under, that the first message of an exchange with
another session is the `gensokyo-peers` skill's to write, that standing schedules are
gensokyo's (Claude Code's own `CronCreate`, `CronList`, `CronDelete` and `RemoteTrigger` are
turned off for residents and headless runs), and that helpers are the `gensokyo-lead` skill's. A helper hears
instead who its lead is, and that its last message is its report. A [role](#roles) and words of
your own come after that paragraph, only when you ask for them. A lead whose conversation a
`/compact` or `/clear` has just taken is told its helpers again, in one line each: its name,
whether it is working, resting, at a dialog or departed, where it works, and whether a turn it
ended has not been read. That is all: nothing a helper wrote, and nothing for anyone else. The four skills carry what a
click cannot: `gensokyo-peers` writes an opening message that says who is asking, what is
wanted, the round cap and the reply address; `gensokyo-ritual` turns "every weekday at 9:05"
into a ritual file; `gensokyo-cloud` makes a routine on claude.ai, paused; `gensokyo-lead`
briefs helpers, waits on them and reads their reports. Only
a skill's description sits in a resident's context; the rest is read when it is used.

A `claude` a resident or headless run starts by name is gensokyo's (first on its PATH): it runs
the next `claude` on PATH with those four tools denied in the `--settings` it was given, so a
resident cannot get them back that way. A path straight to the real one gets past it.

## Scripting

Everything the shrine does is also a command, and the commands are the interface for scripts
and for the residents' own skills:

```sh
gensokyo list [--all] [--json]          # who is here: slot, state, directory, model, context
gensokyo new ~/dev/x -n Marisa -m haiku # summon; also -e effort, -p permission mode, --prompt,
                                        #   --prompt-file FILE|-, --allowed-tools TOOL, --json
gensokyo new ~/dev/x --role reviewer    # with a role (Roles); --system-prompt TEXT, your own
gensokyo new ~/dev/x --worktree fix     # in a worktree of its own (below); --branch, --base
gensokyo new ~/dev/x --agent codex      # OpenAI's Codex instead (Codex)
gensokyo resume Marisa                  # bring a departed one back (list --all shows them)
gensokyo banish Marisa [Sanae …]        # hang up: HUP, then TERM, then KILL
gensokyo close Marisa [Sanae …]         # ask it to /exit; a departed one leaves the sidebar
gensokyo renew [Marisa …]               # start again on the installed claude, once it rests
gensokyo broadcast status-report all    # cast a spell card
gensokyo wait Marisa Sanae --any        # until they have news: a turn ended, a dialog, gone
gensokyo read Marisa [--screen]         # its last answer, kept after it leaves; or its screen
gensokyo say Marisa "and the tests too" # its next prompt: typed into Claude Code, queued for Codex
gensokyo ritual …                       # the rituals (above)
gensokyo cloud …                        # the routines on claude.ai (above)
gensokyo quit                           # everyone /exit, then the daemon stops
gensokyo restart                        # a new daemon, the same residents
gensokyo awake [on|off]                 # keep the Mac awake while residents work; alone, whom for
gensokyo tag Reimu pr=#123 ci=          # set and remove its tags; alone, list them
gensokyo help <command>                 # every command has its own
```

A resident is named by its name, its slot or its id. `list --json` is an array with one object per
resident: `id`, `name`, `agent` (`claude` or `codex`), `slot`, `cwd` (where it was started), `here`
(where it works now, when that is elsewhere), `pid`, `state` (`busy`, `awaits`, `asked`, `resting`
or `departed`), `detail` (what it waits for), `blocked` (why nothing may be typed into it now),
`finished`, `owner` (its lead's id), `turns` and `needs` (turns ended and dialogs opened, ever),
`mode`, `branch` (at `here`), `telemetry`, `outdated` (the installed Claude Code version, when it
runs another), `renewing`, `tags` (an object, in the order they were set), `remote` (its Remote
Control link, from a moment after it starts), and for a departed one `departed` (epoch seconds),
`exit` and `signal`. `new --json` prints the new resident the same way.

`wait` holds until each resident named has news (`--any`: one of them), or only the kind
`--until done|needs|gone` names, for at most `--timeout` (`30m`). It prints one JSON line per
resident: `id`, `name`, `state`, `turns`, `needs`, `news` (whether it had any), and how its last
turn `ended` (`stop`, `failed`, `interrupted` or `unreported`) with the first line of its
`answer`; `read` has the whole answer. From your shell a wait counts from the moment it starts.
From a lead about its own helpers it counts from what the lead was last told, so a turn that
ended before the wait still counts.

Commands exit 0 when done, 1 with a `gensokyo:` line on stderr when not, and 2 on a usage
error; `wait` exits 3 on its timeout and 4 when the daemon went away (a restart: wait again).

Run from inside a resident, these have a resident's rights rather than yours. Residents get
`GENSOKYO_RESIDENT` (their id) and `GENSOKYO_SOCKET` in their environment, and that is how the
daemon tells them apart. A resident can list, summon, cast and keep rituals as its skills do.
It can close, banish, recall, renew, `wait` on, `read` or `say` anything to only its own
helpers, tag only itself and its helpers, and it can't `quit`, `restart` or turn keeping awake
on or off. A helper it summons works in its permission mode or a narrower one, and may be let
use only `Read`, `Glob`, `Grep`, `WebSearch` and `WebFetch` without asking. A ritual it adds
arrives paused, and only you resume, run or `ritual edit` one; its MCP config must already be
in the config dir. Its file tools are refused in the config dir, where rituals, probes and MCP
configs run later with nobody watching. It can't type into, show or resize any screen either:
the screens and keyboards are yours. A card it casts at `all` leaves it out, and the helpers of
other residents. Its `new` refuses a directory Claude Code was never trusted in, because nobody
would be there to answer the trust dialog. The daemon runs as you, so these rights keep a
resident from slips, not from setting out to get round them.

Under the commands is a socket (`run/gensokyo.sock`, one JSON object per line, `src/proto.rs`).
It is not an interface: its protocol changes between builds, and a client speaking another
version of it is refused. Script against the commands.

## Files

- `~/.config/gensokyo/`: `config` (`KEY=value` lines), `spellcards/`, `roles/`, `rituals/`,
  `probes/`.
  `GENSOKYO_CONFIG_DIR`, else `$XDG_CONFIG_HOME/gensokyo`.
- `~/.local/state/gensokyo/`: `residents/` and `departed/` (one JSON record each), `answers/`
  (each resident's last answer), `daemon.log`, `run/` (the socket and locks), and each ritual's
  notes, journal and probe output. `GENSOKYO_STATE_DIR` moves it. `daemon.log` moves to
  `daemon.log.1` past 5 MB. A departed record, and its answer, is forgotten once it is more than
  30 days old and over 100 others have left since; a ritual keeps its newest 50 runs. A headless
  run's stderr is cut to its first 1 MB once it ends.

## Building and developing

```sh
git clone https://github.com/bubiche/gensokyo && cd gensokyo
scripts/ghostty.sh                       # the pinned Ghostty source into vendor/, checked; again whenever its pin changes
cargo build --release                    # target/release/gensokyo, linked against system libraries only
cargo nextest run                        # the suite, about 25 s (cargo test works too, slower)
cargo clippy --all-targets -- -D warnings
cargo fmt
```

Put `target/release/gensokyo` on your `PATH`; a symlink to it is fine, and finds the shipped
names, cards and rituals in the checkout it was built in (`GENSOKYO_SHARE` points elsewhere).
After a rebuild, `gensokyo restart` replaces the running daemon with the new binary and brings
every resident back into its own conversation. Run it from a terminal of your own, not from
inside a resident.

CI runs the suite, clippy and fmt on macOS. The tests start real daemons on the stub in
`tests/stub-claude`, which stands in for `claude` (hooks, the registry, `/exit`), and
`tests/stub-codex` for `codex`, each in a state directory of its own under `target/`, so nothing
touches yours and no Claude Code or OpenAI login is needed. A changed screen snapshot fails its test
and leaves a `.snap.new` beside the old one in `tests/snapshots/`; read it, then `cargo insta
review` (cargo-insta) or rename it over the old. The install, update and uninstall tests package
this build with `scripts/release.sh` and run the shipped scripts in a home of their own, with a
stand-in `launchctl`. One test loads a real launchd agent under a `dev.gensokyo.test.*` label and
boots it out again: it is left out unless asked for, with `cargo nextest run --test login
--run-ignored ignored-only`.

A release is a `v<version>` tag matching `Cargo.toml`: the release workflow builds the arm64
tarball with `scripts/release.sh`, installs it into a scratch home, and publishes it with
`SHA256SUMS`, `VERSION`, `install.sh` and `uninstall.sh`. `scripts/release.sh` alone builds the
same into `dist/`.

- `src/daemon/`: the daemon, on one thread: the shrine, each resident's PTY and emulator
  (libghostty-vt), the socket, hooks, spell cards, helpers and the ritual clock.
- `src/client/`: the shrine's screen (ratatui), keys, mouse and selection.
- `src/cli/`: the commands; `src/proto.rs` is the socket's NDJSON.
- `src/vt.rs`: the emulator adapter; `src/ritual/` and `src/card.rs` the two file formats.

`GENSOKYO_CLAUDE` points at another `claude`, `GENSOKYO_CODEX` another `codex`,
`GENSOKYO_CLIENT_LOG` writes the client's own trace, and `daemon.log` has one JSON line per event,
panics included.

## License

MIT (`LICENSE`). A release also carries Ghostty's license (`LICENSES/ghostty.txt`), whose
terminal emulator is built into the binary.
