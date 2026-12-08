//! Real `muse serve` tests against a loopback model provider.
//!
//! Each test drives the adapter against a real Muse host whose model calls go
//! to `tests/fixtures/loopback_provider.py` on 127.0.0.1, which answers with
//! scripted Responses API streams. Every test gets a throwaway Muse config
//! with a dummy API key, its own home, and its own workspace, and the adapter
//! runs with a cleared environment and Muse's self-update turned off, so no
//! credentials or network access are needed and nothing touches the
//! developer's Muse settings. A failing test keeps its directory and prints
//! the logs.
//!
//! Skipped unless `MUSE_ACP_LOOPBACK=1`. `MUSE_CLI` selects the Muse binary
//! (default: `muse` on `PATH`, else `~/.local/bin/muse`) and `PYTHON` the
//! interpreter (default `python3`). CI runs this suite against each pinned
//! Muse build.

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const TIMEOUT: Duration = Duration::from_secs(60);

fn enabled(test: &str) -> bool {
    if std::env::var("MUSE_ACP_LOOPBACK").as_deref() == Ok("1") {
        return true;
    }
    eprintln!("skipped {test}: set MUSE_ACP_LOOPBACK=1 to run real muse serve tests");
    false
}

fn fixture(name: &str) -> String {
    format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))
}

fn python() -> String {
    std::env::var("PYTHON").unwrap_or_else(|_| "python3".to_string())
}

/// A shell command Muse asks about before running.
fn shell_step() -> Value {
    json!({"tool": {"name": "bash", "arguments": {
        "command": "printf approved > approved.txt",
        "description": "Write the approval artifact",
    }}})
}

/// A loopback provider plus an isolated Muse config, home, and workspace.
struct Host {
    dir: PathBuf,
    provider: Child,
}

impl Host {
    /// Starts the provider with `script` (names to replies; see the fixture)
    /// and writes Muse settings that use it, optionally with a saved
    /// permission profile.
    fn start(script: Value, profile: Option<&str>) -> Host {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "muse-acp-loopback-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        for sub in ["config/muse", "home", "ws"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        std::fs::write(dir.join("script.json"), script.to_string()).unwrap();
        let mut provider = Command::new(python())
            .arg(fixture("loopback_provider.py"))
            .arg(dir.join("provider.log"))
            .arg(dir.join("script.json"))
            .stdout(Stdio::piped())
            .spawn()
            .expect("start the loopback provider (is python3 on PATH?)");
        let mut port = String::new();
        BufReader::new(provider.stdout.take().unwrap())
            .read_line(&mut port)
            .unwrap();
        let port: u16 = port.trim().parse().expect("provider port");
        let mut settings = json!({
            "schema_version": 1,
            "model": "fake-model",
            "reasoning_effort": "none",
            "endpoint_transport": {"base_url": format!("http://127.0.0.1:{port}"), "auth": "bearer"},
        });
        if let Some(profile) = profile {
            settings["permissions"] = json!({"schema_version": 1, "default_profile": profile});
        }
        std::fs::write(dir.join("config/muse/settings.json"), settings.to_string()).unwrap();
        std::fs::write(
            dir.join("config/muse/auth.json"),
            json!({"schema_version": 1, "providers": {"meta": {"api_key": "test-dummy-key"}}})
                .to_string(),
        )
        .unwrap();
        Host { dir, provider }
    }

    fn workspace(&self) -> PathBuf {
        self.dir.join("ws")
    }

    fn settings(&self) -> String {
        std::fs::read_to_string(self.dir.join("config/muse/settings.json")).unwrap()
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.provider.kill();
        let _ = self.provider.wait();
        if std::thread::panicking() {
            // Keep the evidence: adapter logs, the provider log, Muse's state.
            for entry in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.ends_with(".log") {
                    let text = std::fs::read_to_string(entry.path()).unwrap_or_default();
                    let tail = &text[text.len().saturating_sub(8000)..];
                    eprintln!("---- {name} (tail)\n{tail}");
                }
            }
            eprintln!("kept {} for inspection", self.dir.display());
            return;
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The Muse binary to test, resolved with the real environment because the
/// adapter runs with a throwaway home: `MUSE_CLI` (a relative path is taken
/// from the working directory), else `muse` on `PATH`, else the installer's
/// `~/.local/bin/muse`.
fn muse_cli() -> PathBuf {
    let wanted = PathBuf::from(std::env::var_os("MUSE_CLI").unwrap_or_else(|| "muse".into()));
    if wanted.components().count() > 1 {
        return std::path::absolute(&wanted).unwrap();
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .chain(std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/bin")))
        .map(|dir| dir.join(&wanted))
        .find(|candidate| candidate.is_file())
        .unwrap_or_else(|| {
            panic!(
                "{} is not on PATH or in ~/.local/bin; set MUSE_CLI",
                wanted.display()
            )
        })
}

/// Variables the adapter keeps from the real environment. Everything else,
/// such as a developer's model, proxy, or API key settings, is dropped.
const KEPT_ENV: [&str; 8] = [
    "PATH",
    "TMPDIR",
    "TEMP",
    "TMP",
    "SYSTEMROOT",
    "WINDIR",
    "LANG",
    "LC_ALL",
];

#[derive(Default)]
struct Output {
    frames: Vec<Value>,
    closed: bool,
}

type Frames = Arc<(Mutex<Output>, Condvar)>;

/// The adapter under test, launched as an editor would launch it.
struct Adapter {
    child: Child,
    stdin: Option<ChildStdin>,
    frames: Frames,
    next_id: u64,
    log: PathBuf,
}

impl Drop for Adapter {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

impl Adapter {
    fn launch(host: &Host) -> Adapter {
        Adapter::launch_with(host, json!({}))
    }

    /// Launches and initializes the adapter with the given ACP v1 client
    /// capabilities.
    fn launch_with(host: &Host, capabilities: Value) -> Adapter {
        Adapter::launch_with_env(host, capabilities, &[])
    }

    fn launch_with_env(host: &Host, capabilities: Value, extra_env: &[(&str, &str)]) -> Adapter {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let home = host.dir.join("home");
        let log = host.dir.join(format!(
            "adapter-{}.log",
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let mut command = Command::new(env!("CARGO_BIN_EXE_muse-acp"));
        command.env_clear();
        for name in KEPT_ENV {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        for (name, value) in extra_env {
            command.env(name, value);
        }
        // On macOS Muse reads credentials from the Keychain, which waits for
        // an approval no headless run can give. Its file backend reads the
        // throwaway auth.json instead.
        if cfg!(target_os = "macos") {
            command.env("TBH_CREDENTIAL_BACKEND", "file");
        }
        let mut child = command
            .env("MUSE_CLI", muse_cli())
            .env("MUSE_NO_AUTO_UPDATE", "1")
            .env("XDG_CONFIG_HOME", host.dir.join("config"))
            .env("XDG_DATA_HOME", home.join(".local/share"))
            .env("XDG_STATE_HOME", home.join(".local/state"))
            .env("XDG_CACHE_HOME", home.join(".cache"))
            .env("HOME", &home)
            .current_dir(host.workspace())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(std::fs::File::create(&log).unwrap())
            .spawn()
            .expect("spawn the adapter");
        let stdout = child.stdout.take().unwrap();
        let frames: Frames = Arc::new((Mutex::new(Output::default()), Condvar::new()));
        let writer = frames.clone();
        std::thread::spawn(move || {
            let (lock, ready) = &*writer;
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                let Ok(frame) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                lock.lock().unwrap().frames.push(frame);
                ready.notify_all();
            }
            lock.lock().unwrap().closed = true;
            ready.notify_all();
        });
        let mut adapter = Adapter {
            stdin: child.stdin.take(),
            child,
            frames,
            next_id: 0,
            log,
        };
        let id = adapter.request(
            "initialize",
            json!({"protocolVersion": 1, "clientCapabilities": capabilities}),
        );
        adapter.result(id);
        adapter
    }

    fn send(&mut self, frame: Value) {
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{frame}").unwrap();
        stdin.flush().unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        id
    }

    /// The first frame, in arrival order, that matches.
    fn wait(&self, what: &str, matches: impl Fn(&Value) -> bool) -> Value {
        let (lock, ready) = &*self.frames;
        let deadline = Instant::now() + TIMEOUT;
        let mut output = lock.lock().unwrap();
        loop {
            if let Some(frame) = output.frames.iter().find(|frame| matches(frame)) {
                return frame.clone();
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if output.closed || left.is_zero() {
                let why = if output.closed {
                    "the adapter exited"
                } else {
                    "timed out"
                };
                panic!(
                    "{why} waiting for {what}\nframes: {:#?}\nadapter log:\n{}",
                    output.frames,
                    std::fs::read_to_string(&self.log).unwrap_or_default()
                );
            }
            output = ready.wait_timeout(output, left).unwrap().0;
        }
    }

    /// The response to request `id`, error or not.
    fn response(&self, id: u64) -> Value {
        self.wait(&format!("the response to request {id}"), |frame| {
            frame["id"] == id && frame.get("method").is_none()
        })
    }

    fn result(&self, id: u64) -> Value {
        let response = self.response(id);
        assert!(
            response.get("error").is_none(),
            "request {id} failed: {response}"
        );
        response["result"].clone()
    }

    fn new_session(&mut self, host: &Host, mcp_servers: Value) -> String {
        let id = self.request(
            "session/new",
            json!({"cwd": host.workspace(), "mcpServers": mcp_servers}),
        );
        self.result(id)["sessionId"].as_str().unwrap().to_string()
    }

    fn prompt(&mut self, session: &str, text: &str) -> u64 {
        self.prompt_with(session, text, Value::Null)
    }

    fn prompt_with(&mut self, session: &str, text: &str, meta: Value) -> u64 {
        let mut params = json!({"sessionId": session, "prompt": [{"type": "text", "text": text}]});
        if !meta.is_null() {
            params["_meta"] = meta;
        }
        self.request("session/prompt", params)
    }

    /// Prompts and requires the turn to end normally.
    fn turn(&mut self, session: &str, text: &str) -> Value {
        let id = self.prompt(session, text);
        let result = self.result(id);
        assert_eq!(result["stopReason"], "end_turn", "{text}: {result}");
        result
    }

    /// Waits until the adapter's log contains `needle`.
    fn wait_log(&self, needle: &str) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let log = std::fs::read_to_string(&self.log).unwrap_or_default();
            if log.contains(needle) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "the adapter never logged {needle:?}:\n{log}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// The process id of the adapter's `muse serve` child (Linux only).
    #[cfg(target_os = "linux")]
    fn host_pid(&self) -> u32 {
        let adapter = self.child.id();
        std::fs::read_dir("/proc")
            .unwrap()
            .flatten()
            .filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok())
            .find(|pid| {
                let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
                // The parent pid follows the state, after the command name.
                let parent = stat
                    .rsplit_once(')')
                    .and_then(|(_, rest)| rest.split_whitespace().nth(1)?.parse::<u32>().ok());
                parent == Some(adapter)
                    && std::fs::read(format!("/proc/{pid}/cmdline"))
                        .is_ok_and(|cmdline| cmdline.split(|b| *b == 0).any(|arg| arg == b"serve"))
            })
            .expect("a muse serve child of the adapter")
    }

    fn updates(&self, kind: &str) -> Vec<Value> {
        self.frames
            .0
            .lock()
            .unwrap()
            .frames
            .iter()
            .filter(|frame| {
                frame["method"] == "session/update"
                    && frame["params"]["update"]["sessionUpdate"] == kind
            })
            .map(|frame| frame["params"]["update"].clone())
            .collect()
    }

    fn text(&self, kind: &str) -> String {
        self.updates(kind)
            .iter()
            .filter_map(|update| update["content"]["text"].as_str().map(str::to_string))
            .collect()
    }

    fn permission(&self) -> Value {
        self.wait("a permission request", |frame| {
            frame["method"] == "session/request_permission"
        })
    }

    /// Answers a permission request with its option of the given kind.
    fn choose(&mut self, permission: &Value, kind: &str) {
        let option = permission["params"]["options"]
            .as_array()
            .unwrap()
            .iter()
            .find(|option| option["kind"] == kind)
            .unwrap_or_else(|| panic!("no {kind} option in {permission}"))["optionId"]
            .clone();
        self.send(json!({
            "jsonrpc": "2.0",
            "id": permission["id"],
            "result": {"outcome": {"outcome": "selected", "optionId": option}},
        }));
    }

    /// Closes stdin, as an editor does, and waits for a clean exit.
    fn finish(mut self) {
        drop(self.stdin.take());
        let deadline = Instant::now() + TIMEOUT;
        while Instant::now() < deadline {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success(), "adapter exited with {status}");
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        panic!("adapter did not exit after stdin closed");
    }
}

#[test]
fn a_prompt_streams_the_model_reply_and_ends_the_turn() {
    if !enabled("a_prompt_streams_the_model_reply_and_ends_the_turn") {
        return;
    }
    let host = Host::start(json!({"hello": {"text": "loopback says hello"}}), None);
    let mut adapter = Adapter::launch(&host);
    let session = adapter.new_session(&host, json!([]));
    let id = adapter.prompt(&session, "say hello [[script:hello]]");
    let result = adapter.result(id);
    assert_eq!(result["stopReason"], "end_turn", "{result}");
    assert!(
        adapter
            .text("agent_message_chunk")
            .contains("loopback says hello"),
        "{:?}",
        adapter.updates("agent_message_chunk")
    );
    assert!(
        result["usage"]["totalTokens"].as_u64().unwrap_or(0) > 0,
        "{result}"
    );
    adapter.finish();
}

#[test]
fn an_approved_shell_command_runs_and_a_rejected_one_does_not() {
    if !enabled("an_approved_shell_command_runs_and_a_rejected_one_does_not") {
        return;
    }
    for (kind, runs) in [("allow_once", true), ("reject_once", false)] {
        let host = Host::start(json!({"shell": shell_step()}), None);
        let mut adapter = Adapter::launch(&host);
        let session = adapter.new_session(&host, json!([]));
        let id = adapter.prompt(&session, "write it [[script:shell]]");
        let permission = adapter.permission();
        assert_eq!(
            permission["params"]["toolCall"]["kind"], "execute",
            "{permission}"
        );
        adapter.choose(&permission, kind);
        let result = adapter.result(id);
        assert_eq!(result["stopReason"], "end_turn", "{kind}: {result}");
        let artifact = std::fs::read_to_string(host.workspace().join("approved.txt")).ok();
        assert_eq!(artifact.as_deref() == Some("approved"), runs, "{kind}");
        adapter.finish();
    }
}

#[test]
fn native_approval_reviewing_reaches_a_real_host_and_clears() {
    let test = "native_approval_reviewing_reaches_a_real_host_and_clears";
    if !enabled(test) {
        return;
    }
    let host = Host::start(json!({"shell": shell_step()}), None);
    let adapter = Adapter::launch(&host);
    let (release, _) = adapter_host_release(&adapter);
    let Some(mut adapter) = require_release(adapter, release, (1, 4, 9), test) else {
        return;
    };
    let session = adapter.new_session(&host, json!([]));
    let id = adapter.prompt(&session, "write it [[script:shell]]");
    let reviewing = adapter.wait("native approval review activity", |frame| {
        frame["method"] == "session/update"
            && frame["params"]["sessionId"] == json!(session)
            && frame["params"]["update"]["_meta"]["muse"]["approvalReviewing"].is_array()
    });
    let rows = reviewing["params"]["update"]["_meta"]["muse"]["approvalReviewing"]
        .as_array()
        .expect("review rows");
    assert!(
        rows.iter().any(|row| {
            row["sourceSessionId"] == json!(session)
                && row["title"] == json!("printf approved > approved.txt")
                && row["kind"] == json!("execute")
        }),
        "native review carries the approval identity: {reviewing}"
    );
    let cleared = adapter.wait("native approval review clear", |frame| {
        frame["method"] == "session/update"
            && frame["params"]["sessionId"] == json!(session)
            && frame["params"]["update"]["_meta"]["muse"]["approvalReviewing"].is_null()
    });
    assert!(
        cleared["method"] == "session/update",
        "the release clears native review metadata: {cleared}"
    );
    let permission = adapter.permission();
    assert_eq!(permission["params"]["sessionId"], json!(session));
    adapter.choose(&permission, "reject_once");
    assert_eq!(adapter.result(id)["stopReason"], "end_turn");
    let log = std::fs::read_to_string(&adapter.log).unwrap();
    assert!(
        !log.contains("unhandled MSP notification: approval/reviewing"),
        "native reviewing is handled:\n{log}"
    );
    adapter.finish();
}

#[test]
fn unlabeled_real_tool_keeps_the_synthesized_title() {
    let test = "unlabeled_real_tool_keeps_the_synthesized_title";
    if !enabled(test) {
        return;
    }
    let host = Host::start(
        json!({"pwd": {"tool": {"name": "bash", "arguments": {"command": "pwd"}}}}),
        None,
    );
    let adapter = Adapter::launch(&host);
    let (release, _) = adapter_host_release(&adapter);
    let Some(mut adapter) = require_release(adapter, release, (1, 4, 9), test) else {
        return;
    };
    let session = adapter.new_session(&host, json!([]));
    adapter.turn(&session, "print the workspace [[script:pwd]]");
    let tool = adapter.wait("the real tool card", |frame| {
        frame["method"] == "session/update"
            && frame["params"]["sessionId"] == json!(session)
            && matches!(
                frame["params"]["update"]["sessionUpdate"].as_str(),
                Some("tool_call" | "tool_call_update")
            )
            && frame["params"]["update"]["status"] == json!("in_progress")
    });
    assert_eq!(
        tool["params"]["update"]["title"],
        json!("bash: pwd"),
        "an unlabeled real tool keeps the synthesized title: {tool}"
    );
    assert_eq!(
        tool["params"]["update"]["name"],
        json!("bash"),
        "the real host's programmatic tool name reaches ACP: {tool}"
    );
    adapter.finish();
}

#[test]
fn cancel_stops_a_streaming_turn() {
    if !enabled("cancel_stops_a_streaming_turn") {
        return;
    }
    let host = Host::start(
        json!({"slow": {"text": "thinking", "hold_ms": 30000}}),
        None,
    );
    let mut adapter = Adapter::launch(&host);
    let session = adapter.new_session(&host, json!([]));
    let started = Instant::now();
    let id = adapter.prompt(&session, "take your time [[script:slow]]");
    // The provider holds the stream open for 30 s after this text.
    adapter.wait("the first streamed text", |frame| {
        frame["params"]["update"]["content"]["text"] == "thinking"
    });
    adapter.send(
        json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": session}}),
    );
    let result = adapter.result(id);
    assert_eq!(result["stopReason"], "cancelled", "{result}");
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "the turn must stop while the model is still streaming, not after {:?}",
        started.elapsed()
    );
    adapter.finish();
}

#[test]
fn declined_retract_after_a_committed_tool_call_keeps_the_terminal_settlement() {
    let test = "declined_retract_after_a_committed_tool_call_keeps_the_terminal_settlement";
    if !enabled(test) {
        return;
    }
    let host = Host::start(json!({"shell": shell_step()}), None);
    let adapter = Adapter::launch(&host);
    let (release, _) = adapter_host_release(&adapter);
    let Some(mut adapter) = require_release(adapter, release, (1, 4, 10), test) else {
        return;
    };
    let session = adapter.new_session(&host, json!([]));
    let id = adapter.prompt(&session, "write it [[script:shell]]");
    let permission = adapter.permission();
    assert_eq!(permission["params"]["toolCall"]["kind"], "execute");
    adapter.send(
        json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": session}}),
    );
    let result = adapter.result(id);
    assert_eq!(result["stopReason"], "cancelled", "{result}");
    adapter.wait_log("outcome=declined");
    adapter.wait_log("declined turn/retracted ignored: no tracked prompt");
    adapter.finish();
}

#[test]
fn a_reply_cut_off_mid_stream_is_marked_truncated() {
    if !enabled("a_reply_cut_off_mid_stream_is_marked_truncated") {
        return;
    }
    let host = Host::start(
        json!({"cut": {"text": "the answer is fo", "cut": true}}),
        None,
    );
    let adapter = Adapter::launch(&host);
    let (release, _) = adapter_host_release(&adapter);
    let Some(mut adapter) = require_release(
        adapter,
        release,
        (1, 4, 7),
        "a_reply_cut_off_mid_stream_is_marked_truncated",
    ) else {
        return;
    };
    let session = adapter.new_session(&host, json!([]));
    let id = adapter.prompt(&session, "answer [[script:cut]]");
    let mark = adapter.wait("the cut-off mark", |frame| {
        frame["params"]["update"]["_meta"]["muse"]["cutOff"] == true
    });
    assert_eq!(
        mark["params"]["update"]["sessionUpdate"], "agent_message_chunk",
        "{mark}"
    );
    assert!(
        adapter
            .text("agent_message_chunk")
            .contains("the answer is fo"),
        "{:?}",
        adapter.updates("agent_message_chunk")
    );
    let response = adapter.response(id);
    assert!(
        response.get("error").is_some(),
        "a cut-off reply fails the turn: {response}"
    );
    adapter.finish();
}

/// A provider backoff behind one model attempt (Muse 1.4.8's
/// `turn/modelRetryScheduled`). The loopback provider answers the first call
/// with a 503, so the host schedules a model retry mid-turn: the editor sees
/// the attempt facts as `_meta.muse.modelRetry` while the prompt stays open,
/// the retried attempt's reply still streams, and the prompt settles once.
#[test]
fn a_model_retry_is_shown_while_the_turn_stays_open() {
    let test = "a_model_retry_is_shown_while_the_turn_stays_open";
    if !enabled(test) {
        return;
    }
    let host = Host::start(
        json!({"flaky": {"text": "after the retry", "fail_first": 1}}),
        None,
    );
    let adapter = Adapter::launch(&host);
    let (release, _) = adapter_host_release(&adapter);
    let Some(mut adapter) = require_release(adapter, release, (1, 4, 8), test) else {
        return;
    };
    let session = adapter.new_session(&host, json!([]));
    let id = adapter.prompt(&session, "answer [[script:flaky]]");
    let hint = adapter.wait("the model-retry hint", |frame| {
        frame["params"]["update"]["_meta"]["muse"]["modelRetry"].is_object()
    });
    let retry = &hint["params"]["update"]["_meta"]["muse"]["modelRetry"];
    assert_eq!(retry["attempt"], 1, "{hint}");
    assert_eq!(retry["nextAttempt"], 2, "{hint}");
    assert!(
        retry["maxAttempts"].as_u64().unwrap_or(0) >= 2,
        "a retry chain bound: {hint}"
    );
    assert!(retry["retryDelayMs"].is_u64(), "{hint}");
    // The failing kind is optional on the wire and open vocabulary: only its
    // shape is pinned.
    assert!(
        retry.get("errorKind").is_none_or(Value::is_string),
        "{hint}"
    );
    let result = adapter.result(id);
    assert_eq!(result["stopReason"], "end_turn", "{result}");
    assert!(
        adapter
            .text("agent_message_chunk")
            .contains("after the retry"),
        "{:?}",
        adapter.updates("agent_message_chunk")
    );
    adapter.wait("the hint withdrawn", |frame| {
        frame["params"]["update"]["_meta"]["muse"]["modelRetry"].is_null()
            && frame["params"]["update"]["_meta"]["muse"]
                .as_object()
                .is_some_and(|muse| muse.contains_key("modelRetry"))
    });
    let log = std::fs::read_to_string(&adapter.log).unwrap();
    assert!(
        log.contains("turn/modelRetryScheduled turn="),
        "the attempt facts reach the diagnostics:\n{log}"
    );
    adapter.finish();
}

/// A completed agent reply declares its model-committed phase (Muse 1.4.8's
/// `Item.messagePhase`). A plain loopback reply completes as the final
/// answer: the completion update carries `_meta.muse.messagePhase` as
/// `"finalAnswer"`, and the prompt still settles once.
#[test]
fn a_completed_reply_declares_its_message_phase() {
    let test = "a_completed_reply_declares_its_message_phase";
    if !enabled(test) {
        return;
    }
    let host = Host::start(json!({"plain": {"text": "a plain final answer"}}), None);
    let adapter = Adapter::launch(&host);
    let (release, _) = adapter_host_release(&adapter);
    let Some(mut adapter) = require_release(adapter, release, (1, 4, 8), test) else {
        return;
    };
    let session = adapter.new_session(&host, json!([]));
    let id = adapter.prompt(&session, "answer [[script:plain]]");
    let mark = adapter.wait("the message-phase mark", |frame| {
        frame["params"]["update"]["_meta"]["muse"]["messagePhase"] == "finalAnswer"
    });
    assert_eq!(
        mark["params"]["update"]["sessionUpdate"], "agent_message_chunk",
        "{mark}"
    );
    assert!(
        adapter
            .text("agent_message_chunk")
            .contains("a plain final answer"),
        "{:?}",
        adapter.updates("agent_message_chunk")
    );
    let result = adapter.result(id);
    assert_eq!(result["stopReason"], "end_turn", "{result}");
    adapter.finish();
}

#[test]
fn host_feature_gates_read_the_installed_muse_version() {
    if !enabled("host_feature_gates_read_the_installed_muse_version") {
        return;
    }
    // Session delete, workspace roots, and host cost are gated on the
    // reported `serverInfo.version`. A version the gate cannot read would
    // silently turn them all off, so the real host's version must parse and
    // give the gates the release that added each feature (and, for delete,
    // the release that removed it).
    let host = Host::start(json!({}), None);
    let adapter = Adapter::launch(&host);
    let (release, label) = adapter_host_release(&adapter);
    // `muse serve` without --no-session-log is durable.
    let want = format!(
        "host-features server={label} session_delete={} workspace_roots={} session_cost={}",
        serves_session_delete(release),
        release >= (1, 4, 1),
        release >= (1, 4, 2)
    );
    let log = std::fs::read_to_string(&adapter.log).unwrap();
    assert!(log.contains(&want), "expected {want:?} in:\n{log}");
    adapter.finish();
}

/// The real host's sandbox facts reach the adapter's startup log.
///
/// Muse 1.4.7 added `sandboxAvailability` (and, beside `unavailable`, a
/// `sandboxUnavailableReason`) to the `initialize` reply. A host from that
/// release on always sends a posture, so the adapter must record a real
/// one; an older host sends nothing, which must read as unknown rather than
/// a guess. Each pin asserts what it actually saw.
#[test]
fn the_host_sandbox_facts_are_recorded_from_a_real_handshake() {
    let test = "the_host_sandbox_facts_are_recorded_from_a_real_handshake";
    if !enabled(test) {
        return;
    }
    let host = Host::start(json!({}), None);
    let adapter = Adapter::launch(&host);
    let (release, label) = adapter_host_release(&adapter);
    let log = std::fs::read_to_string(&adapter.log).unwrap();
    let prefix = format!("host-sandbox server={label} ");
    let line = log
        .lines()
        .find_map(|line| line.split(&prefix).nth(1))
        .unwrap_or_else(|| panic!("no {prefix:?} line in:\n{log}"));
    if release < (1, 4, 7) {
        assert_eq!(line, "availability=unknown reason=none", "{log}");
    } else {
        let (availability, reason) = line
            .strip_prefix("availability=")
            .and_then(|rest| rest.split_once(" reason="))
            .unwrap_or_else(|| panic!("malformed sandbox line {line:?}"));
        match availability {
            "available" => assert_eq!(reason, "none", "{line}"),
            "unavailable" => {
                assert!(
                    [
                        "userNamespacesDenied",
                        "bubblewrapUnavailable",
                        "setupRequired",
                        "unknown",
                        "none"
                    ]
                    .contains(&reason),
                    "{line}"
                );
                assert!(
                    log.contains("cannot enforce its sandbox"),
                    "an unavailable sandbox must warn:\n{log}"
                );
            }
            other => panic!("a 1.4.7+ host always reports its sandbox, got {other:?}"),
        }
        eprintln!("{test}: {label} reports availability={availability} reason={reason}");
    }
    adapter.finish();
}

/// The real host's compatibility epoch reaches the `schema-compat` line.
///
/// Muse 1.4.23 added `schema.compatibilityEpoch` to the `initialize` reply;
/// an older host omits it, which must log as absent rather than a guess.
/// Every pin in the nightly matrix reports a recorded fingerprint, so each
/// one classifies as tested whatever its epoch.
#[test]
fn the_host_compatibility_epoch_is_recorded_from_a_real_handshake() {
    let test = "the_host_compatibility_epoch_is_recorded_from_a_real_handshake";
    if !enabled(test) {
        return;
    }
    let host = Host::start(json!({}), None);
    let adapter = Adapter::launch(&host);
    let (release, label) = adapter_host_release(&adapter);
    let log = std::fs::read_to_string(&adapter.log).unwrap();
    let prefix = format!("schema-compat adapter={} host=", env!("CARGO_PKG_VERSION"));
    let line = log
        .lines()
        .find_map(|line| line.split(&prefix).nth(1))
        .unwrap_or_else(|| panic!("no {prefix:?} line in:\n{log}"));
    let epoch = line
        .split(" compatibility_epoch=")
        .nth(1)
        .and_then(|rest| rest.split(' ').next())
        .unwrap_or_else(|| panic!("no compatibility_epoch in {line:?}"));
    if release < (1, 4, 23) {
        assert_eq!(epoch, "absent", "{line}");
    } else {
        assert!(
            epoch.parse::<u64>().is_ok(),
            "a 1.4.23+ host reports its epoch: {line}"
        );
    }
    assert!(line.contains(" status=tested "), "{line}");
    eprintln!("{test}: {label} reports compatibility_epoch={epoch}");
    adapter.finish();
}

/// `/rename` against a real host, across the `sessionRename` registry entry.
///
/// The adapter requests `sessionRename` at `initialize` unconditionally
/// (Muse 1.4.8 added it to the grantable registry) and records the grant on
/// its handshake. A host that predates the entry ignores the unknown name and
/// withholds it, yet still serves `session/rename`, so `/rename` must keep
/// working on every pinned build; the 1.4.8 pin proves the granted path. The
/// startup log names both facts, so each pin asserts what it actually saw
/// rather than what the test assumes.
#[test]
fn rename_drives_a_real_host_across_the_capability_registry() {
    let test = "rename_drives_a_real_host_across_the_capability_registry";
    if !enabled(test) {
        return;
    }
    let host = Host::start(json!({"hello": {"text": "hello"}}), None);
    let mut adapter = Adapter::launch(&host);
    let (release, _) = adapter_host_release(&adapter);
    let want = if release >= (1, 4, 8) {
        "session rename: granted=true available=true"
    } else {
        "session rename: granted=false available=true"
    };
    let log = std::fs::read_to_string(&adapter.log).unwrap();
    assert!(log.contains(want), "expected {want:?} in:\n{log}");
    let session = adapter.new_session(&host, json!([]));
    let id = adapter.prompt(&session, "/rename Live rename probe");
    let result = adapter.result(id);
    assert_eq!(result["stopReason"], "end_turn", "{result}");
    // The host normalizes the requested name (a live 1.4.7 lower-cases it),
    // so the title is compared case-insensitively against the probe.
    let renamed = adapter.wait("the rename to reach ACP", |frame| {
        frame["method"] == "session/update"
            && frame["params"]["sessionId"] == json!(session)
            && frame["params"]["update"]["sessionUpdate"] == "session_info_update"
            && frame["params"]["update"]["title"]
                .as_str()
                .is_some_and(|title| title.eq_ignore_ascii_case("Live rename probe"))
    });
    assert!(
        renamed["params"]["update"]["title"]
            .as_str()
            .is_some_and(|title| title.eq_ignore_ascii_case("Live rename probe")),
        "{renamed}"
    );
    // Muse 1.4.7+ folds name provenance: a user rename is `custom`, and
    // the adapter forwards it as `_meta.muse.nameOrigin`. Older hosts
    // prove no origin, so the key must stay absent there (#242).
    let origin = &renamed["params"]["update"]["_meta"]["muse"]["nameOrigin"];
    if release >= (1, 4, 7) {
        assert_eq!(origin, &json!("custom"), "{renamed}");
    } else {
        assert!(origin.is_null(), "{renamed}");
    }
    adapter.finish();
}

/// Muse 1.4.8's generated short title is a fold-only host fact. The native
/// loopback flow publishes canonical names without a generated pair on the
/// pinned 1.4.8 and installed 1.4.10 hosts, so the live proof here is the
/// compatibility half: neither a first-prompt title nor a custom rename may
/// fabricate the metadata. The fake-host suite proves adoption once a real
/// snapshot/name-change carries the field, which this host path does not
/// expose.
#[test]
fn real_host_without_generated_pair_keeps_it_unpublished() {
    let test = "real_host_without_generated_pair_keeps_it_unpublished";
    if !enabled(test) {
        return;
    }
    let host = Host::start(json!({"hello": {"text": "loopback says hello"}}), None);
    let mut adapter = Adapter::launch(&host);
    let (release, _) = adapter_host_release(&adapter);
    if release < (1, 4, 8) {
        adapter.finish();
        return;
    }

    let session = adapter.new_session(&host, json!([]));
    adapter.turn(&session, "hello [[script:hello]]");

    let id = adapter.prompt(&session, "/rename Generated title probe");
    let result = adapter.result(id);
    assert_eq!(result["stopReason"], "end_turn", "{result}");
    let renamed = adapter.wait("the canonical rename title", |frame| {
        frame["method"] == "session/update"
            && frame["params"]["sessionId"] == json!(session)
            && frame["params"]["update"]["sessionUpdate"] == "session_info_update"
            && frame["params"]["update"]["title"]
                .as_str()
                .is_some_and(|title| title.eq_ignore_ascii_case("Generated title probe"))
    });
    assert!(
        renamed["params"]["update"]["_meta"]["muse"]
            .get("generatedName")
            .is_none(),
        "a custom rename must not fabricate a generated short title: {renamed}"
    );

    let output = adapter.frames.0.lock().unwrap();
    let fabricated = output.frames.iter().find(|frame| {
        frame["params"]["sessionId"] == json!(session)
            && frame["params"]["update"]["sessionUpdate"] == json!("session_info_update")
            && frame["params"]["update"]["_meta"]["muse"]
                .get("generatedName")
                .is_some()
    });
    assert!(
        fabricated.is_none(),
        "a host that published no generated pair must not produce generatedName: {fabricated:#?}"
    );
    drop(output);
    adapter.finish();
}

#[test]
fn resume_permission_profile_reaches_a_real_host() {
    let test = "resume_permission_profile_reaches_a_real_host";
    if !enabled(test) {
        return;
    }
    let host = Host::start(json!({"hello": {"text": "hello"}}), None);
    let adapter = Adapter::launch(&host);
    let (release, _) = adapter_host_release(&adapter);
    let Some(mut adapter) = require_release(adapter, release, (1, 4, 8), test) else {
        return;
    };

    let session = adapter.new_session(&host, json!([]));
    let id = adapter.request(
        "session/load",
        json!({"sessionId": session, "cwd": host.workspace(), "mcpServers": [], "_meta": {"muse": {
            "permissionProfile": ":ask-me"
        }}}),
    );
    let response = adapter.response(id);
    if let Some(error) = response.get("error") {
        assert_eq!(error["code"], json!(-32030), "{response}");
        assert_eq!(
            error["data"]["kind"],
            json!("commandRejected"),
            "{response}"
        );
        assert!(
            error["data"]["reason"]
                .as_str()
                .is_some_and(|reason| reason.starts_with("permission_profile_")),
            "{response}"
        );
    } else {
        // A resume result names no session (the client named it); the
        // durable Muse id rides `_meta`.
        assert_eq!(
            response["result"]["_meta"]["mspSessionId"],
            json!(session),
            "{response}"
        );
    }

    // An absent id must be the host's typed unknown-profile refusal, never a
    // generic adapter failure.
    let id = adapter.request(
        "session/load",
        json!({"sessionId": session, "cwd": host.workspace(), "mcpServers": [], "_meta": {"muse": {
            "permissionProfile": ":muse-acp-live-missing"
        }}}),
    );
    let response = adapter.response(id);
    assert_eq!(response["error"]["code"], json!(-32030), "{response}");
    assert_eq!(
        response["error"]["data"]["kind"],
        json!("commandRejected"),
        "{response}"
    );
    assert_eq!(
        response["error"]["data"]["reason"],
        json!("permission_profile_unknown"),
        "{response}"
    );
    adapter.finish();
}

/// Muse 1.4.8's monitor task publishes outside-turn `monitorFeed` items when
/// armed with visible lines. The loopback model starts a finite shell monitor,
/// and the adapter must expose one stable, sanitized feed card whose identity
/// matches the monitor tool call.
#[test]
fn monitor_feed_reaches_a_real_host() {
    let test = "monitor_feed_reaches_a_real_host";
    if !enabled(test) {
        return;
    }
    let host = Host::start(
        json!({"monitor": {"tool": {"name": "monitor", "arguments": {
            "command": "printf 'tick-one\\ntick-two\\n'",
            "description": "Watch the build",
            "persistent": false,
            "timeout_ms": 5000,
            "show_lines": true,
        }}}}),
        None,
    );
    let adapter = Adapter::launch_with_env(&host, json!({}), &[("MUSE_EXPERIMENTAL_MONITOR", "1")]);
    let (release, _) = adapter_host_release(&adapter);
    let Some(mut adapter) = require_release(adapter, release, (1, 4, 8), test) else {
        return;
    };

    let session = adapter.new_session(&host, json!([]));
    let id = adapter.prompt(&session, "watch the build [[script:monitor]]");
    let result = adapter.result(id);
    assert_eq!(result["stopReason"], "end_turn", "{result}");
    let tool = adapter.wait("the monitor tool call", |frame| {
        frame["method"] == "session/update"
            && frame["params"]["sessionId"] == json!(session)
            && matches!(
                frame["params"]["update"]["sessionUpdate"].as_str(),
                Some("tool_call" | "tool_call_update")
            )
            && frame["params"]["update"]["title"]
                .as_str()
                .is_some_and(|title| title.starts_with("monitor:"))
    });
    let monitor_item_id = tool["params"]["update"]["_meta"]["muse"]["itemId"]
        .as_str()
        .expect("monitor tool item id")
        .to_string();
    let feed = adapter.wait("a real monitor feed card", |frame| {
        frame["method"] == "session/update"
            && frame["params"]["sessionId"] == json!(session)
            && matches!(
                frame["params"]["update"]["sessionUpdate"].as_str(),
                Some("tool_call" | "tool_call_update")
            )
            && frame["params"]["update"]["_meta"]["muse"]["monitorId"].is_string()
    });
    let update = &feed["params"]["update"];
    assert_eq!(update["title"], json!("Monitor: Watch the build"), "{feed}");
    assert!(
        update["toolCallId"]
            .as_str()
            .is_some_and(|id| id.starts_with("monitor-")),
        "{feed}"
    );
    let monitor_id = update["_meta"]["muse"]["monitorId"]
        .as_str()
        .expect("monitor id");
    assert_eq!(monitor_id, monitor_item_id.as_str(), "{feed}");
    let completed = adapter.wait("the real monitor terminal", |frame| {
        frame["method"] == "session/update"
            && frame["params"]["sessionId"] == json!(session)
            && frame["params"]["update"]["sessionUpdate"] == json!("tool_call_update")
            && frame["params"]["update"]["_meta"]["muse"]["monitorId"] == json!(monitor_id)
            && frame["params"]["update"]["status"] == json!("completed")
    });
    assert!(
        completed["params"]["update"]["content"]
            .to_string()
            .contains("tick-"),
        "the feed carries observed output: {completed}"
    );
    adapter.finish();
}

/// The Muse release and full label the adapter reported for its host, read
/// from its own `host-ready` line.
fn adapter_host_release(adapter: &Adapter) -> ((u64, u64, u64), String) {
    let log = std::fs::read_to_string(&adapter.log).unwrap();
    let label = log
        .lines()
        .find_map(|line| line.split("host-ready server=").nth(1))
        .and_then(|rest| rest.split(' ').next())
        .unwrap_or_else(|| panic!("no host-ready line:\n{log}"))
        .to_string();
    let version = label.rsplit('/').next().unwrap();
    let parts: Vec<u64> = version
        .split(|c: char| !c.is_ascii_digit())
        .take(3)
        .map(|part| {
            part.parse()
                .unwrap_or_else(|_| panic!("unreadable host version {version:?}"))
        })
        .collect();
    assert_eq!(parts.len(), 3, "unreadable host version {version:?}");
    ((parts[0], parts[1], parts[2]), label)
}

/// Returns the adapter when the host is new enough, else closes it and
/// reports the skip. Feature tests use this instead of an assertion so CI's
/// older pinned builds report a skip, not a failure.
fn require_release(
    adapter: Adapter,
    release: (u64, u64, u64),
    want: (u64, u64, u64),
    test: &str,
) -> Option<Adapter> {
    if release < want {
        eprintln!("skipped {test}: host release {release:?} predates {want:?}");
        adapter.finish();
        return None;
    }
    Some(adapter)
}

/// The result of a session-branching request (`session/fork`,
/// `_session/sideChat`), or `None` after a skip when the host hits its known
/// branching gap. Muse 1.4.11's Linux build cannot read a file's creation
/// time, so it refuses to branch any session with "file birth time is
/// unavailable" (on GitHub's Ubuntu runners as well as locally, where 1.4.8
/// branches fine). That is a host bug, not adapter drift; only that exact
/// refusal from 1.4.11 or later is tolerated, and any other error still fails.
fn branch_result(adapter: Adapter, id: u64, test: &str) -> Option<(Adapter, Value)> {
    let response = adapter.response(id);
    if let Some(message) = response["error"]["message"].as_str()
        && message.contains("file birth time is unavailable")
        && adapter_host_release(&adapter).0 >= (1, 4, 11)
    {
        eprintln!("skipped {test}: this Muse build cannot branch sessions here ({message})");
        adapter.finish();
        return None;
    }
    assert!(
        response.get("error").is_none(),
        "request {id} failed: {response}"
    );
    Some((adapter, response["result"].clone()))
}

/// Whether this Muse release serves MSP `session/delete`: 1.4.1 added it
/// and 1.4.3 removed it.
fn serves_session_delete(release: (u64, u64, u64)) -> bool {
    ((1, 4, 1)..(1, 4, 3)).contains(&release)
}

/// Like `require_release`, for the releases that serve `session/delete`.
fn require_session_delete(
    adapter: Adapter,
    release: (u64, u64, u64),
    test: &str,
) -> Option<Adapter> {
    if release >= (1, 4, 3) {
        eprintln!("skipped {test}: host release {release:?} no longer serves session/delete");
        adapter.finish();
        return None;
    }
    require_release(adapter, release, (1, 4, 1), test)
}

/// The live host's own model catalog, fetched over a direct MSP handshake.
fn host_catalog(host: &Host) -> Vec<Value> {
    let catalog = probe_host(host, "model/list", json!({}));
    assert!(
        catalog.get("error").is_none(),
        "probe model/list: {catalog}"
    );
    catalog["result"]["models"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

/// The live host's response to one request, sent over a direct MSP
/// handshake in the same throwaway environment the adapter uses.
fn probe_host(host: &Host, method: &str, params: Value) -> Value {
    let home = host.dir.join("home");
    let mut command = Command::new(muse_cli());
    command.env_clear();
    for name in KEPT_ENV {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    if cfg!(target_os = "macos") {
        command.env("TBH_CREDENTIAL_BACKEND", "file");
    }
    let mut child = command
        .env("MUSE_NO_AUTO_UPDATE", "1")
        .env("XDG_CONFIG_HOME", host.dir.join("config"))
        .env("XDG_DATA_HOME", home.join(".local/share"))
        .env("XDG_STATE_HOME", home.join(".local/state"))
        .env("XDG_CACHE_HOME", home.join(".cache"))
        .env("HOME", &home)
        .current_dir(host.workspace())
        .arg("serve")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn a probe muse serve");
    let mut stdin = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let wait_for =
        |lines: &mut std::io::Lines<BufReader<std::process::ChildStdout>>, id: u64| -> Value {
            let deadline = Instant::now() + TIMEOUT;
            loop {
                assert!(
                    Instant::now() < deadline,
                    "probe host never answered request {id}"
                );
                let Some(Ok(line)) = lines.next() else {
                    panic!("probe host closed before answering request {id}");
                };
                let Ok(frame) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                if frame["id"] == id && frame.get("method").is_none() {
                    return frame;
                }
            }
        };
    writeln!(
        stdin,
        "{}",
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "clientInfo": {"name": "muse_acp_probe", "version": "0"},
            "capabilities": {"experimentalApi": true},
        }})
    )
    .unwrap();
    let init = wait_for(&mut lines, 1);
    assert!(init.get("error").is_none(), "probe initialize: {init}");
    writeln!(
        stdin,
        "{}",
        json!({"jsonrpc": "2.0", "method": "initialized", "params": {}})
    )
    .unwrap();
    writeln!(
        stdin,
        "{}",
        json!({"jsonrpc": "2.0", "id": 2, "method": method, "params": params})
    )
    .unwrap();
    let response = wait_for(&mut lines, 2);
    let _ = child.kill();
    let _ = child.wait();
    response
}

#[test]
fn session_delete_removes_a_fresh_session() {
    let test = "session_delete_removes_a_fresh_session";
    if !enabled(test) {
        return;
    }
    let host = Host::start(json!({"hello": {"text": "hello"}}), None);
    let adapter = Adapter::launch(&host);
    let (release, _) = adapter_host_release(&adapter);
    let Some(mut adapter) = require_session_delete(adapter, release, test) else {
        return;
    };
    let session = adapter.new_session(&host, json!([]));
    let id = adapter.prompt(&session, "say hello [[script:hello]]");
    assert_eq!(adapter.result(id)["stopReason"], "end_turn");
    let delete = adapter.request("session/delete", json!({"sessionId": session}));
    let response = adapter.response(delete);
    if let Some(error) = response.get("error") {
        // macOS Muse 1.4.2 can fail a fresh delete's cleanup after removing
        // some data; the adapter must surface the host's evidence rather than
        // claim the session was deleted. Any other failure is a regression.
        #[cfg(not(target_os = "macos"))]
        panic!("a fresh session must delete: {response} ({error})");
        #[cfg(target_os = "macos")]
        {
            let reason = error["data"]["reason"].as_str().unwrap_or("");
            let message = error["message"].as_str().unwrap_or("");
            match reason {
                // A background reminder observer can still be finishing, so
                // the host refuses the delete as busy.
                "writerBusy" | "quiescenceFailed" => assert!(
                    message.contains("work is still running"),
                    "busy refusal mapped: {error}"
                ),
                "cleanupIncomplete" => assert!(
                    message.contains("Some of its data may already be removed."),
                    "cleanup refusal mapped: {error}"
                ),
                other => panic!("unexpected fresh-delete refusal on macOS: {other} ({response})"),
            }
            adapter.finish();
            return;
        }
    }
    assert_eq!(response["result"], json!({}), "a fresh session must delete");
    let list = adapter.request(
        "session/list",
        json!({"cwd": host.workspace().to_string_lossy()}),
    );
    let listed = adapter.result(list);
    assert!(
        !listed["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["sessionId"] == session),
        "a deleted session must not be listed: {listed}"
    );
    let load = adapter.request(
        "session/load",
        json!({"sessionId": session, "cwd": host.workspace(), "mcpServers": []}),
    );
    let response = adapter.response(load);
    let error = response
        .get("error")
        .expect("loading a deleted session fails");
    assert_eq!(error["code"], -32002, "{error}");
    assert!(
        error["message"]
            .as_str()
            .unwrap_or("")
            .contains("may have been deleted"),
        "{error}"
    );
    adapter.finish();
}

#[test]
fn session_delete_of_an_earlier_run_reports_ownership() {
    let test = "session_delete_of_an_earlier_run_reports_ownership";
    if !enabled(test) {
        return;
    }
    let host = Host::start(json!({"hello": {"text": "hello"}}), None);
    let session = {
        let adapter = Adapter::launch(&host);
        let (release, _) = adapter_host_release(&adapter);
        let Some(mut adapter) = require_session_delete(adapter, release, test) else {
            return;
        };
        let session = adapter.new_session(&host, json!([]));
        let id = adapter.prompt(&session, "say hello [[script:hello]]");
        assert_eq!(adapter.result(id)["stopReason"], "end_turn");
        adapter.finish();
        session
    };
    // A second adapter run starts a new muse serve process, which cannot
    // always prove it owns the earlier process's logs. Muse 1.4.x either
    // refuses with `ownershipUnavailable` or, when the log is provably
    // ownerless, completes the delete; both are honest outcomes.
    let mut adapter = Adapter::launch(&host);
    let delete = adapter.request("session/delete", json!({"sessionId": session}));
    let response = adapter.response(delete);
    match response.get("error") {
        Some(error) => {
            assert_eq!(error["code"], -32603, "{error}");
            assert_eq!(error["data"]["reason"], "ownershipUnavailable", "{error}");
            assert!(
                error["message"]
                    .as_str()
                    .unwrap_or("")
                    .contains("cannot prove it owns"),
                "{error}"
            );
        }
        None => assert_eq!(response["result"], json!({}), "{response}"),
    }
    adapter.finish();
}

#[test]
fn session_delete_of_an_unknown_uuid_succeeds() {
    let test = "session_delete_of_an_unknown_uuid_succeeds";
    if !enabled(test) {
        return;
    }
    let host = Host::start(json!({}), None);
    let adapter = Adapter::launch(&host);
    let (release, _) = adapter_host_release(&adapter);
    let Some(mut adapter) = require_session_delete(adapter, release, test) else {
        return;
    };
    let _session = adapter.new_session(&host, json!([]));
    let ghost = "01a10c8b-2222-7333-8444-555566667777";
    let delete = adapter.request("session/delete", json!({"sessionId": ghost}));
    let response = adapter.response(delete);
    if release >= (1, 4, 2) {
        assert!(
            response.get("error").is_none(),
            "list filters prove a session never existed: {response}"
        );
        assert_eq!(response["result"], json!({}));
    } else {
        // 1.4.1 has no `session/list` filters, so the host's
        // `ownershipUnavailable` terminal cannot be told apart from a real
        // session it cannot prove it owns. Reporting the refusal is the
        // honest answer; claiming success could hide a kept session.
        let error = response
            .get("error")
            .expect("without list filters the absence cannot be proven");
        assert_eq!(error["data"]["reason"], "ownershipUnavailable", "{error}");
    }
    adapter.finish();
}

#[test]
fn session_delete_is_refused_once_the_host_drops_it() {
    let test = "session_delete_is_refused_once_the_host_drops_it";
    if !enabled(test) {
        return;
    }
    // Muse 1.4.3 answers `session/delete` with `methodNotFound`, so the
    // adapter must stop advertising delete and refuse it itself, keeping
    // the session.
    let host = Host::start(json!({"hello": {"text": "hello"}}), None);
    let adapter = Adapter::launch(&host);
    let (release, _) = adapter_host_release(&adapter);
    let Some(mut adapter) = require_release(adapter, release, (1, 4, 3), test) else {
        return;
    };
    // Muse itself, asked directly, does not serve the method. A later
    // release that serves it again fails here, so the gate gets revisited.
    let direct = probe_host(
        &host,
        "session/delete",
        json!({
            "sessionId": "01a10c8b-2222-7333-8444-555566667777",
            "commandId": "01a10c8b-3333-7444-8555-666677778888",
        }),
    );
    assert_eq!(direct["error"]["code"], -32601, "{direct}");
    let capabilities = adapter.result(1)["agentCapabilities"]["sessionCapabilities"].clone();
    assert!(
        capabilities.get("delete").is_none(),
        "delete must not be advertised: {capabilities}"
    );
    let session = adapter.new_session(&host, json!([]));
    let id = adapter.prompt(&session, "say hello [[script:hello]]");
    assert_eq!(adapter.result(id)["stopReason"], "end_turn");
    let delete = adapter.request("session/delete", json!({"sessionId": session}));
    let response = adapter.response(delete);
    let error = response.get("error").expect("delete is refused");
    assert_eq!(error["code"], -32601, "{error}");
    let list = adapter.request(
        "session/list",
        json!({"cwd": host.workspace().to_string_lossy()}),
    );
    let listed = adapter.result(list);
    assert!(
        listed["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["sessionId"] == session),
        "a refused delete must keep the session: {listed}"
    );
    adapter.finish();
}

#[test]
fn workspace_roots_let_muse_read_an_extra_directory() {
    let test = "workspace_roots_let_muse_read_an_extra_directory";
    if !enabled(test) {
        return;
    }
    let extra = std::env::temp_dir().join(format!(
        "muse-acp-live-extra-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&extra);
    std::fs::create_dir_all(&extra).unwrap();
    std::fs::write(extra.join("secret.txt"), "extra-root-secret\n").unwrap();
    let secret = extra.join("secret.txt");
    let host = Host::start(
        json!({"read": {"tool": {"name": "read_file", "arguments": {
            "path": secret.to_string_lossy(),
        }}}}),
        None,
    );
    let adapter = Adapter::launch(&host);
    let (release, _) = adapter_host_release(&adapter);
    let Some(mut adapter) = require_release(adapter, release, (1, 4, 1), test) else {
        return;
    };
    let id = adapter.request(
        "session/new",
        json!({
            "cwd": host.workspace(),
            "additionalDirectories": [extra],
            "mcpServers": [],
        }),
    );
    let session = adapter.result(id)["sessionId"]
        .as_str()
        .unwrap()
        .to_string();
    adapter.turn(&session, "read the secret [[script:read]]");
    let results = tool_results(&host);
    assert!(
        results
            .iter()
            .any(|result| result.contains("extra-root-secret")),
        "Muse's own read tool must see the extra root: {results:?}"
    );
    adapter.finish();
    let _ = std::fs::remove_dir_all(&extra);
}

#[test]
fn reasoning_selector_matches_the_live_model_catalog() {
    let test = "reasoning_selector_matches_the_live_model_catalog";
    if !enabled(test) {
        return;
    }
    let host = Host::start(json!({}), None);
    let mut adapter = Adapter::launch(&host);
    let session = adapter.new_session(&host, json!([]));
    let frame = adapter.wait("the session/new result", |frame| {
        frame["result"]["sessionId"] == session
    });
    let options = frame["result"]["configOptions"].as_array().unwrap();
    let model = options
        .iter()
        .find(|option| option["configId"] == "model" || option["id"] == "model")
        .unwrap()["currentValue"]
        .as_str()
        .unwrap()
        .to_string();
    let reasoning = options
        .iter()
        .find(|option| {
            option["configId"] == "reasoning_effort" || option["id"] == "reasoning_effort"
        })
        .unwrap();
    let values: Vec<&str> = reasoning["options"]
        .as_array()
        .unwrap()
        .iter()
        .map(|option| option["value"].as_str().unwrap())
        .collect();
    let catalog = host_catalog(&host);
    // Muse 1.4.14 synthesized a row for a configured model outside its
    // bundled catalog; 1.4.15 lists only the bundled rows, so the loopback
    // model may have none. The adapter then keeps the current model and,
    // like a row that cannot describe its tiers, offers the fixed list.
    let row = catalog.iter().find(|row| row["modelId"] == model.as_str());
    let want: Vec<&str> = match row.and_then(|row| row["variants"].as_array()) {
        Some(variants) => variants.iter().map(|v| v.as_str().unwrap()).collect(),
        None => vec![
            "none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra",
        ],
    };
    let have: Vec<&str> = values.iter().copied().filter(|v| *v != "default").collect();
    assert_eq!(
        have, want,
        "selector vs live catalog for {model}: {reasoning}"
    );
    assert_eq!(values[0], "default", "{reasoning}");
    adapter.finish();
}

#[test]
fn a_restarted_adapter_loads_the_session_with_its_history() {
    if !enabled("a_restarted_adapter_loads_the_session_with_its_history") {
        return;
    }
    let host = Host::start(json!({"hello": {"text": "loopback says hello"}}), None);
    let mut first = Adapter::launch(&host);
    let session = first.new_session(&host, json!([]));
    let id = first.prompt(&session, "remember this [[script:hello]]");
    first.result(id);
    first.finish();

    let mut second = Adapter::launch(&host);
    let id = second.request(
        "session/load",
        json!({"sessionId": session, "cwd": host.workspace(), "mcpServers": []}),
    );
    second.result(id);
    assert!(
        second.text("user_message_chunk").contains("remember this"),
        "{:?}",
        second.updates("user_message_chunk")
    );
    assert!(
        second
            .text("agent_message_chunk")
            .contains("loopback says hello"),
        "{:?}",
        second.updates("agent_message_chunk")
    );
    let id = second.prompt(&session, "and again [[script:hello]]");
    assert_eq!(second.result(id)["stopReason"], "end_turn");
    second.finish();
}

#[test]
fn an_editor_mcp_server_tool_asks_first_and_returns_its_output() {
    if !enabled("an_editor_mcp_server_tool_asks_first_and_returns_its_output") {
        return;
    }
    let host = Host::start(
        json!({"mcp": {"tool": {"name": "mcp__probe__secret_word", "arguments": {}}}}),
        None,
    );
    let mut adapter = Adapter::launch(&host);
    let session = adapter.new_session(
        &host,
        json!([{"name": "probe", "command": python(), "args": [fixture("mcp_probe.py")], "env": []}]),
    );
    let id = adapter.prompt(&session, "use the probe [[script:mcp]]");
    let permission = adapter.permission();
    assert_eq!(
        permission["params"]["toolCall"]["title"], "mcp__probe__secret_word",
        "{permission}"
    );
    adapter.choose(&permission, "allow_once");
    assert_eq!(adapter.result(id)["stopReason"], "end_turn");
    let output = adapter
        .updates("tool_call_update")
        .iter()
        .map(|update| update["content"].to_string())
        .collect::<String>();
    assert!(output.contains("pineapple"), "{output}");
    adapter.finish();
}

#[test]
fn the_editor_file_tools_read_and_edit_through_the_acp_client() {
    if !enabled("the_editor_file_tools_read_and_edit_through_the_acp_client") {
        return;
    }
    let host = Host::start(
        json!({
            "read": {"tool": {"name": "mcp__editor__read_text_file",
                              "arguments": {"path": "notes.txt"}}},
            "edit": {"tool": {"name": "mcp__editor__edit_text_file",
                              "arguments": {"path": "notes.txt", "old_string": "draft",
                                            "new_string": "final"}}},
        }),
        None,
    );
    std::fs::write(host.workspace().join("notes.txt"), "saved on disk\n").unwrap();
    let mut adapter = Adapter::launch_with(
        &host,
        json!({"fs": {"readTextFile": true, "writeTextFile": true}}),
    );
    let session = adapter.new_session(&host, json!([]));
    let notes = host.workspace().join("notes.txt");

    // A read returns the editor's unsaved text, not the file on disk.
    let id = adapter.prompt(&session, "read the notes [[script:read]]");
    let permission = adapter.permission();
    assert!(
        permission["params"]["toolCall"]["title"]
            .as_str()
            .is_some_and(|title| title.starts_with("mcp__editor__read_text_file")),
        "{permission}"
    );
    adapter.choose(&permission, "allow_once");
    let read = adapter.wait("fs/read_text_file", |frame| {
        frame["method"] == "fs/read_text_file"
    });
    assert_eq!(read["params"]["sessionId"], session.as_str(), "{read}");
    assert_eq!(read["params"]["path"], notes.to_str().unwrap(), "{read}");
    adapter.send(json!({"jsonrpc": "2.0", "id": read["id"],
                        "result": {"content": "an unsaved draft\n"}}));
    assert_eq!(adapter.result(id)["stopReason"], "end_turn");
    let results = tool_results(&host);
    assert!(
        results
            .iter()
            .any(|output| output.contains("an unsaved draft")),
        "the model read the editor's text: {results:?}"
    );

    // An edit works on the editor's text and writes the result back.
    let id = adapter.prompt(&session, "fix the notes [[script:edit]]");
    let first = permission["id"].clone();
    let permission = adapter.wait("the edit's permission request", |frame| {
        frame["method"] == "session/request_permission" && frame["id"] != first
    });
    assert!(
        permission["params"]["toolCall"]["title"]
            .as_str()
            .is_some_and(|title| title.starts_with("mcp__editor__edit_text_file")),
        "{permission}"
    );
    adapter.choose(&permission, "allow_once");
    let edit_read = adapter.wait("the edit's fs/read_text_file", |frame| {
        frame["method"] == "fs/read_text_file" && frame["id"] != read["id"]
    });
    adapter.send(json!({"jsonrpc": "2.0", "id": edit_read["id"],
                        "result": {"content": "an unsaved draft\n"}}));
    let write = adapter.wait("fs/write_text_file", |frame| {
        frame["method"] == "fs/write_text_file"
    });
    assert_eq!(write["params"]["path"], notes.to_str().unwrap(), "{write}");
    assert_eq!(write["params"]["content"], "an unsaved final\n", "{write}");
    adapter.send(json!({"jsonrpc": "2.0", "id": write["id"], "result": null}));
    assert_eq!(adapter.result(id)["stopReason"], "end_turn");
    let diff = adapter
        .updates("tool_call_update")
        .iter()
        .flat_map(|update| update["content"].as_array().cloned().unwrap_or_default())
        .find(|content| content["type"] == "diff")
        .expect("the edit's card carries a diff");
    assert_eq!(diff["oldText"], "an unsaved draft\n", "{diff}");
    assert_eq!(diff["newText"], "an unsaved final\n", "{diff}");
    assert_eq!(
        std::fs::read_to_string(&notes).unwrap(),
        "saved on disk\n",
        "the editor, not the adapter or Muse, writes the file"
    );
    adapter.finish();
}

#[test]
fn the_editor_terminal_runs_a_command_through_the_acp_client() {
    if !enabled("the_editor_terminal_runs_a_command_through_the_acp_client") {
        return;
    }
    let host = Host::start(
        json!({"run": {"tool": {"name": "mcp__editor__run_in_terminal",
                                "arguments": {"command": "cargo --version"}}}}),
        None,
    );
    let mut adapter = Adapter::launch_with(&host, json!({"terminal": true}));
    let session = adapter.new_session(&host, json!([]));
    let id = adapter.prompt(&session, "show the cargo version [[script:run]]");
    let permission = adapter.permission();
    let card = permission["params"]["toolCall"]["toolCallId"].clone();
    // The prompt names the command, at once or (Muse 1.4.8) by a retitle of
    // its card when the arguments arrive.
    adapter.wait("a prompt that names the command", |frame| {
        let titled = |title: &Value| {
            title
                .as_str()
                .is_some_and(|title| title == "mcp__editor__run_in_terminal: cargo --version")
        };
        (frame["method"] == "session/request_permission"
            && titled(&frame["params"]["toolCall"]["title"]))
            || (frame["params"]["update"]["toolCallId"] == card
                && titled(&frame["params"]["update"]["title"]))
    });
    adapter.choose(&permission, "allow_once");
    let create = adapter.wait("terminal/create", |frame| {
        frame["method"] == "terminal/create"
    });
    assert_eq!(create["params"]["sessionId"], session.as_str(), "{create}");
    assert_eq!(
        create["params"]["command"],
        if cfg!(windows) {
            "powershell.exe"
        } else {
            "bash"
        },
        "{create}"
    );
    assert_eq!(
        create["params"]["args"].as_array().unwrap().last().unwrap(),
        "cargo --version"
    );
    assert_eq!(
        create["params"]["cwd"],
        host.workspace().to_str().unwrap(),
        "{create}"
    );
    adapter.send(json!({"jsonrpc": "2.0", "id": create["id"], "result": {"terminalId": "t-live"}}));
    let wait = adapter.wait("terminal/wait_for_exit", |frame| {
        frame["method"] == "terminal/wait_for_exit"
    });
    adapter.send(json!({"jsonrpc": "2.0", "id": wait["id"], "result": {"exitCode": 0}}));
    let output = adapter.wait("terminal/output", |frame| {
        frame["method"] == "terminal/output"
    });
    adapter.send(json!({"jsonrpc": "2.0", "id": output["id"],
                        "result": {"output": "cargo 1.99.0\n", "truncated": false}}));
    let release = adapter.wait("terminal/release", |frame| {
        frame["method"] == "terminal/release"
    });
    adapter.send(json!({"jsonrpc": "2.0", "id": release["id"], "result": null}));
    assert_eq!(adapter.result(id)["stopReason"], "end_turn");
    let results = tool_results(&host);
    assert!(
        results
            .iter()
            .any(|output| output.contains("cargo 1.99.0") && output.contains("[exit code 0]")),
        "the model got the terminal's output and exit status: {results:?}"
    );
    let embedded = adapter
        .updates("tool_call_update")
        .iter()
        .any(|update| update["content"][0]["terminalId"] == "t-live");
    assert!(embedded, "the card shows the editor terminal");
    adapter.finish();
}

#[test]
fn a_saved_auto_review_profile_still_sends_approvals_to_the_editor() {
    if !enabled("a_saved_auto_review_profile_still_sends_approvals_to_the_editor") {
        return;
    }
    let host = Host::start(json!({"shell": shell_step()}), Some(":auto-review"));
    let saved = host.settings();
    let mut adapter = Adapter::launch(&host);
    let session = adapter.new_session(&host, json!([]));
    let id = adapter.prompt(&session, "write it [[script:shell]]");
    let permission = adapter.permission();
    adapter.choose(&permission, "reject_once");
    assert_eq!(adapter.result(id)["stopReason"], "end_turn");
    adapter.finish();
    assert_eq!(host.settings(), saved, "saved settings must not change");
}

#[test]
fn auto_review_decides_a_shell_approval_against_a_real_host() {
    let test = "auto_review_decides_a_shell_approval_against_a_real_host";
    if !enabled(test) {
        return;
    }
    // The reviewer host runs a real `muse serve` too, so its turn must use the
    // same `input` shape the schema requires. The guardian marker routes this
    // reply to the reviewer and `[[script:shell]]` to the agent.
    let allow = json!({"text":
        "{\"risk_level\":\"low\",\"user_authorization\":\"high\",\"outcome\":\"allow\",\"rationale\":\"Routine workspace command.\"}"});
    let host = Host::start(json!({"shell": shell_step(), "review": allow}), None);
    let adapter = Adapter::launch(&host);
    let (release, _) = adapter_host_release(&adapter);
    // Through Muse 1.4.1 the reviewer host's own background reminder checks
    // hold the review turn open, so it never completes and every review times
    // out and denies. 1.4.2 settles the turn, and Auto-review is documented as
    // requiring 1.4.2 or newer.
    let Some(mut adapter) = require_release(adapter, release, (1, 4, 2), test) else {
        return;
    };
    let session = adapter.new_session(&host, json!([]));
    let set = adapter.request(
        "session/set_config_option",
        json!({"sessionId": session, "configId": "auto_review", "value": "on"}),
    );
    adapter.result(set);
    let id = adapter.prompt(&session, "write it [[script:shell]]");
    // The turn only ends once the reviewer has decided. If the reviewer host
    // rejects the review turn, the adapter denies the approval instead.
    let result = adapter.result(id);
    assert_eq!(result["stopReason"], "end_turn", "{result}");
    {
        let output = adapter.frames.0.lock().unwrap();
        assert!(
            !output
                .frames
                .iter()
                .any(|frame| frame["method"] == "session/request_permission"),
            "auto-review must decide without prompting the editor: {:#?}",
            output.frames
        );
    }
    let log = std::fs::read_to_string(&adapter.log).unwrap_or_default();
    assert!(
        log.contains("auto-review allow"),
        "the reviewer's decision is logged:\n{log}"
    );
    assert_eq!(
        std::fs::read_to_string(host.workspace().join("approved.txt"))
            .ok()
            .as_deref(),
        Some("approved"),
        "the reviewer-approved command ran"
    );
    adapter.finish();
}

/// The replies the provider sent, one per model call.
fn replies(host: &Host) -> Vec<Value> {
    std::fs::read_to_string(host.dir.join("provider.log"))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .map(|call| call["reply"].clone())
        .collect()
}

/// Waits until the model has been called with a last input item whose text
/// contains `needle`.
fn wait_for_model_input(host: &Host, needle: &str) {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let seen = std::fs::read_to_string(host.dir.join("provider.log"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .any(|call| {
                call["last"]["text"]
                    .as_str()
                    .is_some_and(|text| text.contains(needle))
            });
        if seen {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the model never received {needle:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Byte length of the provider log, for scoping a later assertion to calls
/// made after this point.
fn provider_log_len(host: &Host) -> usize {
    std::fs::metadata(host.dir.join("provider.log"))
        .map(|meta| meta.len() as usize)
        .unwrap_or(0)
}

/// The tool results Muse returned to the model after `since` bytes of the
/// provider log, one per model call that followed a tool call.
fn tool_results_since(host: &Host, since: usize) -> Vec<String> {
    let log = std::fs::read(host.dir.join("provider.log")).unwrap_or_default();
    String::from_utf8_lossy(log.get(since..).unwrap_or_default())
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|call| call["last"]["type"] == "function_call_output")
        .map(|call| call["last"]["output"].to_string())
        .collect()
}

/// The tool results Muse returned to the model, one per model call that
/// followed a tool call.
fn tool_results(host: &Host) -> Vec<String> {
    tool_results_since(host, 0)
}

/// The adapter's `elicitation/create` form whose schema asks for `field`.
fn form(adapter: &Adapter, field: &str) -> Value {
    adapter.wait(&format!("a form asking for {field}"), |frame| {
        frame["method"] == "elicitation/create"
            && frame["params"]["requestedSchema"]["properties"]
                .get(field)
                .is_some()
    })
}

#[test]
fn a_user_input_question_becomes_an_editor_form_and_the_answer_reaches_muse() {
    if !enabled("a_user_input_question_becomes_an_editor_form_and_the_answer_reaches_muse") {
        return;
    }
    // Muse offers request_user_input only to a client that can show forms.
    let host = Host::start(
        json!({"ask": {"tool": {"name": "request_user_input", "arguments": {"questions": [{
            "id": "color",
            "header": "Color",
            "question": "Which color should the notes use?",
            "options": [
                {"label": "Blue (Recommended)", "description": "Calm."},
                {"label": "Red", "description": "Loud."},
            ],
        }]}}}}),
        None,
    );
    let mut adapter = Adapter::launch_with(&host, json!({"elicitation": {"form": {}}}));
    let session = adapter.new_session(&host, json!([]));
    let prompt = adapter.prompt(&session, "ask me [[script:ask]]");
    let question = form(&adapter, "q0");
    assert!(
        question["params"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("Which color should the notes use?")),
        "{question}"
    );
    let red = question["params"]["requestedSchema"]["properties"]["q0"]["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .find(|choice| {
            choice["const"]
                .as_str()
                .is_some_and(|label| label.contains("Red"))
        })
        .map(|choice| choice["const"].clone())
        .unwrap_or_else(|| panic!("no Red choice in {question}"));
    adapter.send(json!({
        "jsonrpc": "2.0",
        "id": question["id"],
        "result": {"action": "accept", "content": {"q0": red}},
    }));
    let result = adapter.result(prompt);
    assert_eq!(result["stopReason"], "end_turn", "{result}");
    let results = tool_results(&host);
    assert!(
        results.iter().any(|output| output.contains("Red")),
        "Muse returns the chosen answer to the model: {results:?}"
    );
    adapter.finish();
}

#[test]
fn stopping_a_staged_question_interrupts_with_the_confirmed_answer() {
    let test = "stopping_a_staged_question_interrupts_with_the_confirmed_answer";
    if !enabled(test) {
        return;
    }
    // userInput/interrupt arrived in Muse 1.4.3 (ADR 45450 D1): it settles
    // the open prompt with the confirmed partial answers and stops the turn.
    // ACP forms are atomic, so the two questions arrive as two staged forms
    // and the first answer is held until the stop carries it.
    let host = Host::start(
        json!({"ask": {"tool": {"name": "request_user_input", "arguments": {"questions": [
            {"id": "color", "header": "Color",
             "question": "Which color should the notes use?",
             "options": [{"label": "Blue (Recommended)"}, {"label": "Red"}]},
            {"id": "size", "header": "Size", "question": "Which size?",
             "options": [{"label": "Small"}, {"label": "Large"}]},
        ]}}}}),
        None,
    );
    let adapter = Adapter::launch_with(&host, json!({"elicitation": {"form": {}}}));
    let (release, _) = adapter_host_release(&adapter);
    let Some(mut adapter) = require_release(adapter, release, (1, 4, 3), test) else {
        return;
    };
    let session = adapter.new_session(&host, json!([]));
    let prompt = adapter.prompt(&session, "ask me [[script:ask]]");
    let first = form(&adapter, "q0");
    assert!(
        first["params"]["requestedSchema"]["properties"]
            .get("q1")
            .is_none(),
        "questions are staged one at a time: {first}"
    );
    let red = first["params"]["requestedSchema"]["properties"]["q0"]["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .find(|choice| {
            choice["const"]
                .as_str()
                .is_some_and(|label| label.contains("Red"))
        })
        .map(|choice| choice["const"].clone())
        .unwrap_or_else(|| panic!("no Red choice in {first}"));
    adapter.send(json!({
        "jsonrpc": "2.0",
        "id": first["id"],
        "result": {"action": "accept", "content": {"q0": red}},
    }));
    let second = form(&adapter, "q1");
    assert!(
        second["params"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("Question 2 of 2")),
        "the staged walk reports its position: {second}"
    );
    // Stop while the second question waits: the held answer rides the
    // interrupt, and the host stops the turn with it.
    adapter.send(json!({
        "jsonrpc": "2.0",
        "method": "session/cancel",
        "params": {"sessionId": session},
    }));
    let result = adapter.result(prompt);
    assert_eq!(result["stopReason"], "cancelled", "{result}");
    // The turn stops before the model is called again, so the confirmed
    // answer lives on the interrupted tool result in the stored session
    // rather than in a later provider request.
    let read = probe_host(
        &host,
        "session/read",
        json!({"sessionId": session, "excludeItems": false}),
    );
    assert!(read.get("error").is_none(), "session/read: {read}");
    let read = read.to_string();
    assert!(
        read.contains("selected_label") && read.contains("Red"),
        "Muse records the confirmed partial answer on the interrupted result: {read}"
    );
    adapter.finish();
}

/// `_session/hooks` returns the host's `hook/list` rows once the client
/// negotiates the `hooks` extension. `hook/list` arrived in Muse 1.4.4.
#[test]
fn session_hook_reads_reach_a_real_host_when_negotiated() {
    let test = "session_hook_reads_reach_a_real_host_when_negotiated";
    if !enabled(test) {
        return;
    }
    let host = Host::start(json!({"hello": {"text": "hello"}}), None);
    let adapter = Adapter::launch_with(&host, json!({"_meta": {"muse": {"hooks": true}}}));
    let (release, _) = adapter_host_release(&adapter);
    let Some(mut adapter) = require_release(adapter, release, (1, 4, 4), test) else {
        return;
    };
    let session = adapter.new_session(&host, json!([]));
    let read = adapter.request("_session/hooks", json!({"sessionId": session}));
    let result = adapter.result(read);
    assert!(
        result["hooks"].is_array(),
        "the host's hook rows come back: {result}"
    );
    adapter.finish();
}

/// A local video resource link uploads to the real host's video store and
/// reaches the turn as a `video` part. `media/upload` arrived in Muse 1.4.4,
/// so older CI pins skip.
#[test]
fn video_resource_links_reach_a_real_host() {
    let test = "video_resource_links_reach_a_real_host";
    if !enabled(test) {
        return;
    }
    let host = Host::start(json!({"hello": {"text": "hello"}}), None);
    let adapter = Adapter::launch(&host);
    let (release, _) = adapter_host_release(&adapter);
    let Some(mut adapter) = require_release(adapter, release, (1, 4, 4), test) else {
        return;
    };
    let session = adapter.new_session(&host, json!([]));
    let clip = host.workspace().join("clip.mp4");
    std::fs::write(&clip, vec![7u8; 300_000]).expect("write the video fixture");
    let path = clip.display().to_string().replace('\\', "/");
    let uri = if cfg!(windows) {
        format!("file:///{path}")
    } else {
        format!("file://{path}")
    };
    let id = adapter.request(
        "session/prompt",
        json!({"sessionId": session, "prompt": [
            {"type": "text", "text": "watch [[script:hello]]"},
            {"type": "resource_link", "uri": uri, "name": "clip.mp4",
             "mimeType": "video/mp4"},
        ]}),
    );
    let response = adapter.response(id);
    if response.get("result").is_some() {
        assert_eq!(response["result"]["stopReason"], "end_turn", "{response}");
    } else {
        // The loopback provider serves only the model endpoints, so the
        // host's own attempt to ship the uploaded video to a Files API is
        // the observable proof that the upload and the video part were
        // accepted; a host-side upload failure would have failed earlier.
        // Both failures happen after the host accepted the upload and built
        // the video part: 1.4.6 tries to ship it to the model provider's
        // Files API (which the loopback provider does not serve), and older
        // builds gate video input behind TBH_VIDEO_INPUT_ENABLED. An
        // upload-side failure would have failed earlier with the chunk text.
        let message = response["error"]["message"].as_str().unwrap_or_default();
        assert!(
            message.contains("Files API") || message.contains("video input is disabled"),
            "the video reached the turn: {response}"
        );
    }
    adapter.finish();
}

/// The opt-in computer-use surfaces reach a real host. The extension either
/// answers with session setup and settings or the CUA gate answers its typed
/// refusal. On Muse 1.4.7+ the ordinary `/cua host` command either renders
/// host state or reports the independent host grant/gate posture; `/cua host
/// check` additionally accepts the host's typed runtime-busy refusal.
#[test]
fn computer_use_reads_reach_a_real_host_when_negotiated() {
    let test = "computer_use_reads_reach_a_real_host_when_negotiated";
    if !enabled(test) {
        return;
    }
    let host = Host::start(json!({"hello": {"text": "hello"}}), None);
    let adapter = Adapter::launch_with(&host, json!({"_meta": {"muse": {"computerUse": true}}}));
    let (release, _) = adapter_host_release(&adapter);
    let Some(mut adapter) = require_release(adapter, release, (1, 4, 6), test) else {
        return;
    };
    let session = adapter.new_session(&host, json!([]));
    let log = std::fs::read_to_string(&adapter.log).unwrap();
    assert!(
        log.contains("client negotiated computer-use setup"),
        "{log}"
    );
    let id = adapter.request("_session/computerUse", json!({"sessionId": session}));
    let response = adapter.response(id);
    if response.get("error").is_some() {
        // Either the host withheld the grant on this platform (the adapter
        // stays dark) or the CUA gate answered its typed refusal.
        match response["error"]["code"].as_i64() {
            Some(-32601) => {}
            Some(-32033) => assert_eq!(
                response["error"]["data"]["kind"],
                json!("computerUseUnavailable"),
                "{response}"
            ),
            _ => panic!("unexpected computer-use refusal: {response}"),
        }
    } else {
        assert!(
            response["result"]["setup"].is_object() && response["result"]["settings"].is_object(),
            "{response}"
        );
        if release >= (1, 4, 8) {
            let id = adapter.request(
                "_session/computerUse",
                json!({"sessionId": session, "installed": true}),
            );
            let response = adapter.response(id);
            assert!(
                response.get("error").is_none(),
                "the granted host serves the installed-app read: {response}"
            );
            assert!(
                response["result"]["settings"]["apps"].is_array()
                    && response["result"]["settings"]["installedApps"].is_array(),
                "1.4.8 computer-use settings expose app and installed-app rows: {response}"
            );
            let id = adapter.prompt(&session, "/cua apps");
            let response = adapter.response(id);
            assert!(
                response.get("error").is_none(),
                "the installed-app picker command succeeds after the same read: {response}"
            );
            assert_eq!(response["result"]["stopReason"], "end_turn", "{response}");

            // A harmless isolated-profile grant must appear in the returned
            // settings, proving this frame came from the app patch.
            let probe = "com.brokkai.muse-acp.live-probe";
            let id = adapter.prompt(&session, &format!("/cua app {probe} alwaysAllow"));
            let response = adapter.response(id);
            if let Some(error) = response.get("error") {
                assert!(
                    matches!(error["code"].as_i64(), Some(-32030 | -32033)),
                    "unexpected app patch refusal: {response}"
                );
            } else {
                assert_eq!(response["result"]["stopReason"], "end_turn", "{response}");
                let patched = adapter.wait("computer-use app patch text", |frame| {
                    frame["method"] == "session/update"
                        && frame["params"]["sessionId"] == json!(session)
                        && frame["params"]["update"]["sessionUpdate"] == "agent_message_chunk"
                        && frame["params"]["update"]["content"]["text"]
                            .as_str()
                            .is_some_and(|text| {
                                text.contains(probe) && text.contains("alwaysAllow")
                            })
                });
                assert!(
                    patched["params"]["update"]["content"]["text"]
                        .as_str()
                        .is_some_and(|text| text.starts_with("Computer use settings:")),
                    "{patched}"
                );
            }
        }
    }
    if release >= (1, 4, 7) {
        let id = adapter.prompt(&session, "/cua host");
        let response = adapter.response(id);
        if let Some(error) = response.get("error") {
            match error["code"].as_i64() {
                Some(-32601) => assert!(
                    error["message"]
                        .as_str()
                        .is_some_and(|message| message.contains("computerUseHostSetup")),
                    "the host grant must be named: {response}"
                ),
                Some(-32033) => assert_eq!(
                    error["data"]["kind"],
                    json!("computerUseUnavailable"),
                    "{response}"
                ),
                _ => panic!("unexpected host computer-use refusal: {response}"),
            }
        } else {
            assert_eq!(
                response["result"]["stopReason"],
                json!("end_turn"),
                "host status settles as an ordinary command: {response}"
            );
            adapter.wait("host computer-use status text", |frame| {
                frame["method"] == "session/update"
                    && frame["params"]["sessionId"] == json!(session)
                    && frame["params"]["update"]["sessionUpdate"] == "agent_message_chunk"
                    && frame["params"]["update"]["content"]["text"]
                        .as_str()
                        .is_some_and(|text| text.starts_with("Host computer use setup:"))
            });

            let id = adapter.prompt(&session, "/cua host check");
            let response = adapter.response(id);
            if let Some(error) = response.get("error") {
                match error["code"].as_i64() {
                    Some(-32030) => {
                        assert_eq!(
                            error["data"]["kind"],
                            json!("commandRejected"),
                            "{response}"
                        );
                        assert_eq!(error["data"]["reason"], json!("runtime_busy"), "{response}");
                    }
                    Some(-32033) => assert_eq!(
                        error["data"]["kind"],
                        json!("computerUseUnavailable"),
                        "{response}"
                    ),
                    _ => panic!("unexpected host check refusal: {response}"),
                }
            } else {
                assert_eq!(
                    response["result"]["stopReason"],
                    json!("end_turn"),
                    "host check settles as an ordinary command: {response}"
                );
                adapter.wait("host computer-use check text", |frame| {
                    frame["method"] == "session/update"
                        && frame["params"]["sessionId"] == json!(session)
                        && frame["params"]["update"]["sessionUpdate"] == "agent_message_chunk"
                        && frame["params"]["update"]["content"]["text"]
                            .as_str()
                            .is_some_and(|text| text.starts_with("Host computer use check:"))
                });
            }
        }
    }
    adapter.finish();
}

/// `_session/plugins` reads the real host's installed-plugin inventory
/// (`plugin/list`, Muse 1.4.4+); on 1.4.6 a refused marketplace removal keeps
/// the host's typed error.
#[test]
fn plugin_inventory_and_typed_refusals_reach_a_real_host() {
    let test = "plugin_inventory_and_typed_refusals_reach_a_real_host";
    if !enabled(test) {
        return;
    }
    let host = Host::start(json!({"hello": {"text": "hello"}}), None);
    let adapter = Adapter::launch_with(&host, json!({"_meta": {"muse": {"plugins": true}}}));
    let (release, _) = adapter_host_release(&adapter);
    let Some(mut adapter) = require_release(adapter, release, (1, 4, 4), test) else {
        return;
    };
    let session = adapter.new_session(&host, json!([]));
    let read = adapter.request("_session/plugins", json!({"sessionId": session}));
    let result = adapter.result(read);
    assert!(
        result["plugins"].is_array(),
        "the host's plugin rows come back: {result}"
    );
    if release >= (1, 4, 6) {
        let id = adapter.request(
            "session/prompt",
            json!({"sessionId": session, "prompt": [{
                "type": "text",
                "text": "/plugin marketplace remove no-such-marketplace-muse-acp",
            }]}),
        );
        let response = adapter.response(id);
        assert_eq!(response["error"]["code"], json!(-32034), "{response}");
        assert_eq!(
            response["error"]["data"]["kind"],
            json!("marketplaceNotFound"),
            "{response}"
        );
    }
    if release >= (1, 4, 24) {
        let id = adapter.request(
            "session/prompt",
            json!({"sessionId": session, "prompt": [{
                "type": "text",
                "text": "/plugin list",
            }]}),
        );
        let response = adapter.response(id);
        assert!(
            response["result"]["messageId"].is_string()
                || response["result"]["stopReason"] == json!("end_turn"),
            "plugin list settles as an ordinary command: {response}"
        );
        adapter.wait("the real plugin inventory text", |frame| {
            frame["method"] == "session/update"
                && frame["params"]["sessionId"] == json!(session)
                && frame["params"]["update"]["sessionUpdate"] == "agent_message_chunk"
                && frame["params"]["update"]["content"]["text"]
                    .as_str()
                    .is_some_and(|text| {
                        text == "No Muse plugins are installed for this session."
                            || text.starts_with("Installed Muse plugins (")
                    })
        });

        let id = adapter.request(
            "session/prompt",
            json!({"sessionId": session, "prompt": [{
                "type": "text",
                "text": "/plugin remove no-such-muse-acp-plugin",
            }]}),
        );
        let response = adapter.response(id);
        let error = &response["error"];
        assert!(
            (error["code"] == json!(-32035) && error["data"]["kind"] == json!("pluginNotFound"))
                // The gate's name is the host's (`pluginMutations` through
                // Muse 1.4.26, `tui_plugins` on 1.4.28); the adapter forwards
                // whichever one it reports.
                || (error["code"] == json!(-32601)
                    && error["data"]["gate"]
                        .as_str()
                        .is_some_and(|gate| !gate.is_empty()))
                || (error["code"] == json!(-32603)
                    && error["message"]
                        .as_str()
                        .is_some_and(|message| message
                            .contains("plugin/remove is not available on this host"))),
            "a refused removal keeps the host's typed plugin or gate refusal: {response}"
        );
    }
    adapter.finish();
}

/// Resuming with AIR async tasks negotiated asks the real host for its
/// authoritative `task/list` inventory. `task/list` arrived in Muse 1.4.6,
/// so older CI pins skip.
#[test]
fn task_list_seeds_the_async_task_inventory_after_resume() {
    let test = "task_list_seeds_the_async_task_inventory_after_resume";
    if !enabled(test) {
        return;
    }
    let host = Host::start(json!({"hello": {"text": "hello"}}), None);
    let adapter = Adapter::launch_with(
        &host,
        json!({"_meta": {"jetbrains": {"air": {"version": 1, "capabilities": ["asyncTasks"]}}}}),
    );
    let (release, _) = adapter_host_release(&adapter);
    let Some(mut adapter) = require_release(adapter, release, (1, 4, 6), test) else {
        return;
    };
    let session = adapter.new_session(&host, json!([]));
    let resume = adapter.request(
        "session/resume",
        json!({"sessionId": session, "cwd": host.workspace(), "mcpServers": []}),
    );
    let _ = adapter.result(resume);
    // A fresh session has no running work, so the host's answer is the empty
    // inventory; the point is that the authoritative read happens and
    // settles the resume.
    let log = std::fs::read_to_string(&adapter.log).unwrap();
    assert!(
        log.contains("task/list seeded 0 async task(s)"),
        "the resume seeds from task/list:\n{log}"
    );
    adapter.finish();
}

/// `_session/sideChat` opens a side chat from a loaded session; the side's
/// provenance names its source, and it attaches as an ordinary session.
/// `session/sideChat` arrived in Muse 1.4.4, so older CI pins skip.
#[test]
fn side_chat_reaches_a_real_host_and_attaches_with_provenance() {
    let test = "side_chat_reaches_a_real_host_and_attaches_with_provenance";
    if !enabled(test) {
        return;
    }
    let host = Host::start(json!({"hello": {"text": "hello"}}), None);
    let adapter = Adapter::launch_with(&host, json!({"_meta": {"muse": {"sideChat": true}}}));
    let (release, _) = adapter_host_release(&adapter);
    let Some(mut adapter) = require_release(adapter, release, (1, 4, 4), test) else {
        return;
    };
    let session = adapter.new_session(&host, json!([]));
    let id = adapter.request("_session/sideChat", json!({"sessionId": session}));
    let Some((mut adapter, result)) = branch_result(adapter, id, test) else {
        return;
    };
    let side = result["sessionId"]
        .as_str()
        .unwrap_or_else(|| panic!("the extension names the side: {result}"))
        .to_string();
    assert_ne!(side, session, "{result}");
    assert_eq!(result["sideFrom"]["sessionId"], json!(session), "{result}");
    let announced = adapter.wait("the side's provenance", |frame| {
        frame["method"] == "session/update"
            && frame["params"]["sessionId"] == json!(side)
            && frame["params"]["update"]["_meta"]["muse"]["sideFrom"]["sessionId"] == json!(session)
    });
    assert!(announced["params"]["update"]["sessionUpdate"] == "session_info_update");
    // The side attaches through the ordinary resume path and serves a turn.
    let resume = adapter.request(
        "session/resume",
        json!({"sessionId": side, "cwd": host.workspace(), "mcpServers": []}),
    );
    let attached = adapter.result(resume);
    assert_eq!(attached["_meta"]["mspSessionId"], json!(side), "{attached}");
    let turn = adapter.prompt(&side, "say hello [[script:hello]]");
    assert_eq!(adapter.result(turn)["stopReason"], "end_turn");
    adapter.finish();
}

/// `/skill-activation` writes one skill's activation through
/// `skill/setActivation`. Muse 1.4.4 added the method, so older CI pins skip.
#[test]
fn skill_activation_reaches_a_real_host() {
    let test = "skill_activation_reaches_a_real_host";
    if !enabled(test) {
        return;
    }
    let host = Host::start(json!({"hello": {"text": "hello"}}), None);
    // A user skill gives the write a deterministic target. Stock Muse builds
    // also list bundled and plugin skills, and a plugin's catalog shortcut is
    // not necessarily the selector its `skill/setActivation` resolves.
    let skill_id = "loopback-activation";
    let skill = host.dir.join("config/muse/skills").join(skill_id);
    std::fs::create_dir_all(&skill).expect("create the activation skill directory");
    std::fs::write(
        skill.join("SKILL.md"),
        format!("---\nname: {skill_id}\ndescription: Loopback activation skill\n---\nSay hello.\n"),
    )
    .expect("write the activation skill");
    let adapter = Adapter::launch(&host);
    let (release, _) = adapter_host_release(&adapter);
    let Some(mut adapter) = require_release(adapter, release, (1, 4, 4), test) else {
        return;
    };
    let session = adapter.new_session(&host, json!([]));
    let commands = adapter.wait("the command catalog", |frame| {
        frame["method"] == "session/update"
            && frame["params"]["update"]["sessionUpdate"] == "available_commands_update"
    });
    let available = commands["params"]["update"]["availableCommands"]
        .as_array()
        .expect("commands");
    assert!(
        available.iter().any(|command| command["name"] == skill_id),
        "the user skill is in the catalog: {commands}"
    );
    // The write must carry the row's own scope. The user skill lives under
    // the throwaway config root, so `user` is the scope the host accepts.
    let id = adapter.request(
        "session/prompt",
        json!({"sessionId": session, "prompt": [{
            "type": "text",
            "text": format!("/skill-activation {skill_id} userInvocableOnly user"),
        }]}),
    );
    let response = adapter.response(id);
    assert!(
        response.get("result").is_some(),
        "the user-scope activation write was refused: {response}"
    );

    // Muse 1.4.25+ ships plugin skills. When one is listed, a plugin-scope
    // write through its catalog shortcut must reach the host too; the adapter
    // names the canonical `plugin:<pluginId>:<skillId>` selector for it.
    if available
        .iter()
        .any(|command| command["name"] == "3d-asset-generation")
    {
        let id = adapter.request(
            "session/prompt",
            json!({"sessionId": session, "prompt": [{
                "type": "text",
                "text": "/skill-activation 3d-asset-generation userInvocableOnly plugin",
            }]}),
        );
        let response = adapter.response(id);
        assert!(
            response.get("result").is_some(),
            "the plugin-scope activation write was refused: {response}"
        );
    }
    adapter.finish();
}

/// A user skill's declared name (`SKILL.md` `metadata.display-name`) reaches
/// the ACP command catalog as `_meta.muse.title`, and a skill that declares
/// none falls back to the host's `displayName`. Muse 1.4.8 added
/// `SkillCatalogEntry.title`, so older pins skip.
#[test]
fn skill_declared_title_reaches_the_command_catalog() {
    let test = "skill_declared_title_reaches_the_command_catalog";
    if !enabled(test) {
        return;
    }
    let host = Host::start(json!({"hello": {"text": "hello"}}), None);
    // User skills live under the throwaway config root, so no workspace trust
    // is involved.
    for (id, metadata) in [
        (
            "greet-user",
            "metadata:\n  display-name: Friendly Greeter\n",
        ),
        ("tidy-up", ""),
    ] {
        let skill = host.dir.join("config/muse/skills").join(id);
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(
            skill.join("SKILL.md"),
            format!(
                "---\nname: {id}\ndescription: Loopback skill {id}\n{metadata}---\nSay hello.\n"
            ),
        )
        .unwrap();
    }
    let adapter = Adapter::launch(&host);
    let (release, _) = adapter_host_release(&adapter);
    let Some(mut adapter) = require_release(adapter, release, (1, 4, 8), test) else {
        return;
    };
    adapter.new_session(&host, json!([]));
    let commands = adapter.wait("the command catalog", |frame| {
        frame["method"] == "session/update"
            && frame["params"]["update"]["sessionUpdate"] == "available_commands_update"
    });
    let command = |name: &str| {
        commands["params"]["update"]["availableCommands"]
            .as_array()
            .expect("commands")
            .iter()
            .find(|command| command["name"] == name)
            .unwrap_or_else(|| panic!("/{name} in {commands}"))
            .clone()
    };
    let greet = command("greet-user");
    assert_eq!(
        greet["_meta"]["muse"]["title"], "Friendly Greeter",
        "{greet}"
    );
    assert_eq!(greet["description"], "Loopback skill greet-user", "{greet}");
    // No declared name: the title is the host's own displayName, whatever
    // spelling this build derives for it.
    let tidy = command("tidy-up");
    assert!(
        tidy["_meta"]["muse"]["title"]
            .as_str()
            .is_some_and(|title| !title.is_empty() && title != "Friendly Greeter"),
        "{tidy}"
    );
    adapter.finish();
}

/// `/skill-import` dry-runs a foreign-ecosystem import through the host's own
/// directories. `skill/import` arrived in Muse 1.4.6, so older pins skip.
#[test]
fn skill_import_dry_run_reaches_a_real_host() {
    let test = "skill_import_dry_run_reaches_a_real_host";
    if !enabled(test) {
        return;
    }
    let host = Host::start(json!({"hello": {"text": "hello"}}), None);
    let adapter = Adapter::launch(&host);
    let (release, _) = adapter_host_release(&adapter);
    let Some(mut adapter) = require_release(adapter, release, (1, 4, 6), test) else {
        return;
    };
    let session = adapter.new_session(&host, json!([]));
    let id = adapter.request(
        "session/prompt",
        json!({"sessionId": session, "prompt": [{
            "type": "text",
            "text": "/skill-import claude dry-run",
        }]}),
    );
    let result = adapter.result(id);
    assert_eq!(result["stopReason"], "end_turn", "{result}");
    // The throwaway home has no Claude skills, so the dry run reports zero
    // writes; the point is that the receipt settles the prompt.
    let receipt = adapter.wait("the import receipt", |frame| {
        frame["method"] == "session/update"
            && frame["params"]["update"]["sessionUpdate"] == "agent_message_chunk"
            && frame["params"]["update"]["content"]["text"]
                .as_str()
                .is_some_and(|text| text.contains("Skill import dry run from claude"))
    });
    assert!(
        receipt["params"]["update"]["content"]["text"]
            .as_str()
            .is_some_and(|text| text.contains("installed")),
        "{receipt}"
    );
    adapter.finish();
}

/// `/recap` asks the host for a while-you-were-away summary; the held prompt
/// settles when `recap/completed` arrives. `recap/request` arrived in Muse
/// 1.4.6, so older CI pins skip.
#[test]
fn recap_settles_the_held_prompt_with_a_real_host() {
    let test = "recap_settles_the_held_prompt_with_a_real_host";
    if !enabled(test) {
        return;
    }
    let host = Host::start(json!({"hello": {"text": "hello"}}), None);
    let adapter = Adapter::launch(&host);
    let (release, _) = adapter_host_release(&adapter);
    let Some(mut adapter) = require_release(adapter, release, (1, 4, 6), test) else {
        return;
    };
    let session = adapter.new_session(&host, json!([]));
    let turn = adapter.prompt(&session, "say hello [[script:hello]]");
    assert_eq!(adapter.result(turn)["stopReason"], "end_turn");
    let recap = adapter.prompt(&session, "/recap");
    // The host answers the recap's own model call through the loopback
    // provider; the summary arrives as agent text and then the prompt
    // settles, never as a hung request.
    adapter.wait("the recap summary", |frame| {
        frame["method"] == "session/update"
            && frame["params"]["update"]["sessionUpdate"] == "agent_message_chunk"
    });
    let result = adapter.result(recap);
    assert_eq!(result["stopReason"], "end_turn", "{result}");
    adapter.finish();
}

/// Pausing a live workflow folds the pause fact onto its card, and resuming
/// it launches a new run whose item names the paused one. `workflow/pause`
/// arrived in Muse 1.4.4; `workflow/resume` in 1.4.6, so the resume half
/// skips on the older CI pins.
#[test]
fn workflow_pause_and_resume_drive_a_real_run() {
    let test = "workflow_pause_and_resume_drive_a_real_run";
    if !enabled(test) {
        return;
    }
    // The child's model call holds the workflow open long enough to pause it.
    let host = Host::start(
        json!({
            "workflow": {"tool": {"name": "workflow", "arguments": {
                "name": "Pausable run",
                "script": "export default async function workflow(host) { return await host.agent({ input: \"child task [[script:hold]]\", label: \"helper\" }); }",
            }}},
            "hold": {"text": "working", "hold_ms": 60000},
        }),
        None,
    );
    let mut adapter = Adapter::launch(&host);
    let (release, _) = adapter_host_release(&adapter);
    if release < (1, 4, 4) {
        eprintln!("skipped {test}: host release {release:?} predates workflow/pause");
        adapter.finish();
        return;
    }
    let session = adapter.new_session(&host, json!([]));
    adapter.turn(&session, "delegate it [[script:workflow]]");
    adapter.wait("the running workflow card", |frame| {
        let update = &frame["params"]["update"];
        frame["method"] == "session/update"
            && update["title"] == "Workflow Pausable run"
            && update["status"] == "in_progress"
    });
    let paused = adapter.prompt(&session, "/workflow pause");
    let result = adapter.result(paused);
    assert!(result.is_object(), "pause settles on the ack: {result}");
    let paused_card = adapter.wait("the paused workflow card", |frame| {
        frame["method"] == "session/update"
            && frame["params"]["update"]["title"] == "Workflow Pausable run (paused)"
    });
    assert_eq!(
        paused_card["params"]["update"]["_meta"]["muse"]["workflow"]["paused"],
        json!(true),
        "{paused_card}"
    );
    let run_id = paused_card["params"]["update"]["_meta"]["muse"]["workflow"]["workflowRunId"]
        .as_str()
        .expect("the card names its run id")
        .to_string();
    if release < (1, 4, 6) {
        eprintln!(
            "skipped the resume half of {test}: host release {release:?} predates workflow/resume"
        );
        adapter.finish();
        return;
    }
    let resumed = adapter.prompt(&session, &format!("/workflow resume {run_id}"));
    let result = adapter.result(resumed);
    assert!(result.is_object(), "resume settles on the ack: {result}");
    let card = adapter.wait("the resumed workflow card", |frame| {
        frame["method"] == "session/update"
            && frame["params"]["update"]["_meta"]["muse"]["workflow"]["resumeFromRunId"]
                == json!(run_id)
    });
    // Muse 1.4.6 reuses the run id for the resumed generation, so the new
    // item (a fresh card) is the observable boundary, not a new run id.
    assert_ne!(
        card["params"]["update"]["toolCallId"], paused_card["params"]["update"]["toolCallId"],
        "the resumed launch is a new item: {card}"
    );
    assert_eq!(
        card["params"]["update"]["_meta"]["muse"]["workflow"]["workflowRunId"],
        json!(run_id),
        "{card}"
    );
    adapter.finish();
}

#[test]
fn a_workflow_child_runs_and_its_result_reaches_the_parent() {
    if !enabled("a_workflow_child_runs_and_its_result_reaches_the_parent") {
        return;
    }
    // `muse serve` starts child agents through the workflow tool; the native
    // subagent tools stay hidden there. The child reports through
    // submit_result, which the provider answers with "child finished".
    let host = Host::start(
        json!({"workflow": {"tool": {"name": "workflow", "arguments": {
            "name": "Helper run",
            "script": "export default async function workflow(host) { return await host.agent({ input: \"child task\", label: \"helper\", effort: \"low\" }); }",
        }}}}),
        None,
    );
    let mut adapter = Adapter::launch(&host);
    let session = adapter.new_session(&host, json!([]));
    adapter.turn(&session, "delegate it [[script:workflow]]");
    // The workflow runs on after the turn. Its card names the child session
    // and settles when the child does.
    let done = adapter.wait("the workflow card to complete", |frame| {
        let update = &frame["params"]["update"];
        frame["method"] == "session/update"
            && update["title"] == "Workflow Helper run"
            && update["status"] == "completed"
    });
    let card: String = adapter
        .updates("tool_call")
        .iter()
        .filter(|update| update["title"] == "Workflow Helper run")
        .map(|update| update["content"].to_string())
        .collect();
    assert!(
        card.contains("helper [") && card.contains("]: completed"),
        "the card follows the child to completion: {card}"
    );
    assert_eq!(done["params"]["sessionId"], session.as_str(), "{done}");
    // Muse wakes the parent with the child's result.
    wait_for_model_input(&host, "child finished");
    adapter.finish();
}

#[test]
fn a_fork_starts_from_the_source_history_and_continues_on_its_own() {
    if !enabled("a_fork_starts_from_the_source_history_and_continues_on_its_own") {
        return;
    }
    let host = Host::start(json!({"hello": {"text": "loopback says hello"}}), None);
    let mut adapter = Adapter::launch(&host);
    let session = adapter.new_session(&host, json!([]));
    adapter.turn(&session, "first [[script:hello]]");
    let id = adapter.request(
        "session/fork",
        json!({"sessionId": session, "cwd": host.workspace(), "mcpServers": []}),
    );
    let Some((mut adapter, forked)) = branch_result(
        adapter,
        id,
        "a_fork_starts_from_the_source_history_and_continues_on_its_own",
    ) else {
        return;
    };
    let fork = forked["sessionId"].as_str().unwrap().to_string();
    assert_ne!(fork, session);
    // ACP and AIR define no replay on fork; loading the fork replays the
    // history it copied.
    let load = adapter.request(
        "session/load",
        json!({"sessionId": fork, "cwd": host.workspace(), "mcpServers": []}),
    );
    adapter.result(load);
    adapter.wait("the fork's copy of the first prompt", |frame| {
        frame["params"]["sessionId"] == fork.as_str()
            && frame["params"]["update"]["sessionUpdate"] == "user_message_chunk"
            && frame["params"]["update"]["content"]["text"]
                .as_str()
                .is_some_and(|text| text.starts_with("first"))
    });
    adapter.turn(&fork, "in the fork [[script:hello]]");
    adapter.turn(&session, "in the source [[script:hello]]");
    adapter.finish();
}

#[test]
fn compact_on_a_short_session_ends_with_muses_reason() {
    if !enabled("compact_on_a_short_session_ends_with_muses_reason") {
        return;
    }
    let host = Host::start(json!({"hello": {"text": "loopback says hello"}}), None);
    let mut adapter = Adapter::launch(&host);
    let session = adapter.new_session(&host, json!([]));
    adapter.turn(&session, "context [[script:hello]]");
    let calls = replies(&host).len();
    adapter.turn(&session, "/compact");
    // Every pinned build declines a session this short, and the command
    // goes to Muse's compaction, never to the model as text.
    assert!(
        adapter
            .text("agent_message_chunk")
            .contains("Muse did not compact this session ("),
        "{:?}",
        adapter.updates("agent_message_chunk")
    );
    assert!(
        !replies(&host)[calls..]
            .iter()
            .any(|reply| reply["text"] == "ok"),
        "/compact must not reach the model as a prompt"
    );
    adapter.turn(&session, "after [[script:hello]]");
    adapter.finish();
}

#[test]
fn compact_instructions_do_not_become_a_prompt_on_1_4_26() {
    let test = "compact_instructions_do_not_become_a_prompt_on_1_4_26";
    if !enabled(test) {
        return;
    }
    let host = Host::start(json!({"hello": {"text": "loopback says hello"}}), None);
    let mut adapter = Adapter::launch(&host);
    let (release, _) = adapter_host_release(&adapter);
    if release < (1, 4, 26) {
        eprintln!("skipped {test}: Muse {release:?} predates compaction instructions");
        adapter.finish();
        return;
    }
    let session = adapter.new_session(&host, json!([]));
    adapter.turn(&session, "context [[script:hello]]");
    let calls = replies(&host).len();
    adapter.turn(&session, "/compact Focus on the API");
    assert!(
        adapter
            .text("agent_message_chunk")
            .contains("Muse did not compact this session ("),
        "{:?}",
        adapter.updates("agent_message_chunk")
    );
    assert!(
        !replies(&host)[calls..]
            .iter()
            .any(|reply| reply["text"] == "ok"),
        "compaction instructions must not reach the model as a prompt"
    );
    adapter.finish();
}

#[test]
fn a_goal_runs_until_the_model_completes_it() {
    if !enabled("a_goal_runs_until_the_model_completes_it") {
        return;
    }
    let host = Host::start(
        json!({"goal": {"tool": {"name": "update_goal", "arguments": {"status": "complete"}}}}),
        None,
    );
    let mut adapter = Adapter::launch(&host);
    let session = adapter.new_session(&host, json!([]));
    adapter.turn(&session, "/goal say hello once [[script:goal]]");
    assert!(
        replies(&host)
            .iter()
            .any(|reply| reply["tool"]["name"] == "update_goal"),
        "the goal's turn must have reached the model and completed the goal"
    );
    adapter.finish();
}

#[test]
fn a_piped_shell_command_asks_with_every_stage() {
    if !enabled("a_piped_shell_command_asks_with_every_stage") {
        return;
    }
    let host = Host::start(
        json!({"pipe": {"tool": {"name": "bash", "arguments": {
            "command": "printf a | tr a b > piped.txt",
            "description": "Write the piped artifact",
        }}}}),
        None,
    );
    let mut adapter = Adapter::launch(&host);
    let session = adapter.new_session(&host, json!([]));
    let id = adapter.prompt(&session, "pipe it [[script:pipe]]");
    let mut answered = Vec::new();
    // Answer every permission request until the turn ends.
    let result = loop {
        let next = adapter.wait("a permission request or the turn's end", |frame| {
            (frame["method"] == "session/request_permission" && !answered.contains(&frame["id"]))
                || (frame["id"] == id && frame.get("method").is_none())
        });
        if next.get("method").is_none() {
            break next;
        }
        answered.push(next["id"].clone());
        if answered.len() == 1 {
            let stages = next["params"]["toolCall"]["rawInput"]["stages"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            assert_eq!(stages.len(), 2, "both stages reach the editor: {next}");
        }
        adapter.choose(&next, "allow_once");
    };
    assert_eq!(result["result"]["stopReason"], "end_turn", "{result}");
    assert!(!answered.is_empty(), "the pipeline must ask first");
    assert_eq!(
        std::fs::read_to_string(host.workspace().join("piped.txt"))
            .ok()
            .as_deref(),
        Some("b")
    );
    adapter.finish();
}

#[test]
fn todos_become_an_editor_plan() {
    if !enabled("todos_become_an_editor_plan") {
        return;
    }
    let host = Host::start(
        json!({"todos": {"tool": {"name": "write_todos", "arguments": {"todos": [
            {"text": "Write the parser", "status": "in_progress"},
            {"text": "Test the parser", "status": "pending"},
        ]}}}}),
        None,
    );
    let mut adapter = Adapter::launch(&host);
    let session = adapter.new_session(&host, json!([]));
    adapter.turn(&session, "plan it [[script:todos]]");
    let plan = adapter.wait("a plan update", |frame| {
        frame["params"]["update"]["sessionUpdate"] == "plan"
    });
    let entries = plan["params"]["update"]["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2, "{plan}");
    assert_eq!(entries[0]["content"], "Write the parser");
    assert_eq!(entries[0]["status"], "in_progress");
    assert_eq!(entries[1]["status"], "pending");
    adapter.finish();
}

#[test]
fn a_requested_file_change_report_lists_the_written_file() {
    if !enabled("a_requested_file_change_report_lists_the_written_file") {
        return;
    }
    let host = Host::start(
        json!({"write": {"tool": {"name": "write_file", "arguments": {
            "path": "src/lib.rs", "content": "written\n",
        }}}}),
        None,
    );
    let mut adapter = Adapter::launch_with(
        &host,
        json!({"_meta": {"jetbrains": {"air": {"version": 1, "capabilities": ["agentFileChangeReport"]}}}}),
    );
    let session = adapter.new_session(&host, json!([]));
    let id = adapter.prompt_with(
        &session,
        "write it [[script:write]]",
        json!({"jetbrains": {"air": {"agentFileChangeReportRequest": {"version": 1, "requestId": "report-1"}}}}),
    );
    assert_eq!(adapter.result(id)["stopReason"], "end_turn");
    let frame = adapter.wait("the file change report", |frame| {
        !frame["params"]["update"]["_meta"]["jetbrains"]["air"]["agentFileChangeReport"].is_null()
    });
    let report = &frame["params"]["update"]["_meta"]["jetbrains"]["air"]["agentFileChangeReport"];
    assert_eq!(report["requestId"], "report-1", "{report}");
    assert_eq!(report["declaredComplete"], true, "{report}");
    let written = host.workspace().join("src/lib.rs").canonicalize().unwrap();
    let paths: Vec<PathBuf> = report["paths"]
        .as_array()
        .unwrap()
        .iter()
        .map(|path| {
            PathBuf::from(path.as_str().unwrap())
                .canonicalize()
                .unwrap()
        })
        .collect();
    assert_eq!(paths, vec![written], "{report}");
    adapter.finish();
}

#[cfg(target_os = "linux")]
#[test]
fn a_crashed_host_restarts_and_the_session_continues() {
    if !enabled("a_crashed_host_restarts_and_the_session_continues") {
        return;
    }
    let host = Host::start(json!({"hello": {"text": "loopback says hello"}}), None);
    let mut adapter = Adapter::launch(&host);
    let session = adapter.new_session(&host, json!([]));
    adapter.turn(&session, "before [[script:hello]]");
    let status = Command::new("kill")
        .args(["-9", &adapter.host_pid().to_string()])
        .status()
        .unwrap();
    assert!(status.success());
    // The session is re-attached to the new host, not lost.
    adapter.wait_log("host-restarted attempt=1 sessions=1 failures=0");
    adapter.turn(&session, "after [[script:hello]]");
    adapter.finish();
}

fn write_step() -> Value {
    json!({"tool": {"name": "write_file", "arguments": {
        "path": "notes.txt", "content": "written\n",
    }}})
}

fn set_mode(adapter: &mut Adapter, session: &str, mode: &str) -> Value {
    let id = adapter.request(
        "session/set_config_option",
        json!({"sessionId": session, "configId": "mode", "value": mode}),
    );
    adapter.result(id)
}

/// The text of every tool result the editor saw.
fn tool_output(adapter: &Adapter) -> String {
    adapter
        .updates("tool_call_update")
        .iter()
        .map(|update| update["content"].to_string())
        .collect()
}

/// Muse's refusal of a write in a read-only or plan session. Through 1.4.2
/// the write tool is offered and denied, so the editor sees the denial;
/// 1.4.3 no longer offers write tools at all, so the model's call comes back
/// as an unknown tool. Muse reports that only to the model: the editor gets
/// no separate tool event, so the provider log is the strongest signal this
/// test has for the 1.4.3 path.
fn assert_write_refused(adapter: &Adapter, host: &Host, log_mark: usize) {
    let (release, _) = adapter_host_release(adapter);
    if release >= (1, 4, 3) {
        let results = tool_results_since(host, log_mark);
        assert!(
            results
                .iter()
                .any(|result| result.contains("unknown tool `write_file`")),
            "Muse does not offer the write tool: {results:?}"
        );
    } else {
        assert!(
            tool_output(adapter).contains("denied"),
            "Muse reports the refusal: {}",
            tool_output(adapter)
        );
    }
}

#[test]
fn read_only_mode_blocks_writes_until_switched_back() {
    if !enabled("read_only_mode_blocks_writes_until_switched_back") {
        return;
    }
    let host = Host::start(json!({"write": write_step()}), None);
    let notes = host.workspace().join("notes.txt");
    let mut adapter = Adapter::launch(&host);
    let session = adapter.new_session(&host, json!([]));
    set_mode(&mut adapter, &session, "readOnly");
    let log_mark = provider_log_len(&host);
    adapter.turn(&session, "write it [[script:write]]");
    assert!(!notes.exists(), "a read-only session must not write");
    assert_write_refused(&adapter, &host, log_mark);
    set_mode(&mut adapter, &session, "default");
    adapter.turn(&session, "write it now [[script:write]]");
    assert_eq!(std::fs::read_to_string(&notes).unwrap(), "written\n");
    adapter.finish();
}

#[test]
fn a_mode_change_keeps_other_new_sessions_usable() {
    if !enabled("a_mode_change_keeps_other_new_sessions_usable") {
        return;
    }
    let host = Host::start(json!({"write": write_step()}), None);
    let mut adapter = Adapter::launch(&host);
    // Neither session has run a turn, so Muse has not saved either. Moving
    // one restarts the main host, which must start the other again.
    let waiting = adapter.new_session(&host, json!([]));
    let planning = adapter.new_session(&host, json!([]));
    set_mode(&mut adapter, &planning, "plan");
    adapter.turn(&waiting, "write it [[script:write]]");
    assert_eq!(
        std::fs::read_to_string(host.workspace().join("notes.txt")).unwrap(),
        "written\n"
    );
    adapter.finish();
}

#[test]
fn plan_mode_survives_an_adapter_restart() {
    if !enabled("plan_mode_survives_an_adapter_restart") {
        return;
    }
    let host = Host::start(json!({"write": write_step()}), None);
    let mut first = Adapter::launch(&host);
    let session = first.new_session(&host, json!([]));
    first.turn(&session, "/plan");
    // Muse saves a session with its first turn; one that never ran cannot be
    // loaded again.
    first.turn(&session, "look around");
    first.finish();

    let mut second = Adapter::launch(&host);
    let id = second.request(
        "session/load",
        json!({"sessionId": session, "cwd": host.workspace(), "mcpServers": []}),
    );
    let loaded = second.result(id);
    assert_eq!(loaded["modes"]["currentModeId"], "plan", "{loaded}");
    let log_mark = provider_log_len(&host);
    second.turn(&session, "write it [[script:write]]");
    assert!(
        !host.workspace().join("notes.txt").exists(),
        "a reloaded plan session must still not write"
    );
    assert_write_refused(&second, &host, log_mark);
    second.finish();
}

/// Muse 1.4.13 spells out what a resume permission-profile pick means over a
/// declared lost record: the host commits its never-wider reset first, then
/// admits the pick, and a pick that cannot be admitted refuses the resume with
/// a typed `commandRejected`.
///
/// That reset is a host-internal recovery decision over durable state, and this
/// harness cannot declare a record lost: it can only damage one. Muse verifies
/// the retained log's sequence chain and permission frames strictly on a warm
/// host, so a damaged record meets a `resume_refused_class_c` refusal before
/// any profile is consulted. That is why the reset path itself stays uncovered
/// here (see the ROADMAP §9 row).
///
/// Because the harness can only damage a record, never declare it lost, the
/// host's answer is not uniform across environments: a cold host whose index
/// has not settled reports the session as not found, while one that finds the
/// damaged record reports `retained session refused (class c)`. Locally both
/// variants see the record refusal; on the Ubuntu CI runners neither does.
/// So this test pins the two adapter contracts that hold either way — the
/// resume fails instead of fabricating success, and the failure is never
/// reported as bad profile settings — and the exact record-refusal wording is
/// pinned deterministically by `a_lost_record_refusal_is_reported_without_
/// settings_guidance` in `tests/acp_serve.rs`, which carries the captured host
/// text.
///
/// Each variant runs against its own damaged record, because a refused load
/// can dispose of the record it touched.
#[test]
fn resume_permission_pick_over_an_unrestorable_record_is_refused() {
    let test = "resume_permission_pick_over_an_unrestorable_record_is_refused";
    if !enabled(test) {
        return;
    }
    for pick in [Some(":ask-me"), None] {
        let Some((host, session)) = unreadable_record(test) else {
            return;
        };
        let mut adapter = Adapter::launch(&host);
        let meta = match pick {
            Some(profile) => json!({"muse": {"permissionProfile": profile}}),
            None => json!({}),
        };
        let id = adapter.request(
            "session/load",
            json!({"sessionId": session, "cwd": host.workspace(), "mcpServers": [], "_meta": meta}),
        );
        let response = adapter.response(id);
        let message = response["error"]["message"].as_str().unwrap_or_else(|| {
            panic!("a pick must not resume an unrestorable record ({pick:?}): {response}")
        });

        // Never a profile admission refusal: the pick was never consulted.
        assert!(
            response["error"].get("data").is_none()
                || response["error"]["data"].get("kind") != Some(&json!("commandRejected")),
            "a lost record is not a profile admission refusal ({pick:?}): {response}"
        );
        // The adapter's own wording, and the half that regresses: a record
        // problem must not be blamed on healthy profile settings.
        assert!(
            !message.contains("permissions.default_profile") && !message.contains("Hint:"),
            "a lost record must not be blamed on the profile settings ({pick:?}): {response}"
        );
        // When the host does call it out, its own path and remedy must survive
        // the round trip instead of being replaced by adapter wording.
        if message.contains("retained session refused") {
            assert!(
                message.contains("session.jsonl") && message.contains("remedy:"),
                "the refusal must keep the host's path and remedy ({pick:?}): {response}"
            );
        }
        adapter.finish();
    }
}

/// A host whose newest session keeps its directory but holds no readable
/// durable record, so the host cannot restore retained authority. `None` when
/// the pinned host predates the resume permission pick.
fn unreadable_record(test: &str) -> Option<(Host, String)> {
    let host = Host::start(json!({"hello": {"text": "hello"}}), Some(":ask-me"));
    let adapter = Adapter::launch(&host);
    let (release, _) = adapter_host_release(&adapter);
    let mut adapter = require_release(adapter, release, (1, 4, 8), test)?;
    let session = adapter.new_session(&host, json!([]));
    adapter.finish();
    let sessions = host.dir.join("home/.local/share/muse/sessions");
    let mut truncated = false;
    for path in walk(&sessions) {
        if path.to_string_lossy().contains(&session) && path.ends_with("session.jsonl") {
            std::fs::write(&path, "").expect("truncate the retained record");
            truncated = true;
        }
    }
    assert!(truncated, "the host kept no retained record to damage");
    Some((host, session))
}

fn walk(p: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(p) else {
        return out;
    };
    for e in rd.flatten() {
        let path = e.path();
        if path.is_dir() {
            out.extend(walk(&path));
        } else {
            out.push(path);
        }
    }
    out
}
