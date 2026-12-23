//! What a resident is started with: the `claude` argv, the injected `--settings`, and an
//! environment built from scratch.

use crate::proto::Agent;
use serde_json::{Value, json};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// Refused in every resident: CronCreate schedules into a store that dies with the session, and
/// with it gone CronList and CronDelete can only ever answer "nothing scheduled". RemoteTrigger
/// would make, run and resume routines on claude.ai with none of `gensokyo cloud`'s checks. A
/// claude a resident starts by name is refused them too (`crate::shim`).
pub const DISALLOWED: [&str; 4] = ["CronCreate", "CronList", "CronDelete", "RemoteTrigger"];

pub struct Options<'a> {
    /// The resident's id, which its hooks and status line report under.
    pub id: &'a str,
    /// The Claude Code session: `--session-id`, or with `resume` `--resume`.
    pub session: &'a str,
    pub name: &'a str,
    pub model: Option<&'a str>,
    pub effort: Option<&'a str>,
    pub mode: Option<&'a str>,
    pub prompt: Option<&'a str>,
    /// Recall: `--resume <session>` instead of `--session-id <session> --name <name>`.
    pub resume: bool,
    /// A ritual's own flags. They may end in a variadic list, so a flag always follows them.
    pub extra: &'a [String],
    /// A helper's lead, by name.
    pub lead: Option<&'a str>,
    /// The role's words.
    pub role: Option<&'a str>,
    /// Its ledger, for a role that keeps one.
    pub ledger: Option<&'a Path>,
    /// The user's own words for the system prompt.
    pub system_prompt: Option<&'a str>,
    /// The cloud run it is taken over from: its conversation is copied when there is none to
    /// resume. The copy brings the run's recorded system prompt, which Claude Code reuses at
    /// every resume whatever a launch passes; built afresh instead, at every start, it has our
    /// paragraph, the role and the user's words.
    pub teleport: Option<&'a str>,
    /// May take Remote Control, when the config turns it on.
    pub remote: bool,
}

/// This binary, as the hooks and the status line run it.
pub struct Paths<'a> {
    pub exe: &'a Path,
    pub share: &'a Path,
    /// The socket's realpath, which is what the sandbox allowlist matches.
    pub socket: &'a Path,
}

/// The `claude` to run: `$GENSOKYO_CLAUDE` unless empty, else the first on PATH that is not
/// gensokyo's own, which a daemon started from a resident's shell has on its PATH.
pub fn claude(path: Option<&OsStr>) -> Option<PathBuf> {
    if let Some(c) = std::env::var_os("GENSOKYO_CLAUDE").filter(|c| !c.is_empty()) {
        return Some(c.into());
    }
    on_path(path, &crate::shim::dir(), "claude")
}

/// The first program `name` on `path` outside the directory `skip`.
pub fn on_path(path: Option<&OsStr>, skip: &Path, name: &str) -> Option<PathBuf> {
    let real = std::fs::canonicalize(skip).ok();
    std::env::split_paths(path?)
        .filter(|d| d != skip && (real.is_none() || std::fs::canonicalize(d).ok() != real))
        .map(|d| d.join(name))
        .find(|p| executable(p))
}

/// A file anyone may run.
pub fn executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// Whether `agent` kept a conversation for `session` to resume. Claude Code writes one only once
/// a prompt is submitted: `--resume` of any other session exits 1 with "No conversation found".
/// Codex's is its thread's rollout; a resident's own id, before Codex named its thread, has none.
pub fn has_conversation(agent: Agent, session: &str) -> bool {
    if agent == Agent::Codex {
        return super::codex::home().is_some_and(|h| super::codex::has_thread(&h, session));
    }
    let Some(projects) = crate::paths::claude_dir().map(|c| c.join("projects")) else {
        return false;
    };
    let file = format!("{session}.jsonl");
    std::fs::read_dir(projects)
        .into_iter()
        .flatten()
        .flatten()
        .any(|d| d.path().join(&file).is_file())
}

/// Hooks, the status line and the socket allowlist: per session, so nothing in `~/.claude`
/// changes. Claude Code merges this over the user's and the project's own settings; the
/// statusLine key is replaced whole, so the user's `padding` is carried over. `installed` is the
/// version it is for, when known.
pub fn settings(
    p: &Paths,
    id: &str,
    cwd: &Path,
    ledger: Option<&Path>,
    installed: Option<&str>,
) -> String {
    let exe = sh_quote(&p.exe.to_string_lossy());
    let cmd = json!({"type": "command", "command": format!("{exe} _hook")});
    let hook = json!([{"hooks": [cmd]}]);
    let ask = json!([{"matcher": "AskUserQuestion", "hooks": [cmd]}]);
    let mut status = json!({"type": "command",
                            "command": format!("{exe} _statusline {}", sh_quote(id))});
    if let Some(pad) = crate::tele::setting(cwd, "/statusLine/padding").filter(Value::is_number) {
        status["padding"] = pad;
    }
    let mut hooks = json!({
        "SessionStart": hook, "SessionEnd": hook, "UserPromptSubmit": hook,
        "Stop": hook, "StopFailure": hook, "Notification": hook, "PreToolUse": ask,
        "PostToolUse": ask,
    });
    if installed.is_some_and(has_interrupt) {
        hooks["Interrupt"] = hook;
    }
    json!({
        "hooks": hooks,
        "statusLine": status,
        "sandbox": {"network": {"allowUnixSockets": [p.socket]}},
        "permissions": {"deny": config_rules(), "allow": ledger_rules(ledger)},
    })
    .to_string()
}

/// Whether Claude Code `version` has the Interrupt hook. One that does not opens a dialog about
/// the unknown name as it starts, and waits there.
fn has_interrupt(version: &str) -> bool {
    let parts: Option<Vec<u32>> = version.split('.').map(|n| n.parse().ok()).collect();
    parts.is_some_and(|v| v >= vec![2, 1, 335])
}

/// No file tool writes in gensokyo's config dir: a ritual, probe or MCP config there runs later
/// with whatever it says, so it is the user's to write. `gensokyo ritual add` still can, paused.
/// `//` starts an absolute path in a rule; Edit's rules hold for every tool that writes files.
fn config_rules() -> Vec<String> {
    let dir = crate::paths::config_dir();
    let real = std::fs::canonicalize(&dir).ok().filter(|r| *r != dir);
    [Some(dir), real].into_iter().flatten().map(|d| format!("Edit(/{}/**)", d.display())).collect()
}

/// A ledger is outside the project, where reading asks and writing asks again; its own file is
/// the resident's to keep without asking, and nothing else there.
fn ledger_rules(ledger: Option<&Path>) -> Vec<String> {
    let f = ledger.map(|f| f.display().to_string());
    f.into_iter().flat_map(|f| [format!("Read(/{f})"), format!("Edit(/{f})")]).collect()
}

pub fn argv(p: &Paths, o: &Options, cwd: &Path, installed: Option<&str>) -> Vec<OsString> {
    let mut a: Vec<OsString> = vec!["--disallowed-tools".into()];
    // The variadic list ends at the next flag, so it goes first.
    a.extend(DISALLOWED.map(OsString::from));
    a.extend(["--settings".into(), settings(p, o.id, cwd, o.ledger, installed).into()]);
    a.extend(["--plugin-dir".into(), p.share.join("plugin").into_os_string()]);
    // Of two `--append-system-prompt`s claude keeps the last, so the role's words and then the
    // user's join ours.
    let mut system = system_paragraph(o.name, o.lead, o.ledger);
    for s in [o.role, o.system_prompt].into_iter().flatten() {
        system = format!("{system}\n\n{s}");
    }
    a.extend(["--append-system-prompt".into(), system.into()]);
    if o.teleport.is_some() {
        a.extend(["--system-prompt-snapshot".into(), "off".into()]);
    }
    for (flag, v) in [("--model", o.model), ("--effort", o.effort), ("--permission-mode", o.mode)] {
        if let Some(v) = v {
            a.extend([flag.into(), v.into()]);
        }
    }
    // Reachable from claude.ai and the phone app under its own name; a resume keeps its link.
    // Its value is optional to claude, so the name is always given.
    if o.remote && crate::paths::config("REMOTE_CONTROL").as_deref() == Some("on") {
        a.extend(["--remote-control".into(), o.name.into()]);
    }
    a.extend(o.extra.iter().map(OsString::from));
    if o.resume {
        a.extend(["--resume".into(), o.session.into()]);
    } else {
        if let Some(run) = o.teleport {
            a.extend(["--teleport".into(), run.into()]);
        }
        a.extend(["--session-id".into(), o.session.into(), "--name".into(), o.name.into()]);
        // `--` keeps a prompt that starts with `-` from being read as a flag.
        if let Some(prompt) = o.prompt {
            a.extend(["--".into(), prompt.into()]);
        }
    }
    a
}

/// What a ledger holds, in every agent's paragraph: what is in flight, never a second tracker.
pub const LEDGER: &str = "It holds only what is in flight: each helper still out and where it \
    works, decisions waiting on the user, commands you handed the user that they have not run \
    yet, and what the next step needs to know. Done work shrinks to a line. If the user keeps a \
    task tracker elsewhere, the ledger names it and does not copy its tasks. A helper named there \
    is yours only if its `owner` in `gensokyo list --json` is your entry's `id`; any other was an \
    earlier session's.";

/// One paragraph appended to the system prompt. A resident's context is the user's budget, so it
/// says only what no button can: its name, that the others can be written to (through the skill,
/// which is not reached for unless named here), where a standing schedule goes, and how to lead
/// helpers; a helper hears who its lead is instead. A role that keeps a ledger hears where it is.
pub fn system_paragraph(name: &str, lead: Option<&str>, ledger: Option<&Path>) -> String {
    let role = match lead {
        None => "To hand work to residents you summon, brief, wait on and close yourself \
                 (helpers), use the `gensokyo-lead` skill."
            .to_string(),
        Some(lead) => format!(
            "You are a helper: the resident {lead} summoned you and gave you your task. When it \
             is done, your last message is your report to {lead}, who reads it as it stands, so \
             make it complete; leave no background task running. To ask {lead} something, end \
             your turn with the question: one asked any other way goes to the user. You cannot \
             summon residents: use subagents (the Agent tool) to split your own work."
        ),
    };
    let ledger = ledger.map_or(String::new(), |f| {
        format!(
            " Your ledger is `{}`: a file of yours that outlasts this conversation, its \
             compaction or `/clear`, and this session, for whoever comes back under your name. \
             Read it before you start, and change it with the Edit tool, not the shell, as \
             things change rather than at the end. {LEDGER}",
            f.display()
        )
    });
    format!(
        "You are running inside gensokyo, a cockpit that runs several Claude Code sessions \
         (residents) side by side on this machine; your resident name is {name}. The other \
         sessions in `claude agents` are residents too and you can message them with SendMessage \
         by name, but never compose the first message of an exchange you want an answer to \
         yourself: use the `gensokyo-peers` skill to write it. For any standing or repeating \
         schedule, and to answer any question about what is scheduled or to change one, use the \
         `gensokyo-ritual` skill (or `gensokyo-cloud`, for a routine on claude.ai that runs while \
         this machine is off) and never the built-in `schedule` skill, CronCreate, RemoteTrigger \
         or scheduled tasks; both take times on this machine's own clock, so never convert a time \
         you are given to UTC. {role}{ledger}"
    )
}

/// The daemon's environment minus what belongs to the terminal or session it was started from
/// (a Claude Code or Codex session's own variables too), plus what a resident needs. `bin` goes
/// first on PATH so the skills' `gensokyo` resolves to this copy; gensokyo's own `claude` in
/// `shim` before it for a resident or headless run (`id`),
/// and nowhere for the rest: a courier started through a wrapper that runs `claude` by name
/// needs RemoteTrigger, and a daemon started from a resident's shell has it on its PATH.
pub fn env(
    base: impl IntoIterator<Item = (OsString, OsString)>,
    id: &str,
    bin: &Path,
    shim: &Path,
    socket: &Path,
) -> Vec<(OsString, OsString)> {
    // Whatever names or describes the host terminal: the resident's terminal is ours.
    const PREFIXES: [&str; 9] = [
        "TMUX",
        "TERM_PROGRAM",
        "LC_TERMINAL",
        "ITERM_",
        "KITTY_",
        "GHOSTTY_",
        "ALACRITTY_",
        "WEZTERM_",
        "KONSOLE_",
    ];
    const NAMES: [&str; 13] = [
        "TERM_SESSION_ID",
        "TERM_FEATURES",
        "TERMINFO",
        "TERMINFO_DIRS",
        "COLORFGBG",
        "VTE_VERSION",
        "WT_SESSION",
        "TERMINAL_EMULATOR",
        "__CFBundleIdentifier",
        "COLUMNS",
        "LINES",
        "TERM",
        "COLORTERM",
    ];
    let drop = |k: &str| {
        (k.starts_with("CLAUDE") && k != "CLAUDE_CONFIG_DIR")
            // What a Codex session sets for its own children; the user's own CODEX_* go through.
            || k == "CODEX_THREAD_ID"
            || k.starts_with("CODEX_SANDBOX")
            || (k.starts_with("GENSOKYO_")
                && !["GENSOKYO_STATE_DIR", "GENSOKYO_CONFIG_DIR"].contains(&k))
            || PREFIXES.iter().any(|p| k.starts_with(p))
            || NAMES.contains(&k)
    };
    let mut env: Vec<(OsString, OsString)> =
        base.into_iter().filter(|(k, _)| !drop(&k.to_string_lossy())).collect();
    let get = |env: &[(OsString, OsString)], k: &str| {
        env.iter().find(|(n, _)| n == k).map(|(_, v)| v.to_string_lossy().into_owned())
    };
    let utf8 = ["LC_ALL", "LC_CTYPE", "LANG"]
        .iter()
        .find_map(|k| get(&env, k).filter(|v| !v.is_empty()))
        .is_some_and(|v| v.to_ascii_lowercase().replace('-', "").contains("utf8"));
    // Joined by hand: `join_paths` refuses the whole list over one entry holding a `:`.
    let mut path = OsString::new();
    if !id.is_empty() {
        path.push(shim);
        path.push(":");
    }
    path.push(bin);
    let old = env.iter().position(|(k, _)| k == "PATH").map(|i| env.remove(i).1);
    for d in old.iter().flat_map(std::env::split_paths) {
        if !d.as_os_str().is_empty() && d != bin && d != shim {
            path.push(":");
            path.push(d);
        }
    }
    if !utf8 {
        env.retain(|(k, _)| !["LC_ALL", "LC_CTYPE", "LANG"].iter().any(|n| k == n));
        env.push(("LANG".into(), "en_US.UTF-8".into()));
    }
    // Claude Code marks links (OSC 8) only in a terminal it knows has them, and ours passes
    // them on to the host. A value of the user's own stands.
    if get(&env, "FORCE_HYPERLINK").is_none() {
        env.push(("FORCE_HYPERLINK".into(), "1".into()));
    }
    env.extend([
        ("PATH".into(), path),
        ("TERM".into(), "xterm-256color".into()),
        ("COLORTERM".into(), "truecolor".into()),
        ("GENSOKYO_RESIDENT".into(), id.into()),
        ("GENSOKYO_SOCKET".into(), socket.into()),
    ]);
    env
}

/// POSIX single quotes, for the hook commands Claude Code hands to a shell.
pub fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}
