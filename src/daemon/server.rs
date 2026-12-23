//! The daemon process: one per state dir (a flock held for life), NDJSON over a unix socket,
//! and each connection's requests and screen stream, all on one thread. The residents
//! themselves are the shrine's (`shrine.rs`).

use super::cards;
use super::ingest::{hook, replay, statusline};
use super::lead;
use super::log::log;
use super::notify::looked;
use super::registry::poll;
use super::rituals;
use super::shrine::{
    SIZE, Shared, Shrine, View, banish, close, leave_all, list, live, recall, summon, touch,
};
use super::store::Store;
use super::stream::{self, send, send_written, view, writer};
use crate::paths;
use crate::proto::{self, Envelope, Reply, Request};
use crate::vt::{KeyEvent, Pointer};
use serde_json::json;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs::OpenOptions;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::rc::Rc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Notify, broadcast, watch};
use tokio::task::AbortHandle;

/// The size, in bytes, past which `login.log` is emptied as the daemon starts.
const LOGIN_MOST: u64 = 1 << 20;

/// How long an input may wait for room in a resident's queue: one that has stopped reading its
/// tty would otherwise hold up every request after it on the connection.
const INPUT_WAIT: Duration = Duration::from_millis(500);

pub fn main() -> std::process::ExitCode {
    // Absolute: the daemon moves to / below, and residents inherit it with their own cwd.
    let root = std::path::absolute(paths::state_dir()).unwrap_or_else(|_| paths::state_dir());
    // SAFETY: one thread still; the runtime starts below.
    unsafe { std::env::set_var("GENSOKYO_STATE_DIR", &root) };
    let run = root.join("run");
    // launchd appends to it at every start, and starts again a daemon that could not.
    super::log::cut(&root.join("login.log"), LOGIN_MOST, 0);
    for d in [&run, &root.join("residents"), &root.join("departed"), &root.join("answers")] {
        if let Err(e) = std::fs::create_dir_all(d) {
            eprintln!("gensokyo daemon: {}: {e}", d.display());
            return std::process::ExitCode::FAILURE;
        }
    }
    // Records hold prompts and argv: the user's alone, like the spool.
    for d in [&root, &run] {
        let _ = std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700));
    }
    super::log::open(&root.join("daemon.log"));
    let lock =
        OpenOptions::new().create(true).truncate(false).write(true).open(run.join("daemon.lock"));
    let lock = match lock {
        Ok(l) => l,
        Err(e) => {
            log(json!({"ev": "exit", "why": format!("run/daemon.lock: {e}")}));
            return std::process::ExitCode::FAILURE;
        }
    };
    // The lock comes before the socket: whoever holds it owns the socket path, and a socket file
    // already there is stale. Losing it is not an error (launchd's KeepAlive would retry).
    if lock.try_lock().is_err() {
        log(json!({"ev": "exit", "why": "another daemon holds run/daemon.lock"}));
        return std::process::ExitCode::SUCCESS;
    }
    let _ = std::env::set_current_dir("/");
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            log(json!({"ev": "exit", "why": format!("runtime: {e}")}));
            return std::process::ExitCode::FAILURE;
        }
    };
    let code = tokio::task::LocalSet::new().block_on(&rt, serve(Store::new(root)));
    drop(lock);
    code
}

async fn serve(store: Store) -> std::process::ExitCode {
    let path = paths::socket_path();
    // A socket that answers belongs to a daemon for another state dir (one started from inside a
    // resident, which inherits `GENSOKYO_SOCKET`): never take it over.
    if std::os::unix::net::UnixStream::connect(&path).is_ok() {
        log(json!({"ev": "exit", "why": format!("{} is in use", path.display())}));
        return std::process::ExitCode::FAILURE;
    }
    let _ = std::fs::remove_file(&path);
    let listener = match UnixListener::bind(&path) {
        Ok(l) => l,
        Err(e) => {
            log(json!({"ev": "exit", "why": format!("bind {}: {e}", path.display())}));
            return std::process::ExitCode::FAILURE;
        }
    };
    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    let ino = std::fs::metadata(&path).map(|m| m.ino()).unwrap_or(0);
    let exe = std::env::current_exe().unwrap_or_else(|_| "gensokyo".into());
    if let Err(e) = crate::shim::write(&exe) {
        log(json!({"ev": "shim", "error": e.to_string()}));
    }
    // Nobody from before this start is still running once this is done.
    let left = super::crash::leftovers(&store).await;
    store.sweep();
    let shrine = Rc::new(RefCell::new(Shrine {
        entries: Vec::new(),
        store,
        share: paths::share_dir(&exe),
        socket: std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone()),
        exe,
        quitting: false,
        size: SIZE,
        changed: watch::channel(0).0,
        notices: broadcast::channel(16).0,
        kept: Default::default(),
        views: HashMap::new(),
        conns: 0,
        rites: Default::default(),
        refused: HashSet::new(),
        typed: false,
        waits: Vec::new(),
        installed: None,
        awake: super::awake::Awake::from_config(),
        cloud: Default::default(),
        couriers: 0,
        starting: Vec::new(),
    }));
    log(
        json!({"ev": "started", "pid": std::process::id(), "socket": path, "ppid": unsafe { libc::getppid() }}),
    );
    // Before the comeback takes its file: a logout just after login would otherwise end the
    // daemon mid-recall with nobody written down. One that comes now waits for the loop.
    use tokio::signal::unix::{SignalKind, signal};
    let (Ok(mut term), Ok(mut int), Ok(mut hup)) = (
        signal(SignalKind::terminate()),
        signal(SignalKind::interrupt()),
        signal(SignalKind::hangup()),
    ) else {
        log(json!({"ev": "exit", "why": "could not take its signals"}));
        return std::process::ExitCode::FAILURE;
    };
    // Hooks spooled while no daemon answered: a /clear before the last one stopped, say. Before
    // the first request, so a resume that started this daemon resumes the session it moved to.
    replay(&shrine, 0);
    // Before anyone starts: what a `claude` is given goes by its version.
    super::registry::know(&shrine).await;
    comeback(&shrine, &left.running);
    super::crash::recover(&shrine, &left);
    super::headless::adopt(&shrine);
    tokio::task::spawn_local(supervise("registry poll", shrine.clone(), poll));
    tokio::task::spawn_local(supervise("ritual clock", shrine.clone(), rituals::clock));
    tokio::task::spawn_local(supervise("keep awake", shrine.clone(), super::awake::keep));
    let quit = Rc::new(Stop { quit: Notify::new(), left: watch::channel(false).0 });
    loop {
        tokio::select! {
            a = listener.accept() => match a {
                Ok((s, _)) => { tokio::task::spawn_local(conn(shrine.clone(), quit.clone(), s)); }
                // Out of fds, say: not a spin.
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            },
            _ = quit.quit.notified() => break,
            // As `quit` does: hooks and the CLI are still heard while everyone leaves.
            _ = term.recv() => { signalled(&shrine, &quit, "SIGTERM"); }
            _ = int.recv() => { signalled(&shrine, &quit, "SIGINT"); }
            _ = hup.recv() => {}
        }
    }
    // Only our own socket: a newer daemon may already have bound a new one at this path.
    if std::fs::metadata(&path).is_ok_and(|m| m.ino() == ino) {
        let _ = std::fs::remove_file(&path);
    }
    log(json!({"ev": "exit", "why": "quit"}));
    std::process::ExitCode::SUCCESS
}

/// A stop by signal is the system's (launchd at a logout or a restart of the Mac), a `kill`, or
/// `restart`'s, and everyone comes back with the next daemon. Only `quit`
/// leaves them departed. Who is here goes to `run/comeback` before anyone is asked to leave:
/// launchd kills a daemon still stopping after 20 s, sooner than everyone may have gone. A file
/// `restart` wrote first stands; one already quitting writes none.
fn signalled(shrine: &Shared, quit: &Rc<Stop>, sig: &str) {
    let path = paths::comeback_path();
    if !shrine.borrow().quitting && !path.exists() {
        let sh = shrine.borrow();
        let mut live: Vec<_> = sh.entries.iter().filter(|e| super::shrine::here(e)).collect();
        live.sort_by_key(|e| (e.rec.slot.unwrap_or(u8::MAX), e.rec.launched));
        let mut ids = format!("# {sig}\n");
        for e in &live {
            let cut = match e.aware.state() == proto::State::Busy || e.aware.open() {
                true => " cut",
                false => "",
            };
            ids += &format!("{}{cut}\n", e.rec.id);
        }
        let w = super::store::write_atomic(&path, ids.as_bytes()).err().map(|e| e.to_string());
        log(json!({"ev": "comeback", "signal": sig, "live": live.len(), "error": w}));
    }
    stop(shrine, quit);
}

/// Whoever the last daemon had as it stopped by signal (`restart`'s included), recalled in its
/// order: before the clock's first tick, which would otherwise start a missed ritual run in a
/// kept session's place. The file goes first, so a recall that brings the daemon down is not
/// tried again. One whose old claude is still `running` is not resumed under it. After a stop
/// the daemon saw itself (`# SIGTERM`), the first client is told who came back; `restart`
/// says so itself.
fn comeback(shrine: &Shared, running: &HashSet<String>) {
    let path = paths::comeback_path();
    let Ok(ids) = std::fs::read_to_string(&path) else { return };
    let _ = std::fs::remove_file(&path);
    let sig = ids.lines().find_map(|l| l.strip_prefix('#')).map(str::trim);
    let (mut back, mut cut, mut not) = (Vec::new(), Vec::new(), Vec::new());
    for line in ids.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let mut words = line.split_whitespace();
        let Some(id) = words.next() else { continue };
        let r = match running.contains(id) {
            true => {
                let gone = shrine.borrow().store.load_departed_id(id);
                let agent = gone.map(|r| r.agent).unwrap_or_default();
                Err(format!("its {} would not stop", agent.program()))
            }
            false => recall(shrine, id, None),
        };
        match r {
            Ok(r) => {
                log(json!({"ev": "comeback", "id": id, "name": r.name}));
                if words.next() == Some("cut") {
                    cut.push(r.name.clone());
                }
                back.push(r.name);
            }
            Err(e) => {
                log(json!({"ev": "comeback", "id": id, "error": e}));
                let name = shrine.borrow().store.load_departed_id(id).map(|r| r.name);
                not.push(format!("{} ({e})", name.as_deref().unwrap_or(id)));
            }
        }
    }
    let Some(sig) = sig.filter(|_| !back.is_empty() || !not.is_empty()) else { return };
    let why = if sig == "SIGTERM" { " (a logout or a restart, say)" } else { "" };
    let mut t = format!("the daemon was stopped by {sig}{why}");
    if !back.is_empty() {
        t += &format!("; brought back: {}", back.join(", "));
    }
    if !cut.is_empty() {
        let whose = if cut.len() == 1 { "turn was" } else { "turns were" };
        t += &format!("; the {whose} cut off: {}", cut.join(", "));
    }
    if !not.is_empty() {
        t += &format!("; left departed: {}", not.join(", "));
    }
    // Kept as missed: no client can be watching yet.
    shrine.borrow_mut().notice(&t);
}

/// A task the daemon cannot do without (the registry poll, the ritual clock), started again
/// when it panics: tokio would otherwise end it for good while everything else carried on. One
/// that keeps panicking stays down, and the log says so.
async fn supervise<F, T>(what: &'static str, shrine: Shared, task: F)
where
    F: Fn(Shared) -> T,
    T: Future<Output = ()> + 'static,
{
    let mut quick = 0;
    loop {
        let t = Instant::now();
        match tokio::task::spawn_local(task(shrine.clone())).await {
            Err(e) if e.is_panic() => {
                quick = if t.elapsed() < Duration::from_secs(60) { quick + 1 } else { 1 };
                let again = quick <= 3;
                log(json!({"ev": "task", "task": what, "panicked": true, "restarted": again}));
                if !again {
                    return;
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            _ => return,
        }
    }
}

/// How the daemon stops: everyone asked to leave once, however many ask (SIGTERM, SIGINT,
/// each `quit`), then the loop ends once each `quit` has had its answer.
struct Stop {
    quit: Notify,
    /// True once the shrine is empty. Each `quit` holds a receiver until its answer is written.
    left: watch::Sender<bool>,
}

/// Requests are read in order. Banish, close, cast and quit run on their own, so a long one holds up
/// neither the rest nor the screen; their replies come when they finish.
async fn conn(shrine: Shared, quit: Rc<Stop>, s: UnixStream) {
    if !same_user(&s) {
        return;
    }
    let me = {
        let mut sh = shrine.borrow_mut();
        sh.conns += 1;
        let me = sh.conns;
        sh.views.insert(me, (None, false));
        me
    };
    let set_view = |f: &dyn Fn(&mut View)| {
        let mut sh = shrine.borrow_mut();
        if let Some(v) = sh.views.get_mut(&me) {
            f(v);
            looked(&mut sh, me);
        }
    };
    let (r, w) = s.into_split();
    let out = writer(w);
    let mut lines = BufReader::new(r).lines();
    let mut greeted = false;
    // Greeted in another protocol by a hook: a binary updated under a running resident still
    // reports, and Hook and Statusline are all it may send.
    let mut hooks_only = false;
    // The resident this connection runs inside, as its hello said: it has a resident's rights.
    let mut caller: Option<String> = None;
    let (mut watching, mut viewing): (Option<AbortHandle>, Option<AbortHandle>) = (None, None);
    // Its `wait`s, which end with it.
    let mut waits: Vec<AbortHandle> = Vec::new();
    let mut viewed = false;
    while let Ok(Some(line)) = lines.next_line().await {
        let Envelope { id, req } = match serde_json::from_str::<Envelope>(&line) {
            Ok(e) => e,
            Err(e) => {
                send(&out, &Reply::Error { id: 0, error: format!("bad request: {e}") }).await;
                match greeted {
                    true => continue,
                    false => break,
                }
            }
        };
        let fail = move |error: String| Reply::Error { id, error };
        let reply = match req {
            Request::Hello { proto, who, resident } => {
                greeted = proto == proto::PROTO;
                caller = resident;
                hooks_only = !greeted && who == "hook";
                if !greeted {
                    refused(&mut shrine.borrow_mut(), &who, proto, hooks_only);
                }
                let reply = match greeted || hooks_only {
                    true => Reply::Welcome { proto: proto::PROTO, pid: std::process::id() },
                    false => fail(format!("protocol {proto}, want {}", proto::PROTO)),
                };
                send(&out, &reply).await;
                match greeted || hooks_only {
                    true => continue,
                    false => break,
                }
            }
            ref r
                if !greeted
                    && !(hooks_only
                        && matches!(r, Request::Hook { .. } | Request::Statusline { .. })) =>
            {
                send(&out, &fail("say hello first".into())).await;
                break;
            }
            ref r if let Some(why) = caller.as_deref().and_then(|c| refuse(&shrine, c, r)) => {
                Some(fail(why))
            }
            Request::List { all } => Some(Reply::List { id, residents: list(&shrine, all) }),
            // A worktree or a cloud session first, by a task of its own: a checkout or a push
            // takes seconds. Refused, it makes none. One whose client leaves meanwhile still
            // comes: git is half done, and claude.ai may have the session.
            Request::Summon(s) if s.worktree.is_some() || s.cloud => {
                match super::shrine::may_summon(
                    &shrine,
                    &s,
                    caller.as_deref(),
                    std::path::Path::new(&s.cwd),
                ) {
                    Err(e) => Some(fail(e)),
                    Ok(()) => {
                        let (shrine, out, caller) = (shrine.clone(), out.clone(), caller.clone());
                        tokio::task::spawn_local(async move {
                            let r = match s.cloud {
                                true => super::cloud::start(&shrine, s, caller.as_deref()).await,
                                false => {
                                    super::shrine::summon_in(&shrine, s, caller.as_deref()).await
                                }
                            };
                            let r = r.map_or_else(fail, |(resident, note)| Reply::Summoned {
                                id,
                                resident,
                                note,
                            });
                            send(&out, &r).await;
                        });
                        None
                    }
                }
            }
            Request::Summon(s) => Some(
                summon(&shrine, s, caller.as_deref())
                    .map_or_else(fail, |resident| Reply::Summoned { id, resident, note: None }),
            ),
            Request::Recall { who } => Some(
                recall(&shrine, &who, caller.as_deref())
                    .map_or_else(fail, |resident| Reply::Summoned { id, resident, note: None }),
            ),
            Request::Renew { who } => Some(
                super::renew::ask(&shrine, &who)
                    .map_or_else(fail, |message| Reply::Done { id, message }),
            ),
            Request::Wait(w) => {
                let (shrine, out, caller) = (shrine.clone(), out.clone(), caller.clone());
                let task = tokio::task::spawn_local(async move {
                    let r = lead::wait(&shrine, w, caller.as_deref()).await;
                    let r = r.map_or_else(fail, |(met, residents)| Reply::Waited {
                        id,
                        met,
                        residents,
                    });
                    send(&out, &r).await;
                });
                waits.retain(|w| !w.is_finished());
                waits.push(task.abort_handle());
                None
            }
            Request::Read { who, screen, bare } => Some(
                lead::read(&shrine, &who, screen, bare, caller.as_deref())
                    .map_or_else(fail, |message| Reply::Done { id, message }),
            ),
            Request::Rituals => Some(rituals::listing(&shrine, id)),
            Request::Ritual { verb, name } => Some(
                rituals::verb(&shrine, verb, &name)
                    .map_or_else(fail, |message| Reply::Done { id, message }),
            ),
            Request::Banish { .. }
            | Request::Close { .. }
            | Request::Cast(_)
            | Request::CloudLog { .. }
            | Request::CloudAdd(_)
            | Request::CloudShow { .. }
            | Request::CloudAct { .. }
            | Request::CloudSay { .. }
            | Request::Say { .. } => {
                let (shrine, out, caller) = (shrine.clone(), out.clone(), caller.clone());
                tokio::task::spawn_local(async move {
                    let r = match req {
                        Request::Banish { who } => banish(&shrine, &who).await,
                        Request::Close { who } => close(&shrine, &who).await,
                        Request::Cast(c) => cards::cast(&shrine, c, caller.as_deref()).await,
                        Request::CloudLog { who } => super::cloud::run_log(&shrine, &who).await,
                        Request::CloudAdd(a) => super::cloud::add(&shrine, a).await,
                        Request::CloudShow { who } => {
                            let r = super::cloud::show(&shrine, &who).await;
                            let shown = |(routine, message)| Reply::Shown { id, routine, message };
                            send(&out, &r.map_or_else(fail, shown)).await;
                            return;
                        }
                        Request::CloudAct { who, act } => {
                            super::cloud::act(&shrine, &who, act).await
                        }
                        Request::CloudSay { who, text } => {
                            super::cloud::say(&shrine, &who, &text, caller.as_deref()).await
                        }
                        Request::Say { who, text } => lead::say(&shrine, &who, &text).await,
                        _ => unreachable!("matched above"),
                    };
                    send(&out, &r.map_or_else(fail, |message| Reply::Done { id, message })).await;
                });
                None
            }
            Request::Awake { on } => {
                let mut sh = shrine.borrow_mut();
                match on.map(|on| super::awake::set(&mut sh, on)) {
                    Some(Err(e)) => Some(fail(e)),
                    _ => Some(Reply::Done { id, message: super::awake::status(&sh) }),
                }
            }
            Request::Tag { who, set, clear } => Some(
                super::tags::tag(&shrine, &who, &set, clear)
                    .map_or_else(fail, |message| Reply::Done { id, message }),
            ),
            Request::Quit => {
                // After a signal began the stop: `quit` still leaves everyone departed.
                let comeback = paths::comeback_path();
                if std::fs::read_to_string(&comeback).is_ok_and(|ids| ids.starts_with('#')) {
                    let _ = std::fs::remove_file(&comeback);
                }
                let (mut left, out) = (stop(&shrine, &quit), out.clone());
                tokio::task::spawn_local(async move {
                    let _ = left.wait_for(|l| *l).await;
                    let message = "the shrine is empty; the daemon stops".into();
                    send_written(&out, &Reply::Done { id, message }).await;
                });
                None
            }
            Request::Watch => {
                if watching.is_none() {
                    let task = tokio::task::spawn_local(stream::watch(shrine.clone(), out.clone()));
                    watching = Some(task.abort_handle());
                }
                None
            }
            Request::View { who } => match live(&shrine, &who) {
                Ok((rid, _, h)) => {
                    viewing.take().inspect(AbortHandle::abort);
                    // Viewed again after a missed frame, the selection stays.
                    let was = shrine.borrow().views.get(&me).and_then(|v| v.0.clone());
                    if was.as_ref() != Some(&rid) {
                        unselect(&shrine, me);
                    }
                    let task = tokio::task::spawn_local(view(
                        shrine.clone(),
                        h,
                        rid.clone(),
                        out.clone(),
                        me,
                        !viewed,
                    ));
                    viewing = Some(task.abort_handle());
                    viewed = true;
                    set_view(&|v| v.0 = Some(rid.clone()));
                    None
                }
                Err(e) => Some(fail(e)),
            },
            Request::Unview => {
                viewing.take().inspect(AbortHandle::abort);
                unselect(&shrine, me);
                set_view(&|v| v.0 = None);
                None
            }
            Request::Focus { on } => {
                set_view(&|v| v.1 = on);
                None
            }
            Request::Shown { who } => {
                super::follow::shown(&mut shrine.borrow_mut(), &who, rituals::now());
                None
            }
            Request::Hook { resident, hook: h } => {
                let briefs = h.briefs();
                hook(&shrine, &resident, h);
                briefs.then(|| {
                    let message = lead::briefing(&shrine.borrow(), &resident);
                    Reply::Done { id, message: message.unwrap_or_default() }
                })
            }
            Request::Statusline { resident, telemetry } => {
                statusline(&shrine, &resident, telemetry);
                None
            }
            Request::Input { who, bytes, key } => {
                input(&shrine, me, &who, bytes, key).await.err().map(fail)
            }
            Request::Scroll { who, rows } => match live(&shrine, &who) {
                Ok((_, _, h)) => {
                    h.scroll(rows);
                    None
                }
                Err(e) => Some(fail(e)),
            },
            Request::Search { who, needle, back } => match live(&shrine, &who) {
                Ok((_, _, h)) if h.modes().alt => {
                    Some(fail("a full-screen program has no scrollback".into()))
                }
                Ok((_, _, h)) if h.find(&needle, back) => None,
                Ok(_) => {
                    let way = if back { "further back" } else { "further on" };
                    Some(fail(format!("no “{needle}” {way}")))
                }
                Err(e) => Some(fail(e)),
            },
            Request::Select { who, how, x, y } => match live(&shrine, &who) {
                Ok((_, _, h)) => {
                    let text = h.select(me, how, x, y);
                    match text {
                        _ if how != Pointer::Release => None,
                        Some(message) => Some(Reply::Done { id, message }),
                        None => Some(fail(
                            "nothing copied: the selection went as the screen changed size or \
                             switched"
                                .into(),
                        )),
                    }
                }
                Err(e) => Some(fail(e)),
            },
            Request::Resize { cols, rows } => {
                resize(&shrine, cols, rows);
                None
            }
            Request::Cards => {
                let (cards, unusable) = cards::cards(&shrine.borrow());
                Some(Reply::Cards { id, cards, unusable })
            }
        };
        if let Some(r) = reply {
            send(&out, &r).await;
        }
    }
    for t in [watching, viewing].into_iter().flatten().chain(waits) {
        t.abort();
    }
    unselect(&shrine, me);
    shrine.borrow_mut().views.remove(&me);
}

/// Connection `me`'s selection gone, from whichever resident it was made on.
fn unselect(shrine: &Shared, me: u64) {
    for h in shrine.borrow().entries.iter().filter_map(|e| e.handle.as_ref()) {
        h.unselect(me);
    }
}

/// The peer runs as us. `getpeereid` alone: tokio's `peer_cred` also asks for the pid, which
/// fails once the peer has hung up, and a hook writes its line and hangs up at once.
fn same_user(s: &UnixStream) -> bool {
    use std::os::fd::AsRawFd;
    let (mut uid, mut gid) = (0, 0);
    // SAFETY: getpeereid writes two ids into the locals; getuid cannot fail.
    unsafe { libc::getpeereid(s.as_raw_fd(), &mut uid, &mut gid) == 0 && uid == libc::getuid() }
}

async fn input(
    shrine: &Shared,
    me: u64,
    who: &str,
    mut bytes: Vec<u8>,
    key: Option<proto::Key>,
) -> Result<(), String> {
    let (rid, name, h) = live(shrine, who)?;
    if let Some(k) = key {
        let ev = KeyEvent::from_kitty(k.code, k.mods, k.event).ok_or("no such key")?;
        bytes.extend(h.encode(ev));
    }
    if bytes.is_empty() {
        return Ok(());
    }
    {
        let mut sh = shrine.borrow_mut();
        let Some(e) = sh.entries.iter_mut().find(|e| e.rec.id == rid) else { return Ok(()) };
        // Its `/exit` is on the line: a key now would land in it, or in a process on its way out.
        if e.renew == Some(super::renew::Renew::Going) {
            return match bytes.as_slice() {
                b"\x1b[I" | b"\x1b[O" => Ok(()),
                _ => Err(format!("{name} is being renewed: a moment")),
            };
        }
        e.aware.typed(&bytes);
        sh.typed = true;
    }
    // A focus report is the terminal's, not typing: it leaves the view where it is, and what
    // this client has selected.
    if !matches!(bytes.as_slice(), b"\x1b[I" | b"\x1b[O") {
        h.to_live();
        h.unselect(me);
    }
    match tokio::time::timeout(INPUT_WAIT, h.input(&bytes)).await {
        Ok(true) => Ok(()),
        Ok(false) => Err(format!("{name} has already departed")),
        Err(_) => Err(format!("{name} is not reading its input")),
    }
}

/// Why resident `caller`'s connection may not make this request, or nothing. The same uid is on
/// both ends, so this keeps a resident from slips, not from a will to: it could unset
/// `GENSOKYO_RESIDENT`. Its own Bash call is in the way of most of these, and the screen and the
/// keyboard are the user's, where an `input` could answer another resident's dialog.
fn refuse(shrine: &Shared, caller: &str, r: &Request) -> Option<String> {
    match r {
        Request::Quit => Some(
            "quit stops every resident, this one too; the user quits from a terminal of their own"
                .into(),
        ),
        Request::Awake { on: Some(_) } => Some(
            "keeping the Mac awake is the user's to turn on or off; tell them if it should change"
                .into(),
        ),
        Request::Input { .. }
        | Request::View { .. }
        | Request::Scroll { .. }
        | Request::Search { .. }
        | Request::Select { .. }
        | Request::Focus { .. }
        | Request::Shown { .. }
        | Request::Resize { .. } => Some(
            "the screens and keyboards are the user's: a resident does not type into, show or \
             size them (gensokyo say reaches a helper of its own, SendMessage a Claude Code peer)"
                .into(),
        ),
        Request::Ritual { verb: proto::RitualVerb::Run | proto::RitualVerb::Enable, name } => {
            Some(format!(
                "the user runs and resumes rituals, after reading what {name} may do; tell them \
                 it is ready"
            ))
        }
        Request::CloudAct { act: proto::CloudAct::Run | proto::CloudAct::Resume, who } => {
            Some(format!(
                "the user runs and resumes routines, after reading what {who} does (gensokyo \
                 cloud show); tell them it is ready"
            ))
        }
        Request::CloudLog { .. } => Some(
            "a cloud run's log quotes whatever the run read, and that stays out of residents; \
             the user reads it (gensokyo cloud log)"
                .into(),
        ),
        Request::Close { who }
        | Request::Banish { who }
        | Request::Recall { who }
        | Request::Read { who, .. }
        | Request::Say { who, .. } => mine(&shrine.borrow(), caller, who).err(),
        Request::Renew { who } if who.is_empty() => Some(
            "renewing everyone behind the installed claude is the user's; name your helpers".into(),
        ),
        Request::Renew { who } => who.iter().find_map(|w| mine(&shrine.borrow(), caller, w).err()),
        Request::Wait(w) => w.who.iter().find_map(|who| mine(&shrine.borrow(), caller, who).err()),
        Request::Tag { who, set, clear } if *clear || !set.is_empty() => {
            super::tags::may(&shrine.borrow(), caller, who).err()
        }
        // `cloud say` is weighed where the session is found: only to a cloud helper of its own.
        _ => None,
    }
}

/// Whether resident `caller` may close, banish, recall, read, say to or wait on `who`: only one
/// it leads may be, here or departed.
fn mine(sh: &Shrine, caller: &str, who: &str) -> Result<(), String> {
    match lead::record(sh, who) {
        Some(r) if r.owner.as_deref() == Some(caller) => Ok(()),
        Some(r) if r.id == caller => Err(format!(
            "{} is you: finish your turn instead, and the user closes or banishes you",
            r.name
        )),
        Some(r) => Err(format!("{} is not one of your helpers; only the user can do that", r.name)),
        None => Err(format!("{who} is not one of your helpers; only the user can do that")),
    }
}

/// Logged once per asker and protocol: a hook from an updated binary says hello on every event.
fn refused(sh: &mut Shrine, who: &str, proto: u32, hooks_only: bool) {
    let who: String = who.chars().take(40).collect();
    if sh.refused.insert((who.clone(), proto)) {
        let took = if hooks_only { "its hooks and status lines" } else { "nothing" };
        log(
            json!({"ev": "refused", "who": who, "proto": proto, "want": proto::PROTO, "took": took}),
        );
    }
}

/// Starts everyone leaving, once; gives what turns true when the shrine is empty.
fn stop(shrine: &Shared, s: &Rc<Stop>) -> watch::Receiver<bool> {
    let left = s.left.subscribe();
    if !std::mem::replace(&mut shrine.borrow_mut().quitting, true) {
        // Nothing holds the Mac awake while everyone leaves.
        touch(&shrine.borrow());
        super::crash::stopping();
        log(json!({"ev": "stopping"}));
        let (shrine, s) = (shrine.clone(), s.clone());
        tokio::task::spawn_local(async move {
            // On a task of its own: one that panics still ends in the daemon stopping, rather
            // than in a daemon that refuses everything as it stops and never does.
            let everyone = shrine.clone();
            if let Err(e) =
                tokio::task::spawn_local(async move { leave_all(&everyone).await }).await
            {
                log(json!({"ev": "stopping", "error": e.to_string()}));
            }
            s.left.send_replace(true);
            // Each `quit` gets its answer written first, whether or not its asker is still there.
            let _ = tokio::time::timeout(Duration::from_secs(2), s.left.closed()).await;
            s.quit.notify_one();
        });
    }
    left
}

/// Bounded: an emulator is allocated at this size for every resident, and every summon after.
fn resize(shrine: &Shared, cols: u16, rows: u16) {
    let mut sh = shrine.borrow_mut();
    let (cols, rows) = (cols.clamp(1, 1000), rows.clamp(1, 500));
    sh.size = (cols, rows);
    for h in sh.entries.iter().filter_map(|e| e.handle.as_ref()) {
        h.resize(cols, rows);
    }
}
