//! The shrine: every resident's record, PTY handle and state, and what is done to them:
//! summon, recall, banish, close, quit.

use super::aware::Aware;
use super::codex;
use super::launch;
use super::log::log;
use super::pty;
use super::resident::{self, Handle};
use super::rituals::Rites;
use super::store::{self, Record, Store};
use crate::proto::{self, Agent, NAME_RULE, Reply, State, Summon, Telemetry, valid_name};
use crate::role;
use crate::tele;
use serde_json::json;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, watch};

/// From HUP to TERM: how long a leader gets to leave on its own. Claude Code on haiku took
/// 0.74-1.35 s over 20 banishes, idle and mid-turn; this is about twice the slowest.
const BANISH_GRACE: Duration = Duration::from_secs(3);

/// How long one resident gets to act on one `/exit`; one that runs out is asked once more.
pub(super) const EXIT_WAIT: Duration = Duration::from_secs(6);

/// How many notices are kept for clients that come later.
const KEPT: usize = 20;

/// `quit` waits this long for everyone's `/exit`, then banishes whoever is left.
const QUIT_WAIT: Duration = Duration::from_secs(20);

/// Until a client says how big it is.
pub(super) const SIZE: (u16, u16) = (80, 24);

pub(super) struct Entry {
    pub(super) rec: Record,
    pub(super) handle: Option<Rc<Handle>>,
    pub(super) aware: Aware,
    pub(super) tele: Option<Telemetry>,
    /// Where it works now, by its newest hook or status line, and when that came, epoch ms.
    pub(super) here: Option<(i64, String)>,
    /// A ritual run: since when it has been finished or departed, on the ritual clock.
    pub(super) idle_since: Option<i64>,
    /// A helper whose lead has gone: since when it has also been finished or departed.
    pub(super) orphan_since: Option<i64>,
    /// A helper's finished turn kept quiet while its lead was busy, rung once the lead's turn
    /// ends without collecting it.
    pub(super) held: bool,
    /// To be started again on the claude installed now (`renew.rs`).
    pub(super) renew: Option<super::renew::Renew>,
    /// A cloud session: how its log is being read.
    pub(super) follow: super::follow::Follow,
    /// Remote Control's session on claude.ai, and the process it was read for.
    pub(super) remote: Option<(i32, String)>,
}

impl Entry {
    /// `dir`, reported at `at` ms, unless a newer report came first (a hook from the spool
    /// comes late). Whether `here` changed.
    pub(super) fn moved(&mut self, at: i64, dir: String) -> bool {
        if self.here.as_ref().is_some_and(|(t, _)| *t > at) {
            return false;
        }
        let moved = self.here.as_ref().is_none_or(|(_, d)| *d != dir);
        self.here = Some((at, dir));
        moved
    }

    fn new(rec: Record, handle: Option<Rc<Handle>>) -> Entry {
        let auto =
            rec.agent == proto::Agent::Codex && rec.argv.iter().any(|a| a == "--approve-for-me");
        Entry {
            aware: Aware::new(rec.agent, auto),
            rec,
            handle,
            tele: None,
            here: None,
            idle_since: None,
            orphan_since: None,
            held: false,
            renew: None,
            follow: Default::default(),
            remote: None,
        }
    }
}

pub(super) struct Shrine {
    pub(super) entries: Vec<Entry>,
    pub(super) store: Store,
    pub(super) exe: PathBuf,
    pub(super) share: Option<PathBuf>,
    pub(super) socket: PathBuf,
    pub(super) quitting: bool,
    /// Every resident's size: the last client's grid.
    pub(super) size: (u16, u16),
    /// Bumped whenever the shrine changes, for `watch`.
    pub(super) changed: watch::Sender<u64>,
    /// `notify` events, for every `watch`.
    pub(super) notices: broadcast::Sender<Reply>,
    /// The last `KEPT` notices, newest first, for clients that come later.
    pub(super) kept: VecDeque<proto::Notice>,
    pub(super) views: HashMap<u64, View>,
    pub(super) conns: u64,
    pub(super) rites: Rites,
    /// Hellos refused so far, by who and protocol: each is logged once.
    pub(super) refused: HashSet<(String, u32)>,
    /// Someone typed into a resident since the registry was last asked: what they typed may
    /// have changed what only the registry sees (a permission granted, a `/rename`).
    pub(super) typed: bool,
    /// Every `wait` held now.
    pub(super) waits: Vec<Rc<super::lead::Waiting>>,
    /// The `claude` residents start now: the file it resolves to, and what `--version` said.
    pub(super) installed: Option<super::registry::Installed>,
    /// Keeping the Mac from idle-sleeping while work runs.
    pub(super) awake: super::awake::Awake,
    /// The user's routines on claude.ai, while they have the watch on.
    pub(super) cloud: super::cloud::Watch,
    /// Couriers out now.
    pub(super) couriers: usize,
    /// A lead's id for each cloud helper of its being started: counted as its until it arrives.
    pub(super) starting: Vec<String>,
}

impl Shrine {
    /// A notice to every client watching, and kept for those that come later: missed when
    /// nobody watched as it came.
    pub(super) fn notice(&mut self, text: &str) {
        let text = tele::clean(text, proto::NOTICE_MOST);
        let missed = self.notices.receiver_count() == 0;
        self.kept.push_front(proto::Notice { at: store::now(), text: text.clone(), missed });
        self.kept.truncate(KEPT);
        let _ = self.notices.send(Reply::Notice { text });
    }

    /// `claude` on PATH, and the environment it runs in for resident `id` (none: the registry,
    /// a courier, a card).
    pub(super) fn claude(&self, id: &str) -> Option<(PathBuf, Vec<(OsString, OsString)>)> {
        let program = launch::claude(std::env::var_os("PATH").as_deref())?;
        Some((program, self.env(id)))
    }

    /// `codex`, and the environment it runs in for resident `id`.
    pub(super) fn codex(&self, id: &str) -> Option<(PathBuf, Vec<(OsString, OsString)>)> {
        let program = codex::program(std::env::var_os("PATH").as_deref())?;
        Some((program, self.env(id)))
    }

    fn env(&self, id: &str) -> Vec<(OsString, OsString)> {
        let bin = self.exe.parent().unwrap_or(Path::new("/")).to_path_buf();
        let shim = crate::shim::dir();
        launch::env(std::env::vars_os(), id, &bin, &shim, &self.socket)
    }
}

pub(super) type Shared = Rc<RefCell<Shrine>>;

/// Per connection: the resident it views, and whether its terminal has focus.
pub(super) type View = (Option<String>, bool);

fn info(r: &Record, pid: Option<i32>) -> proto::Resident {
    proto::Resident {
        id: r.id.clone(),
        name: r.name.clone(),
        agent: r.agent,
        slot: r.slot,
        cwd: r.cwd.clone(),
        here: None,
        pid,
        departed: r.departed,
        exit: r.exit,
        signal: r.signal,
        state: if r.departed.is_some() { State::Departed } else { State::Resting },
        detail: (r.cloud.is_some() && r.departed.is_none()).then(|| "starting".into()),
        mode: launched_mode(r),
        branch: None,
        telemetry: None,
        blocked: None,
        finished: false,
        owner: r.owner.clone(),
        turns: r.turns,
        needs: r.needs,
        outdated: None,
        renewing: false,
        tags: r.tags.clone(),
        remote: None,
        cloud: r.cloud.as_ref().map(|c| proto::CloudSession {
            url: c.url.clone(),
            repo: c.repo.clone(),
            base: c.base.clone(),
            branch: c.branch.clone(),
            env: c.env.clone(),
        }),
    }
}

/// Everything known about one in the shrine: what it is doing, and its last report.
/// `installed` is the version of the `claude` it would start on now.
fn entry_info(e: &Entry, installed: Option<&str>) -> proto::Resident {
    let mut r = info(&e.rec, e.handle.as_ref().map(|h| h.pid));
    if e.handle.is_some() {
        (r.state, r.detail) = (e.aware.state(), e.aware.detail.clone());
        (r.blocked, r.finished) = (e.aware.blocked().map(Into::into), e.aware.finished());
    } else if cloud_here(e) {
        (r.state, r.detail) = (cloud_state(e), Some(e.follow.phase.word().into()));
    }
    r.mode = heard_mode(e).or(r.mode);
    r.here = e.here.as_ref().map(|(_, d)| d.clone()).filter(|d| *d != e.rec.cwd);
    r.branch = tele::git_branch(Path::new(r.here.as_ref().unwrap_or(&e.rec.cwd)));
    r.telemetry = e.tele.clone();
    r.outdated = installed.filter(|_| super::renew::behind(e, installed)).map(String::from);
    r.renewing = e.renew.is_some() && e.handle.is_some();
    let pid = e.handle.as_ref().map(|h| h.pid);
    let remote = e.remote.as_ref().filter(|(p, _)| Some(*p) == pid);
    r.remote = remote.map(|(_, s)| format!("https://claude.ai/code/{s}"));
    r
}

/// A cloud session followed here: in the shrine with no process, and not departed.
pub(super) fn cloud_here(e: &Entry) -> bool {
    e.rec.cloud.is_some() && e.rec.departed.is_none()
}

/// Running here, or followed on claude.ai.
pub(super) fn here(e: &Entry) -> bool {
    e.handle.is_some() || cloud_here(e)
}

/// A cloud session's state, as a resident's: busy until its turn ends.
pub(super) fn cloud_state(e: &Entry) -> State {
    match e.follow.phase {
        crate::cloud::Phase::Idle => State::Resting,
        _ => State::Busy,
    }
}

/// A flag's value in a launch argv, before any `--`.
pub(super) fn flag(argv: &[String], f: &str) -> Option<String> {
    argv.iter().take_while(|a| *a != "--").skip_while(|a| *a != f).nth(1).cloned()
}

/// The shrine in order; with `all`, then everyone in `departed/`, newest first and slotless.
pub(super) fn list(shrine: &Shared, all: bool) -> Vec<proto::Resident> {
    let sh = shrine.borrow();
    let installed = super::renew::installed(&sh);
    let mut v: Vec<_> = sh.entries.iter().map(|e| entry_info(e, installed)).collect();
    if all {
        let mut gone = sh.store.load_departed();
        gone.retain(|r| !sh.entries.iter().any(|e| e.rec.id == r.id));
        gone.sort_by_key(|r| std::cmp::Reverse(r.departed));
        v.extend(gone.iter().map(|r| proto::Resident { slot: None, ..info(r, None) }));
    }
    v
}

/// By name (any case), slot or id.
pub(super) fn find(shrine: &Shrine, who: &str) -> Option<usize> {
    let slot = who.parse::<u8>().ok();
    shrine.entries.iter().position(|e| {
        e.rec.name.eq_ignore_ascii_case(who)
            || e.rec.id == who
            || (slot.is_some() && e.rec.slot == slot)
    })
}

/// Starts `claude` or `codex` for a resident: the argv, the environment and the PTY at the
/// shrine's size, with the record following its exit. Gives the program and argv for the record.
fn launch(
    shrine: &Shared,
    sh: &Shrine,
    agent: Agent,
    o: &launch::Options,
    cwd: &Path,
) -> Result<(String, Vec<String>, Rc<Handle>), String> {
    let share = sh.share.clone().ok_or("no share/ directory beside the binary")?;
    let paths = launch::Paths { exe: &sh.exe, share: &share, socket: &sh.socket };
    let (program, env, argv) = match agent {
        Agent::Claude => {
            let (program, env) = sh.claude(o.id).ok_or("claude not found on PATH")?;
            (program, env, launch::argv(&paths, o, cwd, super::renew::installed(sh)))
        }
        Agent::Codex => {
            let (program, env) = sh.codex(o.id).ok_or(codex::MISSING)?;
            let argv = codex::argv(&paths, o, &env)?;
            (program, env, argv)
        }
    };
    let (cols, rows) = sh.size;
    let spawn = pty::Spawn { program: &program, args: &argv, env: &env, cwd, cols, rows };
    let handle = resident::start(spawn)
        .map_err(|e| format!("could not start {}: {e}", program.display()))?;
    let handle = Rc::new(handle);
    tokio::task::spawn_local(watch_exit(shrine.clone(), o.id.to_string(), handle.clone()));
    let argv = argv.iter().map(|a| a.to_string_lossy().into_owned()).collect();
    Ok((program.to_string_lossy().into_owned(), argv, handle))
}

/// The longest first prompt: it goes on claude's command line. A `say` is held to it too.
pub(super) const PROMPT_MOST: usize = 64 * 1024;

/// Claude Code's permission modes, narrowest first: a helper's is never past its lead's.
pub(super) const MODES: [&str; 5] = ["plan", "default", "acceptEdits", "auto", "bypassPermissions"];

/// The tools a lead may let a helper use without asking: they read, and change nothing here.
const READ_ONLY: [&str; 5] = ["Read", "Glob", "Grep", "WebSearch", "WebFetch"];

/// Whether rule `t` names one tool in `READ_ONLY`, bare or with one `(…)`: claude splits a
/// list on commas and spaces, so `Read(x),Bash` is two rules.
fn read_only(t: &str) -> bool {
    let (name, rest) = t.split_once('(').unwrap_or((t, ""));
    let inner = rest.strip_suffix(')');
    READ_ONLY.contains(&name) && (rest.is_empty() || inner.is_some_and(|i| !i.contains(['(', ')'])))
}

/// The mode a resident works in: its hooks' word, else what it was launched with, else
/// Claude Code's own default.
fn mode_of(e: &Entry) -> String {
    heard_mode(e).or_else(|| launched_mode(&e.rec)).unwrap_or_else(|| "default".into())
}

/// The mode its hooks last said. Codex's say only default or bypassPermissions, whatever it
/// was started in, so a Codex resident's is never heard.
fn heard_mode(e: &Entry) -> Option<String> {
    e.aware.mode.clone().filter(|_| e.rec.agent.is_claude())
}

/// The mode it was launched in, by its argv.
pub(super) fn launched_mode(r: &Record) -> Option<String> {
    match r.agent {
        Agent::Claude => flag(&r.argv, "--permission-mode"),
        Agent::Codex => codex::mode_of(&r.argv).map(String::from),
    }
}

/// Whether a helper may work in `mode` under a lead in `lead`: the lead's own, or one narrower.
/// A mode not in `MODES` counts as the narrowest for a lead and is refused for a helper.
fn mode_within(mode: &str, lead: &str) -> bool {
    let at = |m: &str| MODES.iter().position(|x| *x == m);
    mode == lead || at(mode).is_some_and(|m| m <= at(lead).unwrap_or(0))
}

/// How many live helpers one lead may have: config `HELPERS`.
fn helpers_most() -> usize {
    crate::paths::config("HELPERS").and_then(|v| v.trim().parse().ok()).unwrap_or(10)
}

/// Whether resident `lead` may have one more live helper: its cloud sessions count, those still
/// being started too.
pub(super) fn room(sh: &Shrine, lead: &str) -> Result<(), String> {
    let mine =
        sh.entries.iter().filter(|e| here(e)).filter(|e| e.rec.owner.as_deref() == Some(lead));
    let n = mine.count() + sh.starting.iter().filter(|l| *l == lead).count();
    let most = helpers_most();
    match n < most {
        true => Ok(()),
        false => Err(format!(
            "you have {n} helpers here, the most you may (config HELPERS={most}): close one first"
        )),
    }
}

/// A lead's name, wherever its record is.
fn lead_name(sh: &Shrine, id: &str) -> Option<String> {
    match sh.entries.iter().find(|e| e.rec.id == id) {
        Some(e) => Some(e.rec.name.clone()),
        None => sh.store.load_departed_id(id).map(|r| r.name),
    }
}

/// `caller` is the resident asking, if one is. Nobody watches what a resident summons, so a
/// directory Claude Code was never trusted in is refused: the new one would sit at the trust
/// prompt, looking as if it were resting. The user's own summon shows them that prompt.
pub(super) fn summon(
    shrine: &Shared,
    s: Summon,
    caller: Option<&str>,
) -> Result<proto::Resident, String> {
    may_summon(shrine, &s, caller, Path::new(&s.cwd))?;
    // Resolved now: with the watch on, a routine's newest run may be another by the next look.
    let teleport = match s.teleport.as_deref() {
        Some(who) => Some(super::cloud::run_of(&shrine.borrow(), who)?),
        None => None,
    };
    let Summon { cwd, agent, name, model, effort, mut mode, prompt, allowed_tools, role, .. } = s;
    let system_prompt = s.system_prompt.filter(|p| !p.trim().is_empty());
    // Named, so a helper never starts in the user's defaultMode where that is wider. A Codex
    // helper of a lead in a mode Codex has no flags for gets the narrowest, as `mode_within`
    // counts that lead's.
    if let Some(c) = caller.filter(|_| mode.is_none()) {
        mode = shrine.borrow().entries.iter().find(|e| e.rec.id == c).map(mode_of);
        if agent == Agent::Codex && mode.as_deref().and_then(codex::mode_flags).is_none() {
            mode = Some(MODES[0].into());
        }
    }
    let mut extra = Vec::new();
    if !allowed_tools.is_empty() {
        // Variadic: `launch::argv` puts a flag after it.
        extra.push("--allowedTools".into());
        extra.extend(allowed_tools);
    }
    let owner = caller.map(String::from);
    start(
        shrine,
        Start {
            cwd,
            agent,
            name,
            model,
            effort,
            mode,
            prompt,
            extra,
            owner,
            role,
            system_prompt,
            teleport,
            ..Start::default()
        },
    )
}

/// A summon into a worktree: the worktree found or made, then the summon there, and what the
/// user should hear of how it was made.
pub(super) async fn summon_in(
    shrine: &Shared,
    mut s: Summon,
    caller: Option<&str>,
) -> Result<(proto::Resident, Option<String>), String> {
    let ask = s.worktree.take().ok_or("no worktree asked for")?;
    let prefix = crate::paths::config("BRANCH_PREFIX").unwrap_or_default();
    let made = super::worktree::make(Path::new(&s.cwd), &ask, &prefix).await?;
    log(json!({"ev": "worktree", "path": made.path, "note": made.note}));
    s.cwd = made.path;
    summon(shrine, s, caller).map(|r| (r, made.note))
}

/// Whether this summon would be refused, in `dir`: asked before a worktree is made for it too,
/// so a refusal leaves no checkout behind.
pub(super) fn may_summon(
    shrine: &Shared,
    s: &Summon,
    caller: Option<&str>,
    dir: &Path,
) -> Result<(), String> {
    if s.prompt.as_ref().is_some_and(|p| p.len() > PROMPT_MOST) {
        return Err(format!(
            "a first prompt is at most {} KB: put the rest in a file and name it",
            PROMPT_MOST / 1024
        ));
    }
    if s.system_prompt.as_ref().is_some_and(|p| p.len() > PROMPT_MOST) {
        return Err(format!(
            "a system prompt typed in is at most {} KB: make it a role",
            PROMPT_MOST / 1024
        ));
    }
    if let Some(t) = s.allowed_tools.iter().find(|t| t.starts_with('-')) {
        return Err(format!("allowed tools: {t} starts with -, which claude would read as a flag"));
    }
    if s.agent == Agent::Codex {
        may_codex(s)?;
    }
    if s.cloud {
        may_cloud(s)?;
    } else if caller.is_some() && s.teleport.is_some() {
        return Err("a cloud run's conversation quotes whatever the run read, and that stays out \
                    of residents' reach: the user takes a run over (gensokyo new --teleport)"
            .into());
    }
    {
        let sh = shrine.borrow();
        if let Some(r) = &s.role {
            role::read(&role::find(r, sh.share.as_deref())?)?;
        }
        if sh.quitting {
            return Err("the daemon is stopping".into());
        }
        match &s.name {
            Some(n) if !valid_name(n) => return Err(NAME_RULE.into()),
            Some(n) if taken(&sh, n) => return Err(format!("{n} is already here")),
            _ => {}
        }
    }
    // A resident's summon is a helper of its own.
    if let Some(c) = caller {
        let sh = shrine.borrow();
        let me = sh.entries.iter().find(|e| e.rec.id == c && e.handle.is_some());
        let me = me.ok_or("GENSOKYO_RESIDENT names no resident here, so nobody would lead it")?;
        if let Some(lead) = &me.rec.owner {
            let lead = lead_name(&sh, lead).unwrap_or_else(|| "your lead".into());
            return Err(format!(
                "a helper does not summon residents ({lead} leads you): use subagents (the \
                 Agent tool) to split your work"
            ));
        }
        room(&sh, c)?;
        let lead = mode_of(me);
        // On claude.ai it runs its tools and connectors with nobody asked.
        if s.cloud && !mode_within("auto", &lead) {
            return Err(format!(
                "a cloud helper runs its tools unasked, which is wider than your mode ({lead}): \
                 the user can start the session (gensokyo new --cloud)"
            ));
        }
        if let Some(m) = s.mode.as_deref().filter(|m| !mode_within(m, &lead)) {
            return Err(format!(
                "a helper works in your mode ({lead}) or a narrower one, so not {m}; the user \
                 can summon one in {m}"
            ));
        }
        // Claude reads a role file past every Read rule; a name finds only the user's own.
        if let Some(r) = s.role.as_deref().filter(|r| r.contains('/')) {
            return Err(format!(
                "role: {r} is a file, and a helper you summon takes a role by its name"
            ));
        }
        if let Some(t) = s.allowed_tools.iter().find(|t| !read_only(t)) {
            return Err(format!(
                "allowed tools: a helper you summon may be let use only {} without asking, so \
                 not {t}; it asks for the rest, or the user summons it",
                READ_ONLY.join(", ")
            ));
        }
    }
    if caller.is_some() && dir.is_dir() {
        let short = crate::paths::short(&dir.to_string_lossy());
        match s.agent {
            Agent::Claude if !super::rituals::trust(shrine).trusted(dir) => {
                return Err(format!(
                    "nothing has answered Claude Code's trust prompt for {short} (the user opens \
                     Claude Code there once and accepts)"
                ));
            }
            Agent::Codex if !codex::home().is_some_and(|h| codex::trusted(&h, dir)) => {
                return Err(format!(
                    "Codex does not trust {short} or its repository (the user opens Codex there \
                     once and trusts it)"
                ));
            }
            _ => {}
        }
    }
    Ok(())
}

/// Whether a Codex resident would be refused what only Claude Code has, or a mode or effort
/// Codex cannot take.
fn may_codex(s: &Summon) -> Result<(), String> {
    let not = [
        (s.cloud, "a cloud session is Claude Code on claude.ai, not Codex"),
        (s.teleport.is_some(), "a cloud run is taken over by Claude Code, not Codex"),
        (
            !s.allowed_tools.is_empty(),
            "Codex has no tools allowed without asking: its permission mode says what it asks",
        ),
    ];
    if let Some((_, why)) = not.iter().find(|(asked, _)| *asked) {
        return Err((*why).into());
    }
    codex::check(s.mode.as_deref(), s.effort.as_deref())
}

/// Whether this cloud session would be refused before git or claude is asked: its task is its
/// prompt, and claude.ai sets up the rest.
fn may_cloud(s: &Summon) -> Result<(), String> {
    let task = s.prompt.as_deref().unwrap_or_default().trim();
    if task.is_empty() {
        return Err("a cloud session needs a prompt: its task".into());
    }
    if task.starts_with('-') {
        return Err("the task starts with -, which claude would read as a flag".into());
    }
    // `--cloud` attaches to a session named by its id or link.
    if crate::cloud::run_id(task).is_some()
        || !task.contains(char::is_whitespace) && task.contains("://")
    {
        return Err("the task is a session's id or a link, which claude would attach to: say \
                    what it is to do"
            .into());
    }
    let not = [
        ("role", s.role.is_some()),
        ("system prompt", s.system_prompt.is_some()),
        ("run to take over", s.teleport.is_some()),
        ("permission mode", s.mode.is_some()),
        ("effort", s.effort.is_some()),
        ("allowed tools", !s.allowed_tools.is_empty()),
    ];
    if let Some((what, _)) = not.iter().find(|(_, asked)| *asked) {
        return Err(format!("a cloud session takes no {what}: claude.ai sets it up"));
    }
    let env = super::cloud::env_of(s.env.clone());
    match env.filter(|e| !crate::cloud::valid_id(e, "env_")) {
        Some(e) => Err(format!("environment {e}: an environment's id is env_ and letters")),
        None => Ok(()),
    }
}

/// What a resident is started with: a summon's fields, and a ritual run's own.
#[derive(Default)]
pub(super) struct Start {
    pub(super) cwd: String,
    pub(super) agent: Agent,
    pub(super) name: Option<String>,
    pub(super) model: Option<String>,
    pub(super) effort: Option<String>,
    pub(super) mode: Option<String>,
    /// Any number of lines.
    pub(super) prompt: Option<String>,
    pub(super) ritual: Option<String>,
    pub(super) keep: Option<u64>,
    pub(super) extra: Vec<String>,
    /// Its lead, by id.
    pub(super) owner: Option<String>,
    /// A ritual run whose finished turns stay quiet.
    pub(super) quiet: bool,
    /// A ritual's run of its own, not its standing session.
    pub(super) ritual_run: bool,
    /// A role's name or a file's full path, found at every launch.
    pub(super) role: Option<String>,
    /// The user's own words for its system prompt.
    pub(super) system_prompt: Option<String>,
    /// A cloud run, by id, whose conversation it starts from.
    pub(super) teleport: Option<String>,
}

pub(super) fn start(shrine: &Shared, s: Start) -> Result<proto::Resident, String> {
    let mut sh = shrine.borrow_mut();
    if sh.quitting {
        return Err("the daemon is stopping".into());
    }
    let cwd = std::fs::canonicalize(&s.cwd)
        .ok()
        .filter(|p| p.is_dir())
        .ok_or_else(|| format!("no such directory: {}", s.cwd))?;
    let share = sh.share.clone().ok_or("no share/ directory beside the binary")?;
    let name = match s.name {
        Some(n) if !valid_name(&n) => return Err(NAME_RULE.into()),
        Some(n) if taken(&sh, &n) => return Err(format!("{n} is already here")),
        Some(n) => n,
        None => pick_name(&sh, &share),
    };
    let slot = (1..=9).find(|n| sh.entries.iter().all(|e| e.rec.slot != Some(*n)));
    let id = store::uuid();
    let lead = s.owner.as_deref().and_then(|o| lead_name(&sh, o));
    let role = s.role.as_deref().map(|r| role::read(&role::find(r, Some(&share))?)).transpose()?;
    // A helper's project is its lead's to keep.
    let ledger = (role.as_ref().is_some_and(|r| r.ledger) && lead.is_none())
        .then(|| crate::ledger::named(&cwd, &name));
    // The file for this name is still the ledger of a resident that had the name and was renamed:
    // refused before anything is made.
    let mine = ledger.as_ref().map(|f| f.to_string_lossy().into_owned());
    if let Some(e) = sh.entries.iter().find(|e| mine.is_some() && e.rec.ledger == mine) {
        let had = e.rec.name.clone();
        return Err(format!(
            "{name}'s ledger is still {had}'s, from before a rename: pick another name"
        ));
    }
    let ledger = ledger.map(|f| crate::ledger::keep(&f, &cwd, &name)).transpose()?;
    let opts = launch::Options {
        id: &id,
        session: &id,
        name: &name,
        model: s.model.as_deref(),
        effort: s.effort.as_deref(),
        mode: s.mode.as_deref(),
        prompt: s.prompt.as_deref(),
        resume: false,
        extra: &s.extra,
        lead: lead.as_deref(),
        role: role.as_ref().map(|r| r.words.as_str()),
        ledger: ledger.as_deref(),
        system_prompt: s.system_prompt.as_deref(),
        teleport: s.teleport.as_deref(),
        remote: !s.ritual_run,
    };
    let (program, argv, handle) = launch(shrine, &sh, s.agent, &opts, &cwd)?;
    let rec = Record {
        id: id.clone(),
        session: id.clone(),
        name,
        agent: s.agent,
        slot,
        cwd: cwd.to_string_lossy().into_owned(),
        program,
        argv,
        prompt: s.prompt,
        ritual: s.ritual,
        keep: s.keep,
        extra: s.extra,
        role: s.role,
        ledger: ledger.map(|f| f.to_string_lossy().into_owned()),
        system_prompt: s.system_prompt,
        teleport: s.teleport,
        owner: s.owner,
        quiet: s.quiet,
        ritual_run: s.ritual_run,
        launched: store::now(),
        pid: running_as(&handle),
        ..Record::default()
    };
    let _ = sh.store.save(&rec);
    log(json!({"ev": "summoned", "id": id, "name": rec.name, "pid": handle.pid,
               "ritual": rec.ritual, "owner": rec.owner}));
    let r = info(&rec, Some(handle.pid));
    sh.entries.push(Entry::new(rec, Some(handle)));
    touch(&sh);
    Ok(r)
}

/// A cloud session `claude --cloud` made, in the shrine: an entry with no process, its prompt
/// the task it was given, and its lead's helper when a lead started it.
pub(super) fn arrive(
    shrine: &Shared,
    name: Option<String>,
    cwd: String,
    prompt: String,
    argv: Vec<String>,
    cloud: store::Cloud,
    owner: Option<String>,
) -> Result<proto::Resident, String> {
    let mut sh = shrine.borrow_mut();
    if sh.quitting {
        return Err(format!("the daemon is stopping: the session is at {}", cloud.url));
    }
    // Taken while claude ran: the session is made by now, so it comes under another name.
    let share = sh.share.clone().unwrap_or_default();
    let name = name.filter(|n| !taken(&sh, n)).unwrap_or_else(|| pick_name(&sh, &share));
    let slot = (1..=9).find(|n| sh.entries.iter().all(|e| e.rec.slot != Some(*n)));
    let id = store::uuid();
    let rec = Record {
        id: id.clone(),
        session: id.clone(),
        name,
        slot,
        cwd,
        program: "claude".into(),
        argv,
        prompt: Some(prompt),
        owner,
        launched: store::now(),
        cloud: Some(cloud),
        ..Record::default()
    };
    let _ = sh.store.save(&rec);
    log(json!({"ev": "summoned", "id": id, "name": rec.name, "cloud": rec.cloud}));
    let r = info(&rec, None);
    sh.entries.push(Entry::new(rec, None));
    touch(&sh);
    Ok(r)
}

/// A departed resident back in the shrine: one of this run's, or the newest in `departed/`
/// by that name or id. Its session resumes with the flags it was summoned with. `caller`, a
/// lead recalling its helper, may not go over its count.
pub(super) fn recall(
    shrine: &Shared,
    who: &str,
    caller: Option<&str>,
) -> Result<proto::Resident, String> {
    let mut sh = shrine.borrow_mut();
    if sh.quitting {
        return Err("the daemon is stopping".into());
    }
    let (mut rec, at) = match find(&sh, who) {
        Some(i) if here(&sh.entries[i]) => {
            return Err(format!("{} is still here", sh.entries[i].rec.name));
        }
        Some(i) => (sh.entries[i].rec.clone(), Some(i)),
        // The departed record a lead's rights were checked on.
        None => {
            let r = super::lead::record(&sh, who).ok_or_else(|| format!("no resident {who}"))?;
            if taken(&sh, &r.name) {
                return Err(format!("{} is already here", r.name));
            }
            (r, None)
        }
    };
    if let Some(c) = caller {
        room(&sh, c)?;
    }
    // A cloud session is followed again, and nothing starts here.
    let (handle, resume) = match rec.cloud {
        Some(_) => (None, false),
        None => {
            let back = come_back(shrine, &sh, &rec, None)?;
            (rec.program, rec.argv, rec.ledger) = (back.program, back.argv, back.ledger);
            // Started afresh, a Codex resident is on a thread its SessionStart has yet to name:
            // the old one would take a `say` that nothing reads, and a SessionStart of the old
            // process's, come late, does not bring it back.
            if !rec.agent.is_claude() && !back.resumed {
                (rec.session, rec.session_at) = (rec.id.clone(), crate::hooks::now_ms());
            }
            (Some(back.handle), back.resumed)
        }
    };
    let free =
        |n: u8| sh.entries.iter().enumerate().all(|(i, e)| Some(i) == at || e.rec.slot != Some(n));
    rec.slot = rec.slot.filter(|&n| free(n)).or_else(|| (1..=9).find(|&n| free(n)));
    rec.told_gone = false;
    (rec.launched, rec.departed, rec.exit, rec.signal) = (store::now(), None, None, None);
    let pid = handle.as_ref().map(|h| h.pid);
    rec.pid = handle.as_deref().and_then(running_as);
    let _ = sh.store.restore(&rec);
    log(json!({"ev": "recalled", "id": rec.id, "name": rec.name, "pid": pid, "resumed": resume}));
    let r = info(&rec, pid);
    let mut entry = Entry::new(rec, handle);
    if resume {
        entry.aware.resumed();
        // Back in its conversation: a turn an error cut off in it is still where it stopped.
        entry.aware.cut_off = super::lead::failed_in_session(&sh.store, &entry.rec);
    }
    match at {
        Some(i) => sh.entries[i] = entry,
        None => sh.entries.push(entry),
    }
    touch(&sh);
    Ok(r)
}

/// A departed resident's launch, as a recall and a renew make it.
pub(super) struct Back {
    pub program: String,
    pub argv: Vec<String>,
    pub handle: Rc<Handle>,
    pub resumed: bool,
    /// Its ledger, which follows the role as it now reads.
    pub ledger: Option<String>,
}

/// A departed resident's launch: the flags it was summoned with (`mode` in place of its own,
/// when given), its role found again, and its session resumed when it has a conversation.
pub(super) fn come_back(
    shrine: &Shared,
    sh: &Shrine,
    rec: &Record,
    mode: Option<String>,
) -> Result<Back, String> {
    let cwd = PathBuf::from(&rec.cwd);
    if !cwd.is_dir() {
        return Err(format!("{} is gone", rec.cwd));
    }
    let lead = rec.owner.as_deref().and_then(|o| lead_name(sh, o));
    let flag = |f: &str| flag(&rec.argv, f);
    let (model, effort, launched) = match rec.agent {
        Agent::Claude => (flag("--model"), flag("--effort"), flag("--permission-mode")),
        Agent::Codex => {
            let l = codex::launched(&rec.argv);
            (l.model, l.effort, l.mode)
        }
    };
    let mode = mode.or(launched);
    // The session its hooks last named, which /clear moves on, or a Codex resident's thread.
    // One that never got a prompt has nothing to resume: it starts afresh on that session, with
    // the same name. A Codex thread resumed runs what was queued for it while it was gone, once
    // it is up, as a turn the lead can wait on, unless its last turn was interrupted.
    let resume = launch::has_conversation(rec.agent, &rec.session);
    // Taken over from a cloud run, while still on the session the run was copied into (one
    // `/clear` started is gensokyo's from its first prompt): copied when there is nothing yet,
    // and its prompt built afresh at every start.
    let teleport = rec.teleport.as_deref().filter(|_| rec.session == rec.id);
    // A resumed conversation keeps the system prompt Claude Code recorded, or the developer
    // instructions a Codex thread started with, the role's words in it, so a role file gone
    // since does not keep it away; a fresh start would go without, as would one taken over.
    let found = |r: &str| role::read_or_whole(&role::find(r, sh.share.as_deref())?);
    let role = match rec.role.as_deref().map(found).transpose() {
        Ok(found) => found,
        Err(e) if !resume || teleport.is_some() => {
            return Err(format!("{} cannot come back: {e}", rec.name));
        }
        Err(e) => {
            log(json!({"ev": "role_gone", "id": rec.id, "error": e}));
            None
        }
    };
    // The one it was given, under whatever name it has taken since, made again if it went; one
    // named for it now if it had none, or if a resident summoned under its old name while it
    // was closed has that one now; a role read no more keeps the one it had.
    let held = |f: &String| {
        sh.entries.iter().any(|e| e.rec.id != rec.id && e.rec.ledger.as_ref() == Some(f))
    };
    let ledger = match &role {
        Some(r) if r.ledger && rec.owner.is_none() => Some(match &rec.ledger {
            Some(f) if held(f) => {
                log(json!({"ev": "ledger_taken", "id": rec.id, "ledger": f}));
                crate::ledger::make(&cwd, &rec.name)?
            }
            Some(f) => crate::ledger::keep(Path::new(f), &cwd, &rec.name)?,
            None => crate::ledger::make(&cwd, &rec.name)?,
        }),
        Some(_) => None,
        None => rec.ledger.as_ref().map(PathBuf::from),
    };
    let opts = launch::Options {
        id: &rec.id,
        session: &rec.session,
        name: &rec.name,
        model: model.as_deref(),
        effort: effort.as_deref(),
        mode: mode.as_deref(),
        prompt: None,
        resume,
        extra: &rec.extra,
        lead: lead.as_deref(),
        role: role.as_ref().map(|r| r.words.as_str()),
        ledger: ledger.as_deref(),
        system_prompt: rec.system_prompt.as_deref(),
        teleport,
        remote: !rec.ritual_run,
    };
    let (program, argv, handle) = launch(shrine, sh, rec.agent, &opts, &cwd)?;
    let ledger = ledger.map(|f| f.to_string_lossy().into_owned());
    Ok(Back { program, argv, handle, resumed: resume, ledger })
}

/// The process a resident runs as, for its record.
pub(super) fn running_as(h: &Handle) -> Option<(i32, u64)> {
    pty::start_id(h.pid).map(|t| (h.pid, t))
}

/// Tells every `watch`er that the shrine changed.
pub(super) fn touch(sh: &Shrine) {
    sh.changed.send_modify(|v| *v += 1);
}

pub(super) fn taken(sh: &Shrine, n: &str) -> bool {
    sh.entries.iter().any(|e| e.rec.name.eq_ignore_ascii_case(n))
}

fn pick_name(sh: &Shrine, share: &Path) -> String {
    let names = std::fs::read_to_string(share.join("names.txt")).unwrap_or_default();
    let free: Vec<&str> =
        names.lines().map(str::trim).filter(|n| valid_name(n) && !taken(sh, n)).collect();
    match free.len() {
        0 => (1..).map(|n| format!("Resident{n}")).find(|n| !taken(sh, n)).expect("unbounded"),
        n => free[store::random(n)].to_string(),
    }
}

/// Departed now, with the status `wait()` gave if it gave one.
pub(super) fn depart(r: &mut Record, x: Option<resident::Exit>) {
    r.departed = Some(store::now());
    r.exit = x.and_then(|x| x.code);
    r.signal = x.and_then(|x| x.signal);
}

/// The record follows the exit: departed, with the status `wait()` gave.
async fn watch_exit(shrine: Shared, id: String, handle: Rc<Handle>) {
    let exit = handle.exited().await;
    let mut sh = shrine.borrow_mut();
    let Some(i) = sh.entries.iter().position(|e| e.rec.id == id) else { return };
    // Started again by a renew, or on its way: the renew sees to it.
    let e = &sh.entries[i];
    let ours = e.handle.as_ref().is_some_and(|h| Rc::ptr_eq(h, &handle));
    if !ours || e.renew == Some(super::renew::Renew::Going) {
        return;
    }
    departed(&mut sh, i, exit);
}

/// The one at `i` has left with `exit`: its record departed, nobody's screen, its lead's held
/// turns let ring.
pub(super) fn departed(sh: &mut Shrine, i: usize, exit: resident::Exit) {
    let id = sh.entries[i].rec.id.clone();
    // A turn it left in the middle of has ended all the same: its lead hears so, not of the
    // turn before. Hooks after this find no handle and are dropped.
    sh.entries[i].aware.left();
    super::ingest::tally(sh, i, None, None);
    let e = &mut sh.entries[i];
    e.handle = None;
    depart(&mut e.rec, Some(exit));
    let rec = e.rec.clone();
    let _ = sh.store.save(&rec);
    // Its screen is gone: a recall under the same id is not on anyone's screen until viewed.
    for v in sh.views.values_mut().filter(|v| v.0.as_deref() == Some(id.as_str())) {
        v.0 = None;
    }
    super::lead::release(sh, &id);
    touch(sh);
    log(
        json!({"ev": "departed", "id": id, "name": rec.name, "exit": exit.code, "signal": exit.signal}),
    );
}

/// Id, name and handle of a resident still running.
pub(super) fn live(shrine: &Shared, who: &str) -> Result<(String, String, Rc<Handle>), String> {
    let sh = shrine.borrow();
    let i = find(&sh, who).ok_or_else(|| format!("no resident {who}"))?;
    let e = &sh.entries[i];
    match &e.handle {
        Some(h) if h.exit().is_none() => Ok((e.rec.id.clone(), e.rec.name.clone(), h.clone())),
        None if cloud_here(e) => {
            Err(format!("{} is a cloud session: it has no process here", e.rec.name))
        }
        _ => Err(format!("{} has already departed", e.rec.name)),
    }
}

pub(super) async fn banish(shrine: &Shared, who: &str) -> Result<String, String> {
    let (id, name, h) = live(shrine, who)?;
    // Its renew, if it was to have one, is off: it stays departed.
    if let Some(e) = shrine.borrow_mut().entries.iter_mut().find(|e| e.rec.id == id) {
        e.renew = None;
    }
    let t = Instant::now();
    let (_, sweep) = pty::sweep(h.pid, BANISH_GRACE).await;
    let exit = tokio::time::timeout(Duration::from_secs(5), h.exited()).await;
    let ms = |e: &resident::Exit| e.at.saturating_duration_since(t).as_millis() as u64;
    log(json!({"ev": "banished", "name": name, "pid": h.pid,
               "hup_to_exit_ms": exit.as_ref().ok().map(ms),
               "stages": sweep.iter().map(|(s, p)| json!({"sig": s, "pids": p})).collect::<Vec<_>>()}));
    match exit {
        Ok(_) => Ok(format!("banished {name}")),
        Err(_) => Err(format!("{name} survived the sweep")),
    }
}

/// Esc (denies a permission dialog, which the Enter below would otherwise answer yes), then
/// Ctrl-C (clears a half-typed prompt or interrupts the turn), a pause for each to land, then
/// `/exit` and Enter. True once the resident has left. Esc goes as the resident asked keys to
/// be sent, so it is not read as Alt with what follows; the rest as plain bytes, which Claude
/// Code takes in kitty mode too. Codex quits on a Ctrl-C at an empty prompt, running its
/// SessionEnd hook before it exits; keys to it after that go nowhere.
async fn ask_leave(shrine: &Shared, h: &Handle, wait: Duration) -> bool {
    if let Some(esc) = crate::vt::KeyEvent::from_kitty(27, 0, 1) {
        h.input(&h.encode(esc)).await;
        h.settle(Duration::from_millis(200), Duration::from_secs(2)).await;
    }
    h.input(b"\x03").await;
    h.settle(Duration::from_millis(200), Duration::from_secs(2)).await;
    if h.exit().is_some() {
        return true;
    }
    let calm = stir(shrine, h);
    h.input(b"/exit").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    if h.exit().is_some() {
        return true;
    }
    // A turn begun meanwhile (a message queued for it, say) may have opened a dialog, which the
    // Enter would answer yes: none goes, and the next ask starts again from Esc.
    if stir(shrine, h) != calm {
        // Or Codex's SessionEnd, its exit still to come.
        if tokio::time::timeout(Duration::from_secs(1), h.exited()).await.is_ok() {
            return true;
        }
        log(json!({"ev": "exit", "pid": h.pid, "held": "a hook came"}));
        return false;
    }
    h.input(b"\r").await;
    tokio::time::timeout(wait, h.exited()).await.is_ok()
}

/// What a turn starting changes on the resident at `h`: the last hook heard, and a dialog.
pub(super) fn stir(shrine: &Shared, h: &Handle) -> (i64, bool) {
    let sh = shrine.borrow();
    let e = sh.entries.iter().find(|e| e.handle.as_ref().is_some_and(|x| x.pid == h.pid));
    e.map_or((0, false), |e| (e.aware.heard(), e.aware.open()))
}

/// One `/exit`, bounded: a resident that stopped reading its tty blocks the keystrokes too.
pub(super) async fn ask_once(shrine: &Shared, h: &Handle) -> bool {
    let most = EXIT_WAIT + Duration::from_secs(3);
    tokio::time::timeout(most, ask_leave(shrine, h, EXIT_WAIT)).await.unwrap_or(false)
}

/// A keystroke that went missing would leave the resident sitting there, so the gesture is
/// repeated once when nothing comes of it.
async fn ask_twice(shrine: &Shared, h: &Handle) -> bool {
    ask_leave(shrine, h, EXIT_WAIT).await || ask_leave(shrine, h, EXIT_WAIT).await
}

pub(super) async fn close(shrine: &Shared, who: &str) -> Result<String, String> {
    let (name, h) = {
        let mut sh = shrine.borrow_mut();
        if sh.quitting {
            return Err("the daemon is stopping".into());
        }
        let i = find(&sh, who).ok_or_else(|| format!("no resident {who}"))?;
        // Its renew, if it was to have one, is off: it leaves and stays departed.
        sh.entries[i].renew = None;
        match sh.entries[i].handle.clone() {
            Some(h) => (sh.entries[i].rec.name.clone(), h),
            None => {
                let mut e = sh.entries.remove(i);
                if e.rec.departed.is_none() {
                    depart(&mut e.rec, None);
                }
                let _ = sh.store.retire(&e.rec);
                touch(&sh);
                return Ok(match &e.rec.cloud {
                    Some(c) => format!("closed {}: the session goes on at {}", e.rec.name, c.url),
                    None => format!("closed {}", e.rec.name),
                });
            }
        }
    };
    // Bounded as a whole: a resident that stopped reading its tty blocks the keystrokes too.
    let most = 2 * (EXIT_WAIT + Duration::from_secs(3));
    if tokio::time::timeout(most, ask_twice(shrine, &h)).await.unwrap_or(false) {
        Ok(format!("{name} has left (/exit)"))
    } else {
        Err(format!(
            "{name} did not leave on /exit, asked twice (it may be at work: banish ends it)"
        ))
    }
}

/// Everyone gets `/exit` at once; whoever is still here after `QUIT_WAIT` is banished. Then
/// every record leaves the shrine for `departed/`.
pub(super) async fn leave_all(shrine: &Shared) {
    shrine.borrow_mut().quitting = true;
    super::rituals::stop_probes(&shrine.borrow());
    let live: Vec<Rc<Handle>> =
        shrine.borrow().entries.iter().filter_map(|e| e.handle.clone()).collect();
    let deadline = tokio::time::Instant::now() + QUIT_WAIT;
    let asks: Vec<_> = live
        .iter()
        .map(|h| {
            let (shrine, h) = (shrine.clone(), h.clone());
            tokio::task::spawn_local(async move {
                tokio::time::timeout_at(deadline, ask_twice(&shrine, &h)).await
            })
        })
        .collect();
    for a in asks {
        let _ = a.await;
    }
    let sweeps: Vec<_> = live
        .iter()
        .filter(|h| h.exit().is_none())
        .map(|h| {
            log(json!({"ev": "quit-banish", "pid": h.pid}));
            let h = h.clone();
            tokio::task::spawn_local(async move {
                pty::sweep(h.pid, BANISH_GRACE).await;
                let _ = tokio::time::timeout(Duration::from_secs(2), h.exited()).await;
            })
        })
        .collect();
    for s in sweeps {
        let _ = s.await;
    }
    let mut sh = shrine.borrow_mut();
    // A turn the leaving cut short has ended all the same, with no answer: a lead waiting on it
    // hears so once both are back. Counted last, so a Stop that came meanwhile counts instead;
    // one that has left was counted as it went.
    for i in 0..sh.entries.len() {
        if sh.entries[i].handle.is_none() {
            continue;
        }
        sh.entries[i].aware.cut();
        super::ingest::tally(&mut sh, i, None, None);
    }
    for mut e in std::mem::take(&mut sh.entries) {
        match &e.handle {
            Some(h) => depart(&mut e.rec, h.exit()),
            None if e.rec.departed.is_none() => depart(&mut e.rec, None),
            None => {}
        }
        let _ = sh.store.retire(&e.rec);
    }
    touch(&sh);
}
