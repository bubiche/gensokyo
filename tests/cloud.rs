//! The cloud courier's pieces: the gate that holds it to one call, and the reply read from its
//! stream rather than from what the model says. The two recorded streams are a real courier's
//! (Claude Code 2.1.296), cut down.

mod common;

use gensokyo::cloud::{self, Routine, Run};
use serde_json::{Value, json};
use std::io::Write;
use std::process::Stdio;

fn fixture(name: &str) -> String {
    let p = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/");
    std::fs::read_to_string(format!("{p}{name}")).unwrap()
}

/// A courier's stream as Claude Code writes it: init, the calls, their results, the end.
fn stream(calls: &[(Value, Value)]) -> String {
    let mut out = vec![json!({"type": "system", "subtype": "init", "tools": ["RemoteTrigger"]})];
    for (i, (input, content)) in calls.iter().enumerate() {
        let id = format!("toolu_{i}");
        out.push(json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "id": id, "name": "RemoteTrigger", "input": input}]}}));
        out.push(json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": id, "content": content}]}}));
    }
    out.push(json!({"type": "result", "is_error": false, "result": "OK"}));
    out.iter().map(|v| format!("{v}\n")).collect()
}

#[test]
fn the_reply_is_the_tools_own_result_for_the_call_asked() {
    let list = json!({"action": "list"});
    let (code, body) = cloud::reply(&fixture("cloud-stream-list.jsonl"), &list).unwrap();
    assert_eq!((code, body.as_str()), (200, r#"{"data":[],"has_more":false}"#));
    assert_eq!(cloud::routines(&body).unwrap(), (vec![], false));
    // Content in blocks, as a tool result may also come.
    let blocks =
        json!([{"type": "text", "text": "HTTP 404\n{\"error\": {\"message\": \"gone\"}}"}]);
    let (code, body) = cloud::reply(&stream(&[(list.clone(), blocks)]), &list).unwrap();
    assert_eq!((code, cloud::error_of(&body).as_str()), (404, "gone"));
}

#[test]
fn a_call_claude_code_could_not_read_never_ran_and_the_next_is_the_one() {
    // As haiku sent a create (2.1.296): a brace too many, refused before any hook, then again.
    let call = json!({"action": "create", "body": {"name": "d", "enabled": false}});
    let slip = json!({"__unparsedToolInput": {"raw": format!("{call}}}"), "len": 52}});
    let refused = "<tool_use_error>InputValidationError: RemoteTrigger was called with input \
                   that could not be parsed as JSON.";
    let s = stream(&[(slip, json!(refused)), (call.clone(), json!("HTTP 200\n{}"))]);
    assert_eq!(cloud::reply(&s, &call).unwrap(), (200, "{}".into()));
}

#[test]
fn a_courier_that_strays_from_its_one_call_gets_no_reply() {
    let list = json!({"action": "list"});
    let deny = fixture("cloud-stream-deny.jsonl");
    // It called create when sent for list: whatever came back is not list's, and what it
    // wrote is not repeated, only the action.
    let e = cloud::reply(&deny, &list).unwrap_err();
    assert_eq!(e, "the courier tried another call (create), and the gate refused it");
    // Sent for that create, the gate's refusal is the result.
    let create = json!({"action": "create", "body": {}});
    let e = cloud::reply(&deny, &create).unwrap_err();
    assert!(e.contains("hook error: gate: create not allowed"), "{e}");
    let ok = json!("HTTP 200\n{}");
    // A second call met the gate; the first was the one asked for, and stands.
    let then = stream(&[(list.clone(), ok.clone()), (json!({"action": "run"}), json!("denied"))]);
    assert_eq!(cloud::reply(&then, &list).unwrap(), (200, "{}".into()));
    // Refused first, then mended: the gate let the call through, and its reply is the one.
    let first = stream(&[(json!({"action": "run"}), json!("denied")), (list.clone(), ok.clone())]);
    assert_eq!(cloud::reply(&first, &list).unwrap(), (200, "{}".into()));
    let extra = json!({"action": "list", "trigger_id": "trig_x"});
    assert!(cloud::reply(&stream(&[(extra, ok)]), &list).is_err());
    let none = stream(&[]);
    assert_eq!(cloud::reply(&none, &list).unwrap_err(), "the courier made no call: OK");
    let bare = stream(&[(list.clone(), json!("Not logged in"))]);
    assert_eq!(cloud::reply(&bare, &list).unwrap_err(), "not an HTTP reply: Not logged in");
}

#[test]
fn the_gate_allows_the_one_call_and_nothing_else() {
    let call = json!({"action": "list_runs", "trigger_id": "trig_01A"});
    let p = |tool: &str, input: Value| json!({"tool_name": tool, "tool_input": input});
    assert_eq!(cloud::gate(&p("RemoteTrigger", call.clone()), &call), None);
    let reordered = json!({"trigger_id": "trig_01A", "action": "list_runs"});
    assert_eq!(cloud::gate(&p("RemoteTrigger", reordered), &call), None);
    for bad in [
        json!({"action": "run", "trigger_id": "trig_01A"}),
        json!({"action": "list_runs", "trigger_id": "trig_02B"}),
        json!({"action": "list_runs", "trigger_id": "trig_01A", "body": {}}),
    ] {
        assert!(cloud::gate(&p("RemoteTrigger", bad.clone()), &call).is_some(), "{bad}");
    }
    assert!(cloud::gate(&p("Bash", call.clone()), &call).is_some());
}

/// The gate's command from a courier's `--settings`, run by a shell as Claude Code runs it: its
/// exit status and what it printed.
fn gate_says(args: &[String], payload: &Value) -> (Option<i32>, String) {
    let at = args.iter().position(|a| a == "--settings").unwrap();
    let settings: Value = serde_json::from_str(&args[at + 1]).unwrap();
    let hook = &settings["hooks"]["PreToolUse"][0];
    assert_eq!(hook["matcher"], "*");
    let cmd = hook["hooks"][0]["command"].as_str().unwrap();
    let mut c = common::command("sh")
        .args(["-c", cmd])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    c.stdin.take().unwrap().write_all(payload.to_string().as_bytes()).unwrap();
    let out = c.wait_with_output().unwrap();
    (out.status.code(), String::from_utf8(out.stdout).unwrap())
}

fn run_gate(args: &[String], payload: &Value) -> String {
    let (code, out) = gate_says(args, payload);
    assert_eq!(code, Some(0));
    out
}

#[test]
fn the_courier_carries_its_gate_and_nothing_else() {
    let call = json!({"action": "get_run_log", "session_id": "cse_01A"});
    let ticket = common::fresh("cl-ticket").join("ticket");
    std::fs::write(&ticket, "").unwrap();
    let args = cloud::args(&call, common::BIN, &ticket);
    for f in [
        "-p",
        "stream-json",
        "--no-session-persistence",
        "--strict-mcp-config",
        "--disable-slash-commands",
    ] {
        assert!(args.iter().any(|a| a == f), "{f}: {args:?}");
    }
    let tools = args.iter().position(|a| a == "--tools").unwrap();
    assert_eq!(args[tools + 1], "RemoteTrigger");
    assert_eq!(args[args.len() - 2], "--");
    // A field a line, not the call whole: haiku copied a whole one a brace too long.
    let fields = "\naction: \"get_run_log\"\nsession_id: \"cse_01A\"";
    assert!(args.last().unwrap().ends_with(fields), "{}", args.last().unwrap());
    let create = json!({"action": "create", "body": {"name": "d", "events": [{"x": "}"}]}});
    let asked = cloud::prompt(&create);
    assert!(asked.ends_with(&format!("\nbody: {}", create["body"])), "{asked}");
    assert!(!asked.contains(&create.to_string()));
    let p = |input: Value| {
        json!({"hook_event_name": "PreToolUse", "tool_name": "RemoteTrigger",
                                  "tool_input": input})
    };
    // Another call is refused, and it leaves the one call allowed.
    let other: Value =
        serde_json::from_str(&run_gate(&args, &p(json!({"action": "run"})))).unwrap();
    let out = &other["hookSpecificOutput"];
    assert_eq!(
        (&out["hookEventName"], &out["permissionDecision"]),
        (&json!("PreToolUse"), &json!("deny"))
    );
    assert_eq!(run_gate(&args, &p(call.clone())), "");
    // Once: the same call again is refused, as it would be from any later turn.
    let again: Value = serde_json::from_str(&run_gate(&args, &p(call.clone()))).unwrap();
    assert!(again.to_string().contains("made already"), "{again}");
    // A gate that cannot run (gensokyo moved by an update) blocks: any status but 2 would let
    // the call through.
    let gone = cloud::args(&call, "/nonexistent/gensokyo", &ticket);
    assert_eq!(gate_says(&gone, &p(call.clone())).0, Some(2));
    assert!(args.windows(2).any(|w| w[0] == "--max-turns"));
    // Nothing it can read, and no call to allow: refused either way.
    let bad = common::command(common::BIN).arg("_gate").stdin(Stdio::null()).output().unwrap();
    assert!(String::from_utf8_lossy(&bad.stdout).contains("\"deny\""));
}

#[test]
fn routines_and_runs_from_their_bodies_and_nothing_that_is_not_an_id_or_a_link() {
    let list = json!({"data": [
        {"id": "trig_01KGA", "name": "morning slack", "enabled": true, "cron_expression": "0 2 * * 1-5",
         "next_run_at": "2026-10-13T02:00:41.373491206Z", "last_fired_at": "2026-10-12T02:00:39Z"},
        {"id": "trig_01B", "name": "on\u{202e}ce\u{200b}", "enabled": false, "cron_expression": "",
         "next_run_at": null},
        {"id": "trig_$(rm)", "name": "bad", "enabled": true},
    ], "has_more": false});
    let (rs, more) = cloud::routines(&list.to_string()).unwrap();
    assert!(!more);
    assert_eq!(
        rs,
        [
            Routine {
                id: "trig_01KGA".into(),
                name: "morning slack".into(),
                enabled: true,
                cron: Some("0 2 * * 1-5".into()),
                next_run: Some(1_791_856_841),
                last_fired: Some(1_791_770_439),
            },
            Routine { id: "trig_01B".into(), name: "once".into(), ..Default::default() },
        ]
    );
    // With none, the tool says so after the JSON (2.1.296).
    let none = "{\"note\":\"(content…)\",\"data\":[],\"next_cursor\":null}\n\n→ no run sessions";
    assert_eq!(cloud::runs(none).unwrap(), vec![]);
    let runs = json!({"trigger_id": "trig_01KGA", "next_cursor": null, "data": [
        {"id": "cse_011t", "title": "⚡ morning slack\u{1b}[2J", "status": "active",
         "worker_status": "idle", "created_at": "2026-10-12T07:09:10.473741Z",
         "last_event_at": "2026-10-12T07:09:20.739086Z",
         "url": "https://claude.ai/code/session_011t"},
        {"id": "cse_022u", "title": "elsewhere", "status": "active", "worker_status": "idle",
         "url": "https://evil.example/code/session_022u"},
        {"id": "cse_033v", "title": "quoted", "status": "active", "worker_status": "idle",
         "url": "https://claude.ai/code/session_033v?x=$(id)"},
        {"id": "cse_044w", "title": "from the cli", "status": "active", "worker_status": "idle",
         "url": "https://claude.ai/code/session_044w?from=cli&m=0"},
    ]});
    let got = cloud::runs(&runs.to_string()).unwrap();
    let run = |id: &str, title: &str| Run {
        id: format!("cse_{id}"),
        title: title.into(),
        status: "active".into(),
        worker: "idle".into(),
        url: format!("https://claude.ai/code/session_{id}"),
        ..Default::default()
    };
    let first = Run { created: 1_791_788_950, last_event: 1_791_788_960, ..run("011t", "") };
    let first = Run { title: "⚡ morning slack [2J".into(), ..first };
    // Kept without its query.
    assert_eq!(got, [first, run("044w", "from the cli")]);
    assert!(cloud::valid_id("cse_011t", "cse_") && !cloud::valid_id("cse_", "cse_"));
    assert!(!cloud::valid_id("trig_01'", "trig_"));
}

#[test]
fn a_session_is_known_by_the_link_and_the_id_claude_prints() {
    // `claude -p --cloud` (2.1.296), and `claude --cloud` alike (2.1.302), print the link with
    // a query, and `--cloud` the id as `session_…`.
    let stdout = json!({"ok": true, "session_id": "cse_011t9g8xsNtLw7ofu8E9eqKL",
        "url": "https://claude.ai/code/session_011t9g8xsNtLw7ofu8E9eqKL?from=cli&m=0"});
    cloud::said(&stdout.to_string(), "cse_011t9g8xsNtLw7ofu8E9eqKL").unwrap();
    let url = stdout["url"].as_str().unwrap();
    assert_eq!(cloud::link(url), Some("https://claude.ai/code/session_011t9g8xsNtLw7ofu8E9eqKL"));
    assert_eq!(cloud::run_id(url).as_deref(), Some("cse_011t9g8xsNtLw7ofu8E9eqKL"));
    assert_eq!(cloud::run_id("session_011t").as_deref(), Some("cse_011t"));
    assert_eq!(
        cloud::run_link(&cloud::run_id("session_011t").unwrap()),
        cloud::run_link("cse_011t")
    );
    for bad in [
        "session_",
        "session_01;rm",
        "cse_01 x",
        "https://claude.ai/code/session_01?x=$(id)",
        "https://claude.ai/code/session_01?from=cli\u{1b}[2J",
        "https://claude.ai/code/session_01?from=cli#x",
        "https://claude.ai/code/?from=cli",
    ] {
        assert_eq!(cloud::run_id(bad), None, "{bad}");
    }
    assert_eq!(cloud::link("https://claude.ai/code/session_01?x=a\"b"), None);
}

#[test]
fn the_watch_looks_when_a_fire_comes_while_one_goes_and_hourly_else() {
    use cloud::{HOURLY, MARGIN, Pace};
    let t = 1_790_002_800;
    let routine = |enabled, next| Routine { enabled, next_run: Some(next), ..Default::default() };
    let rs = [routine(true, t + 600), routine(false, t + 300)];
    assert!(Pace::default().due(&rs, t, false), "the first round");
    let p = Pace { listed: Some(t), ..Default::default() };
    assert!(!p.due(&rs, t + 600, false), "a fire is given its margin");
    assert!(p.due(&rs, t + 600 + MARGIN, false), "then looked for");
    assert!(!p.due(&rs[1..], t + 300 + MARGIN, false), "a paused one's time means nothing");
    assert!(p.due(&[], t + HOURLY, false) && !p.due(&[], t + HOURLY - 1, false));
    assert!(p.due(&[], t + 1, true), "after a gap in the ticking");
    // Looked at again after half of how long it has been pending: a minute at least, ten at most.
    let going = |since| Pace { listed: Some(t), pending: Some(since), fails: 0 };
    assert!(!going(t).due(&[], t + 59, false) && going(t).due(&[], t + 60, false));
    assert!(!going(t - 1200).due(&[], t + 599, false) && going(t - 1200).due(&[], t + 600, false));
    let failed = |fails| Pace { listed: Some(t), pending: None, fails };
    assert!(!failed(1).due(&[], t + 119, false) && failed(1).due(&[], t + 120, false));
    assert!(!failed(3).due(&[], t + 479, false) && failed(3).due(&[], t + 480, false));
    // Failing, a run still going waits for the retry too.
    let both = Pace { listed: Some(t), pending: Some(t - 1200), fails: 2 };
    assert!(!both.due(&[], t + 239, false) && both.due(&[], t + 240, false));
}

/// On the hour, UTC.
const T0: i64 = 1_790_002_800;

/// A daemon whose clock is moved by hand, with the watch on or off; the stub answers couriers
/// from `stub/cloud/`.
fn watching(name: &str, on: bool, env: &[(&str, &str)]) -> common::Daemon {
    let dir = common::fresh(&format!("cl-{name}"));
    std::fs::create_dir_all(dir.join("conf")).unwrap();
    std::fs::create_dir_all(dir.join("stub/cloud")).unwrap();
    if on {
        std::fs::write(dir.join("conf/config"), "CLOUD_WATCH=on\n").unwrap();
    }
    let mut extra = vec![
        ("GENSOKYO_NOW_FILE".to_string(), dir.join("now").display().to_string()),
        ("GENSOKYO_TICK_MS".into(), "100".into()),
        ("TZ".into(), "UTC".into()),
    ];
    extra.extend(env.iter().map(|(k, v)| (k.to_string(), v.to_string())));
    let d = common::Daemon::at(dir, extra);
    clock(&d, T0 + 120);
    d
}

fn clock(d: &common::Daemon, t: i64) {
    std::fs::write(d.dir.join("now.tmp"), t.to_string()).unwrap();
    std::fs::rename(d.dir.join("now.tmp"), d.dir.join("now")).unwrap();
}

/// What a call answers from now on: `HTTP <code>` and the body.
fn answer(d: &common::Daemon, call: &str, code: u16, body: Value) {
    let f = d.dir.join(format!("stub/cloud/{call}.txt"));
    std::fs::write(f, format!("HTTP {code}\n{body}")).unwrap();
}

fn calls(d: &common::Daemon) -> Vec<String> {
    let f = std::fs::read_to_string(d.dir.join("stub/courier.calls")).unwrap_or_default();
    f.lines().map(String::from).collect()
}

/// The watch's notices so far, as the daemon logged them.
fn told(d: &common::Daemon) -> Vec<String> {
    let log = d.log().into_iter().filter(|e| e["ev"] == "cloud");
    log.filter_map(|e| e["notice"].as_str().map(String::from)).collect()
}

/// Once `n` couriers have been and their round is over, and a few ticks more.
fn rounds(d: &common::Daemon, n: usize) {
    common::wait(|| calls(d).len() >= n, &format!("{n} couriers"));
    let ended = || d.log().iter().filter(|e| e["ev"] == "cloud" && !e["call"].is_null()).count();
    common::wait(|| ended() >= n, "their rounds");
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert_eq!(calls(d).len(), n, "{:?}", calls(d));
}

fn at(t: i64) -> String {
    jiff::Timestamp::from_second(t).unwrap().to_string()
}

fn routines(next: i64, fired: i64) -> Value {
    listing(&[("R1", next, fired)], false)
}

/// Routines by id (`trig_<id>`, named `n<id>`), each with its next run and its last fire.
fn listing(rs: &[(&str, i64, i64)], more: bool) -> Value {
    let data: Vec<Value> = rs
        .iter()
        .map(|(id, next, fired)| {
            let name = if *id == "R1" { "morning".into() } else { format!("n{id}") };
            json!({"id": format!("trig_{id}"), "name": name, "enabled": true,
                "cron_expression": "0 * * * *", "next_run_at": at(*next), "last_fired_at": at(*fired)})
        })
        .collect();
    json!({"data": data, "has_more": more})
}

/// A routine's newest runs: id, worker status, last event.
fn runs(rs: &[(&str, &str, i64)]) -> Value {
    let data: Vec<Value> = rs
        .iter()
        .map(|(id, worker, last)| {
            json!({"id": format!("cse_{id}"), "title": "⚡ morning", "status": "active",
                "worker_status": worker, "created_at": at(*last - 10),
                "last_event_at": at(*last), "url": format!("https://claude.ai/code/session_{id}")})
        })
        .collect();
    json!({"trigger_id": "trig_R1", "data": data, "next_cursor": null})
}

#[test]
fn the_watch_is_off_until_the_user_turns_it_on() {
    let d = watching("off", false, &[]);
    answer(&d, "list", 200, routines(T0 + 3600, T0 - 100));
    d.cli(&["list"]);
    std::thread::sleep(std::time::Duration::from_millis(800));
    assert_eq!(calls(&d), Vec::<String>::new());
    // A resident may not spend the user's plan.
    let inside = d.command(&["cloud", "watch", "on"]).env("GENSOKYO_RESIDENT", "x").output();
    let inside = inside.unwrap();
    assert!(!inside.status.success() && common::err(&inside).contains("theirs to turn on"));
    let said = common::out(&d.cli(&["cloud", "watch", "on"]));
    assert!(said.starts_with("the cloud watch is on"), "{said}");
    rounds(&d, 2);
    assert!(common::out(&d.cli(&["doctor"])).contains("the cloud watch is on"));
}

#[test]
fn a_turn_that_ends_is_told_once_with_its_link_and_what_was_there_first_is_not() {
    let d = watching("flow", true, &[]);
    answer(&d, "list", 200, routines(T0 + 3600, T0 - 100));
    answer(&d, "list_runs-trig_R1", 200, runs(&[("A", "idle", T0 - 90)]));
    d.cli(&["list"]);
    // First sight: its runs are read and only recorded.
    rounds(&d, 2);
    assert_eq!(calls(&d), ["list", "list_runs trig_R1"]);
    assert_eq!(told(&d), Vec::<String>::new());
    // It fires on the hour: a run going is seen, and told nothing of yet.
    answer(&d, "list", 200, routines(T0 + 7200, T0 + 3601));
    answer(
        &d,
        "list_runs-trig_R1",
        200,
        runs(&[("B", "running", T0 + 3605), ("A", "idle", T0 - 90)]),
    );
    clock(&d, T0 + 3665);
    rounds(&d, 4);
    assert_eq!(told(&d), Vec::<String>::new());
    let journal = std::fs::read_to_string(d.dir.join("cloud/trig_R1/journal.jsonl")).unwrap();
    assert!(journal.contains("fired: https://claude.ai/code/session_B"), "{journal}");
    // Its turn ends.
    answer(&d, "list_runs-trig_R1", 200, runs(&[("B", "idle", T0 + 3700), ("A", "idle", T0 - 90)]));
    clock(&d, T0 + 3730);
    rounds(&d, 6);
    assert_eq!(told(&d), ["morning: finished https://claude.ai/code/session_B"]);
    // Nothing going: an hour on, the list alone, and nothing told again.
    clock(&d, T0 + 3730 + 3600);
    rounds(&d, 7);
    assert_eq!(calls(&d)[6], "list");
    // A follow-up turn in the same run is a turn of its own.
    answer(&d, "list", 200, routines(T0 + 7200 + 3600, T0 + 7300));
    answer(&d, "list_runs-trig_R1", 200, runs(&[("B", "idle", T0 + 7310), ("A", "idle", T0 - 90)]));
    clock(&d, T0 + 7400 + 3600);
    rounds(&d, 9);
    assert_eq!(told(&d).len(), 2, "{:?}", told(&d));
    // A daemon started again remembers what it told.
    d.cli(&["quit"]);
    d.cli(&["list"]);
    rounds(&d, 10);
    assert_eq!(told(&d).len(), 2, "{:?}", told(&d));
}

#[test]
fn a_routine_or_a_run_deleted_on_the_web_is_dropped_quietly() {
    let d = watching("gone", true, &[]);
    answer(&d, "list", 200, routines(T0 + 3600, T0 - 100));
    answer(&d, "list_runs-trig_R1", 200, runs(&[("A", "running", T0 - 90)]));
    d.cli(&["list"]);
    rounds(&d, 2);
    // Missing from a first page that is not the whole list, it is kept.
    let seen = || std::fs::read_to_string(d.dir.join("cloud/seen.json")).unwrap();
    answer(&d, "list", 200, json!({"data": [], "has_more": true}));
    clock(&d, T0 + 3700);
    rounds(&d, 3);
    assert!(seen().contains("cse_A") && seen().contains("trig_R1"), "{}", seen());
    // The run went with the routine.
    answer(&d, "list", 200, json!({"data": [], "has_more": false}));
    clock(&d, T0 + 7400);
    rounds(&d, 4);
    clock(&d, T0 + 11000);
    rounds(&d, 5);
    assert_eq!(calls(&d)[2..], ["list", "list", "list"]);
    assert_eq!(told(&d), Vec::<String>::new());
    let seen = std::fs::read_to_string(d.dir.join("cloud/seen.json")).unwrap();
    assert!(!seen.contains("cse_A") && !seen.contains("trig_R1"), "{seen}");
}

#[test]
fn a_watch_that_keeps_failing_says_so_once_and_again_when_it_works() {
    let d = watching("broken", true, &[]);
    answer(&d, "list", 500, json!({"error": {"message": "overloaded"}}));
    d.cli(&["list"]);
    for (n, t) in (1..=4).zip([0, 3600, 7200, 10800]) {
        clock(&d, T0 + 120 + t);
        rounds(&d, n);
    }
    let broken = "cloud watch: list: HTTP 500: overloaded (gensokyo cloud watch off stops it)";
    assert_eq!(told(&d), [broken]);
    answer(&d, "list", 200, json!({"data": [], "has_more": false}));
    clock(&d, T0 + 120 + 14400);
    rounds(&d, 5);
    assert_eq!(told(&d), [broken, "cloud watch: it works again"]);
}

#[test]
fn a_courier_that_tries_another_call_is_stopped_by_its_gate() {
    let call = r#"{"action":"run","trigger_id":"trig_R1"}"#;
    let d = watching("gate", true, &[("STUB_COURIER_CALL", call)]);
    answer(&d, "run-trig_R1", 200, json!({"session_id": "cse_X"}));
    d.cli(&["list"]);
    rounds(&d, 1);
    assert!(d.dir.join("stub/gate.denied").exists());
    let failed = d.log().into_iter().find(|e| e["ev"] == "cloud" && !e["failed"].is_null());
    let failed = failed.unwrap()["failed"].as_str().unwrap().to_string();
    assert_eq!(failed, "the courier tried another call (run), and the gate refused it");
}

/// A fired routine whose runs could not be read is looked at again a minute on, not at the hour.
#[test]
fn a_routine_whose_runs_could_not_be_read_is_looked_at_again_soon() {
    let d = watching("again", true, &[]);
    answer(&d, "list", 200, routines(T0 + 3600, T0 - 100));
    answer(&d, "list_runs-trig_R1", 500, json!({"error": {"message": "overloaded"}}));
    d.cli(&["list"]);
    rounds(&d, 2);
    answer(&d, "list_runs-trig_R1", 200, runs(&[("A", "idle", T0 - 90)]));
    clock(&d, T0 + 180);
    rounds(&d, 4);
}

#[test]
fn one_routine_failing_holds_up_none_of_the_others_and_a_run_listed_late_is_still_told() {
    let d = watching("apart", true, &[]);
    let both =
        |r2_fired| listing(&[("R1", T0 + 3600, T0 - 100), ("R2", T0 + 3600, r2_fired)], false);
    answer(&d, "list", 200, both(T0 - 100));
    answer(&d, "list_runs-trig_R1", 500, json!({"error": {"message": "overloaded"}}));
    answer(&d, "list_runs-trig_R2", 200, runs(&[("A", "idle", T0 - 90)]));
    d.cli(&["list"]);
    rounds(&d, 3);
    let failed = d.log().into_iter().filter(|e| e["routine"] == "trig_R1").count();
    assert_eq!(failed, 1);
    // R2 fires, and its run is not listed yet.
    answer(&d, "list_runs-trig_R1", 200, runs(&[("X", "idle", T0 - 90)]));
    let mut fired = both(T0 + 3601);
    fired["data"][1]["next_run_at"] = json!(at(T0 + 7200));
    answer(&d, "list", 200, fired);
    clock(&d, T0 + 3665);
    rounds(&d, 6);
    assert_eq!(calls(&d)[3..], ["list", "list_runs trig_R1", "list_runs trig_R2"]);
    // It is looked for again; it comes in a state not seen before, and is watched.
    answer(
        &d,
        "list_runs-trig_R2",
        200,
        runs(&[("B", "starting", T0 + 3650), ("A", "idle", T0 - 90)]),
    );
    clock(&d, T0 + 3730);
    rounds(&d, 8);
    assert_eq!(told(&d), Vec::<String>::new());
    answer(&d, "list_runs-trig_R2", 200, runs(&[("B", "idle", T0 + 3790), ("A", "idle", T0 - 90)]));
    clock(&d, T0 + 3800);
    rounds(&d, 10);
    assert_eq!(told(&d), ["nR2: finished https://claude.ai/code/session_B"]);
}

#[test]
fn a_runs_log_is_shown_as_lines_with_nothing_a_terminal_would_act_on() {
    assert_eq!(cloud::run_id("cse_01AB").as_deref(), Some("cse_01AB"));
    assert_eq!(cloud::run_id("https://claude.ai/code/session_01AB").as_deref(), Some("cse_01AB"));
    for no in ["morning", "https://claude.ai/code/routines/trig_1", "https://x.ai/code/session_1"] {
        assert_eq!(cloud::run_id(no), None, "{no}");
    }
    let body = "{\"session_id\":\"cse_A\",\"next_cursor\":null}\n\n[t] user: hi\x1b]52;c;eA==\x07\n\
                [t] result: \u{202E}ok\u{61C}\u{2066}\u{FEFF}\tdone\r\n";
    assert_eq!(cloud::run_log(body, "cse_A"), "[t] user: hi]52;c;eA==\n[t] result: ok done");
    let more = "{\"next_cursor\":\"c2\"}\n[t] user: hi";
    assert_eq!(
        cloud::run_log(more, "cse_A"),
        "[t] user: hi\n(the log goes on past this page: https://claude.ai/code/session_A)"
    );
}

#[test]
fn the_routines_are_listed_and_opened_from_what_the_watch_saw_and_a_log_is_the_users_alone() {
    let dir = common::fresh("cl-open-browser");
    let browser = dir.join("browser");
    std::fs::write(&browser, format!("#!/bin/sh\necho \"$1\" >> {}/opened\n", dir.display()))
        .unwrap();
    std::fs::set_permissions(&browser, std::os::unix::fs::PermissionsExt::from_mode(0o755))
        .unwrap();
    let d = watching("open", true, &[("GENSOKYO_OPEN", &browser.display().to_string())]);
    let mut both = listing(&[("R1", T0 + 3600, T0 - 100), ("R2", T0 + 7200, T0 - 100)], false);
    both["data"][1]["cron_expression"] = "CRON_TZ=America/New_York 0 9 * * 1-5".into();
    answer(&d, "list", 200, both);
    answer(&d, "list_runs-trig_R1", 200, runs(&[("A", "running", T0 - 90)]));
    answer(&d, "list_runs-trig_R2", 200, json!({"data": [], "next_cursor": null}));
    d.cli(&["list"]);
    // A client watching is sent them as the round ends, below the rituals.
    let (mut w, mut lines) = d.connect();
    writeln!(w, "{}", json!({"t": "watch"})).unwrap();
    let mut timetable = move |has: &dyn Fn(&Value) -> bool| loop {
        let v = common::next(&mut lines);
        if v["t"] == "rituals" && has(&v) {
            return v;
        }
    };
    let seen = timetable(&|v| v["cloud"]["routines"][0]["going"] == true);
    assert_eq!(seen["cloud"]["routines"][1]["name"], "nR2");
    rounds(&d, 3);

    // Listed and opened from what the watch saw: no courier for either.
    let said = common::out(&d.cli(&["cloud"]));
    // (Ago and in are by the wall clock, which the test's is not.)
    assert!(said.starts_with("listed ") && !said.contains("failed"), "{said}");
    let row = said.lines().find(|l| l.contains("morning")).unwrap();
    assert!(row.contains("0 * * * * UTC") && row.contains("2026-09-21 16:00"), "{row}");
    assert!(row.ends_with("https://claude.ai/code/session_A (going)"), "{row}");
    // A schedule in a zone of its own, longer than one in UTC: the columns stay in line.
    let next = said.lines().find_map(|l| l.find("next")).unwrap();
    assert_eq!(row.find("2026-09-21 16:00"), Some(next), "{said}");
    let row = said.lines().find(|l| l.contains("nR2")).unwrap();
    assert_eq!(row.find("2026-09-21 17:00"), Some(next), "{said}");
    assert!(row.contains(" 0 9 * * 1-5 America/New_York "), "{row}");
    assert!(row.ends_with("https://claude.ai/code/routines/trig_R2"), "{row}");
    d.cli(&["cloud", "open"]);
    d.cli(&["cloud", "open", "nR2"]);
    let opened = std::fs::read_to_string(dir.join("opened")).unwrap();
    assert_eq!(
        opened,
        "https://claude.ai/code/session_A\nhttps://claude.ai/code/routines/trig_R2\n"
    );
    let nope = d.command(&["cloud", "open", "nope"]).output().unwrap();
    assert!(common::err(&nope).contains("no routine nope on claude.ai"), "{}", common::err(&nope));
    assert_eq!(calls(&d).len(), 3);

    // A routine's newest run's log, for the user.
    let page = "{\"session_id\":\"cse_A\",\"next_cursor\":null}\n[t] result: success — posted";
    std::fs::write(d.dir.join("stub/cloud/get_run_log-cse_A.txt"), format!("HTTP 200\n{page}"))
        .unwrap();
    let log = common::out(&d.cli(&["cloud", "log", "morning"]));
    assert_eq!(log, "[t] result: success — posted\n");
    assert_eq!(calls(&d)[3], "get_run_log cse_A");
    // Never into a resident: what a run read is no resident's to read.
    let inside = d.command(&["cloud", "log", "morning"]).env("GENSOKYO_RESIDENT", "x").output();
    let inside = inside.unwrap();
    assert!(common::err(&inside).contains("stays out of residents"), "{}", common::err(&inside));
    assert_eq!(calls(&d).len(), 4);
    // A run gone from claude.ai; and with the watch off, a run's link still does.
    let gone = d.command(&["cloud", "log", "https://claude.ai/code/session_Z"]).output().unwrap();
    assert!(common::err(&gone).contains("cse_Z is gone from claude.ai"), "{}", common::err(&gone));
    d.cli(&["cloud", "watch", "off"]);
    timetable(&|v| v["cloud"].is_null());
    let off = d.command(&["cloud", "log", "morning"]).output().unwrap();
    assert!(common::err(&off).contains("the cloud watch is off"), "{}", common::err(&off));
    assert!(common::out(&d.cli(&["cloud"])).starts_with("the cloud watch is off"));
    let by_link = common::out(&d.cli(&["cloud", "log", "https://claude.ai/code/session_A"]));
    assert_eq!(by_link, log);
}

#[test]
fn a_local_schedule_becomes_the_one_utc_cron_that_keeps_it_all_year_or_none() {
    use gensokyo::cron::Schedule;
    let tz = |n: &str| jiff::tz::TimeZone::get(n).unwrap();
    // Accepted, and the same moments as the local schedule for 28 years: every way leap years
    // and weekdays fall on dates.
    let utc = |spec: &str, zone: &str| {
        let u = cloud::utc_cron(spec, &tz(zone), T0)?;
        let far = T0 + 28 * 366 * 86400;
        let local = Schedule::parse(spec).unwrap().between(T0, far, &tz(zone));
        let there = Schedule::parse(&u).unwrap().between(T0, far, &jiff::tz::TimeZone::UTC);
        assert!(local == there, "{spec} in {zone} is not {u}");
        Ok::<_, String>(u)
    };
    let saigon = "Asia/Ho_Chi_Minh";
    assert_eq!(utc("0 9 * * 1-5", saigon).unwrap(), "0 2 * * 1-5");
    // Across midnight the weekdays move with it.
    assert_eq!(utc("30 6 * * 1-5", saigon).unwrap(), "30 23 * * 0-4");
    assert_eq!(utc("0 6 * * 1,3", saigon).unwrap(), "0 23 * * 0,2");
    assert_eq!(utc("@daily", saigon).unwrap(), "0 17 * * *");
    assert_eq!(utc("0 */6 * * *", saigon).unwrap(), "0 5,11,17,23 * * *");
    assert_eq!(utc("0 9 * * *", "Asia/Kolkata").unwrap(), "30 3 * * *");
    // Dates and months stay as they are while no fire changes date.
    assert_eq!(utc("0 9 15 * *", saigon).unwrap(), "0 2 15 * *");
    assert_eq!(utc("0 9 * 6-8 *", "America/New_York").unwrap(), "0 13 * 6-8 *");
    // A date or a month that crosses midnight would be other days in another year; a zone
    // that changes its clocks keeps no UTC time.
    for spec in ["0 6 1 * *", "0 6 1 3 *", "0 6 L 2 *", "0 6 * 1 1", "0 0 1 1 *"] {
        assert!(utc(spec, saigon).unwrap_err().contains("no UTC cron"), "{spec}");
    }
    assert!(utc("0 9 * * *", "America/New_York").unwrap_err().contains("no UTC cron"));
    assert!(utc("*/30 * * * *", saigon).unwrap_err().contains("hourly"));
    assert!(utc("0 9 30 2 *", saigon).unwrap_err().contains("within a year"));
    assert!(utc("nonsense", saigon).is_err());
}

fn add(name: &str, prompt: &str) -> gensokyo::proto::CloudAdd {
    gensokyo::proto::CloudAdd {
        name: name.into(),
        schedule: "0 9 * * 1-5".into(),
        prompt: prompt.into(),
        ..Default::default()
    }
}

#[test]
fn a_routine_is_made_paused_with_the_connectors_named_and_no_others() {
    let slack =
        cloud::connector("Slack", "ff53db50-7833-41f6-b8bd-846f5123e9d3 https://mcp.slack.com/mcp");
    let slack = slack.unwrap();
    let mut a = add("digest", "Say \"hi\" in #me.\nThen stop.");
    a.repos = vec!["https://github.com/org/app.git".into(), "org/lib".into()];
    let call =
        cloud::create(&a, "0 2 * * 1-5", "env_01X", std::slice::from_ref(&slack), "u-1").unwrap();
    assert_eq!(call["action"], "create");
    let b = &call["body"];
    assert_eq!((b["name"].as_str(), b["enabled"].as_bool()), (Some("digest"), Some(false)));
    assert_eq!(b["cron_expression"], "0 2 * * 1-5");
    assert_eq!(
        b["mcp_connections"],
        json!([{"connector_uuid": slack.uuid, "name": "Slack", "url": "https://mcp.slack.com/mcp"}])
    );
    let ccr = &b["job_config"]["ccr"];
    assert_eq!(ccr["environment_id"], "env_01X");
    assert_eq!(ccr["session_context"]["model"], cloud::MODEL);
    assert_eq!(
        ccr["session_context"]["sources"],
        json!([{"git_repository": {"url": "https://github.com/org/app"}},
            {"git_repository": {"url": "https://github.com/org/lib"}}])
    );
    let first = &ccr["events"][0]["data"];
    assert_eq!(first["message"], json!({"content": a.prompt, "role": "user"}));
    assert_eq!((first["uuid"].as_str(), first["session_id"].as_str()), (Some("u-1"), Some("")));
    // None named is none, said so: left out, claude.ai would give it every one.
    let bare = cloud::create(&add("d", "p"), "0 2 * * *", "env_01X", &[], "u").unwrap();
    assert_eq!(bare["body"]["mcp_connections"], json!([]));

    let no = |a: &gensokyo::proto::CloudAdd, env: &str| {
        cloud::create(a, "0 2 * * *", env, &[], "u").unwrap_err()
    };
    assert!(no(&add("", "p"), "env_1").contains("name"));
    assert!(no(&add("a\nb", "p"), "env_1").contains("name"));
    assert!(no(&add("a\u{202e}b", "p"), "env_1").contains("name"));
    assert!(no(&add("d", " "), "env_1").contains("prompt"));
    assert!(no(&add("d", &"x".repeat(cloud::PROMPT_MOST + 1)), "env_1").contains("prompt"));
    assert!(no(&add("d", "p"), "env_\"x").contains("environment"));
    let mut a = add("d", "p");
    a.repos = vec!["org/app;rm".into()];
    assert!(no(&a, "env_1").contains("not a GitHub repository"));
    a.repos = vec![];
    a.model = Some("x y".into());
    assert!(no(&a, "env_1").contains("model"));

    for bad in [
        "uuid https://x",
        "ff53db50-7833-41f6-b8bd-846f5123e9d3",
        "ff53db50-7833-41f6-b8bd-846f5123e9d3 http://x",
    ] {
        assert!(cloud::connector("Slack", bad).is_err(), "{bad}");
    }
    assert!(cloud::connector("Sl ack", "ff53db50-7833-41f6-b8bd-846f5123e9d3 https://x").is_err());
    let u = cloud::uuid4().unwrap();
    assert!(u.len() == 36 && u.as_bytes()[14] == b'4' && u != cloud::uuid4().unwrap(), "{u}");
}

#[test]
fn a_routines_schedule_is_in_the_zone_it_names_or_utc() {
    for (cron, says) in [
        ("0 2 * * 1-5", "0 2 * * 1-5 UTC"),
        ("CRON_TZ=Asia/Ho_Chi_Minh 0 9 * * 1-5", "0 9 * * 1-5 Asia/Ho_Chi_Minh"),
        ("CRON_TZ=UTC 0 9 * * *", "0 9 * * * UTC"),
        // Not a zone and a schedule: as it came.
        ("CRON_TZ=Asia/Tokyo", "CRON_TZ=Asia/Tokyo UTC"),
        ("CRON_TZ= 0 9 * * *", "CRON_TZ= 0 9 * * * UTC"),
    ] {
        assert_eq!(cloud::schedule(cron), says);
    }
    // Cleaned as any text of claude.ai's is, the zone too.
    let mut t = trigger("R1", "morning", true, &[]);
    t["cron_expression"] = "CRON_TZ=Asia/\u{202e}Tokyo 0 9 * * *".into();
    let said = cloud::about(&t, &jiff::tz::TimeZone::UTC);
    assert!(said.contains("schedule    0 9 * * * Asia/Tokyo, next "), "{said}");
}

/// A routine as claude.ai gives one back: in a write's reply, or `get`'s.
fn trigger(id: &str, name: &str, enabled: bool, conns: &[(&str, &str)]) -> Value {
    let conns: Vec<Value> = conns
        .iter()
        .map(|(n, u)| json!({"connector_uuid": u, "name": n, "url": "https://x", "permitted_tools": []}))
        .collect();
    json!({"id": format!("trig_{id}"), "name": name, "enabled": enabled,
        "cron_expression": "0 2 * * 1-5", "next_run_at": at(T0 + 7200),
        "mcp_connections": conns,
        "derived_state": {"prompt": "Read #me.\nPost a \u{1b}[31msummary\u{202e}."},
        "job_config": {"ccr": {"environment_id": "env_01X",
            "session_context": {"model": "claude-sonnet-5-5",
            "sources": [{"git_repository": {"url": "https://github.com/org/app"}}]}}}})
}

/// The last call a courier made but the watch's own.
fn wrote(d: &common::Daemon) -> Value {
    let all = std::fs::read_to_string(d.dir.join("stub/courier.json")).unwrap();
    let mut calls = all.lines().map(|l| serde_json::from_str::<Value>(l).unwrap());
    calls.rfind(|c| !c["action"].as_str().unwrap().starts_with("list")).unwrap()
}

const SLACK: &str = "ff53db50-7833-41f6-b8bd-846f5123e9d3";

#[test]
fn routines_are_made_paused_and_only_the_user_runs_or_resumes_one_after_reading_it() {
    let d = watching("make", true, &[("TZ", "Asia/Ho_Chi_Minh")]);
    let conf = d.dir.join("conf/config");
    let prompt = d.dir.join("prompt.md");
    // Text a resident wrote goes into the gate's command line: nothing in it is the shell's.
    let pwned = d.dir.join("pwned");
    let text = format!(
        "Don't post \"#me\" $(touch {0}) `touch {0}` ${{HOME}}\\n back\\slash — ✓\nThen stop.",
        pwned.display()
    );
    std::fs::write(&prompt, &text).unwrap();
    let p = prompt.display().to_string();
    let command = |name: &str, extra: &[&str]| {
        let mut a = vec!["cloud", "add", name, "--schedule", "0 9 * * 1-5", "--prompt-file", &p];
        a.extend(extra);
        let mut c = d.command(&a);
        c.stdin(Stdio::null());
        c
    };
    let adding = |extra: &[&str]| command("try", extra).output().unwrap();
    answer(&d, "list", 200, routines(T0 + 3600, T0 - 100));
    answer(&d, "list_runs-trig_R1", 200, runs(&[]));
    d.cli(&["list"]);
    rounds(&d, 2);

    // What it needs is the user's to name, in the config; and nothing is spent without it.
    let o = adding(&["--connector", "Slack"]);
    assert!(common::err(&o).contains("CLOUD_ENV=env_"), "{}", common::err(&o));
    // One named for the routine needs none in the config.
    let o = adding(&["--connector", "Slack", "--env", "env_02Y"]);
    assert!(common::err(&o).contains("CLOUD_CONNECTOR_Slack=<uuid> <url>"), "{}", common::err(&o));
    let o = adding(&["--env", "env_'x"]);
    assert!(common::err(&o).contains("is not an environment's id"), "{}", common::err(&o));
    std::fs::write(&conf, "CLOUD_WATCH=on\nCLOUD_ENV=env_01X\n").unwrap();
    let o = adding(&["--connector", "Slack"]);
    assert!(common::err(&o).contains("CLOUD_CONNECTOR_Slack=<uuid> <url>"), "{}", common::err(&o));
    std::fs::write(
        &conf,
        format!("CLOUD_WATCH=on\nCLOUD_ENV=env_01X\nCLOUD_CONNECTOR_Slack={SLACK} https://mcp.slack.com/mcp\n"),
    )
    .unwrap();
    assert_eq!(calls(&d).len(), 2);

    // Made from a resident too, paused, at the UTC of the local time asked.
    let made = json!({"outcome": "CREATE_TRIGGER_OUTCOME_CREATED",
        "trigger": trigger("N", "digest", false, &[("Slack", SLACK)])});
    answer(&d, "create", 200, made);
    let o = command("digest", &["--connector", "Slack"]).env("GENSOKYO_RESIDENT", "x").output();
    let o = o.unwrap();
    let said = common::out(&o);
    assert!(o.status.success(), "{}", common::err(&o));
    assert!(said.starts_with("made digest, paused, from 0 9 * * 1-5 local"), "{said}");
    assert!(said.contains("0 2 * * 1-5 UTC, next 2026-09-22 00:00"), "{said}");
    assert!(
        said.contains("connectors  Slack") && said.contains("every tool of Slack runs"),
        "{said}"
    );
    assert!(said.contains("\n  environment env_01X\n"), "{said}");
    // Nothing a terminal would act on, from what claude.ai keeps.
    assert!(said.contains("    Post a [31msummary.") && !said.contains('\u{1b}'), "{said}");
    let body = &wrote(&d)["body"];
    assert_eq!(
        (body["enabled"].as_bool(), body["cron_expression"].as_str()),
        (Some(false), Some("0 2 * * 1-5"))
    );
    assert_eq!(body["mcp_connections"][0]["connector_uuid"], SLACK);
    let content = &body["job_config"]["ccr"]["events"][0]["data"]["message"]["content"];
    assert_eq!(content.as_str(), Some(text.as_str()));
    assert!(!pwned.exists() && !d.dir.join("stub/gate.denied").exists());
    // Listed first, for the name; and the watch lists them all again, now.
    let lists = || calls(&d).iter().filter(|c| *c == "list").count();
    common::wait(|| lists() == 3, "a list after");
    // In the environment named for it, else the config's.
    answer(&d, "create", 200, json!({"trigger": trigger("E", "elsewhere", false, &[])}));
    command("elsewhere", &["--env", "env_02Y"]).output().unwrap();
    assert_eq!(wrote(&d)["body"]["job_config"]["ccr"]["environment_id"], "env_02Y");

    // A name the watch lists is not made twice.
    let again = ["cloud", "add", "morning", "--schedule", "@daily", "--prompt-file", &p];
    let e = common::err(&d.command(&again).output().unwrap());
    let link = "https://claude.ai/code/routines/trig_R1";
    assert!(e.contains(&format!("a routine named morning is on claude.ai already: {link}")), "{e}");
    // Given more than it was asked for, it says so, with where to fix it.
    let more =
        json!({"trigger": trigger("N", "digest", false, &[("Slack", SLACK), ("Linear", "0000")])});
    answer(&d, "create", 200, more);
    let o = adding(&["--connector", "Slack"]);
    assert!(
        common::err(&o).contains("not as asked (it has other connectors)"),
        "{}",
        common::err(&o)
    );
    assert!(common::err(&o).contains("https://claude.ai/code/routines/trig_N"));
    let denied = json!({"type": "error", "error": {"type": "permission_error",
        "message": "You don't have access to a repository this routine uses.", "sub_reason": "repo_access_denied"}});
    answer(&d, "create", 403, denied);
    let o = adding(&["--repo", "org/app"]);
    assert!(common::err(&o).contains("Claude GitHub App"), "{}", common::err(&o));
    // Made with none, claude.ai gives it every connector: they are cleared at once, or it says.
    let all = [("Slack", SLACK), ("Linear", "fc20e568-094c-443c-a394-06a164b5b7ec")];
    answer(&d, "create", 200, json!({"trigger": trigger("C", "try9", false, &all)}));
    answer(&d, "update-trig_C", 500, json!({"error": {"message": "overloaded"}}));
    let e = common::err(&adding(&[]));
    assert!(e.contains("with every connector, and clearing them failed (HTTP 500: overloaded)"));
    assert!(e.contains("https://claude.ai/code/routines/trig_C"), "{e}");
    answer(&d, "update-trig_C", 200, json!({"trigger": trigger("C", "try9", false, &[])}));
    let o = adding(&[]);
    assert!(common::out(&o).contains("connectors  none"), "{}", common::err(&o));
    let clear = json!({"action": "update", "trigger_id": "trig_C",
        "body": {"clear_mcp_connections": true}});
    assert_eq!(wrote(&d), clear);
    // On, or with a reply that leaves out what would show it is not, is not as asked either.
    answer(&d, "create", 200, json!({"trigger": trigger("N", "other", true, &[])}));
    assert!(common::err(&adding(&[])).contains("not as asked (it is on)"));
    let mut bare = trigger("N", "other", false, &[]);
    bare.as_object_mut().unwrap().remove("mcp_connections");
    answer(&d, "create", 200, json!({"trigger": bare}));
    let e = common::err(&adding(&[]));
    assert!(e.contains("the reply does not say it is paused with only those connectors"), "{e}");

    // Paused by anyone, by name.
    answer(&d, "update-trig_R1", 200, json!({"trigger": trigger("R1", "morning", false, &[])}));
    let o =
        d.command(&["cloud", "pause", "morning"]).env("GENSOKYO_RESIDENT", "x").output().unwrap();
    assert_eq!(common::out(&o), "paused morning\n", "{}", common::err(&o));
    assert_eq!(
        wrote(&d),
        json!({"action": "update", "trigger_id": "trig_R1", "body": {"enabled": false}})
    );

    // Resumed and run only by the user, and only once they have read it. (The watch lists them
    // again after each change, in between.)
    let asked = |d: &common::Daemon| {
        calls(d).into_iter().filter(|c| !c.starts_with("list")).collect::<Vec<_>>()
    };
    let n = asked(&d).len();
    for verb in ["resume", "run"] {
        let o =
            d.command(&["cloud", verb, "morning", "--yes"]).env("GENSOKYO_RESIDENT", "x").output();
        assert!(common::err(&o.unwrap()).contains("the user runs and resumes routines"));
    }
    // Nor by a resident's own request.
    for act in ["run", "resume"] {
        let r = d.req_as("x", json!({"t": "cloud_act", "id": 7, "who": "trig_R1", "act": act}));
        assert!(r["error"].as_str().unwrap().contains("the user runs and resumes"), "{r}");
    }
    assert_eq!(asked(&d).len(), n);

    answer(&d, "get-trig_R1", 200, trigger("R1", "morning", false, &[]));
    let o = d.command(&["cloud", "resume", "morning"]).stdin(Stdio::null()).output().unwrap();
    assert!(common::out(&o).contains("routine     morning  (paused)"), "{}", common::out(&o));
    assert!(common::err(&o).contains("no terminal to ask"), "{}", common::err(&o));
    assert_eq!(asked(&d)[n..], ["get trig_R1"]);

    answer(&d, "update-trig_R1", 200, json!({"trigger": trigger("R1", "morning", true, &[])}));
    let o = common::out(&d.cli(&["cloud", "resume", "morning", "--yes"]));
    assert!(o.contains("repos       https://github.com/org/app"), "{o}");
    assert!(o.ends_with("resumed morning: next run 2026-09-22 00:00\n"), "{o}");
    assert_eq!(wrote(&d)["body"], json!({"enabled": true}));
    let fired = json!({"session_id": "cse_F1", "trigger": trigger("R1", "morning", true, &[])});
    answer(&d, "run-trig_R1", 200, fired);
    let o = common::out(&d.cli(&["cloud", "run", "trig_R1", "--yes"]));
    assert!(o.ends_with("morning runs now: https://claude.ai/code/session_F1\n"), "{o}");
    assert_eq!(wrote(&d), json!({"action": "run", "trigger_id": "trig_R1"}));

    // Two named alike (one made on the web, say): neither is resumed by a name.
    let mut twins = listing(&[("R1", T0 + 3600, T0 - 100), ("R3", T0 + 3600, T0 - 100)], false);
    twins["data"][1]["name"] = json!("morning");
    answer(&d, "list", 200, twins);
    let before = lists();
    answer(&d, "update-trig_R1", 200, json!({"trigger": trigger("R1", "morning", false, &[])}));
    d.cli(&["cloud", "pause", "trig_R1"]);
    common::wait(|| lists() > before, "a list after");
    common::wait(
        || {
            let o = d.command(&["cloud", "resume", "morning", "--yes"]).output().unwrap();
            common::err(&o).contains("more than one routine is named morning: give its id")
        },
        "the twins listed",
    );

    // With the watch off no name is known, and an id still does.
    d.cli(&["cloud", "watch", "off"]);
    let o = d.command(&["cloud", "pause", "morning"]).output().unwrap();
    assert!(common::err(&o).contains("give its id (trig_"), "{}", common::err(&o));
    assert_eq!(common::out(&d.cli(&["cloud", "pause", "trig_R1"])), "paused morning\n");
    let made = trigger("L", "late", false, &[]);
    answer(&d, "create", 200, json!({"trigger": made}));
    let late = ["cloud", "add", "late", "--schedule", "@daily", "--prompt-file", &p];
    let said = common::out(&d.cli(&late));
    assert!(said.contains("(gensokyo cloud resume trig_L)"), "{said}");
}

#[test]
fn a_name_on_claude_ai_is_not_made_twice_with_the_watch_off_and_show_names_its_routine() {
    let d = watching("twice", false, &[]);
    std::fs::write(d.dir.join("conf/config"), "CLOUD_ENV=env_01X\n").unwrap();
    let prompt = d.dir.join("prompt.md");
    std::fs::write(&prompt, "Say hi.").unwrap();
    let p = prompt.display().to_string();
    let adding = |name: &str| {
        let a = ["cloud", "add", name, "--schedule", "@daily", "--prompt-file", &p];
        d.command(&a).stdin(Stdio::null()).output().unwrap()
    };
    answer(&d, "list", 200, routines(T0 + 3600, T0 - 100));
    d.cli(&["list"]);
    let e = common::err(&adding("morning"));
    let link = "https://claude.ai/code/routines/trig_R1";
    assert!(e.contains(&format!("a routine named morning is on claude.ai already: {link}")), "{e}");
    assert_eq!(calls(&d), ["list"]);
    // Nothing is made on a list that failed.
    answer(&d, "list", 500, json!({"error": {"message": "overloaded"}}));
    let e = common::err(&adding("other"));
    assert!(e.contains("HTTP 500: overloaded"), "{e}");
    answer(&d, "list", 200, routines(T0 + 3600, T0 - 100));
    answer(&d, "create", 200, json!({"trigger": trigger("N", "other", false, &[])}));
    let o = adding("other");
    assert!(o.status.success(), "{}", common::err(&o));
    assert_eq!(calls(&d), ["list", "list", "list", "create"]);

    // What is shown names the routine by its id, for what is done after.
    answer(&d, "get-trig_R1", 200, trigger("R1", "morning", false, &[]));
    let r = d.req(json!({"t": "cloud_show", "id": 3, "who": "trig_R1"}));
    assert_eq!((r["t"].as_str(), r["routine"].as_str()), (Some("shown"), Some("trig_R1")), "{r}");
    assert!(r["message"].as_str().unwrap().starts_with("  routine     morning  (paused)"), "{r}");
}

#[test]
fn a_run_quiet_for_a_day_is_stale_and_looked_at_no_more_until_it_is_said_to() {
    let d = watching("stale", true, &[]);
    answer(&d, "list", 200, routines(T0 + 3600, T0 - 100));
    answer(&d, "list_runs-trig_R1", 200, runs(&[("A", "running", T0 - 90)]));
    d.cli(&["list"]);
    rounds(&d, 2);
    // Still running a day on, with nothing new: stale, and never told as finished.
    let day = T0 - 90 + 86400;
    clock(&d, day);
    rounds(&d, 4);
    let said = common::out(&d.cli(&["cloud"]));
    let row = said.lines().find(|l| l.contains("morning")).unwrap();
    assert!(row.ends_with("https://claude.ai/code/session_A (stale)"), "{row}");
    clock(&d, day + 3600);
    rounds(&d, 5);
    assert_eq!(calls(&d)[4], "list");
    assert_eq!(told(&d), Vec::<String>::new());
    // Said to, it is looked at again, even with nothing new from it yet, and the turn that
    // starts is told when it ends.
    d.cli(&["cloud", "say", "morning", "go on"]);
    rounds(&d, 7);
    clock(&d, day + 3700);
    rounds(&d, 9);
    assert_eq!(calls(&d)[7..], ["list", "list_runs trig_R1"]);
    answer(&d, "list_runs-trig_R1", 200, runs(&[("A", "idle", day + 3710)]));
    clock(&d, day + 3800);
    rounds(&d, 11);
    assert_eq!(told(&d), ["morning: finished https://claude.ai/code/session_A"]);
}

#[test]
fn a_stale_run_found_ended_when_its_routine_fires_again_is_not_told() {
    let d = watching("stale-fire", true, &[]);
    answer(&d, "list", 200, routines(T0 + 3600, T0 - 100));
    answer(&d, "list_runs-trig_R1", 200, runs(&[("A", "running", T0 - 90)]));
    d.cli(&["list"]);
    rounds(&d, 2);
    let day = T0 - 90 + 86400;
    clock(&d, day);
    rounds(&d, 4);
    // It fires: the new run is told when it ends, the stale one, ended since, never.
    answer(&d, "list", 200, routines(day + 7200, day + 3610));
    let mut both = runs(&[("B", "running", day + 3615), ("A", "idle", day + 3000)]);
    both["data"][1]["status"] = json!("expired");
    answer(&d, "list_runs-trig_R1", 200, both);
    clock(&d, day + 3700);
    rounds(&d, 6);
    answer(
        &d,
        "list_runs-trig_R1",
        200,
        runs(&[("B", "idle", day + 3720), ("A", "idle", day + 3000)]),
    );
    clock(&d, day + 3800);
    rounds(&d, 8);
    assert_eq!(told(&d), ["morning: finished https://claude.ai/code/session_B"]);
}

#[test]
fn the_user_says_something_to_a_run_and_the_turn_it_starts_is_told_when_it_ends() {
    let d = watching("say", true, &[]);
    answer(&d, "list", 200, routines(T0 + 3600, T0 - 100));
    answer(&d, "list_runs-trig_R1", 200, runs(&[("A", "idle", T0 - 90)]));
    d.cli(&["list"]);
    rounds(&d, 2);
    let args = || std::fs::read_to_string(d.dir.join("stub/cloud.args")).unwrap_or_default();

    // The user's words, never a resident's.
    let o = d.command(&["cloud", "say", "morning", "hi"]).env("GENSOKYO_RESIDENT", "x").output();
    assert!(common::err(&o.unwrap()).contains("the user says what a cloud run is told next"));
    assert_eq!(args(), "");

    // Words that start with a dash are words; and said while a round is under way, they are
    // not lost to it.
    // It fired long ago, so its runs are read, and the words come while they are.
    answer(&d, "list", 200, routines(T0 + 7200, T0 + 100));
    std::fs::write(d.dir.join("stub/courier.sleep"), "5").unwrap();
    clock(&d, T0 + 3720);
    common::wait(|| calls(&d).len() == 4, "a round reading the runs");
    let said = common::out(&d.cli(&["cloud", "say", "morning", "-v, and then stop"]));
    assert_eq!(
        said,
        "said to https://claude.ai/code/session_A: gensokyo tells when it has answered\n"
    );
    let ended = d.log().iter().filter(|e| e["ev"] == "cloud" && !e["call"].is_null()).count();
    assert_eq!(ended, 3, "said while the round was still under way");
    std::fs::remove_file(d.dir.join("stub/courier.sleep")).unwrap();
    let argv: Vec<&str> = args().leak().lines().collect();
    let want = ["-p", "--cloud", "cse_A", "--output-format", "json", "--", "-v, and then stop"];
    assert_eq!(argv, want);
    // Looked at again at once: the words are queued and the worker still idle, so nothing yet.
    rounds(&d, 6);
    assert_eq!(calls(&d)[4..], ["list", "list_runs trig_R1"]);
    assert_eq!(told(&d), Vec::<String>::new());
    // A turn of a second begins and ends between two looks: it is told all the same, once.
    // Looked at again a minute on, no gap in the ticking.
    answer(&d, "list_runs-trig_R1", 200, runs(&[("A", "idle", T0 + 3721)]));
    clock(&d, T0 + 3780);
    rounds(&d, 8);
    assert_eq!(told(&d), ["morning: finished https://claude.ai/code/session_A"]);

    // A run by its link, which the watch need not know; and claude's word when it fails.
    let o = common::out(&d.cli(&["cloud", "say", "https://claude.ai/code/session_Z", "hi"]));
    assert_eq!(o, "said to https://claude.ai/code/session_Z: it answers there\n");
    // And by the id `claude --cloud` prints, or the link with its query.
    let o = common::out(&d.cli(&["cloud", "say", "session_Z", "hi"]));
    assert_eq!(o, "said to https://claude.ai/code/session_Z: it answers there\n");
    let o = d.cli(&["cloud", "say", "https://claude.ai/code/session_Z?from=cli&m=0", "hi"]);
    assert_eq!(common::out(&o), "said to https://claude.ai/code/session_Z: it answers there\n");
    std::fs::write(d.dir.join("stub/cloud.say"), r#"{"ok": false, "error": "session ended"}"#)
        .unwrap();
    let o = d.command(&["cloud", "say", "cse_Z", "hi"]).output().unwrap();
    assert!(common::err(&o).contains("claude said: session ended"), "{}", common::err(&o));
    let o = d.command(&["cloud", "say", "nobody", "hi"]).output().unwrap();
    assert!(common::err(&o).contains("no routine nobody"), "{}", common::err(&o));
}

#[test]
fn a_cloud_run_is_taken_over_by_the_user_alone_and_copied_once() {
    let d = watching("teleport", true, &[]);
    answer(&d, "list", 200, routines(T0 + 3600, T0 - 100));
    answer(&d, "list_runs-trig_R1", 200, runs(&[("B", "idle", T0 - 50), ("A", "idle", T0 - 90)]));
    d.cli(&["list"]);
    rounds(&d, 2);
    let summon = |extra: Value| {
        let mut req = json!({"t": "summon", "id": 7, "cwd": d.dir});
        req.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        d.req(req)
    };
    let argv = |r: &Value| -> Vec<String> {
        let id = r["resident"]["id"].as_str().unwrap();
        let rec = std::fs::read_to_string(d.dir.join(format!("residents/{id}.json"))).unwrap();
        let rec: Value = serde_json::from_str(&rec).unwrap();
        rec["argv"].as_array().unwrap().iter().map(|a| a.as_str().unwrap().into()).collect()
    };
    let after = |a: &[String], f: &str| a.iter().position(|x| x == f).map(|i| a[i + 1].clone());

    // By a link, and by a routine's name for its newest run; on its own session, named.
    let r = summon(json!({"name": "Taker", "teleport": "https://claude.ai/code/session_Z"}));
    let a = argv(&r);
    let at = a.iter().position(|x| x == "--teleport").unwrap();
    assert_eq!(
        a[at..at + 4],
        ["--teleport", "cse_Z", "--session-id", r["resident"]["id"].as_str().unwrap()]
    );
    // The run's recorded system prompt is not kept: ours is built at every launch.
    let fresh = |a: &[String]| a.iter().filter(|x| *x == "--system-prompt-snapshot").count();
    assert_eq!((fresh(&a), after(&a, "--system-prompt-snapshot").as_deref()), (1, Some("off")));
    let r2 = summon(json!({"name": "Second", "teleport": "morning"}));
    assert_eq!(after(&argv(&r2), "--teleport").as_deref(), Some("cse_B"));
    let r3 = summon(json!({"name": "Third", "teleport": "nobody"}));
    assert!(r3["error"].as_str().unwrap().contains("no routine nobody"), "{r3}");

    // Not a resident's to take, from the CLI or by its own request.
    let o = d
        .command(&["new", "--teleport", "cse_Z"])
        .env("GENSOKYO_RESIDENT", r["resident"]["id"].as_str().unwrap())
        .current_dir(&d.dir)
        .output()
        .unwrap();
    assert!(common::err(&o).contains("stays out of residents' reach"), "{}", common::err(&o));

    // Back after a banish with nothing copied (the run was not reached), it is copied then;
    // with a conversation, it resumes what it copied, and is not copied again.
    let back = |name: &str, r: &Value| {
        let id = r["resident"]["id"].as_str().unwrap();
        d.stub(&json!(id), "ready");
        d.cli(&["banish", name]);
        let gone = || d.list().iter().all(|x| x["name"] != name || !x["departed"].is_null());
        common::wait(gone, "it gone");
        let back = d.req(json!({"t": "recall", "id": 8, "who": name}));
        (back["t"] == "summoned").then(|| argv(&back)).ok_or(back)
    };
    let talked = |r: &Value| {
        let convo = format!("claude/projects/stub/{}.jsonl", r["resident"]["id"].as_str().unwrap());
        std::fs::create_dir_all(d.dir.join("claude/projects/stub")).unwrap();
        std::fs::write(d.dir.join(convo), "{}\n").unwrap();
    };
    let a = back("Taker", &r).unwrap();
    assert_eq!((after(&a, "--teleport").as_deref(), fresh(&a)), (Some("cse_Z"), 1));
    talked(&r);
    let a = back("Taker", &r).unwrap();
    assert_eq!(after(&a, "--teleport"), None);
    assert!(after(&a, "--resume").is_some(), "{a:?}");
    assert_eq!(fresh(&a), 1, "every launch, not only the first: {a:?}");
    // A session `/clear` moved it on to is gensokyo's own: with nothing in it, it starts afresh.
    let moved = "33333333-4444-4555-8666-777777777777";
    let hook = json!({"t": "hook", "id": 0, "resident": r["resident"]["id"],
                      "hook": {"event": "SessionStart", "session": moved, "at": i64::MAX / 2}});
    let (mut w, mut lines) = d.connect();
    writeln!(w, "{hook}\n{}", json!({"t": "list", "id": 2})).unwrap();
    assert_eq!(common::next(&mut lines)["t"], "list");
    let a = back("Taker", &r).unwrap();
    assert_eq!((after(&a, "--teleport"), fresh(&a)), (None, 0), "{a:?}");
    // Its prompt is built afresh even then, so a role file gone since keeps it away.
    let role = d.dir.join("mine.md");
    std::fs::write(&role, "Only read.").unwrap();
    let r4 = summon(json!({"name": "Fourth", "teleport": "cse_Z", "role": role}));
    talked(&r4);
    std::fs::remove_file(&role).unwrap();
    let e = back("Fourth", &r4).unwrap_err();
    assert!(e["error"].as_str().unwrap().contains("Fourth cannot come back"), "{e}");
}
