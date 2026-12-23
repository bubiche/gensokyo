//! What a resident is doing, from two sources: its hooks, which say what it waits for, and
//! Claude Code's registry (`claude agents --json`), which says whether it is busy or has a
//! dialog open. Nothing here reads the screen, only Codex's terminal title.
//!
//! Precedence: a question, then a dialog the registry sees, then busy, then a flag the hooks
//! raised (a permission prompt, a finished turn), then resting. The registry counts only when
//! its snapshot began after the newest hook: one taken before a `Stop` knows nothing of it.
//!
//! Codex is in no registry. Its hooks alone say what it waits for and whether it works; its
//! terminal title says only that it has started. The title keeps its spinner going while an
//! approval dialog is open, so it can never be what clears one.

use crate::proto::{Agent, Ended, Hook, State};
use crate::tele;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pending {
    /// A permission prompt or another dialog.
    Awaits,
    /// A question (AskUserQuestion).
    Asked,
    /// A finished turn.
    Stopped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Registry {
    Idle,
    Busy,
    /// A permission or plan dialog is open.
    Waiting,
}

#[derive(Clone, Debug, Default)]
pub struct Aware {
    pub pending: Option<Pending>,
    pub detail: Option<String>,
    /// The hooks say a turn is running: a prompt went in, or a question was answered.
    running: bool,
    /// A prompt has gone in since it started.
    prompted: bool,
    /// When its turn was last interrupted, until the next prompt: see `STOP_LATE`.
    interrupted: Option<i64>,
    /// The newest hook applied, epoch ms.
    hook_at: i64,
    /// The last snapshot and when it began.
    registry: Option<(Registry, i64)>,
    /// The permission mode, from UserPromptSubmit and Stop.
    pub mode: Option<String>,
    /// The flag is a dialog the registry shows as `waiting` while it is open (a permission
    /// prompt, a question), so an idle snapshot means it was answered.
    shown: bool,
    /// What the user has typed into its input line since its last prompt. A card or a
    /// ritual's prompt pasted into a draft would go in with it, as one prompt (seen on 2.1.289).
    line: Line,
    /// A card or a ritual's prompt being typed in (`mark`), and how many marks there have been.
    typing: Option<Typing>,
    marks: u64,
    news: News,
    /// What it runs. For Codex the hooks alone say what it waits for.
    pub agent: Agent,
    /// Launched in auto mode, where Codex's reviewer answers its permission requests.
    pub auto: bool,
    /// Its last turn ended on an error, and nothing has gone in since: no prompt, no `/clear`.
    /// A prompt whose turn Esc ended may send no hook to say so, so the prompt is what counts.
    pub cut_off: bool,
    /// The `tool_input` of Codex's open permission request: its PostToolUse is the grant.
    request: Option<String>,
    /// Codex PostToolUses that granted nothing, stamped after the newest hook, their input and
    /// when: a request for one of those calls stamped before it, landing after it (from the
    /// spool), has been answered. At most `RAN_MOST`, the newest.
    ran: Vec<(String, i64)>,
    /// Codex's terminal title: the last one with an id, and whether it is past its boot.
    title: Option<Title>,
    started: bool,
}

/// The first word of Codex's terminal title, `<state> | <thread id, cut> | Context N% used`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Title {
    Starting,
    Ready,
    Working,
}

/// What Codex's title says, when it has a thread id: none at its very start, or while its
/// directory-trust dialog is up, which draws no title. A spinner frame follows the id, even
/// after `Ready`.
pub fn title_of(title: &str) -> Option<Title> {
    let mut parts = title.split(" | ");
    let state = match parts.next()? {
        "Starting" => Title::Starting,
        "Ready" => Title::Ready,
        "Working" => Title::Working,
        _ => return None,
    };
    let id = parts.next()?.as_bytes();
    let hex = id.len() > 8 && id[..8].iter().all(u8::is_ascii_hexdigit) && id[8] == b'-';
    hex.then_some(state)
}

/// gensokyo typing into it, from before the paste until a hook after the Enter: another prompt
/// typed meanwhile would go in with this one, or into the turn it starts.
#[derive(Clone, Copy, Debug)]
struct Typing {
    n: u64,
    since: Instant,
    /// When the Enter went, epoch ms: a prompt hook from before it is some other prompt's.
    entered: Option<i64>,
}

/// The most PostToolUses `ran` keeps: the calls Codex makes between two other hooks.
const RAN_MOST: usize = 16;

/// A Stop of Claude Code's stamped this soon after an Interrupt, epoch ms, is of the turn that
/// ended. A later one is of a turn a queued message began, which sends no other hook (2.1.357).
const STOP_LATE: i64 = 1000;

/// The longest a mark holds: a prompt that fires no hook (a built-in command) leaves it.
const TYPING_MOST: Duration = Duration::from_secs(15);

/// What happened since `take` last asked: turns ended, how the last of them did, and dialogs
/// or questions opened.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct News {
    pub ends: u32,
    pub ended: Option<Ended>,
    pub opened: u32,
}

/// What a resident's input line has in it: something the user typed and has not sent.
const DRAFT: &str = "has a prompt half typed into it (Ctrl-C there clears it)";

/// Not listed by the registry yet, so maybe at the workspace trust dialog.
pub const STARTING: &str = "is still starting up";

/// What `mark` holds back.
pub const TYPING: &str = "has a card or a ritual's prompt being typed in";

/// What a resident's input line has, as far as the user's keys tell (nothing here sees the
/// line itself): a draft, or nothing. A backspaced line stays a draft.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Line {
    pub draft: bool,
    /// The draft began with `/` or `!`: a built-in command (`/context`, `/cost`) or a shell
    /// command, which Enter runs, leaving the line empty, where a built-in sends no prompt hook
    /// to say so. A panel one opens (`/cost`) the registry shows as `waiting` (2.1.29x), a
    /// dialog. Any other draft waits for its prompt hook, which says that it went in.
    command: bool,
    /// The last key typed `\`, which makes the next Enter a newline.
    backslash: bool,
    /// Inside a bracketed paste, where everything is text.
    paste: bool,
    /// An Enter went in after text, the user's or a card's: a prompt whose hook may not have
    /// come yet.
    sent: bool,
    /// Typed since that Enter: its prompt hook, coming late, leaves this in the line.
    after: bool,
    /// Ctrl-S put a draft aside: Claude Code brings it back at the next Ctrl-S on an empty line,
    /// or once the next prompt has gone in.
    stash: bool,
    /// Ctrl-C since at rest: what is put aside is in nothing's way, and still comes back.
    waived: bool,
    /// The draft was there before the question now open: not an answer to it.
    held: bool,
    /// Where text typed at the dialog now open goes.
    focus: Focus,
}

/// Where text typed at a dialog goes (2.1.357).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Focus {
    /// Just opened: maybe to the message box, see `At::Prompt`.
    #[default]
    Opened,
    /// To the dialog, which an arrow or Tab has reached: a plan's feedback or a permission
    /// prompt's note, gone with the answer, or nowhere.
    Dialog,
    /// It may have been answered: to the message box, until another is seen to open.
    Answered,
}

/// What a resident is at as keys reach it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum At {
    Rest,
    /// A turn, which Ctrl-C stops, leaving the line as it was.
    Turn,
    /// A permission prompt or another dialog. A choice's number, the arrows, Enter and Esc go
    /// to it. Other text may go to the message box, where it outlasts the dialog: a paste or a
    /// burst does, a letter alone may not (2.1.357), and all of it is called a draft, until an
    /// arrow or Tab has reached the dialog.
    Prompt,
    /// A question, which takes text as its answer; Esc moves that to the message box.
    Question,
    /// Codex, whose every key counts as at rest but Ctrl-S, which is nothing to it.
    Codex,
}

/// One key's effect on the input line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// Leaves this character there.
    Text(char),
    /// Up, which brings back an earlier prompt.
    Recall,
    Down,
    /// Ctrl-C, which empties it at rest.
    Clear,
    /// Enter alone; Shift-Enter and Alt-Enter make a newline.
    Enter,
    /// Ctrl-S, which puts a draft aside, or brings it back.
    Stash,
    Tab,
    /// Shift-Tab, which approves a plan.
    BackTab,
    Esc,
}

impl Line {
    /// Something of the user's is in the line, or put aside.
    fn holds(&self) -> bool {
        self.draft || (self.stash && !self.waived)
    }

    /// Keys as they are typed, legacy bytes and kitty's `CSI u` alike. Tab, Esc, Backspace, the
    /// other arrows, focus and mouse reports leave the line as it was.
    pub fn keys(&mut self, bytes: &[u8], at: At) {
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] != 0x1b {
                match bytes[i] {
                    b if self.paste => self.key(Key::Text(b as char), at),
                    0x03 => self.key(Key::Clear, at),
                    b'\r' => self.key(Key::Enter, at),
                    b'\t' => self.key(Key::Tab, at),
                    0x13 => self.key(Key::Stash, at),
                    b @ (0x20..=0x7e | 0x80..) => self.key(Key::Text(b as char), at),
                    _ => {}
                }
                i += 1;
                continue;
            }
            match bytes.get(i + 1) {
                // CSI: parameters up to a final byte. X10 mouse is `CSI M` and three bytes of its
                // own, which look like text.
                Some(b'[') => {
                    let body = &bytes[i + 2..];
                    let Some(end) = body.iter().position(|c| (0x40..=0x7e).contains(c)) else {
                        break;
                    };
                    let (params, fin) = (&body[..end], body[end]);
                    i += 3 + end;
                    match (fin, params) {
                        (b'M', b"") => i += 3,
                        (b'A', b"" | b"1") => self.key(Key::Recall, at),
                        (b'B', b"" | b"1") => self.key(Key::Down, at),
                        (b'Z', _) => self.key(Key::BackTab, at),
                        (b'~', b"200") => self.paste = true,
                        (b'~', b"201") => self.paste = false,
                        (b'u', _) => csi_u(params).into_iter().for_each(|k| self.key(k, at)),
                        _ => {}
                    }
                }
                // SS3 (F1-F4, arrows in application mode), then Alt and a key (Alt-Enter too).
                Some(b'O') => {
                    match bytes.get(i + 2) {
                        Some(b'A') => self.key(Key::Recall, at),
                        Some(b'B') => self.key(Key::Down, at),
                        _ => {}
                    }
                    i += 3;
                }
                Some(_) => i += 2,
                None => {
                    self.key(Key::Esc, at);
                    i += 1;
                }
            }
        }
    }

    pub fn key(&mut self, k: Key, at: At) {
        let newline = std::mem::take(&mut self.backslash);
        let dialog = matches!(at, At::Prompt | At::Question);
        let number = matches!(k, Key::Text('1'..='9')) && !self.draft && !self.paste;
        if dialog {
            self.focus = match (k, self.focus) {
                (Key::Enter | Key::Esc | Key::Clear | Key::BackTab, _) => Focus::Answered,
                _ if number => Focus::Answered,
                (Key::Recall | Key::Down | Key::Tab, Focus::Opened) if !self.draft => Focus::Dialog,
                (_, f) => f,
            };
        }
        match k {
            Key::Text(_) if dialog && number => {}
            Key::Text(_) if at == At::Prompt && self.focus == Focus::Dialog => {}
            Key::Text(c) => {
                // A new line's first key, or the first after an Enter that may have sent it.
                if !self.draft || (self.sent && !self.after) {
                    self.command = matches!(c, '/' | '!');
                }
                (self.draft, self.backslash, self.after) = (true, c == '\\', true);
            }
            Key::Recall if dialog => {}
            // Whatever it brings back, only its own hook says it went.
            Key::Recall => (self.draft, self.command, self.after) = (true, false, true),
            Key::Clear if !matches!(at, At::Rest | At::Codex) => {}
            Key::Clear => {
                let (paste, stash) = (self.paste, self.stash);
                *self = Line { paste, stash, waived: true, ..Line::default() };
            }
            // At a dialog it may have answered that, over a command still in the line.
            Key::Enter if self.command && !newline && !dialog => {
                (self.draft, self.command) = (false, false);
            }
            Key::Enter if self.draft && !newline => (self.sent, self.after) = (true, false),
            Key::Stash if at == At::Codex => {}
            // Text takes the place of what was put aside before, but a line emptied with Backspace
            // gets that back: with both, both still count.
            Key::Stash => (self.draft, self.stash, self.waived) = (self.stash, self.draft, false),
            Key::Enter | Key::Esc | Key::Down | Key::Tab | Key::BackTab => {}
        }
    }

    /// A prompt went in. Only what was typed after the Enter that sent it is still there, and
    /// what was put aside is back.
    fn went_in(&mut self) {
        *self = match (self.sent, self.after) {
            (true, true) => Line { sent: false, held: false, ..*self },
            _ => Line { draft: self.stash, focus: self.focus, ..Line::default() },
        };
    }

    /// A question was answered, with what was typed at it. What was put aside waits for a prompt.
    fn answered(&mut self) {
        if !self.held {
            let stash = std::mem::take(&mut self.stash);
            self.went_in();
            self.stash = stash;
        }
    }
}

/// `code[:alternates];mods[:event]` of a kitty key.
fn csi_u(params: &[u8]) -> Option<Key> {
    let p = std::str::from_utf8(params).ok()?;
    let mut fields = p.split(';');
    let code = fields.next()?.split(':').next()?.parse().ok()?;
    let mut m = fields.next().unwrap_or("1").split(':');
    let mods: u8 = m.next()?.parse().ok()?;
    let event = m.next().map_or(Some(1), |e| e.parse().ok())?;
    kitty_key(code, mods.saturating_sub(1), event)
}

/// One kitty key: `code` a codepoint or a functional key's number, `mods` its modifier bits.
pub fn kitty_key(code: u32, mods: u8, event: u8) -> Option<Key> {
    // Shift, Caps Lock and Num Lock still type text; Alt, Ctrl and Super do not.
    let others = mods & !(1 | 64 | 128);
    match code {
        _ if event == 3 => None,
        99 | 67 if others == 4 => Some(Key::Clear),
        115 | 83 if others == 4 => Some(Key::Stash),
        9 if mods & !(64 | 128) == 0 => Some(Key::Tab),
        9 if others == 0 => Some(Key::BackTab),
        27 if mods & !(64 | 128) == 0 => Some(Key::Esc),
        13 if mods & !(64 | 128) == 0 => Some(Key::Enter),
        // The functional keys start at 57344, in the private use area.
        _ if others == 0 && code >= 0x20 && code != 0x7f && code < 57344 => {
            char::from_u32(code).map(Key::Text)
        }
        _ => None,
    }
}

impl Aware {
    /// Nothing known yet of a resident that runs `agent`, launched in auto mode or not.
    pub fn new(agent: Agent, auto: bool) -> Aware {
        Aware { agent, auto, ..Aware::default() }
    }

    /// Applies one hook; false, and nothing changes, for one older than the newest applied.
    pub fn hook(&mut self, h: &Hook) -> bool {
        if h.at < self.hook_at {
            return false;
        }
        let codex = self.agent == Agent::Codex;
        let was_open = self.open();
        // Codex sends a PostToolUse for every call, each from a process of its own: one that
        // grants nothing says nothing, and must not make a request stamped before it, landing
        // after it, older than the newest hook.
        let granted = self.pending == Some(Pending::Awaits)
            && self.request.is_some()
            && h.input == self.request;
        let answered = self.ran.iter().any(|(i, at)| h.input.as_ref() == Some(i) && h.at < *at);
        if !(codex && h.event == "PostToolUse" && !granted) {
            self.hook_at = h.at;
            self.ran.retain(|(_, at)| *at > h.at);
        }
        self.typed_in(h.at);
        // Codex says `default` in every mode.
        if let Some(m) = h.mode.as_ref().filter(|_| !codex) {
            self.mode = Some(tele::clean(m, 20));
        }
        let text = h.text.as_deref().map(|t| tele::clean(t, 80)).filter(|t| !t.is_empty());
        let ask = h.tool.as_deref() == Some("AskUserQuestion");
        match (h.event.as_str(), h.kind.as_deref()) {
            // Codex's approval dialog. In auto it comes too, for a request its reviewer then
            // answers with no dialog.
            ("PermissionRequest", _) if codex => {
                if !self.auto && !answered {
                    self.set(Some(Pending::Awaits), text);
                    self.request = h.input.clone();
                    self.shown = true;
                    self.news.opened += 1;
                    self.running = false;
                }
            }
            // The request's own call ran: granted. One run alongside it leaves it open.
            ("PostToolUse", _) if codex => {
                if granted {
                    self.set(None, None);
                    self.running = true;
                } else if let Some(i) = h.input.clone() {
                    if self.ran.len() == RAN_MOST {
                        let oldest = self.ran.iter().enumerate().min_by_key(|(_, r)| r.1);
                        let n = oldest.map(|(n, _)| n).unwrap_or_default();
                        self.ran.remove(n);
                    }
                    self.ran.push((i, h.at));
                }
            }
            // Esc, or a denial with a word for Codex: the turn ends with no Stop. Claude Code has
            // it since 2.1.335, for Ctrl-C and an interrupt by another session as well.
            ("Interrupt", _) => {
                self.left();
                self.interrupted = (!codex).then_some(h.at);
            }
            ("Stop" | "StopFailure", _)
                if self.interrupted.is_some_and(|at| h.at - at < STOP_LATE) => {}
            ("UserPromptSubmit", _) => {
                self.interrupted = None;
                self.set(None, None);
                self.running = true;
                self.cut_off = false;
                self.prompted = true;
                self.line.went_in();
            }
            ("Stop", _) => {
                self.set(Some(Pending::Stopped), text);
                self.running = false;
                self.end(Ended::Stop);
            }
            // An API error ended the turn, in place of a Stop.
            ("StopFailure", _) => {
                let why = text.as_deref().unwrap_or("an API error");
                self.set(Some(Pending::Stopped), Some(format!("stopped on {why}")));
                self.running = false;
                self.end(Ended::Failed);
            }
            // The turn holds until the dialog is answered. A question's own dialog brings a
            // permission_prompt too, some seconds in (2.1.283): it stays a question.
            ("Notification", Some(k))
                if ["permission_prompt", "agent_needs_input"].contains(&k)
                    || k.starts_with("elicitation") =>
            {
                if self.pending != Some(Pending::Asked) {
                    self.set(Some(Pending::Awaits), text);
                    self.shown = k == "permission_prompt";
                    self.news.opened += 1;
                }
                self.running = false;
            }
            // Sent a minute after a turn: a late stand-in for a Stop that went missing. Not
            // after one that came, or a dialog dismissed: that turn has already been told of.
            ("Notification", Some("idle_prompt")) => {
                if self.pending.is_none() && self.running {
                    self.set(Some(Pending::Stopped), None);
                    self.end(Ended::Unreported);
                }
                self.running = false;
            }
            ("PreToolUse", _) if ask => {
                self.set(Some(Pending::Asked), text);
                self.shown = true;
                self.news.opened += 1;
                self.line.held = self.line.draft;
            }
            ("PostToolUse", _) if ask => {
                self.line.answered();
                if self.pending == Some(Pending::Asked) {
                    self.set(None, None);
                }
                self.running = true;
            }
            // A fresh conversation: nothing is waiting any more.
            ("SessionStart", Some("clear")) => {
                self.set(None, None);
                self.running = false;
                self.cut_off = false;
                self.line = Line::default();
            }
            _ => {}
        }
        self.opened(was_open);
        true
    }

    /// A dialog that has opened since `was_open` has had no key yet.
    fn opened(&mut self, was_open: bool) {
        if self.open() && !was_open {
            self.line.focus = Focus::Opened;
        }
    }

    /// A registry snapshot that began at `at`; `None` when the session was not in it.
    pub fn registry(&mut self, st: Option<Registry>, at: i64) {
        if self.agent == Agent::Codex {
            return;
        }
        let was_open = self.open();
        self.registry = st.map(|s| (s, at));
        // Busy after the flag went up: the permission was granted, or a new turn began. Idle
        // after a dialog: Esc or a denial, which end the turn with no Stop, no PostToolUse and
        // no idle_prompt (2.1.283), and whose Interrupt may be on its way, or not be sent.
        let after = at > self.hook_at;
        match (st, self.pending) {
            (Some(Registry::Busy), Some(Pending::Awaits | Pending::Stopped)) if after => {
                self.set(None, None);
                self.running = true;
            }
            (Some(Registry::Idle), Some(Pending::Awaits | Pending::Asked))
                if after && self.shown =>
            {
                self.set(None, None);
                self.running = false;
                self.end(Ended::Interrupted);
            }
            _ => {}
        }
        self.opened(was_open);
    }

    /// Codex's terminal title; true if that started it. It moves nothing the hooks say. `Ready`
    /// with an id comes once before `Starting`, in the same write: seen again, or after
    /// `Starting`, it is past the boot; `Working` comes only after.
    pub fn title(&mut self, title: &str) -> bool {
        let Some(t) = title_of(title).filter(|_| self.agent == Agent::Codex) else {
            return false;
        };
        let was = self.started;
        self.started |= t == Title::Working || (t == Title::Ready && self.title.is_some());
        self.title = Some(t);
        self.started && !was
    }

    /// Why nothing may be typed into it now, or nothing: a dialog, what the user has typed
    /// into its input line, which a card would be sent along with, or another card or prompt
    /// on its way in. A finished turn is not in the way: typing into that is what a card is for.
    pub fn blocked(&self) -> Option<&'static str> {
        self.in_way().or(self.being_typed().then_some(TYPING))
    }

    /// A dialog, or a draft: what a prompt being typed in would answer or go in with.
    pub fn in_way(&self) -> Option<&'static str> {
        self.dialog().or(self.line.holds().then_some(DRAFT))
    }

    /// Taken for typing into until `unmark`, a hook after `entered`, or `TYPING_MOST`.
    /// The mark, to hand back.
    pub fn mark(&mut self) -> u64 {
        self.marks += 1;
        self.typing = Some(Typing { n: self.marks, since: Instant::now(), entered: None });
        self.marks
    }

    /// The Enter is going in, at epoch ms `at`.
    pub fn entered(&mut self, mark: u64, at: i64) {
        if let Some(t) = self.typing.as_mut().filter(|t| t.n == mark) {
            t.entered = Some(at);
            (self.line.sent, self.line.after) = (true, false);
        }
    }

    /// Done typing, with nothing sent.
    pub fn unmark(&mut self, mark: u64) {
        if self.typing.is_some_and(|t| t.n == mark) {
            self.typing = None;
        }
    }

    /// A hook at `at`, after the Enter: it was read, and the mark is done with. Any hook, not
    /// only the prompt's: hooks come from processes of their own, and one stamped later that
    /// lands first gets the prompt's dropped as older.
    fn typed_in(&mut self, at: i64) {
        if self.typing.is_some_and(|t| t.entered.is_some_and(|e| at >= e)) {
            self.typing = None;
        }
    }

    fn being_typed(&self) -> bool {
        self.typing.is_some_and(|t| t.since.elapsed() < TYPING_MOST)
    }

    /// A dialog open, which would take the Enter after a card and answer it. So would one the
    /// registry cannot see yet: a session it does not list may be on the workspace trust
    /// dialog, where no hook fires either. Codex, which no registry lists, is starting until
    /// its title says otherwise.
    pub fn dialog(&self) -> Option<&'static str> {
        let starting = match self.agent {
            Agent::Claude => self.registry.is_none(),
            Agent::Codex => !self.started,
        };
        match (self.pending, self.registry) {
            (Some(Pending::Asked), _) => Some("is asking you a question"),
            _ if starting => Some(STARTING),
            (Some(Pending::Awaits), _) | (_, Some((Registry::Waiting, _))) => {
                Some("has a dialog waiting for you")
            }
            _ => None,
        }
    }

    /// Neither at work, nor at a dialog or question it opened, nor holding a draft or being
    /// typed into: resting, or done. One the registry has yet to list counts.
    pub fn idle(&self) -> bool {
        !self.open() && !self.line.holds() && !self.being_typed() && self.state() != State::Busy
    }

    /// When it was last heard from by a hook.
    pub fn heard(&self) -> i64 {
        self.hook_at
    }

    /// A dialog the hooks or the registry show.
    pub fn open(&self) -> bool {
        matches!(self.pending, Some(Pending::Awaits | Pending::Asked))
            || matches!(self.registry, Some((Registry::Waiting, _)))
    }

    /// In the last registry snapshot: other sessions can message it.
    pub fn listed(&self) -> bool {
        self.registry.is_some()
    }

    /// Done with what it was given: a prompt went in, its turn is over and nothing waits on the
    /// user. One just started has not got as far as its prompt (SessionStart comes first).
    /// A draft does not count: a ritual run the user typed into and left would never finish.
    pub fn finished(&self) -> bool {
        let quiet = self.dialog().is_none() && !self.being_typed();
        self.prompted && !self.running && quiet && self.state() != State::Busy
    }

    /// Resumed with its conversation: its prompts went in before this start.
    pub fn resumed(&mut self) {
        self.prompted = true;
    }

    /// The new start a renew made of it: nothing known yet but a finished turn the user has not
    /// seen, which still waits on them.
    pub fn renewed(&self, resumed: bool) -> Aware {
        // A hook the old process sent late is older than anything the new one says.
        // Marks keep counting, so one a card still holds is never taken for a new one.
        let mut a = Aware {
            hook_at: self.hook_at,
            marks: self.marks,
            agent: self.agent,
            auto: self.auto,
            // Into a new conversation, the work the error cut off is not there to carry on.
            cut_off: resumed && self.cut_off,
            ..Aware::default()
        };
        if self.pending == Some(Pending::Stopped) {
            a.set(self.pending, self.detail.clone());
        }
        if resumed {
            a.resumed();
        }
        a
    }

    /// On screen in a focused terminal: a finished turn has been seen. A dialog still waits.
    /// True if that cleared it.
    pub fn seen(&mut self) -> bool {
        let stopped = self.pending == Some(Pending::Stopped);
        if stopped {
            self.set(None, None);
        }
        stopped
    }

    /// Something pasted into its input line was not sent: it may be there still, dialog or not,
    /// until a prompt goes in or Ctrl-C at rest clears it.
    pub fn unsent(&mut self) {
        (self.line.draft, self.line.command) = (true, false);
    }

    /// The user typed these keys into it. A dialog of Codex's takes them all. One still starting
    /// up counts as the input line: keys at a trust dialog are safer called a draft.
    pub fn typed(&mut self, keys: &[u8]) {
        let at = match self.pending {
            _ if self.agent == Agent::Codex && self.open() => return,
            _ if self.agent == Agent::Codex => At::Codex,
            Some(Pending::Asked) => At::Question,
            _ if self.open() => At::Prompt,
            _ if self.state() == State::Busy => At::Turn,
            _ => At::Rest,
        };
        self.line.keys(keys, at);
    }

    /// A finished turn seen on its lead's behalf (`seen`) that nobody collected after all:
    /// waiting on the user again.
    pub fn unseen(&mut self) {
        if self.pending.is_none() && !self.running {
            self.pending = Some(Pending::Stopped);
        }
    }

    /// Its turn cut short from outside (everyone leaving), at work or at a dialog: it ends here,
    /// with no answer.
    pub fn cut(&mut self) {
        if self.state() == State::Busy || self.open() {
            self.running = false;
            self.set(None, None);
            self.end(Ended::Interrupted);
        }
    }

    /// It left mid-turn, at work or at a dialog, as its hooks tell it: the turn ends here, with
    /// no answer. Not the registry's word: a snapshot that lags a Stop would make up a turn.
    pub fn left(&mut self) {
        if self.running || matches!(self.pending, Some(Pending::Awaits | Pending::Asked)) {
            self.running = false;
            self.set(None, None);
            self.end(Ended::Interrupted);
        }
    }

    /// What happened since the last call.
    pub fn take(&mut self) -> News {
        std::mem::take(&mut self.news)
    }

    fn end(&mut self, how: Ended) {
        self.cut_off = how == Ended::Failed;
        self.news.ends += 1;
        self.news.ended = Some(how);
    }

    /// Typed to by gensokyo (a spell card, a ritual): whatever it waited to be told, it was.
    pub fn clear(&mut self) {
        self.set(None, None);
    }

    /// In a turn, by its hooks: from its prompt until its Stop, or its Interrupt.
    pub fn running(&self) -> bool {
        self.running
    }

    pub fn state(&self) -> State {
        if self.pending == Some(Pending::Asked) {
            return State::Asked;
        }
        let fresh = self.registry.filter(|(_, at)| *at > self.hook_at).map(|(s, _)| s);
        let busy = match fresh {
            Some(Registry::Waiting) => return State::Awaits,
            Some(r) => r == Registry::Busy,
            None => self.running,
        };
        match self.pending {
            _ if busy => State::Busy,
            Some(_) => State::Awaits,
            None => State::Resting,
        }
    }

    /// What a notification says about `name` in its present state.
    pub fn notice(&self, name: &str) -> String {
        let detail = self.detail.as_deref();
        match (self.state(), self.pending) {
            (State::Asked, _) => format!("{name} asks: {}", detail.unwrap_or("a question")),
            (_, Some(Pending::Stopped)) => match detail {
                Some(d) => format!("{name} is done: {d}"),
                None => format!("{name} is done"),
            },
            _ => format!("{name} needs your permission"),
        }
    }

    fn set(&mut self, p: Option<Pending>, detail: Option<String>) {
        (self.pending, self.detail) = (p, detail);
        if p != Some(Pending::Awaits) {
            self.request = None;
        }
    }
}
