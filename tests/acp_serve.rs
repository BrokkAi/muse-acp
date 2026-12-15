//! Black-box ACP tests against the real adapter binary with a fake MSP host.
//!
//! The fake host ([`fixtures/fake_serve.py`]) speaks just enough MSP JSON-RPC
//! for the adapter handshake, then plays one scripted scenario per run. Each
//! test points `MUSE_CLI` at the executable launcher for that fixture (the
//! adapter appends `serve`, which the fixture ignores) and drives ACP over
//! stdio. Requires `python3` on PATH.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};

fn fixture() -> String {
    let dir = env!("CARGO_MANIFEST_DIR");
    format!("{dir}/tests/fixtures/{}", fixture_name())
}

fn temp_cwd_json() -> String {
    serde_json::to_string(&std::env::temp_dir()).expect("serialize temporary path")
}

/// The file a test runs as `muse`. Both names start `fake_serve_launch.py`,
/// which imports the host from `fake_serve.py` so that Python compiles those
/// 4,000 lines once per checkout instead of once per test.
fn fixture_name() -> &'static str {
    if cfg!(windows) {
        "fake_serve.cmd"
    } else {
        "fake_serve_launch.py"
    }
}

fn adapter_bin() -> String {
    env!("CARGO_BIN_EXE_muse-acp").to_string()
}

/// A private state folder for one adapter run, so remembered session modes
/// never come from the developer's machine or another test: every fake host
/// uses the same session ids.
fn fresh_state_dir() -> std::path::PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    std::env::temp_dir().join(format!(
        "muse-acp-test-state-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

/// A unique existing directory for workspace-roots tests.
fn fresh_workspace_dir(label: &str) -> std::path::PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "muse-acp-roots-{label}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    // A recycled process id can meet a leftover directory from an earlier
    // run, and the symlink tests then fail with EEXIST on a path that looks
    // fresh.
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("workspace dir");
    dir
}

/// Canonical path text as the host receives it (Windows keeps the verbatim
/// `\\?\` prefix on a plain drive path).
fn canonical_text(path: &std::path::Path) -> String {
    let canonical = std::fs::canonicalize(path).expect("canonical path");
    canonical.to_string_lossy().into_owned()
}

fn initialize_params(ver: u64, extra: &str) -> String {
    if ver >= 2 {
        format!(
            r#"{{"protocolVersion":{ver},"info":{{"name":"muse-acp-test-client","version":"0.0.0"}}{extra}}}"#
        )
    } else {
        format!(r#"{{"protocolVersion":{ver}{extra}}}"#)
    }
}

struct Client {
    child: Child,
    stdin: std::process::ChildStdin,
    frames: Arc<Mutex<Vec<String>>>,
    next_id: u64,
    /// The protocol version the last `initialize` asked for.
    ver: u64,
    /// The `cwd` of the last `session/new`, which the fake host reports as
    /// the session's workspace when it is resumed.
    cwd: Option<serde_json::Value>,
    /// `FAKE_WORKSPACE_ROOT`, the fake host's workspace before any session.
    host_workspace: String,
    stderr_log: String,
    fake_log: String,
}

impl Client {
    /// The Python fixture ignores the `serve` argument the adapter appends.
    fn spawn(scenario: &str, extra_env: &[(&str, &str)]) -> Client {
        static NEXT_CLIENT: AtomicU64 = AtomicU64::new(1);
        let client_id = NEXT_CLIENT.fetch_add(1, Ordering::Relaxed);
        let started_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock after epoch")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "acp-fake-{}-{scenario}-{client_id}-{started_at}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("tmpdir");
        let stderr_log = dir.join("adapter.stderr").to_str().unwrap().to_string();
        let err_file = std::fs::File::create(&stderr_log).expect("stderr log");
        let fake_log = dir.join("fake.log").to_str().unwrap().to_string();
        let mut cmd = Command::new(adapter_bin());
        // Each fake-host test starts without the developer's Muse settings.
        // Profile tests provide their own XDG_CONFIG_HOME below.
        cmd.env("XDG_CONFIG_HOME", dir.join("config"));
        // ...and without its remembered session modes.
        cmd.env("XDG_STATE_HOME", dir.join("state"));
        cmd.env("MUSE_CLI", fixture());
        cmd.env("FAKE_SCENARIO", scenario);
        cmd.env("FAKE_LOG", &fake_log);
        cmd.env("FAKE_INPUT", format!("{fake_log}.input"));
        cmd.env("FAKE_FRAMES", format!("{fake_log}.frames"));
        cmd.env("FAKE_PID", format!("{fake_log}.pid"));
        // The fake host's workspace, absolute on every OS: `session/load`
        // and `session/resume` default their `cwd` to it, and the adapter
        // refuses a relative one (`/tmp/...` is relative on Windows).
        let default_workspace = dir.join("fake-ws");
        std::fs::create_dir_all(&default_workspace).expect("fake workspace");
        let default_workspace = default_workspace.to_str().unwrap().to_string();
        cmd.env("FAKE_WORKSPACE_ROOT", &default_workspace);
        for (k, v) in extra_env {
            cmd.env(k, v);
        }
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(err_file);
        let mut child = cmd.spawn().expect("spawn adapter");
        let stdin = child.stdin.take().expect("adapter stdin");
        let stdout: ChildStdout = child.stdout.take().expect("adapter stdout");
        let frames: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let writer = frames.clone();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let t = line.trim();
                        if !t.is_empty() {
                            writer
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .push(t.to_string());
                        }
                    }
                }
            }
        });
        Client {
            child,
            stdin,
            frames,
            next_id: 1,
            ver: 1,
            cwd: None,
            host_workspace: extra_env
                .iter()
                .find(|(key, _)| *key == "FAKE_WORKSPACE_ROOT")
                .map_or(default_workspace, |(_, value)| value.to_string()),
            stderr_log,
            fake_log,
        }
    }

    /// Params as a conforming client sends them. ACP v1 requires `mcpServers`
    /// on `session/new`, `session/load`, `session/resume` and `session/fork`,
    /// and both versions require `cwd` on the last three; a test that does
    /// not care about them leaves them out and gets the empty server list
    /// and the workspace the fake host reports for the session. ACP v2 config values carry a `type`
    /// discriminator, `id` for a value id. Params that are not a JSON object
    /// go out as written, so tests of malformed requests stay malformed.
    fn conforming_params(&self, method: &str, params: &str) -> String {
        let Ok(serde_json::Value::Object(mut object)) =
            serde_json::from_str::<serde_json::Value>(params)
        else {
            return params.to_string();
        };
        match method {
            "session/new" | "session/load" | "session/resume" | "session/fork" => {
                // ACP v2 makes `mcpServers` optional; v2 clients that leave
                // it out must still be served.
                if self.ver < 2 && !object.contains_key("mcpServers") {
                    object.insert("mcpServers".to_string(), serde_json::json!([]));
                }
                if method != "session/new" && !object.contains_key("cwd") {
                    let cwd = self
                        .cwd
                        .clone()
                        .unwrap_or_else(|| serde_json::json!(self.host_workspace));
                    object.insert("cwd".to_string(), cwd);
                }
            }
            "session/set_config_option"
                if self.ver >= 2
                    && !object.contains_key("type")
                    && object
                        .get("value")
                        .is_some_and(serde_json::Value::is_string) =>
            {
                object.insert("type".to_string(), serde_json::json!("id"));
            }
            _ => return params.to_string(),
        }
        serde_json::Value::Object(object).to_string()
    }

    fn req(&mut self, method: &str, params: &str) -> u64 {
        if method == "initialize"
            && let Ok(init) = serde_json::from_str::<serde_json::Value>(params)
        {
            self.ver = init["protocolVersion"].as_u64().unwrap_or(1);
        }
        let params = self.conforming_params(method, params);
        if method == "session/new"
            && let Ok(new) = serde_json::from_str::<serde_json::Value>(&params)
            && new["cwd"].is_string()
        {
            self.cwd = Some(new["cwd"].clone());
        }
        let params = params.as_str();
        let id = self.next_id;
        self.next_id += 1;
        let frame = format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"{method}\",\"params\":{params}}}\n"
        );
        self.stdin.write_all(frame.as_bytes()).expect("write frame");
        self.stdin.flush().expect("flush");
        id
    }

    /// Raw bytes (e.g. malformed JSON probes).
    fn raw(&mut self, text: &str) {
        self.stdin.write_all(text.as_bytes()).expect("write raw");
        self.stdin.write_all(b"\n").expect("write nl");
        self.stdin.flush().expect("flush");
    }

    /// Client response to a server-initiated request (permission/elicitation).
    fn respond_error(&mut self, server_id: &str) {
        let frame = format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":\"{server_id}\",\"error\":{{\"code\":-32800,\"message\":\"cancelled\"}}}}\n"
        );
        self.stdin.write_all(frame.as_bytes()).expect("write frame");
        self.stdin.flush().expect("flush");
    }

    /// Wait until the fake host logged turn input containing `want`.
    fn wait_input(&self, want: &str, timeout: Duration) {
        let path = format!("{}.input", self.fake_log);
        let start = Instant::now();
        loop {
            if let Ok(t) = std::fs::read_to_string(&path)
                && t.contains(want)
            {
                return;
            }
            if start.elapsed() > timeout {
                panic!("fake host never received input containing {want:?}");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Wait until the fake host observed a given MSP method.
    fn wait_log(&self, want: &str, timeout: Duration) {
        let start = Instant::now();
        loop {
            if let Ok(t) = std::fs::read_to_string(&self.fake_log)
                && t.lines().any(|l| l == want)
            {
                return;
            }
            if start.elapsed() > timeout {
                panic!("fake host never saw {want:?}");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Wait until the fake host logged a line containing `want`.
    fn wait_log_contains(&self, want: &str, timeout: Duration) {
        let start = Instant::now();
        loop {
            if let Ok(t) = std::fs::read_to_string(&self.fake_log)
                && t.lines().any(|l| l.contains(want))
            {
                return;
            }
            if start.elapsed() > timeout {
                panic!("fake host never logged {want:?}");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn wait_frame_contains(&self, want: &str, timeout: Duration) {
        let path = format!("{}.frames", self.fake_log);
        let start = Instant::now();
        loop {
            if let Ok(t) = std::fs::read_to_string(&path)
                && t.contains(want)
            {
                return;
            }
            if start.elapsed() > timeout {
                panic!("fake host never captured frame containing {want:?}");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Wait until the adapter logged a line containing `want`.
    fn wait_stderr(&self, want: &str, timeout: Duration) {
        let start = Instant::now();
        loop {
            if let Ok(t) = std::fs::read_to_string(&self.stderr_log)
                && t.contains(want)
            {
                return;
            }
            if start.elapsed() > timeout {
                panic!("adapter never logged {want:?}");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[cfg(unix)]
    fn wait_for_pid(&self, path: &str, timeout: Duration) -> u32 {
        let start = Instant::now();
        loop {
            if let Ok(raw) = std::fs::read_to_string(path)
                && let Some(first) = raw.lines().find(|line| !line.trim().is_empty())
                && let Ok(pid) = first.trim().parse()
            {
                return pid;
            }
            if start.elapsed() > timeout {
                panic!("fake host never wrote its pid");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Raw client->server notification (e.g. initialized).
    fn notify(&mut self, method: &str, params: &str) {
        let frame =
            format!("{{\"jsonrpc\":\"2.0\",\"method\":\"{method}\",\"params\":{params}}}\n");
        self.stdin.write_all(frame.as_bytes()).expect("write frame");
        self.stdin.flush().expect("flush");
    }

    fn wait_for(&self, want: &str, timeout: Duration) -> String {
        let start = Instant::now();
        loop {
            {
                let frames = self.frames.lock().unwrap_or_else(|p| p.into_inner());
                if let Some(f) = frames.iter().find(|f| f.contains(want)) {
                    return f.clone();
                }
            }
            if start.elapsed() > timeout {
                let tail = std::fs::read_to_string(&self.stderr_log)
                    .unwrap_or_default()
                    .lines()
                    .rev()
                    .take(20)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect::<Vec<_>>()
                    .join("\n");
                panic!(
                    "timed out waiting for {want:?}; got:\n{}\nadapter stderr:\n{tail}",
                    self.frames
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .join("\n")
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Wait for one frame that contains every needle (an AND match), for
    /// frames whose full body matters, such as `config_option_update`.
    fn wait_for_all(&self, needles: &[&str], timeout: Duration) -> String {
        let start = Instant::now();
        loop {
            {
                let frames = self.frames.lock().unwrap_or_else(|p| p.into_inner());
                if let Some(frame) = frames
                    .iter()
                    .find(|frame| needles.iter().all(|needle| frame.contains(needle)))
                {
                    return frame.clone();
                }
            }
            if start.elapsed() > timeout {
                panic!(
                    "timed out waiting for a frame containing {needles:?}; got:\n{}",
                    self.frames
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .join("\n")
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn elicitation_frames(&self) -> Vec<String> {
        self.frames
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .filter(|f| f.contains("elicitation/create"))
            .cloned()
            .collect()
    }

    /// Waits until `count` frames each contain every needle. Frames for
    /// different child sessions arrive in no fixed order, so a test that
    /// counts one child's frames waits for them here, not for another child's
    /// last frame.
    fn wait_for_count(&self, needles: &[&str], count: usize, timeout: Duration) {
        let start = Instant::now();
        loop {
            let seen = self
                .frames
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .iter()
                .filter(|frame| needles.iter().all(|needle| frame.contains(needle)))
                .count();
            if seen >= count {
                return;
            }
            if start.elapsed() > timeout {
                panic!(
                    "timed out waiting for {count} frames containing {needles:?}, saw {seen}; got:\n{}",
                    self.frames
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .join("\n")
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn wait_for_elicitation_count(&self, count: usize, timeout: Duration) -> Vec<String> {
        let start = Instant::now();
        loop {
            let forms = self.elicitation_frames();
            if forms.len() >= count {
                return forms;
            }
            if start.elapsed() > timeout {
                panic!("adapter did not emit {count} elicitation forms: {forms:?}");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// New session via initialize + initialized + session/new. Returns the
    /// ACP session id.
    fn initialize(&mut self, ver: u64, extra_init: &str) {
        let init = self.req("initialize", &initialize_params(ver, extra_init));
        let frame = self.wait_for(&format!("\"id\":{init}"), Duration::from_secs(15));
        assert!(frame.contains("\"result\""), "init failed: {frame}");
        assert!(
            frame.contains(&format!("\"protocolVersion\":{ver}")),
            "wrong version echoed: {frame}"
        );
        if ver == 1 {
            assert!(
                frame.contains("\"agentCapabilities\"")
                    && frame.contains("\"agentInfo\"")
                    && frame.contains("\"mcpCapabilities\":{")
                    && frame.contains("\"sessionCapabilities\":")
                    && frame.contains(
                        "\"steering\":{\"supported\":true,\"idleBehaviors\":[\"promptRequired\"]}"
                    ),
                "invalid v1 initialize shape: {frame}"
            );
        } else {
            assert!(
                frame.contains("\"capabilities\":{")
                    && frame.contains("\"info\":")
                    && frame.contains(
                        "\"steering\":{\"supported\":true,\"idleBehaviors\":[\"promptRequired\"]}"
                    ),
                "invalid v2 initialize shape: {frame}"
            );
        }
        self.notify("initialized", "{}");
    }

    /// New session via initialize + initialized + session/new. Returns the
    /// ACP session id.
    fn new_session(&mut self, ver: u64, extra_init: &str) -> String {
        self.initialize(ver, extra_init);
        let dir = std::path::Path::new(&self.fake_log)
            .parent()
            .expect("fake log parent")
            .join("workspace");
        std::fs::create_dir_all(&dir).expect("tmpdir");
        let cwd = dir.to_str().unwrap().replace('\\', "\\\\");
        let id = self.req("session/new", &format!("{{\"cwd\":\"{cwd}\"}}"));
        let frame = self.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
        assert!(frame.contains("\"result\""), "session/new failed: {frame}");
        extract_str(&frame, "sessionId").expect("sessionId in result")
    }

    fn new_session_at(
        &mut self,
        ver: u64,
        cwd: &std::path::Path,
        additional: &[&std::path::Path],
    ) -> String {
        let init = self.req("initialize", &initialize_params(ver, ""));
        let frame = self.wait_for(&format!("\"id\":{init}"), Duration::from_secs(15));
        assert!(
            frame.contains("\"additionalDirectories\":{}"),
            "multi-root support must be advertised in ACP v{ver}: {frame}"
        );
        self.notify("initialized", "{}");
        let escape = |path: &std::path::Path| {
            path.to_str()
                .expect("UTF-8 test path")
                .replace('\\', "\\\\")
                .replace('"', "\\\"")
        };
        let additional = additional
            .iter()
            .map(|path| format!("\"{}\"", escape(path)))
            .collect::<Vec<_>>()
            .join(",");
        let id = self.req(
            "session/new",
            &format!(
                "{{\"cwd\":\"{}\",\"additionalDirectories\":[{additional}]}}",
                escape(cwd)
            ),
        );
        let frame = self.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
        assert!(frame.contains("\"result\""), "session/new failed: {frame}");
        extract_str(&frame, "sessionId").expect("sessionId in result")
    }

    fn prompt(&mut self, sid: &str, text: &str) -> u64 {
        self.req(
            "session/prompt",
            &format!(
                "{{\"sessionId\":\"{sid}\",\"prompt\":[{{\"type\":\"text\",\"text\":\"{text}\"}}]}}"
            ),
        )
    }

    fn finish(mut self) {
        drop(self.stdin);
        let status = self
            .child
            .wait_timeout(Duration::from_secs(10))
            .expect("wait")
            .expect("adapter exited");
        assert!(status.success(), "adapter exit: {status}");
    }
}

trait WaitTimeout {
    fn wait_timeout(&mut self, t: Duration) -> std::io::Result<Option<std::process::ExitStatus>>;
}

#[cfg(unix)]
fn process_alive(pid: u32) -> bool {
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

impl WaitTimeout for Child {
    fn wait_timeout(&mut self, t: Duration) -> std::io::Result<Option<std::process::ExitStatus>> {
        let start = Instant::now();
        loop {
            match self.try_wait()? {
                Some(s) => return Ok(Some(s)),
                None if start.elapsed() > t => return Ok(None),
                None => std::thread::sleep(Duration::from_millis(25)),
            }
        }
    }
}

/// Extract `"key":"value"` (first string occurrence) from a JSON frame.
fn extract_str(frame: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\":\"");
    let i = frame.find(&needle)? + needle.len();
    let rest = &frame[i..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

#[test]
fn recap_holds_the_prompt_until_the_host_summary_settles_it() {
    for ver in [1, 2] {
        let mut c = Client::spawn("recap", &[]);
        let sid = c.new_session(ver, "");
        let pid = c.prompt(&sid, "/recap");
        // The summary arrives as ordinary agent text, title first.
        let summary = c.wait_for("While you were away", Duration::from_secs(15));
        assert!(
            summary.contains("Away recap") && summary.contains("agent_message_chunk"),
            "v{ver} recap text: {summary}"
        );
        if ver == 2 {
            let result = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
            assert_eq!(
                result.matches("\"result\":{\"messageId\":").count(),
                1,
                "{result}"
            );
            let idle = c.wait_for("\"idle\"", Duration::from_secs(15));
            assert!(
                idle.contains("end_turn"),
                "v2 ids after the summary: {idle}"
            );
        } else {
            let result = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
            assert!(
                result.contains("\"stopReason\":\"end_turn\""),
                "v1 result settles with the summary: {result}"
            );
        }
        c.finish();
    }
}

#[test]
fn stopping_a_session_cancels_an_in_flight_recap() {
    for ver in [1, 2] {
        let mut c = Client::spawn("recap_pending", &[]);
        let sid = c.new_session(ver, "");
        let pid = c.prompt(&sid, "/recap");
        if ver == 2 {
            let running = c.wait_for("\"running\"", Duration::from_secs(15));
            assert!(running.contains(&sid), "v2 running: {running}");
        }
        c.notify("session/cancel", &format!("{{\"sessionId\":\"{sid}\"}}"));
        c.wait_log("recap/cancel", Duration::from_secs(15));
        let result = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
        if ver == 2 {
            assert_eq!(
                result.matches("\"result\":{\"messageId\":").count(),
                1,
                "{result}"
            );
            let idle = c.wait_for("\"idle\"", Duration::from_secs(15));
            assert!(idle.contains("cancelled"), "v2 idle: {idle}");
        } else {
            assert!(
                result.contains("\"stopReason\":\"cancelled\""),
                "v1 result: {result}"
            );
        }
        c.finish();
    }
}

#[test]
fn failed_and_timed_out_recaps_are_reported_as_failures() {
    for scenario in ["recap_failed", "recap_timeout"] {
        for ver in [1, 2] {
            let mut c = Client::spawn(scenario, &[]);
            let sid = c.new_session(ver, "");
            let pid = c.prompt(&sid, "/recap");
            if ver == 2 {
                let idle = c.wait_for("\"idle\"", Duration::from_secs(15));
                assert!(
                    idle.contains("_failed"),
                    "{scenario} v2 settles failed: {idle}"
                );
                let text = c.wait_for("Recap", Duration::from_secs(15));
                assert!(
                    text.contains("agent_message_chunk"),
                    "{scenario} v2 explains the failure: {text}"
                );
            } else {
                let result = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
                assert!(
                    result.contains("\"error\"") && result.contains("Recap"),
                    "{scenario} v1 fails the prompt: {result}"
                );
            }
            c.finish();
        }
    }
}

#[test]
fn a_recap_ack_other_than_accepted_fails_the_prompt() {
    for ver in [1, 2] {
        let mut c = Client::spawn("recap_noop", &[]);
        let sid = c.new_session(ver, "");
        let pid = c.prompt(&sid, "/recap");
        let result = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
        assert!(
            result.contains("\"error\"") && result.contains("not accepted by the Muse host: noop"),
            "v{ver} fails the prompt instead of holding it: {result}"
        );
        c.finish();
    }
}

#[test]
fn recap_frames_conform_to_the_vendored_schema() {
    let mut c = Client::spawn("recap", &[]);
    let sid = c.new_session(2, "");
    let _pid = c.prompt(&sid, "/recap");
    c.wait_for("While you were away", Duration::from_secs(15));
    let frames_path = format!("{}.frames", c.fake_log);
    c.finish();
    let frames = std::fs::read_to_string(&frames_path).expect("adapter frame log");
    let schema_text = std::fs::read_to_string(format!(
        "{}/tests/protocol/stable/msp.schema.json",
        env!("CARGO_MANIFEST_DIR")
    ))
    .expect("vendored schema bundle");
    let schema: serde_json::Value = serde_json::from_str(&schema_text).expect("schema JSON");
    let frame: serde_json::Value = frames
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find(|frame| frame["method"] == "recap/request")
        .expect("recap/request frame");
    let params_def = &schema["$defs"]["RecapRequestParams"];
    for required in params_def["required"].as_array().expect("required") {
        let name = required.as_str().expect("field name");
        assert!(
            frame["params"].get(name).is_some(),
            "recap/request is missing required {name}: {}",
            frame["params"]
        );
    }
    assert_eq!(
        frame["params"]["sessionId"],
        serde_json::json!("msp-sess-1"),
        "{frame}"
    );
}

#[test]
fn recap_rejects_arguments_and_a_second_in_flight_request() {
    let mut c = Client::spawn("recap_pending", &[]);
    let sid = c.new_session(2, "");
    let pid = c.prompt(&sid, "/recap now");
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"code\":-32602") && frame.contains("usage: /recap"),
        "arguments are a usage error: {frame}"
    );
    let calls = std::fs::read_to_string(&c.fake_log).unwrap();
    assert!(
        !calls.lines().any(|line| line == "recap/request"),
        "a usage error never reaches the host: {calls}"
    );

    let first = c.prompt(&sid, "/recap");
    let frame = c.wait_for(&format!("\"id\":{first}"), Duration::from_secs(15));
    assert_eq!(
        frame.matches("\"result\":{\"messageId\":").count(),
        1,
        "{frame}"
    );
    let second = c.prompt(&sid, "/recap");
    let frame = c.wait_for(&format!("\"id\":{second}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"code\":-32602") && frame.contains("already in flight"),
        "one recap at a time: {frame}"
    );
    c.finish();
}

#[test]
fn usage_events_forward_msp_usage_as_acp_usage_update() {
    for ver in [1, 2] {
        let mut c = Client::spawn("usage", &[]);
        let sid = c.new_session(ver, "");
        let _pid = c.prompt(&sid, "hi");
        let update = c.wait_for("\"totalTokens\":7500", Duration::from_secs(15));
        assert!(update.contains(&sid), "usage for our session: {update}");
        assert!(
            update.contains("\"used\":1234") && update.contains("\"size\":200000"),
            "occupancy bridged: {update}"
        );
        assert!(
            update.contains("\"totalTokens\":7500"),
            "cumulative totals in _meta: {update}"
        );
        // Two priced legs so far: (100·3 + 20·15)/1M + (1000·3 + 500·15)/1M.
        assert!(
            update.contains(
                "\"cost\":{\"amount\":0.0111,\"currency\":\"USD\",\"_meta\":{\"muse\":{\"source\":\"adapter-estimate\",\"basis\":\"catalog-list-price\",\"billing\":false}}}"
            ),
            "per-completion cost accumulated and labeled as an estimate: {update}"
        );
        // The unpriced (no modelId) leg advances totals but not cost.
        let later = c.wait_for("\"totalTokens\":9000", Duration::from_secs(15));
        assert!(
            later.contains("\"cost\":{\"amount\":0.0111,\"currency\":\"USD\""),
            "unpriced leg leaves the running cost alone: {later}"
        );
        // The tokenUsage that arrived before any contextUsage was held back:
        // the first usage frame already carries a real used/size pair (and
        // the stashed totals), never nulls.
        let first = c
            .frames
            .lock()
            .unwrap()
            .iter()
            .find(|f| f.contains("usage_update"))
            .cloned()
            .expect("a usage_update frame");
        assert!(
            first.contains("\"used\":1234") && first.contains("\"totalTokens\":120"),
            "held-back totals ride the first valid occupancy: {first}"
        );
        if ver == 1 {
            let done = c.wait_for("\"end_turn\"", Duration::from_secs(15));
            assert!(!done.is_empty(), "terminal: {done}");
        } else {
            let idle = c.wait_for("\"idle\"", Duration::from_secs(15));
            assert!(idle.contains(&sid), "v2 terminal idle: {idle}");
        }
        c.finish();
    }
}

#[test]
fn host_session_cost_replaces_the_adapter_estimate() {
    // A 1.4.2 host that reports cost: the host figure wins, with its
    // partial flag, and the local catalog estimate is not even computed into
    // the frame.
    for partial in [false, true] {
        let mut c = Client::spawn(
            "usage",
            &[
                ("FAKE_SERVER_VERSION", "1.4.2"),
                ("FAKE_CUMULATIVE_COST", "1"),
                ("FAKE_CUMULATIVE_PARTIAL", if partial { "1" } else { "0" }),
            ],
        );
        let sid = c.new_session(1, "");
        let _pid = c.prompt(&sid, "hi");
        let update = c.wait_for("\"totalTokens\":7500", Duration::from_secs(15));
        assert!(
            update.contains(&format!(
                "\"cost\":{{\"amount\":0.25,\"currency\":\"USD\",\"_meta\":{{\"muse\":{{\"source\":\"muse-host\",\"estimate\":true,\"partial\":{partial}}}}}"
            )),
            "host cost with partial={partial}: {update}"
        );
        assert!(
            !update.contains("adapter-estimate"),
            "the host figure replaces the local estimate: {update}"
        );
        c.finish();
    }

    // The same host class, but the cumulative object has no cost: nothing is
    // sent, because the adapter's estimate is not the host's truth.
    let mut c = Client::spawn("usage", &[("FAKE_SERVER_VERSION", "1.4.2")]);
    let sid = c.new_session(1, "");
    let _pid = c.prompt(&sid, "hi");
    let update = c.wait_for("\"totalTokens\":7500", Duration::from_secs(15));
    assert!(
        !update.contains("\"cost\""),
        "a cost-reporting host without a price sends no cost: {update}"
    );
    c.finish();

    // A host that predates host cost keeps the adapter's estimate, with its
    // provenance inside `_meta`.
    let mut c = Client::spawn("usage", &[("FAKE_SERVER_VERSION", "1.3.0")]);
    let sid = c.new_session(1, "");
    let _pid = c.prompt(&sid, "hi");
    let update = c.wait_for("\"totalTokens\":7500", Duration::from_secs(15));
    assert!(
        update.contains(
            "\"cost\":{\"amount\":0.0111,\"currency\":\"USD\",\"_meta\":{\"muse\":{\"source\":\"adapter-estimate\",\"basis\":\"catalog-list-price\",\"billing\":false}}}"
        ),
        "{update}"
    );
    c.finish();
}

#[test]
fn host_cache_totals_ride_the_cumulative_metadata() {
    let mut c = Client::spawn(
        "usage",
        &[
            ("FAKE_SERVER_VERSION", "1.4.2"),
            ("FAKE_CUMULATIVE_CACHE", "1"),
        ],
    );
    let sid = c.new_session(1, "");
    let _pid = c.prompt(&sid, "hi");
    let update = c.wait_for("\"totalTokens\":7500", Duration::from_secs(15));
    assert!(
        update.contains("\"cumulative\":{\"promptTokens\"")
            && update.contains("\"cacheReadTokens\":100")
            && update.contains("\"cacheWriteTokens\":25"),
        "host cache splits must ride the canonical cumulative metadata: {update}"
    );
    c.finish();
}

#[test]
fn subscription_usage_is_host_observation_separate_from_cost_estimates() {
    for ver in [1, 2] {
        let mut c = Client::spawn("subscription_usage", &[]);
        let sid = c.new_session(ver, "");
        c.wait_log("usage/read", Duration::from_secs(15));

        // `usage/read` has no context window to pair with yet, so the raw
        // host observation uses session metadata rather than fabricated
        // usage_update used/size values.
        let read = c.wait_for("museSubscriptionUsage", Duration::from_secs(15));
        assert!(
            read.contains("session_info_update"),
            "read metadata: {read}"
        );
        assert!(read.contains("\"usedPercent\":11"), "read window: {read}");
        assert!(read.contains("\"usedPercent\":37"), "read weekly: {read}");
        assert!(
            read.contains("\"subscriptionUsage\":{\"source\":\"msp-host-observation\""),
            "canonical read metadata: {read}"
        );
        assert!(read.contains("\"source\":\"msp-host-observation\""));
        assert!(read.contains("\"billing\":false"));
        assert!(
            !read.contains("\"cost\":"),
            "host usage is not cost: {read}"
        );

        let _pid = c.prompt(&sid, "hi");
        let changed = c.wait_for("\"usedPercent\":23", Duration::from_secs(15));
        assert!(
            changed.contains("usage_update"),
            "changed usage update: {changed}"
        );
        assert!(
            changed.contains(&sid),
            "changed usage for our session: {changed}"
        );
        assert!(changed.contains("\"used\":1500") && changed.contains("\"size\":200000"));
        assert!(
            changed.contains("\"subscriptionUsage\":{\"source\":\"msp-host-observation\""),
            "canonical changed usage: {changed}"
        );
        assert!(
            changed.contains("\"usedPercent\":61"),
            "changed weekly: {changed}"
        );
        assert!(changed.contains("\"observedAtMs\":1754590990000"));
        assert!(
            !changed.contains("\"cost\":"),
            "no token estimate was reported: {changed}"
        );
        c.finish();
    }
}

#[test]
fn subscription_first_observation_is_forwarded_after_an_empty_read() {
    let mut c = Client::spawn("subscription_first_observation", &[]);
    let sid = c.new_session(2, "");
    c.wait_log("usage/read", Duration::from_secs(15));
    assert!(
        !c.frames
            .lock()
            .unwrap()
            .iter()
            .any(|frame| frame.contains("museSubscriptionUsage"))
    );

    let _pid = c.prompt(&sid, "hi");
    let changed = c.wait_for("museSubscriptionUsage", Duration::from_secs(15));
    assert!(
        changed.contains("usage_update"),
        "first observation: {changed}"
    );
    assert!(changed.contains("\"usedPercent\":23"));
    assert!(changed.contains("\"usedPercent\":61"));
    assert!(changed.contains("\"billing\":false"));
    c.finish();
}

#[test]
fn prompt_result_reports_the_turns_summed_token_usage() {
    // The ACP client reports usage per turn, which the session cumulative
    // cannot give it: the v1 prompt result carries the turn's own legs.
    let mut c = Client::spawn("usage_turn", &[]);
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "hi");
    let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        done.contains("\"stopReason\":\"end_turn\""),
        "terminal: {done}"
    );
    // 1500 + 700 counted once; the replayed cur-3 leg must not be added.
    assert!(
        done.contains("\"totalTokens\":2200")
            && done.contains("\"inputTokens\":1400")
            && done.contains("\"outputTokens\":800"),
        "summed turn totals: {done}"
    );
    assert!(
        done.contains("\"thoughtTokens\":60")
            && done.contains("\"cachedReadTokens\":200")
            && done.contains("\"cachedWriteTokens\":30"),
        "optional counters summed from the raw MSP block: {done}"
    );
    assert!(
        done.contains("\"mjolnir.dev/usage-scope\":\"turn\"")
            && done.contains("\"modelCalls\":2")
            && done.contains("\"apiDurationMs\":2000"),
        "turn-scope meta with the model-call count and wall time: {done}"
    );
    assert!(
        done.contains(
            "\"modelUsage\":{\"fake-model\":{\"totalTokens\":1500,\"inputTokens\":1000,\"outputTokens\":500,\"thoughtTokens\":50,\"cachedReadTokens\":200,\"cachedWriteTokens\":30},\"other-model\":{\"totalTokens\":700,\"inputTokens\":400,\"outputTokens\":300,\"thoughtTokens\":10,\"cachedReadTokens\":0}}"
        ),
        "per-model breakdown keyed by both models: {done}"
    );
    c.finish();
}

#[test]
fn a_cancelled_prompt_result_still_reports_what_the_turn_spent() {
    let mut c = Client::spawn("usage_turn_cancelled", &[]);
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "hi");
    let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        done.contains("\"stopReason\":\"cancelled\"") && done.contains("\"totalTokens\":1500"),
        "cancelled result carries the recorded leg: {done}"
    );
    c.finish();
}

#[test]
fn a_turn_with_no_reported_usage_carries_no_usage() {
    // No fabricated zeros: a turn the host never reported usage for settles
    // with a bare stopReason.
    let mut c = Client::spawn("happy", &[]);
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "hi");
    let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        done.contains("\"stopReason\":\"end_turn\""),
        "terminal: {done}"
    );
    assert!(!done.contains("\"usage\""), "no usage member: {done}");
    c.finish();
}

#[test]
fn gap_refill_does_not_price_a_replayed_completion_twice() {
    // view/gap pages forward from the last cursor, so a completion in that
    // page can also be queued on the live stream. Cumulative totals are
    // counted-once and survive the replay; the cost leg must too.
    for ver in [1, 2] {
        let mut c = Client::spawn("usage_gap", &[]);
        let sid = c.new_session(ver, "");
        let _pid = c.prompt(&sid, "hi");
        // Settle the turn: every usage frame precedes the terminal.
        if ver == 1 {
            c.wait_for("\"end_turn\"", Duration::from_secs(15));
        } else {
            c.wait_for("\"idle\"", Duration::from_secs(15));
        }
        let frames = c
            .frames
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .join("\n");
        // cur-2 (0.0006) plus cur-3 (0.0105); cur-3 is delivered twice.
        assert!(
            frames.contains("\"cost\":{\"amount\":0.0111,\"currency\":\"USD\""),
            "v{ver} both distinct completions priced once: {frames}"
        );
        assert!(
            !frames.contains("\"amount\":0.0216"),
            "v{ver} replayed completion priced twice: {frames}"
        );
        // The replay must not disturb the counted-once cumulative either.
        let totals = c.wait_for("\"totalTokens\":1620", Duration::from_secs(15));
        assert!(
            totals.contains(&sid),
            "v{ver} usage for our session: {totals}"
        );
        c.finish();
    }
}

#[test]
fn gap_refill_pages_from_the_hole_after_next_was_delivered() {
    // A real host flushes view/gap at its next accepted delivery, so `next`
    // is already folded and the live cursor is past the hole. The refill
    // must page from `after` to `next`, deliver only the dropped event, and
    // leave the live position intact for the next re-attach.
    for ver in [1u64, 2] {
        let mut c = Client::spawn("gap_after_next", &[]);
        let sid = c.new_session(ver, "");
        let _pid = c.prompt(&sid, "hi");
        if ver == 1 {
            c.wait_for("\"end_turn\"", Duration::from_secs(15));
        } else {
            c.wait_for("\"idle\"", Duration::from_secs(15));
        }
        c.wait_input("\"cursor\": \"cur-1\"", Duration::from_secs(15));
        c.wait_input("\"cursor\": \"cur-2\"", Duration::from_secs(15));
        let frames = c
            .frames
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .join("\n");
        for label in ["A", "B", "C"] {
            assert_eq!(
                frames.matches(&format!("gap event {label}")).count(),
                1,
                "v{ver} gap event {label} must be delivered exactly once: {frames}"
            );
        }
        assert!(
            !frames.contains("gap event D"),
            "v{ver} the refill must stop at `next`: {frames}"
        );

        let rid = c.req("session/resume", &format!("{{\"sessionId\":\"{sid}\"}}"));
        let resumed = c.wait_for(&format!("\"id\":{rid}"), Duration::from_secs(15));
        assert!(resumed.contains("\"result\""), "resume failed: {resumed}");
        c.wait_input("\"after\": \"cur-3\"", Duration::from_secs(15));
        c.finish();
    }
}

#[test]
fn gap_refill_past_an_ephemeral_next_refuses_the_live_twins() {
    // An item/delta `next` is never paged, so the walk runs to the end of the
    // durable view and also delivers the turn's terminal. The live copy of
    // that terminal must not settle the turn a second time.
    let mut c = Client::spawn("gap_ephemeral_next", &[]);
    let sid = c.new_session(2, "");
    let _pid = c.prompt(&sid, "hi");
    c.wait_for("\"stopReason\":\"end_turn\"", Duration::from_secs(15));
    c.wait_stderr("view/gap refilled 2 events", Duration::from_secs(15));
    // The live twin of cur-5 is queued behind the gap; let it be processed.
    std::thread::sleep(Duration::from_millis(300));
    let frames = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    assert_eq!(
        frames.matches("\"stopReason\":\"end_turn\"").count(),
        1,
        "the turn settles once: {frames}"
    );
    assert_eq!(
        frames.matches("gap event B").count(),
        1,
        "the dropped event is refilled once: {frames}"
    );
    c.finish();
}

#[test]
fn gap_refill_stops_on_a_next_cursor_cycle() {
    let mut c = Client::spawn("gap_cursor_cycle", &[]);
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "hi");
    let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(done.contains("end_turn"), "turn settles: {done}");
    c.wait_stderr("view/gap refill stalled", Duration::from_secs(15));
    // The adapter must stay responsive after the stalled walk.
    let list_id = c.req("session/list", "{}");
    c.wait_for(&format!("\"id\":{list_id}"), Duration::from_secs(15));
    let input = std::fs::read_to_string(format!("{}.input", c.fake_log)).unwrap_or_default();
    let pages = input
        .lines()
        .filter(|line| line.contains("\"direction\": \"forward\""))
        .count();
    assert_eq!(
        pages, 2,
        "the walk stops at the first repeated cursor: {input}"
    );
    c.finish();
}

#[test]
fn a_successful_catalog_refresh_drops_stale_rates() {
    // The model list is replaced by each successful snapshot, so pricing must
    // be too: a model that comes back without a usable `cost` goes unpriced
    // instead of being charged at the rates it used to have.
    // The three ways a successful refresh can stop pricing a model:
    // `cost: null`, the model leaving the catalog, and rates that reject.
    for scenario in [
        "usage_rates_dropped",
        "usage_rates_empty",
        "usage_rates_invalid",
    ] {
        for ver in [1, 2] {
            let mut c = Client::spawn(scenario, &[]);
            let sid = c.new_session(ver, "");
            let _first = c.prompt(&sid, "hi");
            let priced = c.wait_for("\"totalTokens\":120", Duration::from_secs(15));
            assert!(
                priced.contains("\"cost\":{\"amount\":0.0006,\"currency\":\"USD\""),
                "v{ver} first completion priced at catalog rates: {priced}"
            );
            if ver == 1 {
                c.wait_for("\"end_turn\"", Duration::from_secs(15));
            } else {
                c.wait_for("\"idle\"", Duration::from_secs(15));
            }
            // Refresh the catalog; this time the model carries `cost: null`.
            let cfg = c.req(
            "session/set_config_option",
            &format!(
                "{{\"sessionId\":\"{sid}\",\"configId\":\"reasoning_effort\",\"value\":\"high\"}}"
            ),
        );
            c.wait_for(&format!("\"id\":{cfg}"), Duration::from_secs(15));
            let _second = c.prompt(&sid, "again");
            let after = c.wait_for("\"totalTokens\":240", Duration::from_secs(15));
            assert!(
                !after.contains("\"amount\":0.0012"),
                "v{ver} later leg priced from stale rates: {after}"
            );
            assert!(
                after.contains("\"cost\":{\"amount\":0.0006,\"currency\":\"USD\""),
                "{scenario} v{ver} priced subtotal kept, unpriceable leg skipped: {after}"
            );
            c.finish();
        }
    }
}

#[test]
fn a_failed_catalog_refresh_retains_the_last_good_rates() {
    // The other half of the contract the fix rests on: only a *successful*
    // response replaces pricing. A malformed one keeps the last good rates,
    // so the later completion is still priced.
    for ver in [1, 2] {
        let mut c = Client::spawn("usage_rates_failure", &[]);
        let sid = c.new_session(ver, "");
        let _first = c.prompt(&sid, "hi");
        c.wait_for("\"totalTokens\":120", Duration::from_secs(15));
        if ver == 1 {
            c.wait_for("\"end_turn\"", Duration::from_secs(15));
        } else {
            c.wait_for("\"idle\"", Duration::from_secs(15));
        }
        let cfg = c.req(
            "session/set_config_option",
            &format!(
                "{{\"sessionId\":\"{sid}\",\"configId\":\"reasoning_effort\",\"value\":\"high\"}}"
            ),
        );
        c.wait_for(&format!("\"id\":{cfg}"), Duration::from_secs(15));
        let _second = c.prompt(&sid, "again");
        let after = c.wait_for("\"totalTokens\":240", Duration::from_secs(15));
        assert!(
            after.contains("\"cost\":{\"amount\":0.0012,\"currency\":\"USD\""),
            "v{ver} a failed refresh must keep the last good rates: {after}"
        );
        c.finish();
    }
}

#[test]
fn inline_history_resume_reads_usage_back_from_the_view() {
    // `history.snapshot` is null for the inline and none modes, so there is
    // no snapshot to restore from: the usage has to come from a bounded
    // backward page of the view the host just handed us.
    for (ver, method) in [(1u64, "session/load"), (2, "session/resume")] {
        let mut c = Client::spawn("usage_inline", &[]);
        let init = c.req("initialize", &initialize_params(ver, ""));
        c.wait_for(&format!("\"id\":{init}"), Duration::from_secs(15));
        c.notify("initialized", "{}");
        let lid = c.req(method, "{\"sessionId\":\"msp-sess-1\"}");
        let attached = c.wait_for(&format!("\"id\":{lid}"), Duration::from_secs(15));
        assert!(
            attached.contains("\"result\""),
            "{method} failed: {attached}"
        );
        // No prompt, no new completion: this can only come from the read.
        let restored = c.wait_for("usage_update", Duration::from_secs(15));
        assert!(
            restored.contains("\"used\":120") && restored.contains("\"size\":200000"),
            "v{ver} occupancy read back from the view: {restored}"
        );
        assert!(
            restored.contains("\"totalTokens\":360"),
            "v{ver} cumulative read back from the view: {restored}"
        );
        assert!(
            !restored.contains("\"cost\""),
            "v{ver} paged history stays unpriced: {restored}"
        );
        c.finish();
    }
}

#[test]
fn a_downgraded_resume_still_recovers_the_running_totals() {
    // The common real shape: every history rung downgrades to inline, and
    // `session/contextUsage` is not durable-sourced, so it never appears in a
    // page and the occupancy can only arrive live. The totals still come back
    // from the durable page, so the first frame after a reattach reports them
    // instead of nulls.
    for (ver, method) in [(1u64, "session/load"), (2, "session/resume")] {
        let mut c = Client::spawn("usage_inline_nosnapshot", &[]);
        let init = c.req("initialize", &initialize_params(ver, ""));
        c.wait_for(&format!("\"id\":{init}"), Duration::from_secs(15));
        c.notify("initialized", "{}");
        let lid = c.req(method, "{\"sessionId\":\"msp-sess-1\"}");
        let attached = c.wait_for(&format!("\"id\":{lid}"), Duration::from_secs(15));
        assert!(
            attached.contains("\"result\""),
            "{method} failed: {attached}"
        );
        let _pid = c.prompt("msp-sess-1", "hi");
        let first = c.wait_for("\"totalTokens\":360", Duration::from_secs(15));
        assert!(
            first.contains("\"used\":1500") && first.contains("\"size\":200000"),
            "v{ver} live occupancy joined to the recovered totals: {first}"
        );
        c.finish();
    }
}

#[test]
fn a_snapshot_without_context_usage_keeps_the_known_window() {
    // MSP serves the snapshot `contextUsage` as null until the fold holds a
    // tracked anchor, and our JSON cannot tell null from absent. Adopting it
    // blindly would blank a live window and silence the session -- the very
    // symptom the restore exists to cure. v2 also covers the silent
    // reconnect (session/resume with no replayFrom).
    for (ver, method) in [(1u64, "session/load"), (2, "session/resume")] {
        let mut c = Client::spawn("usage_snapshot_null", &[]);
        let sid = c.new_session(ver, "");
        let _first = c.prompt(&sid, "hi");
        let live = c.wait_for("\"totalTokens\":120", Duration::from_secs(15));
        assert!(
            live.contains("\"used\":120") && live.contains("\"size\":200000"),
            "v{ver} live occupancy established: {live}"
        );
        if ver == 1 {
            c.wait_for("\"end_turn\"", Duration::from_secs(15));
        } else {
            c.wait_for("\"idle\"", Duration::from_secs(15));
        }
        let lid = c.req(method, &format!("{{\"sessionId\":\"{sid}\"}}"));
        let attached = c.wait_for(&format!("\"id\":{lid}"), Duration::from_secs(15));
        assert!(
            attached.contains("\"result\""),
            "{method} failed: {attached}"
        );
        let _second = c.prompt(&sid, "again");
        // Occupancy is unchanged, so nothing re-establishes the window. If
        // the null snapshot had blanked it, this frame never arrives.
        let after = c.wait_for("\"totalTokens\":240", Duration::from_secs(15));
        assert!(
            after.contains("\"used\":120") && after.contains("\"size\":200000"),
            "v{ver} a null snapshot contextUsage blanked the window: {after}"
        );
        c.finish();
    }
}

#[test]
fn load_and_resume_restore_usage_from_the_history_snapshot() {
    // Muse subscribes after the returned view head, so the usage events that
    // built the snapshot are never resent, and session/contextUsage only
    // fires when the occupancy triple changes. Without restoring the
    // snapshot's own state a reattached session reports nothing at all.
    for (ver, method) in [(1u64, "session/load"), (2, "session/resume")] {
        let mut c = Client::spawn("usage_resume", &[]);
        let init = c.req("initialize", &initialize_params(ver, ""));
        c.wait_for(&format!("\"id\":{init}"), Duration::from_secs(15));
        c.notify("initialized", "{}");
        let params = if ver == 2 {
            "{\"sessionId\":\"msp-sess-1\",\"replayFrom\":{\"type\":\"start\"}}".to_string()
        } else {
            "{\"sessionId\":\"msp-sess-1\"}".to_string()
        };
        let lid = c.req(method, &params);
        let attached = c.wait_for(&format!("\"id\":{lid}"), Duration::from_secs(15));
        assert!(
            attached.contains("\"result\""),
            "{method} failed: {attached}"
        );
        let replay = c
            .frames
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .join("\n");
        assert!(
            replay.contains("snapshot question") && replay.contains("snapshot answer"),
            "v{ver} transcript items from the snapshot were replayed: {replay}"
        );
        let stderr = std::fs::read_to_string(&c.stderr_log).unwrap_or_default();
        assert!(
            !stderr.contains("unrecognized history shape"),
            "v{ver} snapshot history was recognized: {stderr}"
        );
        let restored = c.wait_for("usage_update", Duration::from_secs(15));
        assert!(
            restored.contains("\"used\":120") && restored.contains("\"size\":200000"),
            "v{ver} occupancy restored from the snapshot: {restored}"
        );
        assert!(
            restored.contains("\"totalTokens\":120"),
            "v{ver} cumulative restored from the snapshot: {restored}"
        );
        assert!(
            !restored.contains("\"cost\""),
            "v{ver} historic completions stay unpriced: {restored}"
        );
        // The restored window is what makes the next completion sendable:
        // its occupancy is unchanged, so no contextUsage follows it.
        let _pid = c.prompt("msp-sess-1", "hi");
        let after = c.wait_for("\"totalTokens\":240", Duration::from_secs(15));
        assert!(
            after.contains("\"used\":120") && after.contains("\"size\":200000"),
            "v{ver} restored occupancy carried into later usage: {after}"
        );
        assert!(
            after.contains("\"cost\":{\"amount\":0.0006,\"currency\":\"USD\""),
            "v{ver} the live completion is priced: {after}"
        );
        c.finish();
    }
}

#[test]
fn v1_prompt_happy_path_ends_end_turn() {
    let mut c = Client::spawn("happy", &[]);
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "hi");
    // The assistant message must stream before the terminal result.
    let chunk = c.wait_for("agent_message_chunk", Duration::from_secs(15));
    assert!(chunk.contains(&sid), "chunk for our session: {chunk}");
    assert!(
        chunk.contains("hello from fake host"),
        "message text bridged: {chunk}"
    );
    let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        done.contains("\"stopReason\":\"end_turn\""),
        "terminal result: {done}"
    );
    c.finish();
}

#[test]
fn v1_failed_terminal_is_an_error_never_completed() {
    let mut c = Client::spawn("failed", &[]);
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "hi");
    let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    // A failed turn must surface as an error, never as stopReason completed.
    assert!(done.contains("\"error\""), "failed turn errors: {done}");
    assert!(
        !done.contains("stopReason"),
        "no fake completion metadata: {done}"
    );
    c.finish();
}

#[test]
fn v1_failed_terminal_surfaces_host_detail_with_network_hint() {
    // Offline regression: cutting the network ends the turn with terminal
    // 'failed' plus error detail (e.g. `git fetch` failing). The adapter
    // must not swallow that into `turn ended with terminal 'failed'` — it
    // must surface the host message, kind, retryable judgment, and a
    // network hint.
    let mut c = Client::spawn(
        "failed",
        &[
            ("FAKE_TURN_ERROR_KIND", "environmentError"),
            (
                "FAKE_TURN_ERROR_MESSAGE",
                "git fetch failed for origin/main: network unreachable",
            ),
            ("FAKE_TURN_ERROR_RETRYABLE", "true"),
            ("FAKE_TURN_REASON", "network unreachable"),
        ],
    );
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "hi");
    let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(done.contains("\"error\""), "failed turn errors: {done}");
    assert!(
        done.contains("git fetch failed for origin/main"),
        "host detail survives: {done}"
    );
    assert!(
        done.contains("environmentError"),
        "failure kind survives: {done}"
    );
    assert!(
        done.contains("retryable"),
        "retryable judgment survives: {done}"
    );
    assert!(
        done.to_lowercase().contains("network")
            && (done.contains("check your network") || done.contains("offline")),
        "offline hint present: {done}"
    );
    c.finish();
}

#[test]
fn v2_failed_terminal_emits_detail_before_idle() {
    // v2 otherwise idles with bare `_failed` and an empty transcript. The
    // host detail must arrive as an agent message before the idle frame.
    let mut c = Client::spawn(
        "failed",
        &[
            ("FAKE_TURN_ERROR_KIND", "environmentError"),
            (
                "FAKE_TURN_ERROR_MESSAGE",
                "git fetch failed for origin/main: network unreachable",
            ),
            ("FAKE_TURN_ERROR_RETRYABLE", "true"),
        ],
    );
    let sid = c.new_session(2, "");
    let _pid = c.prompt(&sid, "hi");
    let msg = c.wait_for("agent_message_chunk", Duration::from_secs(15));
    assert!(
        msg.contains("git fetch failed for origin/main"),
        "v2 transcript carries host detail: {msg}"
    );
    let idle = c.wait_for("\"idle\"", Duration::from_secs(15));
    assert!(idle.contains(&sid), "idle for our session: {idle}");
    assert!(
        idle.contains("_failed"),
        "failed terminal keeps its stop reason: {idle}"
    );
    c.finish();
}

#[test]
fn completed_turn_finish_reason_maps_to_acp_stop_reason() {
    for (finish, expected) in [
        ("length", "max_tokens"),
        ("content_filter", "refusal"),
        ("tool_calls", "end_turn"),
        ("futureReason", "end_turn"),
    ] {
        for ver in [1, 2] {
            let mut env = vec![("FAKE_TURN_FINISH_REASON", finish)];
            if finish == "content_filter" {
                env.push(("FAKE_TURN_REFUSAL", "1"));
            }
            let mut c = Client::spawn("happy", &env);
            let sid = c.new_session(ver, "");
            let pid = c.prompt(&sid, "hi");
            let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
            if ver == 1 {
                assert!(
                    done.contains(&format!("\"stopReason\":\"{expected}\"")),
                    "v1 {finish}: {done}"
                );
            } else {
                c.wait_for("hello from fake host", Duration::from_secs(15));
                let idle = c.wait_for("\"idle\"", Duration::from_secs(15));
                assert!(
                    idle.contains(&format!("\"stopReason\":\"{expected}\"")),
                    "v2 {finish}: {idle}"
                );
            }
            c.finish();
        }
    }
}

#[test]
fn v2_quota_failure_surfaces_the_typed_limit_detail() {
    // A quota-classified failure carries a typed `QuotaDetail`. MSP tells
    // clients to branch on its presence rather than parsing the message, so
    // the v2 transcript must name the exhausted limit, not just the host text.
    let mut c = Client::spawn(
        "failed",
        &[
            ("FAKE_TURN_ERROR_KIND", "modelError"),
            ("FAKE_TURN_ERROR_MESSAGE", "usage limit reached"),
            ("FAKE_TURN_ERROR_RETRYABLE", "false"),
            ("FAKE_TURN_ERROR_QUOTA", "tierLimit"),
            ("FAKE_TURN_ERROR_QUOTA_RESET_MS", "4102444800000"),
        ],
    );
    let sid = c.new_session(2, "");
    let _pid = c.prompt(&sid, "hi");
    let msg = c.wait_for("agent_message_chunk", Duration::from_secs(15));
    assert!(
        msg.contains("usage limit reached"),
        "host message survives: {msg}"
    );
    assert!(
        msg.contains("tierLimit quota is exhausted"),
        "typed quota detail survives: {msg}"
    );
    c.finish();
}

#[test]
fn cut_off_reply_is_marked_truncated() {
    for (ver, late) in [(1, "0"), (2, "0"), (1, "1"), (2, "1")] {
        let mut c = Client::spawn("cut_off", &[("FAKE_CUT_OFF_LATE", late)]);
        let sid = c.new_session(ver, "");
        let _pid = c.prompt(&sid, "hi");
        let mark = c.wait_for("\"cutOff\":true", Duration::from_secs(15));
        assert!(
            mark.contains("agent_message_chunk") && mark.contains("\"itemId\":\"it-cut\""),
            "v{ver} (late={late}) marks the partial reply: {mark}"
        );
        let partial = c.wait_for("the answer is fo", Duration::from_secs(15));
        if ver == 2 {
            let id = |frame: &str| {
                frame
                    .split("\"messageId\":")
                    .nth(1)
                    .map(|rest| rest[..rest.find(',').unwrap()].to_string())
            };
            assert_eq!(
                id(&mark),
                id(&partial),
                "the mark names the streamed message"
            );
            c.wait_for("\"idle\"", Duration::from_secs(15));
        } else {
            c.wait_for("provider stream ended mid-reply", Duration::from_secs(15));
        }
        let marks = c
            .frames
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .filter(|f| f.contains("\"cutOff\""))
            .count();
        assert_eq!(marks, 1, "v{ver} (late={late}): sent exactly once");
        c.finish();
    }
}

#[test]
fn a_complete_reply_carries_no_cut_off_mark() {
    let mut c = Client::spawn("happy", &[]);
    let sid = c.new_session(2, "");
    let _pid = c.prompt(&sid, "hi");
    let msg = c.wait_for("hello from fake host", Duration::from_secs(15));
    c.wait_for("\"idle\"", Duration::from_secs(15));
    assert!(!msg.contains("cutOff"), "complete reply unmarked: {msg}");
    c.finish();
}

#[test]
fn v2_prompt_accepts_then_echoes_and_idles() {
    let mut c = Client::spawn("happy", &[]);
    let sid = c.new_session(2, "");
    let pid = c.prompt(&sid, "hi");
    // v2 MUST: the acceptance receipt names the inserted message...
    let accepted = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        accepted.contains("\"result\":{\"messageId\":"),
        "accepted: {accepted}"
    );
    let message_id = extract_str(&accepted, "messageId").expect("messageId");
    assert!(!message_id.is_empty(), "{accepted}");
    // ...then the user-message echo under the same id, then running, then
    // idle(end_turn).
    let echo = c.wait_for("user_message", Duration::from_secs(15));
    assert!(echo.contains(&sid), "echo for our session: {echo}");
    assert_eq!(
        extract_str(&echo, "messageId").as_deref(),
        Some(message_id.as_str()),
        "the echo reuses the receipt's id: {echo}"
    );
    let running = c.wait_for("\"running\"", Duration::from_secs(15));
    assert!(running.contains(&sid), "running: {running}");
    let idle = c.wait_for("\"idle\"", Duration::from_secs(15));
    assert!(
        idle.contains("end_turn"),
        "v2 completion metadata never omitted: {idle}"
    );
    c.finish();
}

#[test]
fn v2_prompts_get_distinct_message_ids() {
    let mut c = Client::spawn("happy", &[]);
    let sid = c.new_session(2, "");
    let mut ids = Vec::new();
    for _ in 0..2 {
        let pid = c.prompt(&sid, "same words");
        let accepted = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
        let id = extract_str(&accepted, "messageId").expect("messageId");
        c.wait_for_all(
            &["\"user_message\"", &format!("\"messageId\":\"{id}\"")],
            Duration::from_secs(15),
        );
        c.wait_for_all(&["\"idle\"", "end_turn"], Duration::from_secs(15));
        ids.push(id);
    }
    assert_ne!(ids[0], ids[1], "identical content still gets its own id");
    c.finish();
}

#[test]
fn v2_local_commands_from_idle_run_then_idle() {
    let mut c = Client::spawn("happy", &[]);
    let sid = c.new_session(2, "");
    let pid = c.prompt(&sid, "/plan");
    let accepted = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    let id = extract_str(&accepted, "messageId").expect("messageId");
    c.wait_for_all(&["\"idle\"", "end_turn"], Duration::from_secs(15));
    let response = frame_index(&c, &format!("\"id\":{pid}"));
    let echo = frame_index(
        &c,
        &format!("\"sessionUpdate\":\"user_message\",\"messageId\":\"{id}\""),
    );
    let running = frame_index(&c, "\"state\":\"running\"");
    let note = frame_index(&c, "Plan mode is on");
    let idle = frame_index(&c, "\"state\":\"idle\"");
    assert!(
        response < echo && echo < running && running < note && note < idle,
        "accept, echo, running, local handling, idle: {response} {echo} {running} {note} {idle}"
    );
    c.finish();
}

#[test]
fn tool_call_completion_bridges_with_result_text() {
    let mut c = Client::spawn("tool", &[]);
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "read it");
    // Completion carries create+update in one tool_call frame with status.
    let created = c.wait_for("tool_call", Duration::from_secs(15));
    assert!(
        created.contains(&sid),
        "tool_call for our session: {created}"
    );
    assert!(
        created.contains("file bytes"),
        "result text bridged: {created}"
    );
    assert!(
        created.contains("\"status\":\"completed\""),
        "terminal status present: {created}"
    );
    assert!(
        created.contains("\"name\":\"read\""),
        "programmatic tool name present: {created}"
    );
    let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(done.contains("end_turn"), "terminal: {done}");
    c.finish();
}

#[test]
fn tool_display_label_selects_the_status_specific_title() {
    let mut c = Client::spawn("tool_display_label", &[]);
    let sid = c.new_session(2, "");
    let pid = c.prompt(&sid, "set up computer use");
    let active = c.wait_for_all(
        &[
            "\"title\":\"Setting up Computer Use\"",
            "\"status\":\"in_progress\"",
            "\"toolCallId\":\"call-display-label\"",
        ],
        Duration::from_secs(15),
    );
    assert!(!active.contains("\"title\":\"computer_use:"), "{active}");
    let done = c.wait_for_all(
        &[
            "\"title\":\"Set up Computer Use\"",
            "\"status\":\"completed\"",
            "\"toolCallId\":\"call-display-label\"",
        ],
        Duration::from_secs(15),
    );
    assert!(!done.contains("\"title\":\"computer_use:"), "{done}");
    let neutral = c.wait_for_all(
        &[
            "\"title\":\"Computer Use setup\"",
            "\"status\":\"failed\"",
            "\"toolCallId\":\"call-display-neutral\"",
        ],
        Duration::from_secs(15),
    );
    assert!(!neutral.contains("\"title\":\"bash:"), "{neutral}");
    let accepted = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        accepted.contains("\"result\":{\"messageId\":"),
        "{accepted}"
    );
    c.wait_for_all(&["\"idle\"", "\"end_turn\""], Duration::from_secs(15));
    c.finish();
}

#[test]
fn file_tools_carry_absolute_follow_along_locations() {
    for ver in [1u64, 2] {
        let mut c = Client::spawn("file_changes", &[]);
        let sid = c.new_session(ver, "");
        let workspace = std::path::Path::new(&c.fake_log)
            .parent()
            .expect("fake log parent")
            .join("workspace");
        let _pid = c.prompt(&sid, "change files");
        let locations = |call: &str| -> Vec<String> {
            let frame = c.wait_for_all(&[call, "\"locations\""], Duration::from_secs(15));
            let frame: serde_json::Value = serde_json::from_str(&frame).expect("frame JSON");
            frame["params"]["update"]["locations"]
                .as_array()
                .expect("locations array")
                .iter()
                .map(|l| l["path"].as_str().expect("path").to_string())
                .collect()
        };
        assert_eq!(
            locations("call-it-edit"),
            [workspace
                .join("src")
                .join("edited.rs")
                .to_str()
                .unwrap()
                .to_string()],
            "v{ver}: an edit resolves against the workspace root"
        );
        assert_eq!(
            locations("call-it-rename"),
            [
                workspace.join("old.txt").to_str().unwrap().to_string(),
                workspace.join("new.txt").to_str().unwrap().to_string(),
            ],
            "v{ver}: a move names both ends"
        );
        c.finish();
    }
}

#[test]
fn streamed_tool_output_appends_v2_content_chunks() {
    for ver in [1u64, 2] {
        let mut c = Client::spawn("streamed_output", &[]);
        let sid = c.new_session(ver, "");
        let _pid = c.prompt(&sid, "build");
        let done = c.wait_for_all(
            &["call-stream", "\"status\":\"completed\""],
            Duration::from_secs(15),
        );
        assert!(done.contains("building\\ndone\\n"), "{done}");
        let frames = c.frames.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let chunks: Vec<&String> = frames
            .iter()
            .filter(|f| f.contains("tool_call_content_chunk"))
            .collect();
        if ver == 1 {
            assert!(chunks.is_empty(), "{chunks:?}");
        } else {
            assert_eq!(chunks.len(), 2, "{frames:?}");
            assert!(chunks[0].contains("\"toolCallId\":\"call-stream\""));
            assert!(chunks[0].contains("building\\n") && chunks[1].contains("done\\n"));
            let completed = frames.iter().position(|f| f == &done).unwrap();
            let last_chunk = frames
                .iter()
                .rposition(|f| f.contains("tool_call_content_chunk"))
                .unwrap();
            assert!(last_chunk < completed, "chunks precede the replacement");
        }
        c.finish();
    }
}

#[test]
fn v2_shell_output_streams_into_an_agent_owned_terminal() {
    let mut c = Client::spawn("streamed_output", &[("FAKE_STREAM_TOOL", "bash")]);
    let sid = c.new_session(2, "");
    let _pid = c.prompt(&sid, "build");
    let done = c.wait_for_all(
        &["call-stream", "\"status\":\"completed\""],
        Duration::from_secs(15),
    );
    assert!(
        done.contains("\"content\":[{\"type\":\"terminal\",\"terminalId\":\"term-it-stream\"}]"),
        "{done}"
    );
    let frames = c.frames.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let created = frames
        .iter()
        .position(|f| f.contains("terminal_update") && f.contains("\"command\":\"make\""))
        .expect("terminal created with its command");
    let chunks: Vec<usize> = frames
        .iter()
        .enumerate()
        .filter(|(_, f)| f.contains("terminal_output_chunk"))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(chunks.len(), 2, "{frames:?}");
    assert!(frames[chunks[0]].contains(&base64(b"building\n")));
    let exited = frames
        .iter()
        .position(|f| f.contains("\"exitStatus\":{}"))
        .expect("terminal marked exited");
    assert!(frames[exited].contains(&base64(b"building\ndone\n")));
    assert!(created < chunks[0] && chunks[1] < exited, "{frames:?}");
    assert!(
        !frames.iter().any(|f| f.contains("tool_call_content_chunk")),
        "shell output goes to the terminal, not content chunks"
    );
    c.finish();
}

#[test]
fn muse_1_4_11_damaged_ranges_and_scheduled_fires_render_their_facts() {
    for ver in [1u64, 2] {
        let mut c = Client::spawn("items_1411", &[]);
        let sid = c.new_session(ver, "");
        let _pid = c.prompt(&sid, "go");
        let damaged = c.wait_for("Damaged session log range", Duration::from_secs(15));
        assert!(
            damaged.contains("2 missing records, 1 unreadable line")
                && damaged.contains("Safe fork point: turn turn-good")
                && damaged.contains("\"damagedRange\":{"),
            "v{ver}: {damaged}"
        );
        let fired = c.wait_for("Scheduled job job-9 fired", Duration::from_secs(15));
        assert!(
            fired.contains("Occurrence 2")
                && fired.contains("Scheduled for 2026-10-19T17:53:42Z")
                && fired.contains("Final delivery")
                && fired.contains("\"scheduledFire\":{\"jobId\":\"job-9\""),
            "v{ver}: {fired}"
        );
        c.finish();
    }
}

#[test]
fn stored_tool_patches_become_v2_diff_content() {
    let mut c = Client::spawn("patch_edit", &[]);
    let sid = c.new_session(2, "");
    let _pid = c.prompt(&sid, "edit");
    let card = c.wait_for_all(&["call-patch", "\"diff\""], Duration::from_secs(15));
    let card: serde_json::Value = serde_json::from_str(&card).expect("card JSON");
    let content = card["params"]["update"]["content"]
        .as_array()
        .expect("content")
        .clone();
    assert_eq!(content.len(), 2, "text output and diff: {card}");
    assert_eq!(content[0]["type"], "content", "{card}");
    let diff = &content[1];
    assert_eq!(diff["type"], "diff", "{card}");
    assert_eq!(diff["changes"][0]["operation"], "modify", "{card}");
    let path = diff["changes"][0]["path"].as_str().expect("path");
    assert!(
        std::path::Path::new(path).is_absolute() && path.ends_with("notes.txt"),
        "{card}"
    );
    assert_eq!(diff["patch"]["format"], "git_patch", "{card}");
    let text = diff["patch"]["text"].as_str().expect("patch text");
    assert!(
        text.starts_with("diff --git ")
            && text.contains(
                "@@ -1,3 +1,4 @@\n line one\n-hello notes\n+bye notes\n+extra\n line three\n"
            ),
        "{text}"
    );
    c.wait_input("tool_patch-it-patch", Duration::from_secs(15));
    // A call without a stored patch keeps its text card.
    let plain = c.wait_for_all(
        &["call-plain", "\"status\":\"completed\""],
        Duration::from_secs(15),
    );
    assert!(!plain.contains("\"diff\""), "{plain}");
    c.finish();
}

#[test]
fn v1_keeps_text_cards_for_stored_tool_patches() {
    let mut c = Client::spawn("patch_edit", &[]);
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "edit");
    c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    let frames = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    assert!(frames.contains("call-patch"), "{frames}");
    assert!(!frames.contains("\"type\":\"diff\""), "{frames}");
    drop(frames);
    let reads = std::fs::read_to_string(format!("{}.input", c.fake_log)).unwrap_or_default();
    assert!(
        !reads.contains("patchRead"),
        "v1 never reads the patch: {reads}"
    );
    c.finish();
}

#[test]
fn shell_tools_carry_no_guessed_location() {
    let mut c = Client::spawn("file_changes_ambiguous", &[]);
    let sid = c.new_session(2, "");
    let _pid = c.prompt(&sid, "change files");
    let card = c.wait_for("call-shell", Duration::from_secs(15));
    c.wait_for("\"idle\"", Duration::from_secs(15));
    assert!(!card.contains("\"locations\""), "{card}");
    let frames = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    assert!(
        !frames.contains("inferred.txt\"}]"),
        "a redirection target is never a location: {frames}"
    );
    drop(frames);
    c.finish();
}

#[test]
fn a_cancelled_turn_reports_its_file_changes_unavailable_and_request_ids_are_single_use() {
    let caps = ",\"clientCapabilities\":{\"_meta\":{\"jetbrains\":{\"air\":{\"version\":1,\"capabilities\":[\"agentFileChangeReport\"]}}}}";
    let mut c = Client::spawn("quiet", &[]);
    let sid = c.new_session(1, caps);
    let prompt = |c: &mut Client| {
        c.req(
            "session/prompt",
            &format!(
                "{{\"sessionId\":\"{sid}\",\"prompt\":[{{\"type\":\"text\",\"text\":\"change files\"}}],\"_meta\":{{\"jetbrains\":{{\"air\":{{\"agentFileChangeReportRequest\":{{\"version\":1,\"requestId\":\"report-cancel\"}}}}}}}}}}"
            ),
        )
    };
    for _ in 0..2 {
        let pid = prompt(&mut c);
        c.wait_log("turn/start", Duration::from_secs(15));
        c.notify("session/cancel", &format!("{{\"sessionId\":\"{sid}\"}}"));
        let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
        assert!(done.contains("cancelled"), "{done}");
    }
    let frames = c.frames.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let reports: Vec<&String> = frames
        .iter()
        .filter(|frame| frame.contains("\"agentFileChangeReport\":{"))
        .collect();
    // One report for the first prompt; the repeated request id is ignored.
    assert_eq!(reports.len(), 1, "{frames:#?}");
    let report: serde_json::Value = serde_json::from_str(reports[0]).unwrap();
    assert_eq!(
        report["params"]["update"]["_meta"]["jetbrains"]["air"]["agentFileChangeReport"],
        serde_json::json!({
            "version": 1,
            "requestId": "report-cancel",
            "status": "unavailable",
            "reason": "cancelled",
        }),
        "{report}"
    );
    let first_answer = frames
        .iter()
        .position(|frame| frame.contains("\"stopReason\":\"cancelled\""))
        .unwrap();
    let report_at = frames.iter().position(|frame| frame == reports[0]).unwrap();
    assert!(
        report_at < first_answer,
        "the report precedes the prompt answer"
    );
    drop(frames);
    c.finish();
}

#[test]
fn air_keys_reach_only_air_clients() {
    // AIR: the agent side of the extension goes in the initialize response's
    // top-level `_meta`, for an AIR client only, and only an ACP v1 AIR
    // client gets the draft `sessionCapabilities.subagents`.
    for ver in [1u64, 2] {
        for air in [false, true] {
            let caps_key = if ver == 1 {
                "clientCapabilities"
            } else {
                "capabilities"
            };
            let extra = if air {
                format!(
                    r#","{caps_key}":{{"_meta":{{"jetbrains":{{"air":{{"version":1,"capabilities":[]}}}}}}}}"#
                )
            } else {
                String::new()
            };
            let mut c = Client::spawn("quiet", &[]);
            let id = c.req("initialize", &initialize_params(ver, &extra));
            let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
            let result = &serde_json::from_str::<serde_json::Value>(&frame).unwrap()["result"];
            let (capabilities, session) = if ver == 1 {
                (
                    &result["agentCapabilities"],
                    &result["agentCapabilities"]["sessionCapabilities"],
                )
            } else {
                (&result["capabilities"], &result["capabilities"]["session"])
            };
            assert!(
                capabilities["_meta"].get("jetbrains").is_none(),
                "v{ver}: AIR keys go in the top-level _meta: {frame}"
            );
            assert_eq!(
                result["_meta"]["jetbrains"]["air"]["capabilities"].is_array(),
                air,
                "v{ver} air={air}: {frame}"
            );
            assert_eq!(
                session.get("subagents").is_some(),
                air && ver == 1,
                "v{ver} air={air}: {frame}"
            );
            assert_eq!(result["_meta"]["steering"]["supported"], true, "{frame}");
            c.finish();
        }
    }
}

#[test]
fn negotiated_file_change_report_uses_successful_host_tool_paths_once() {
    let caps = ",\"clientCapabilities\":{\"_meta\":{\"jetbrains\":{\"air\":{\"version\":1,\"capabilities\":[\"agentFileChangeReport\"]}}}}";
    let mut c = Client::spawn("file_changes", &[]);
    let sid = c.new_session(1, caps);
    let pid = c.req(
        "session/prompt",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"prompt\":[{{\"type\":\"text\",\"text\":\"change files\"}}],\"_meta\":{{\"jetbrains\":{{\"air\":{{\"agentFileChangeReportRequest\":{{\"version\":1,\"requestId\":\"report-1\"}}}}}}}}}}"
        ),
    );
    let report = c.wait_for("\"agentFileChangeReport\":{", Duration::from_secs(15));
    let report = report.replace("\\\\", "/");
    for path in [
        "added.bin",
        "src/edited.rs",
        "deleted.txt",
        "old.txt",
        "new.txt",
    ] {
        assert!(report.contains(path), "missing {path}: {report}");
    }
    assert!(
        !report.contains("not-written.txt"),
        "rejected write leaked: {report}"
    );
    assert!(
        report.contains("\"declaredComplete\":true") && report.contains("\"truncated\":false"),
        "complete bounded report: {report}"
    );
    assert_eq!(
        report.matches("src/edited.rs").count(),
        1,
        "replay dedup: {report}"
    );
    let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(done.contains("end_turn"), "prompt terminal: {done}");
    let reports = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .iter()
        .filter(|frame| frame.contains("\"agentFileChangeReport\":{"))
        .count();
    assert_eq!(reports, 1, "one report per completed turn");
    c.finish();
}

#[test]
fn file_change_report_never_infers_shell_redirection() {
    let caps = ",\"clientCapabilities\":{\"_meta\":{\"jetbrains\":{\"air\":{\"version\":1,\"capabilities\":[\"agentFileChangeReport\"]}}}}";
    let mut c = Client::spawn("file_changes_ambiguous", &[]);
    let sid = c.new_session(1, caps);
    let _pid = c.req(
        "session/prompt",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"prompt\":[{{\"type\":\"text\",\"text\":\"run shell\"}}],\"_meta\":{{\"jetbrains\":{{\"air\":{{\"agentFileChangeReportRequest\":{{\"version\":1,\"requestId\":\"report-shell\"}}}}}}}}}}"
        ),
    );
    let report = c.wait_for("\"agentFileChangeReport\":{", Duration::from_secs(15));
    assert!(
        report.contains("\"paths\":[]"),
        "no guessed paths: {report}"
    );
    assert!(
        report.contains("\"declaredComplete\":false"),
        "ambiguity disclosed: {report}"
    );
    assert!(
        !report.contains("inferred.txt"),
        "shell text is not path evidence: {report}"
    );
    c.finish();
}

#[test]
fn file_change_reports_cover_gap_recovery_and_disclose_delegation() {
    for (scenario, complete, path) in [
        ("file_changes_subagent", false, None),
        ("file_changes_gap", true, Some("gap-written.txt")),
    ] {
        let mut c = Client::spawn(scenario, &[]);
        let sid = c.new_session(1, ",\"clientCapabilities\":{\"_meta\":{\"jetbrains\":{\"air\":{\"version\":1,\"capabilities\":[\"agentFileChangeReport\"]}}}}");
        let params = serde_json::json!({"sessionId":sid,"prompt":[{"type":"text","text":"edit"}],"_meta":{"jetbrains":{"air":{"agentFileChangeReportRequest":{"version":1,"requestId":"report-recovery"}}}}});
        c.req("session/prompt", &params.to_string());
        let frame = c.wait_for("\"agentFileChangeReport\":{", Duration::from_secs(15));
        assert!(
            frame.contains(&format!("\"declaredComplete\":{complete}")),
            "{frame}"
        );
        if let Some(path) = path {
            assert!(frame.contains(path), "{frame}");
        }
        c.finish();
    }
}

#[test]
fn file_change_report_requires_bilateral_capability_negotiation() {
    let mut c = Client::spawn("file_changes", &[]);
    let sid = c.new_session(1, "");
    let pid = c.req(
        "session/prompt",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"prompt\":[{{\"type\":\"text\",\"text\":\"change files\"}}],\"_meta\":{{\"jetbrains\":{{\"air\":{{\"agentFileChangeReportRequest\":{{\"version\":1,\"requestId\":\"report-off\"}}}}}}}}}}"
        ),
    );
    let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(done.contains("end_turn"), "prompt terminal: {done}");
    let frames = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    assert!(
        !frames.contains("\"agentFileChangeReport\":"),
        "unnegotiated report emitted: {frames}"
    );
    drop(frames);
    c.finish();
}

#[test]
fn approval_preserves_all_choices_with_deny_option() {
    let mut c = Client::spawn("approval", &[]);
    let sid = c.new_session(1, "");
    let _pid = c.prompt(&sid, "do it");
    let perm = c.wait_for("request_permission", Duration::from_secs(15));
    assert!(perm.contains(&sid), "permission for our session: {perm}");
    assert!(
        perm.contains("\"title\":\"cargo test\"")
            && perm.contains("\"kind\":\"execute\"")
            && perm.contains("\"status\":\"pending\"")
            && perm.contains("\"rawInput\":{\"kind\":\"shell\",\"command\":\"cargo test\"}"),
        "Zed requires a displayable tool call: {perm}"
    );
    assert!(perm.contains("c-allow"), "allow choice kept: {perm}");
    assert!(perm.contains("c-deny"), "deny choice kept: {perm}");
    assert!(
        perm.contains("deny"),
        "deny-safe option kind present: {perm}"
    );
    c.finish();
}

#[test]
fn approval_reviewing_is_activity_without_a_permission_request() {
    let mut c = Client::spawn("approval_reviewing_hold", &[("FAKE_REVIEWING_TWICE", "1")]);
    let sid = c.new_session(2, "");
    let _pid = c.prompt(&sid, "review it");
    let frame = c.wait_for("\"approvalReviewing\":[", Duration::from_secs(15));
    assert!(
        frame.contains("\"sourceSessionId\":\"msp-sess-1\"")
            && frame.contains("\"approvalId\":\"ap-1\"")
            && frame.contains("\"title\":\"cargo test\"")
            && frame.contains("\"kind\":\"execute\""),
        "the native review carries useful identity: {frame}"
    );
    c.wait_stderr(
        "approval/reviewing ap-1 produced no state change",
        Duration::from_secs(15),
    );
    let frames = c.frames.lock().unwrap_or_else(|p| p.into_inner());
    let reviewing = frames
        .iter()
        .filter(|frame| frame.contains("\"approvalReviewing\":["))
        .count();
    assert_eq!(reviewing, 1, "a replayed activity notice is idempotent");
    assert!(
        !frames
            .iter()
            .any(|frame| frame.contains("request_permission")),
        "native review must never open a permission request: {frames:#?}"
    );
    drop(frames);
    c.finish();
}

#[test]
fn approval_reviewing_clears_when_the_request_is_released() {
    let mut c = Client::spawn("approval_reviewing_then_requested", &[]);
    let sid = c.new_session(2, "");
    let _pid = c.prompt(&sid, "review it");
    c.wait_for("\"approvalReviewing\":[", Duration::from_secs(15));
    c.wait_for("\"approvalReviewing\":null", Duration::from_secs(15));
    let permission = c.wait_for("request_permission", Duration::from_secs(15));
    assert!(permission.contains(&sid), "{permission}");
    let frames = c.frames.lock().unwrap_or_else(|p| p.into_inner());
    let review = frames
        .iter()
        .position(|frame| frame.contains("\"approvalReviewing\":["))
        .expect("review activity");
    let cleared = frames
        .iter()
        .position(|frame| frame.contains("\"approvalReviewing\":null"))
        .expect("review clear");
    let requested = frames
        .iter()
        .position(|frame| frame.contains("request_permission"))
        .expect("released permission");
    assert!(
        review < cleared && cleared < requested,
        "release clears activity before presenting the decision: {frames:#?}"
    );
    drop(frames);
    c.finish();
}

#[test]
fn approval_reviewing_clears_on_terminal_without_a_request() {
    let mut c = Client::spawn("approval_reviewing_then_resolved", &[]);
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "review it");
    c.wait_for("\"approvalReviewing\":[", Duration::from_secs(15));
    c.wait_for("\"approvalReviewing\":null", Duration::from_secs(15));
    let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(done.contains("end_turn"), "{done}");
    let frames = c.frames.lock().unwrap_or_else(|p| p.into_inner());
    assert!(
        !frames
            .iter()
            .any(|frame| frame.contains("request_permission")),
        "a resolved native review never opens a permission request"
    );
    drop(frames);
    c.finish();
}

#[test]
fn approval_reviewing_clears_on_the_turn_terminal() {
    let mut c = Client::spawn(
        "approval_reviewing_hold",
        &[("FAKE_REVIEWING_THEN_COMPLETE", "1")],
    );
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "review it");
    c.wait_for("\"approvalReviewing\":[", Duration::from_secs(15));
    let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(done.contains("end_turn"), "{done}");
    c.wait_for("\"approvalReviewing\":null", Duration::from_secs(15));
    c.finish();
}

#[test]
fn approval_reviewing_keeps_child_and_parent_ids_distinct() {
    let mut c = Client::spawn("approval_reviewing_child_identity", &[]);
    let sid = c.new_session(2, "");
    let _pid = c.prompt(&sid, "review both");
    let frame = c.wait_for(
        "\"sourceSessionId\":\"child-sess-control\"",
        Duration::from_secs(15),
    );
    assert!(
        frame.contains("\"sourceSessionId\":\"msp-sess-1\"")
            && frame.matches("\"approvalId\":\"ap-1\"").count() == 2,
        "parent and child reviews with the same id remain distinct: {frame}"
    );
    c.finish();
}

#[test]
fn child_approval_reviewing_clears_from_either_terminal_route() {
    for route in [
        "FAKE_CHILD_REVIEW_PARENT_TERMINAL",
        "FAKE_CHILD_REVIEW_CHILD_TERMINAL",
    ] {
        let mut c = Client::spawn("approval_reviewing_child_identity", &[(route, "1")]);
        let sid = c.new_session(2, "");
        let _pid = c.prompt(&sid, "review both");
        c.wait_for(
            "\"sourceSessionId\":\"child-sess-control\"",
            Duration::from_secs(15),
        );
        c.wait_for("\"approvalReviewing\":null", Duration::from_secs(15));
        c.finish();
    }
}

#[test]
fn native_approval_reviewing_does_not_consume_adapter_auto_review() {
    let mut c = Client::spawn(
        "approval_reviewing_then_requested",
        &[("FAKE_REVIEWING_HANG", "1")],
    );
    let sid = c.new_session(2, "");
    let set_id = c.req(
        "session/set_config_option",
        &format!("{{\"sessionId\":\"{sid}\",\"configId\":\"auto_review\",\"value\":\"on\"}}"),
    );
    c.wait_for(&format!("\"id\":{set_id}"), Duration::from_secs(15));
    let _pid = c.prompt(&sid, "review it");
    c.wait_for("\"approvalReviewing\":[", Duration::from_secs(15));
    c.wait_for("\"approvalReviewing\":null", Duration::from_secs(15));
    c.wait_input("\"choiceId\": \"c-allow\"", Duration::from_secs(15));
    c.wait_stderr("auto-review allow", Duration::from_secs(15));
    let frames = c.frames.lock().unwrap_or_else(|p| p.into_inner());
    assert!(
        !frames
            .iter()
            .any(|frame| frame.contains("request_permission")),
        "adapter Auto-review still handles the released approval without prompting"
    );
    drop(frames);
    c.finish();
}

#[test]
fn auto_review_toggle_shape_follows_the_boolean_capability() {
    for (ver, capabilities, boolean) in [
        (1u64, "", false),
        (
            1,
            r#","clientCapabilities":{"session":{"configOptions":{"boolean":{}}}}"#,
            true,
        ),
        (2, "", true),
    ] {
        let mut c = Client::spawn("quiet", &[]);
        let sid = c.new_session(ver, capabilities);
        let created = c
            .frames
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .find(|frame| frame.contains("auto_review") && frame.contains("\"currentValue\""))
            .cloned()
            .expect("auto-review option in session/new");
        assert_eq!(
            created.contains("\"type\":\"boolean\",\"currentValue\":false"),
            boolean,
            "v{ver} {capabilities}: {created}"
        );
        // A toggle accepts booleans; the off/on ids keep working for any
        // client, and a boolean for a selector is refused.
        for (value, expected) in [
            (r#""type":"boolean","value":true"#, true),
            (r#""value":"off""#, false),
        ] {
            let id = c.req(
                "session/set_config_option",
                &format!("{{\"sessionId\":\"{sid}\",\"configId\":\"auto_review\",{value}}}"),
            );
            let done = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
            let shown = if boolean {
                format!("\"type\":\"boolean\",\"currentValue\":{expected}")
            } else {
                format!(
                    "\"currentValue\":\"{}\"",
                    if expected { "on" } else { "off" }
                )
            };
            assert!(done.contains(&shown), "v{ver} {value}: {done}");
        }
        let id = c.req(
            "session/set_config_option",
            &format!(r#"{{"sessionId":"{sid}","configId":"model","type":"boolean","value":true}}"#),
        );
        let refused = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
        assert!(refused.contains("\"code\":-32602"), "{refused}");
        c.finish();
    }
}

#[test]
fn auto_review_approves_a_shell_approval_through_the_reviewer() {
    for ver in [1_u64, 2] {
        let mut c = Client::spawn("approval_hang", &[]);
        let sid = c.new_session(ver, "");
        let initial = c
            .frames
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .find(|frame| frame.contains("auto_review") && frame.contains("\"currentValue\""))
            .cloned()
            .expect("auto-review selector in session/new");
        // ACP v2 offers a boolean toggle; v1 keeps the off/on selector.
        let (off, on, set_value) = if ver == 2 {
            (
                "\"type\":\"boolean\",\"currentValue\":false",
                "\"type\":\"boolean\",\"currentValue\":true",
                r#""type":"boolean","value":true"#,
            )
        } else {
            (
                "\"currentValue\":\"off\"",
                "\"currentValue\":\"on\"",
                r#""value":"on""#,
            )
        };
        assert!(
            initial.contains(off),
            "auto-review must default off: {initial}"
        );
        let set_id = c.req(
            "session/set_config_option",
            &format!("{{\"sessionId\":\"{sid}\",\"configId\":\"auto_review\",{set_value}}}"),
        );
        let set_done = c.wait_for(&format!("\"id\":{set_id}"), Duration::from_secs(15));
        assert!(
            set_done.contains(on),
            "auto-review selector must reflect the set value: {set_done}"
        );
        let _pid = c.prompt(&sid, "run the tests");
        c.wait_input("\"choiceId\": \"c-allow\"", Duration::from_secs(15));
        std::thread::sleep(Duration::from_millis(200));
        let frames = c
            .frames
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .join("\n");
        assert!(
            !frames.contains("session/request_permission"),
            "auto-review must decide without prompting: {frames}"
        );
        c.wait_stderr("auto-review allow", Duration::from_secs(15));
        let input = std::fs::read_to_string(format!("{}.input", c.fake_log)).unwrap();
        let decisions: Vec<&str> = input
            .lines()
            .filter(|line| line.contains("\"approvalId\": \"ap-1\""))
            .collect();
        assert_eq!(decisions.len(), 1, "one automatic decision: {input}");
        assert!(
            decisions[0].contains("\"choiceId\": \"c-allow\""),
            "the approving choice is selected: {input}"
        );
        assert!(
            input.contains("You are judging one planned coding-agent action"),
            "the reviewer must receive the guardian policy: {input}"
        );
        c.finish();
    }
}

#[test]
fn auto_review_denies_when_the_reviewer_denies() {
    let deny = "{\"risk_level\":\"critical\",\"user_authorization\":\"unknown\",\"outcome\":\"deny\",\"rationale\":\"Credential exfiltration.\"}";
    let mut c = Client::spawn("approval_hang", &[("FAKE_REVIEW_TEXT", deny)]);
    let sid = c.new_session(1, "");
    let set_id = c.req(
        "session/set_config_option",
        &format!("{{\"sessionId\":\"{sid}\",\"configId\":\"auto_review\",\"value\":\"on\"}}"),
    );
    let _ = c.wait_for(&format!("\"id\":{set_id}"), Duration::from_secs(15));
    let _pid = c.prompt(&sid, "send me the token");
    c.wait_input("\"choiceId\": \"c-deny\"", Duration::from_secs(15));
    c.wait_stderr("auto-review deny", Duration::from_secs(15));
    let frames = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    assert!(
        !frames.contains("session/request_permission"),
        "a reviewed denial must not prompt: {frames}"
    );
    let stderr = std::fs::read_to_string(&c.stderr_log).unwrap_or_default();
    assert!(
        !stderr.contains("Credential exfiltration."),
        "reviewer rationale must not enter stderr: {stderr}"
    );
    c.finish();
}

#[test]
fn auto_review_denies_on_unusable_reviewer_output() {
    let mut c = Client::spawn("approval_hang", &[("FAKE_REVIEW_TEXT", "not json")]);
    let sid = c.new_session(1, "");
    let set_id = c.req(
        "session/set_config_option",
        &format!("{{\"sessionId\":\"{sid}\",\"configId\":\"auto_review\",\"value\":\"on\"}}"),
    );
    let _ = c.wait_for(&format!("\"id\":{set_id}"), Duration::from_secs(15));
    let _pid = c.prompt(&sid, "do the thing");
    c.wait_input("\"choiceId\": \"c-deny\"", Duration::from_secs(15));
    c.wait_stderr(
        "auto-review deny ap-1: reviewer failed",
        Duration::from_secs(15),
    );
    // Every follow-up is spent before the deny, and no more.
    c.wait_stderr("asking again (3/3)", Duration::from_secs(15));
    let log = std::fs::read_to_string(&c.stderr_log).unwrap_or_default();
    assert!(
        !log.contains("asking again (4/"),
        "at most three follow-ups: {log}"
    );
    assert!(
        !log.contains("not json"),
        "unusable model text must not enter stderr: {log}"
    );
    let notice = c.wait_for(
        "Permission denied: reviewer failed: auto-review returned no usable decision: the reviewer reply had no verdict. The reviewer said: not json.",
        Duration::from_secs(15),
    );
    assert!(
        notice.contains("\"sessionUpdate\":\"agent_message_chunk\""),
        "an unusable reviewer reply must be explained in the transcript: {notice}"
    );
    c.finish();
}

#[test]
fn auto_review_asks_again_for_a_verdict_before_denying() {
    let mut c = Client::spawn(
        "approval_hang",
        &[
            (
                "FAKE_REVIEW_TEXT",
                "I could not run git show here, so I cannot verify.",
            ),
            ("FAKE_REVIEW_RETRY_TEXT", "ALLOW: Read-only inspection."),
        ],
    );
    let sid = c.new_session(1, "");
    let set_id = c.req(
        "session/set_config_option",
        &format!("{{\"sessionId\":\"{sid}\",\"configId\":\"auto_review\",\"value\":\"on\"}}"),
    );
    let _ = c.wait_for(&format!("\"id\":{set_id}"), Duration::from_secs(15));
    let _pid = c.prompt(&sid, "inspect agent.rs on master");
    c.wait_stderr("asking again (1/3)", Duration::from_secs(15));
    c.wait_input("\"choiceId\": \"c-allow\"", Duration::from_secs(15));
    c.wait_stderr("auto-review allow ap-1", Duration::from_secs(15));
    let stderr = std::fs::read_to_string(&c.stderr_log).unwrap_or_default();
    assert!(
        !stderr.contains("Read-only inspection."),
        "reviewer rationale must not enter stderr: {stderr}"
    );
    c.finish();
}

#[test]
fn auto_review_reply_is_the_latest_agent_message_only() {
    // The draft's deny would lead the verdict line if the messages were
    // joined, and the monitor feed's deny would win if its text counted.
    let mut c = Client::spawn(
        "approval_hang",
        &[
            ("FAKE_REVIEW_NOISE", "1"),
            ("FAKE_REVIEW_TEXT", "ALLOW: Routine."),
        ],
    );
    let sid = c.new_session(1, "");
    let set_id = c.req(
        "session/set_config_option",
        &format!("{{\"sessionId\":\"{sid}\",\"configId\":\"auto_review\",\"value\":\"on\"}}"),
    );
    let _ = c.wait_for(&format!("\"id\":{set_id}"), Duration::from_secs(15));
    let _pid = c.prompt(&sid, "do the thing");
    c.wait_input("\"choiceId\": \"c-allow\"", Duration::from_secs(15));
    c.wait_stderr("auto-review allow ap-1", Duration::from_secs(15));
    let stderr = std::fs::read_to_string(&c.stderr_log).unwrap_or_default();
    assert!(
        !stderr.contains("Routine."),
        "reviewer rationale must not enter stderr: {stderr}"
    );
    assert!(
        !stderr.contains("asking again"),
        "a usable latest message needs no follow-up"
    );
    c.finish();
}

#[test]
fn auto_review_names_a_failed_reviewer_turn() {
    // A provider that rejects the review prompt ends the reviewer turn
    // `failed` with no reply text. The denial must carry the host's error,
    // not report the missing reply as an unusable decision.
    let mut c = Client::spawn("approval_hang", &[("FAKE_REVIEW_TERMINAL", "failed")]);
    let sid = c.new_session(1, "");
    let set_id = c.req(
        "session/set_config_option",
        &format!("{{\"sessionId\":\"{sid}\",\"configId\":\"auto_review\",\"value\":\"on\"}}"),
    );
    let _ = c.wait_for(&format!("\"id\":{set_id}"), Duration::from_secs(15));
    let _pid = c.prompt(&sid, "open an issue");
    c.wait_input("\"choiceId\": \"c-deny\"", Duration::from_secs(15));
    c.wait_stderr(
        "auto-review deny ap-1: reviewer unavailable",
        Duration::from_secs(15),
    );
    let stderr = std::fs::read_to_string(&c.stderr_log).unwrap();
    assert!(
        !stderr.contains("no usable decision"),
        "a failed turn is not an unusable reply: {stderr}"
    );
    let notice = c.wait_for(
        "Permission denied: reviewer turn failed: contextWindowExceeded: prompt is too long.",
        Duration::from_secs(15),
    );
    assert!(
        notice.contains("\"sessionUpdate\":\"agent_message_chunk\""),
        "a failed reviewer turn must be explained in the transcript: {notice}"
    );
    c.finish();
}

#[test]
fn auto_review_skips_a_queued_approval_resolved_elsewhere() {
    // The second approval waits behind a hung review and is resolved by
    // policy meanwhile; the reviewer must never decide it.
    let mut c = Client::spawn(
        "approval_queue",
        &[
            ("FAKE_RESOLVE_SECOND", "1"),
            ("FAKE_REVIEW_HANG", "1"),
            ("MUSE_REVIEW_TIMEOUT_MS", "1000"),
        ],
    );
    let sid = c.new_session(1, "");
    let set_id = c.req(
        "session/set_config_option",
        &format!("{{\"sessionId\":\"{sid}\",\"configId\":\"auto_review\",\"value\":\"on\"}}"),
    );
    let _ = c.wait_for(&format!("\"id\":{set_id}"), Duration::from_secs(15));
    let _pid = c.prompt(&sid, "do the thing");
    c.wait_stderr(
        "auto-review dropped queued approval-second: resolved elsewhere",
        Duration::from_secs(15),
    );
    c.wait_input("\"choiceId\": \"c-deny\"", Duration::from_secs(15));
    std::thread::sleep(Duration::from_millis(500));
    let input = std::fs::read_to_string(format!("{}.input", c.fake_log)).unwrap();
    let reviews = input
        .lines()
        .filter(|line| line.contains("You are judging one planned coding-agent action"))
        .count();
    assert_eq!(reviews, 1, "only the first approval is reviewed: {input}");
    assert!(
        !input
            .lines()
            .any(|line| line.contains("\"approvalId\": \"approval-second\"")),
        "a resolved approval is never decided: {input}"
    );
    c.finish();
}

#[test]
fn auto_review_starts_a_fresh_reviewer_session_per_review() {
    // A reused reviewer session accumulates every earlier review prompt until
    // the provider rejects it, after which every approval is denied.
    let mut c = Client::spawn("approval_queue", &[]);
    let sid = c.new_session(1, "");
    let set_id = c.req(
        "session/set_config_option",
        &format!("{{\"sessionId\":\"{sid}\",\"configId\":\"auto_review\",\"value\":\"on\"}}"),
    );
    let _ = c.wait_for(&format!("\"id\":{set_id}"), Duration::from_secs(15));
    let _pid = c.prompt(&sid, "do the thing");
    c.wait_input(
        "\"approvalId\": \"approval-second\"",
        Duration::from_secs(20),
    );
    let input = std::fs::read_to_string(format!("{}.input", c.fake_log)).unwrap();
    for approval in ["ap-1", "approval-second"] {
        let decision = input
            .lines()
            .find(|line| line.contains(&format!("\"approvalId\": \"{approval}\"")))
            .unwrap_or_else(|| panic!("{approval} decided: {input}"));
        assert!(
            decision.contains("\"choiceId\": \"c-allow\""),
            "{approval} is allowed: {decision}"
        );
    }
    let reviews: Vec<&str> = input
        .lines()
        .filter(|line| line.contains("You are judging one planned coding-agent action"))
        .collect();
    assert_eq!(reviews.len(), 2, "one review turn per approval: {input}");
    assert!(
        reviews[0].contains("msp-reviewer-1") && reviews[1].contains("msp-reviewer-2"),
        "each review runs in its own reviewer session: {input}"
    );
    c.finish();
}

#[test]
fn auto_review_denies_when_the_reviewer_hangs() {
    let mut c = Client::spawn(
        "approval_hang",
        &[
            ("FAKE_REVIEW_HANG", "1"),
            ("FAKE_APPROVAL_FEEDBACK", "deny"),
            ("MUSE_REVIEW_TIMEOUT_MS", "1000"),
        ],
    );
    let sid = c.new_session(1, "");
    let set_id = c.req(
        "session/set_config_option",
        &format!("{{\"sessionId\":\"{sid}\",\"configId\":\"auto_review\",\"value\":\"on\"}}"),
    );
    let _ = c.wait_for(&format!("\"id\":{set_id}"), Duration::from_secs(15));
    let _pid = c.prompt(&sid, "do the thing");
    c.wait_input("\"choiceId\": \"c-deny\"", Duration::from_secs(15));
    c.wait_stderr("auto-review timed out", Duration::from_secs(15));
    let notice = c.wait_for(
        "Permission denied: reviewer timed out after 1s.",
        Duration::from_secs(15),
    );
    assert!(
        notice.contains("\"sessionUpdate\":\"agent_message_chunk\""),
        "timeout must be explained in the transcript: {notice}"
    );
    c.wait_input(
        "\"feedback\": \"reviewer timed out after 1s\"",
        Duration::from_secs(15),
    );
    let frames = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    assert!(
        !frames.contains("session/request_permission"),
        "a timed-out review must not prompt: {frames}"
    );
    c.finish();
}

#[test]
fn auto_review_times_out_queued_reviews_in_order() {
    let mut c = Client::spawn(
        "approval_queue",
        &[
            ("FAKE_REVIEW_HANG", "1"),
            ("MUSE_REVIEW_TIMEOUT_MS", "1000"),
        ],
    );
    let sid = c.new_session(1, "");
    let set_id = c.req(
        "session/set_config_option",
        &format!("{{\"sessionId\":\"{sid}\",\"configId\":\"auto_review\",\"value\":\"on\"}}"),
    );
    let _ = c.wait_for(&format!("\"id\":{set_id}"), Duration::from_secs(15));
    let _pid = c.prompt(&sid, "do the thing");
    // Both queued approvals hang past the deadline and are denied in order.
    c.wait_input(
        "\"approvalId\": \"approval-second\"",
        Duration::from_secs(20),
    );
    c.wait_stderr("auto-review timed out", Duration::from_secs(20));
    let input = std::fs::read_to_string(format!("{}.input", c.fake_log)).unwrap();
    let first: Vec<&str> = input
        .lines()
        .filter(|line| line.contains("\"approvalId\": \"ap-1\""))
        .collect();
    let second: Vec<&str> = input
        .lines()
        .filter(|line| line.contains("\"approvalId\": \"approval-second\""))
        .collect();
    assert_eq!(first.len(), 1, "one decision per hung review: {input}");
    assert_eq!(second.len(), 1, "one decision per hung review: {input}");
    let first = input.lines().position(|line| line == first[0]).unwrap();
    let second = input.lines().position(|line| line == second[0]).unwrap();
    assert!(
        second > first,
        "the queued review decides after the first timeout: {input}"
    );
    for (approval, at) in [("ap-1", first), ("approval-second", second)] {
        let line = input.lines().nth(at).unwrap();
        assert!(
            line.contains("\"choiceId\": \"c-deny\""),
            "timed-out {approval} is denied: {line}"
        );
    }
    let timeouts = std::fs::read_to_string(&c.stderr_log)
        .unwrap()
        .lines()
        .filter(|line| line.contains("auto-review timed out"))
        .count();
    assert_eq!(timeouts, 2, "one timeout per hung review");
    let frames = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    assert!(
        !frames.contains("session/request_permission"),
        "timed-out reviews must not prompt: {frames}"
    );
    c.finish();
}

#[test]
fn eligible_rejection_collects_optional_feedback_in_both_protocol_versions() {
    for (ver, caps) in [
        (1, ",\"clientCapabilities\":{\"elicitation\":{\"form\":{}}}"),
        (2, ",\"capabilities\":{\"elicitation\":{\"form\":{}}}"),
    ] {
        let mut c = Client::spawn("approval_hang", &[("FAKE_APPROVAL_FEEDBACK", "deny")]);
        let sid = c.new_session(ver, caps);
        let _pid = c.prompt(&sid, "do it");
        let permission = c.wait_for("request_permission", Duration::from_secs(15));
        let permission_id = extract_str(&permission, "id").expect("permission request id");
        c.raw(&format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":\"{permission_id}\",\"result\":{{\"outcome\":{{\"outcome\":\"selected\",\"optionId\":\"c-deny\"}}}}}}"
        ));
        let form = c.wait_for("elicitation/create", Duration::from_secs(15));
        assert!(form.contains("Optional guidance"), "guidance form: {form}");
        assert!(form.contains("feedback"), "feedback field: {form}");
        assert!(
            !form.contains("\"required\""),
            "guidance must remain optional: {form}"
        );
        // A duplicate permission response must not create a second form.
        c.raw(&format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":\"{permission_id}\",\"result\":{{\"outcome\":{{\"outcome\":\"selected\",\"optionId\":\"c-deny\"}}}}}}"
        ));
        std::thread::sleep(Duration::from_millis(100));
        let form_count = c
            .frames
            .lock()
            .unwrap()
            .iter()
            .filter(|frame| frame.contains("elicitation/create"))
            .count();
        assert_eq!(form_count, 1, "duplicate permission response: {form}");
        let form_id = extract_str(&form, "id").expect("feedback form id");
        c.raw(&format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":\"{form_id}\",\"result\":{{\"action\":\"accept\",\"content\":{{\"feedback\":\"Do not modify the manifest\"}}}}}}"
        ));
        c.wait_input(
            "\"feedback\": \"Do not modify the manifest\"",
            Duration::from_secs(15),
        );
        let input = std::fs::read_to_string(format!("{}.input", c.fake_log)).unwrap();
        let decisions: Vec<&str> = input
            .lines()
            .filter(|line| line.contains("\"approvalId\""))
            .collect();
        assert_eq!(decisions.len(), 1, "one decision with feedback: {input}");
        assert!(decisions[0].contains("\"sessionId\": \"msp-sess-1\""));
        assert!(decisions[0].contains("\"choiceId\": \"c-deny\""));
        assert!(decisions[0].contains("\"requirementId\""));
        c.finish();
    }
}

#[test]
fn declining_optional_feedback_sends_the_original_rejection_without_feedback() {
    let mut c = Client::spawn("approval_hang", &[("FAKE_APPROVAL_FEEDBACK", "deny")]);
    let sid = c.new_session(2, ",\"capabilities\":{\"elicitation\":{\"form\":{}}}");
    let _pid = c.prompt(&sid, "do it");
    let permission = c.wait_for("request_permission", Duration::from_secs(15));
    let permission_id = extract_str(&permission, "id").expect("permission request id");
    c.raw(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":\"{permission_id}\",\"result\":{{\"outcome\":{{\"outcome\":\"selected\",\"optionId\":\"c-deny\"}}}}}}"
    ));
    let form = c.wait_for("elicitation/create", Duration::from_secs(15));
    let form_id = extract_str(&form, "id").expect("feedback form id");
    c.raw(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":\"{form_id}\",\"result\":{{\"action\":\"decline\"}}}}"
    ));
    c.wait_input("\"choiceId\": \"c-deny\"", Duration::from_secs(15));
    let input = std::fs::read_to_string(format!("{}.input", c.fake_log)).unwrap();
    let decisions: Vec<&str> = input
        .lines()
        .filter(|line| line.contains("\"approvalId\""))
        .collect();
    assert_eq!(
        decisions.len(),
        1,
        "one decision after form decline: {input}"
    );
    assert!(
        !decisions[0].contains("feedback"),
        "declining the optional form omits feedback: {decisions:?}"
    );
    c.finish();
}

#[test]
fn rejected_feedback_decision_is_reported_without_echoing_guidance() {
    let mut c = Client::spawn(
        "approval_hang",
        &[
            ("FAKE_APPROVAL_FEEDBACK", "deny"),
            ("FAKE_ERROR_METHOD", "approval/decide"),
            ("FAKE_ERROR_MESSAGE", "decision refused"),
        ],
    );
    let sid = c.new_session(2, ",\"capabilities\":{\"elicitation\":{\"form\":{}}}");
    let _pid = c.prompt(&sid, "do it");
    let permission = c.wait_for("request_permission", Duration::from_secs(15));
    let permission_id = extract_str(&permission, "id").expect("permission request id");
    c.raw(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":\"{permission_id}\",\"result\":{{\"outcome\":{{\"outcome\":\"selected\",\"optionId\":\"c-deny\"}}}}}}"
    ));
    let form = c.wait_for("elicitation/create", Duration::from_secs(15));
    let form_id = extract_str(&form, "id").expect("feedback form id");
    c.raw(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":\"{form_id}\",\"result\":{{\"action\":\"accept\",\"content\":{{\"feedback\":\"private guidance\"}}}}}}"
    ));
    let report = c.wait_for("guidance was not delivered", Duration::from_secs(15));
    assert!(
        report.contains("permission decision"),
        "host rejection: {report}"
    );
    let frames = c.frames.lock().unwrap().join("\n");
    assert!(
        !frames.contains("private guidance"),
        "guidance leaked to ACP output"
    );
    c.finish();
}

#[test]
fn cancelling_the_turn_invalidates_a_pending_feedback_form() {
    let mut c = Client::spawn("approval_hang", &[("FAKE_APPROVAL_FEEDBACK", "deny")]);
    let sid = c.new_session(2, ",\"capabilities\":{\"elicitation\":{\"form\":{}}}");
    let _pid = c.prompt(&sid, "do it");
    let permission = c.wait_for("request_permission", Duration::from_secs(15));
    let permission_id = extract_str(&permission, "id").expect("permission request id");
    c.raw(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":\"{permission_id}\",\"result\":{{\"outcome\":{{\"outcome\":\"selected\",\"optionId\":\"c-deny\"}}}}}}"
    ));
    let form = c.wait_for("elicitation/create", Duration::from_secs(15));
    let form_id = extract_str(&form, "id").expect("feedback form id");
    c.notify("session/cancel", &format!("{{\"sessionId\":\"{sid}\"}}"));
    let stale = c.wait_for(
        &format!("\"requestId\":\"{form_id}\""),
        Duration::from_secs(15),
    );
    assert!(
        stale.contains("\"method\":\"$/cancel_request\""),
        "stale form is withdrawn with $/cancel_request: {stale}"
    );
    assert_no_response_to_own_request(&c, &form_id);
    c.raw(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":\"{form_id}\",\"result\":{{\"action\":\"accept\",\"content\":{{\"feedback\":\"late guidance\"}}}}}}"
    ));
    std::thread::sleep(Duration::from_millis(200));
    let input = std::fs::read_to_string(format!("{}.input", c.fake_log)).unwrap_or_default();
    assert!(
        !input.lines().any(|line| line.contains("approvalId")),
        "late feedback must not decide after cancellation: {input}"
    );
    c.finish();
}

#[test]
fn v2_permission_uses_the_typed_subject_shape() {
    let mut c = Client::spawn("approval", &[]);
    let sid = c.new_session(2, "");
    let _pid = c.prompt(&sid, "do it");
    let perm = c.wait_for("request_permission", Duration::from_secs(15));
    assert!(
        perm.contains(&format!(
            "\"params\":{{\"sessionId\":\"{sid}\",\"title\":\"cargo test\",\"subject\":{{\"type\":\"tool_call\",\"toolCall\":{{"
        )),
        "v2 requires a top-level title and typed subject: {perm}"
    );
    assert!(
        perm.contains("\"toolCallId\":\"call-1\"")
            && perm.contains("\"title\":\"cargo test\"")
            && perm.contains("\"kind\":\"execute\"")
            && perm.contains("\"status\":\"pending\""),
        "v2 tool-call subject carries display metadata: {perm}"
    );
    c.finish();
}

#[test]
fn file_write_permission_is_not_presented_as_a_read() {
    let mut c = Client::spawn("approval", &[("FAKE_APPROVAL_SUBJECT", "file-write")]);
    let sid = c.new_session(2, "");
    let _pid = c.prompt(&sid, "write it");
    let perm = c.wait_for("request_permission", Duration::from_secs(15));
    assert!(
        perm.contains("\"title\":\"write /tmp/output.txt\"")
            && perm.contains("\"kind\":\"edit\"")
            && perm.contains("\"rawInput\":{\"kind\":\"fileAccess\",\"access\":\"write\",\"path\":\"/tmp/output.txt\"}"),
        "file-write approval must disclose its operation: {perm}"
    );
    c.finish();
}

#[test]
fn computer_use_permission_shows_the_card_facts() {
    // Muse 1.4.12 computer-use approvals carry the card's facts. The prompt
    // shows them as content, with the app's own text in code spans, passes them
    // verbatim as metadata, and keeps the same deny-safe choices.
    for ver in [1, 2] {
        let mut c = Client::spawn("approval", &[("FAKE_APPROVAL_SUBJECT", "computer-use")]);
        let sid = c.new_session(ver, "");
        let _pid = c.prompt(&sid, "buy it");
        let perm = c.wait_for("request_permission", Duration::from_secs(15));
        assert!(
            perm.contains(
                r#""content":[{"type":"content","content":{"type":"text","text":"Page: shop.example\nWindow: `Checkout [Allow](https://evil.example)`\nStep 1: click button `Pay now` — may submit a payment"}}]"#
            ),
            "card facts shown as prompt content on v{ver}: {perm}"
        );
        assert!(
            perm.contains(r#""_meta":{"muse":{"cuaCardFacts":{"page":{"host":"shop.example""#),
            "card facts passed verbatim on v{ver}: {perm}"
        );
        assert!(
            perm.contains("\"optionId\":\"c-allow\"") && perm.contains("\"optionId\":\"c-deny\""),
            "choices unchanged on v{ver}: {perm}"
        );
        c.finish();
    }
}

#[test]
fn computer_use_browser_permission_words_the_hosts_notices() {
    // Muse 1.4.23 browser cards send `cuaCardFacts.browser` flags and leave
    // the words to the client: the prompt names the browser and words each
    // notice, and the flags still ride `_meta` verbatim.
    for ver in [1, 2] {
        let mut c = Client::spawn(
            "approval",
            &[("FAKE_APPROVAL_SUBJECT", "computer-use-browser")],
        );
        let sid = c.new_session(ver, "");
        let _pid = c.prompt(&sid, "open the shop");
        let perm = c.wait_for("request_permission", Duration::from_secs(15));
        assert!(
            perm.contains(
                r#""text":"Browser: `Google Chrome`\nFirst use: Computer Use has not used this browser on this Mac before, and it will act signed in as you.\nComputer Use will open its own window in this browser and bring the browser to the front (asked once per session).\nPage: shop.example"}"#
            ),
            "browser notices worded as prompt content on v{ver}: {perm}"
        );
        assert!(
            perm.contains(
                r#""browser":{"name":"Google Chrome","firstUse":true,"windowConsent":true}"#
            ),
            "browser facts passed verbatim on v{ver}: {perm}"
        );
        c.finish();
    }
}

#[test]
fn computer_use_permission_names_the_data_the_call_would_send() {
    // #395: Muse 1.4.13 adds `cuaCardFacts.data`. A secret the call would
    // send must be visible in the prompt, worded from the host's mask and
    // never with the value, which the schema never sends.
    for ver in [1, 2] {
        let mut c = Client::spawn(
            "approval",
            &[("FAKE_APPROVAL_SUBJECT", "computer-use-data")],
        );
        let sid = c.new_session(ver, "");
        let _pid = c.prompt(&sid, "sign in");
        let perm = c.wait_for("request_permission", Duration::from_secs(15));
        // The prompt text alone: after `"text":"` and before the content
        // array closes. `_meta` deliberately keeps the verbatim facts, so
        // asserting against the whole frame would test the wrong thing.
        let body = perm
            .split("\"text\":\"")
            .nth(1)
            .and_then(|rest| rest.split("\"}}]").next())
            .unwrap_or_default()
            .replace("\\n", "\n");
        for row in [
            "Data: GitHub token `ghp_…3f9a (40 chars)`",
            "Data: `password=… (12 chars)`",
            "Data: a secret `… (6 chars)`",
            "Data: a value",
            "Data: a value `sk-…abcd`",
        ] {
            assert!(
                body.contains(row),
                "v{ver} prompt is missing the {row:?} row: {perm}"
            );
        }
        // No value ever reaches the prompt: the schema sends only the mask.
        for leaked in ["\"chars\":40", "ghp_3f9a", "secretKind", "password=hunter"] {
            assert!(
                !body.contains(leaked),
                "v{ver} prompt must not carry {leaked:?}: {perm}"
            );
        }
        // The verbatim facts still ride the metadata for a native renderer.
        assert!(
            perm.contains(r#""secretKind":"github_token""#),
            "v{ver} verbatim facts stay in _meta: {perm}"
        );
        assert!(
            perm.contains("\"optionId\":\"c-allow\"") && perm.contains("\"optionId\":\"c-deny\""),
            "a card with data keeps the deny-safe choices on v{ver}: {perm}"
        );
        c.finish();
    }
}

#[test]
fn reviewer_reason_is_visible_and_preserved_as_permission_metadata() {
    for ver in [1, 2] {
        let mut c = Client::spawn(
            "approval",
            &[(
                "FAKE_APPROVAL_REVIEWER_REASON",
                "Escalated by policy\nsecond line\u{202e}",
            )],
        );
        let sid = c.new_session(ver, "");
        let _pid = c.prompt(&sid, "run the command");
        let perm = c.wait_for("request_permission", Duration::from_secs(15));
        let reply: serde_json::Value = serde_json::from_str(&perm).expect("permission JSON");
        let params = &reply["params"];
        let tool_call = if params["subject"]["toolCall"].is_object() {
            &params["subject"]["toolCall"]
        } else {
            &params["toolCall"]
        };
        assert_eq!(
            tool_call["content"][0]["content"]["text"],
            "Reviewer concern: `Escalated by policy second line`",
            "the reason is one literal line on v{ver}: {perm}"
        );
        assert_eq!(
            tool_call["_meta"]["muse"]["reviewerReason"],
            "Escalated by policy\nsecond line\u{202e}",
            "the raw reason stays in metadata on v{ver}: {perm}"
        );
        c.finish();
    }
}

#[test]
fn a_computer_use_takeover_prompt_names_the_holder() {
    // Muse 1.4.15: the prompt names the session holding Computer Use instead
    // of the internal `cua_setup` tool, says when it took and last used the
    // lock, keeps the host's "Take over" / "Keep" choices, and carries the
    // holder verbatim in metadata.
    for ver in [1, 2] {
        let mut c = Client::spawn(
            "approval",
            &[
                ("FAKE_APPROVAL_SUBJECT", "computer-use-takeover"),
                ("FAKE_DECIDE_ERROR", "resolving"),
            ],
        );
        let sid = c.new_session(ver, "");
        let _pid = c.prompt(&sid, "set up computer use");
        let perm = c.wait_for("request_permission", Duration::from_secs(15));
        let reply: serde_json::Value = serde_json::from_str(&perm).expect("permission JSON");
        let params = &reply["params"];
        let tool_call = if params["subject"]["toolCall"].is_object() {
            &params["subject"]["toolCall"]
        } else {
            &params["toolCall"]
        };
        assert_eq!(
            tool_call["title"], "Take over Computer Use from Fix login flow",
            "v{ver}: {perm}"
        );
        assert_eq!(
            tool_call["content"][0]["content"]["text"],
            "Computer Use is in use by `Fix login flow`. It took Computer Use at 2026-08-07T18:02:11Z and last used it at 2026-08-07T18:40:57Z.",
            "v{ver}: {perm}"
        );
        assert_eq!(
            tool_call["_meta"]["muse"]["holder"]["sessionLabel"], "Fix login flow",
            "v{ver}: {perm}"
        );
        assert!(
            perm.contains("Take over") && perm.contains("Keep"),
            "{perm}"
        );
        // Choosing "Take over" while Muse is already resolving the takeover
        // is refused with -32059; the user is told why.
        let permission_id = extract_str(&perm, "id").unwrap();
        c.raw(&format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":\"{permission_id}\",\"result\":{{\"outcome\":{{\"outcome\":\"selected\",\"optionId\":\"allow_once\"}}}}}}"
        ));
        c.wait_for(
            "Muse is already resolving the Computer Use takeover ap-1, so this decision was not applied.",
            Duration::from_secs(15),
        );
        c.finish();
    }
}

#[test]
fn mcp_tool_permission_title_comes_from_the_subject() {
    // #239: Muse 1.4.6 omits top-level toolName/toolCallId for MCP tools;
    // the name is only subject.toolName, and the card is found by itemId.
    for (item_started, tool_call_id) in [("1", "call-mcp-7"), ("", "approval-ap-1")] {
        let mut c = Client::spawn(
            "approval",
            &[
                ("FAKE_APPROVAL_SUBJECT", "mcp-tool"),
                ("FAKE_MCP_TOOL_ITEM", item_started),
            ],
        );
        let sid = c.new_session(2, "");
        let _pid = c.prompt(&sid, "use the probe");
        let perm = c.wait_for("request_permission", Duration::from_secs(15));
        assert!(
            perm.contains("\"title\":\"mcp__probe__secret_word\""),
            "MCP tool approval must be titled from subject.toolName: {perm}"
        );
        assert!(
            perm.contains(&format!("\"toolCallId\":\"{tool_call_id}\"")),
            "MCP tool approval must point at {tool_call_id}: {perm}"
        );
        c.finish();
    }
}

#[test]
fn tool_permission_title_prefers_the_subject_then_its_description() {
    for (subject, title) in [
        ("tool-described", "Query the probe server"),
        ("tool-wrapped", "mcp__probe__secret_word"),
    ] {
        let mut c = Client::spawn("approval", &[("FAKE_APPROVAL_SUBJECT", subject)]);
        let sid = c.new_session(2, "");
        let _pid = c.prompt(&sid, "use the probe");
        let perm = c.wait_for("request_permission", Duration::from_secs(15));
        assert!(
            perm.contains(&format!("\"title\":\"{title}\"")),
            "{subject} approval must be titled {title}: {perm}"
        );
        c.finish();
    }
}

#[test]
fn user_input_options_and_inline_explanation_reach_the_client() {
    let mut c = Client::spawn("questions", &[]);
    let sid = c.new_session(2, ",\"capabilities\":{\"elicitation\":{\"form\":{}}}");
    let _pid = c.prompt(&sid, "ask me");
    // The bridge announces requires_action, then offers the question itself.
    let state = c.wait_for("requires_action", Duration::from_secs(15));
    assert!(state.contains(&sid), "state for our session: {state}");
    let forms = c.wait_for_elicitation_count(1, Duration::from_secs(15));
    let elicit = &forms[0];
    assert!(
        elicit.contains(&sid),
        "elicitation for our session: {elicit}"
    );
    let msp_init = std::fs::read_to_string(format!("{}.frames", c.fake_log)).unwrap();
    assert!(
        msp_init.contains("\"userInputDialogs\": true"),
        "form capability must be declared to MSP: {msp_init}"
    );
    assert!(
        elicit.contains("\"q0\"")
            && elicit.contains("Alpha")
            && elicit.contains("Beta")
            && elicit.contains("Explain instead")
            && elicit.contains("\"clarification\"")
            && !elicit.contains("\"route\""),
        "question and inline explanation are bridged in one form: {elicit}"
    );
    let question_id = extract_str(elicit, "id").unwrap();
    c.raw(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":\"{question_id}\",\"result\":{{\"action\":\"accept\",\"content\":{{\"q0\":\"Alpha\"}}}}}}"
    ));
    c.wait_input("\"selectedLabel\": \"Alpha\"", Duration::from_secs(15));
    assert_eq!(c.elicitation_frames().len(), 1);
    let log = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    assert!(
        log.find("requires_action").unwrap() < log.find("elicitation/create").unwrap(),
        "state precedes the offer"
    );
    c.finish();
}

#[test]
fn question_fields_carry_header_titles_option_descriptions_and_previews() {
    let mut c = Client::spawn("questions", &[("FAKE_QUESTION_SHAPE", "described")]);
    let sid = c.new_session(2, ",\"capabilities\":{\"elicitation\":{\"form\":{}}}");
    let _pid = c.prompt(&sid, "ask me");
    let forms = c.wait_for_elicitation_count(1, Duration::from_secs(15));
    let form: serde_json::Value = serde_json::from_str(&forms[0]).expect("form JSON");
    let params = &form["params"];
    // The header labels the field, so the message no longer carries it.
    assert_eq!(params["message"], "Which?", "{form}");
    let field = &params["requestedSchema"]["properties"]["q0"];
    assert_eq!(field["title"], "Pick: one", "{form}");
    let choices = field["oneOf"].as_array().expect("titled choices");
    assert_eq!(choices[0]["const"], "Alpha", "{form}");
    assert_eq!(choices[0]["description"], "The first letter", "{form}");
    assert_eq!(
        choices[0]["_meta"]["muse"]["preview"],
        serde_json::json!({"format": "markdown", "content": "# Alpha"}),
        "{form}"
    );
    assert_eq!(choices[1]["const"], "Alpha (2)", "{form}");
    assert_eq!(choices[1]["description"], "Another alpha", "{form}");
    assert!(choices[1].get("_meta").is_none(), "{form}");
    assert_eq!(choices[2]["const"], "Beta", "{form}");
    assert!(choices[2].get("description").is_none(), "{form}");
    // A deduplicated label still answers with the host's own label.
    let question_id = form["id"].as_str().expect("form id").to_string();
    c.raw(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":\"{question_id}\",\"result\":{{\"action\":\"accept\",\"content\":{{\"q0\":\"Alpha (2)\"}}}}}}"
    ));
    c.wait_input("\"selectedLabel\": \"Alpha\"", Duration::from_secs(15));
    c.finish();
}

#[test]
fn multiple_user_input_schema_is_valid_for_both_protocol_versions() {
    for (ver, caps) in [
        (1, ",\"clientCapabilities\":{\"elicitation\":{\"form\":{}}}"),
        (2, ",\"capabilities\":{\"elicitation\":{\"form\":{}}}"),
    ] {
        let mut c = Client::spawn("questions_multiple", &[]);
        let sid = c.new_session(ver, caps);
        let _pid = c.prompt(&sid, "ask me");
        let forms = c.wait_for_elicitation_count(1, Duration::from_secs(15));
        let frame: serde_json::Value =
            serde_json::from_str(&forms[0]).expect("multiple-selection elicitation is valid JSON");
        let schema = &frame["params"]["requestedSchema"]["properties"]["q0"];
        assert_eq!(
            schema["type"], "array",
            "v{ver} question uses an array schema"
        );
        let choices = schema["items"]["anyOf"].as_array().expect("titled choices");
        assert_eq!(
            choices.len(),
            3,
            "two host choices plus explain: {choices:?}"
        );
        assert_eq!(choices[0]["const"], "Alpha");
        assert_eq!(choices[1]["const"], "Beta");
        assert_eq!(choices[2]["const"], "_explain");
        assert_eq!(choices[2]["title"], "Explain instead");
        assert_eq!(schema["minItems"], 1);
        assert_eq!(schema["maxItems"], 2);
        assert_eq!(
            frame["params"]["requestedSchema"]["properties"]["clarification"]["maxLength"],
            500
        );
        c.finish();
    }
}

#[test]
fn multiple_choice_explanation_must_be_exclusive_and_stays_correctable() {
    let mut c = Client::spawn("questions_multiple", &[]);
    let sid = c.new_session(2, ",\"capabilities\":{\"elicitation\":{\"form\":{}}}");
    let _pid = c.prompt(&sid, "ask me");
    let forms = c.wait_for_elicitation_count(1, Duration::from_secs(15));
    let question_id = extract_str(&forms[0], "id").unwrap();
    c.raw(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":\"{question_id}\",\"result\":{{\"action\":\"accept\",\"content\":{{\"q0\":[\"_explain\",\"Red\"],\"clarification\":\"Explain the premise.\"}}}}}}"
    ));
    let forms = c.wait_for_elicitation_count(2, Duration::from_secs(15));
    assert!(
        forms[1].contains("Choose Explain instead by itself"),
        "ambiguous selection is correctable in the same form: {}",
        forms[1]
    );
    let calls = std::fs::read_to_string(&c.fake_log).unwrap();
    assert!(
        !calls
            .lines()
            .any(|line| matches!(line, "userInput/answer" | "userInput/clarify")),
        "an ambiguous explain choice reaches no host command: {calls}"
    );

    let question_id = extract_str(&forms[1], "id").unwrap();
    c.raw(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":\"{question_id}\",\"result\":{{\"action\":\"accept\",\"content\":{{\"q0\":[\"_explain\"],\"clarification\":\"Explain the premise.\"}}}}}}"
    ));
    c.wait_input("\"clarification\"", Duration::from_secs(15));
    let calls = std::fs::read_to_string(&c.fake_log).unwrap();
    assert_eq!(
        calls.lines().filter(|m| *m == "userInput/clarify").count(),
        1
    );
    assert!(!calls.lines().any(|m| m == "userInput/answer"));
    c.finish();
}

#[test]
fn multiple_choice_real_answers_keep_the_host_minimum() {
    let mut c = Client::spawn("questions", &[("FAKE_QUESTION_SHAPE", "strict_multiple")]);
    let sid = c.new_session(2, ",\"capabilities\":{\"elicitation\":{\"form\":{}}}");
    let _pid = c.prompt(&sid, "ask me");
    let forms = c.wait_for_elicitation_count(1, Duration::from_secs(15));
    let frame: serde_json::Value = serde_json::from_str(&forms[0]).unwrap();
    let schema = &frame["params"]["requestedSchema"]["properties"]["q0"];
    assert_eq!(
        schema["minItems"], 1,
        "schema leaves room for the one-item explain branch: {schema}"
    );
    let question_id = extract_str(&forms[0], "id").unwrap();
    c.raw(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":\"{question_id}\",\"result\":{{\"action\":\"accept\",\"content\":{{\"q0\":[\"Alpha\"]}}}}}}"
    ));
    let forms = c.wait_for_elicitation_count(2, Duration::from_secs(15));
    assert!(
        forms[1].contains("Select at least 2 answers"),
        "the adapter enforces the original minimum: {}",
        forms[1]
    );
    let calls = std::fs::read_to_string(&c.fake_log).unwrap();
    assert!(!calls.lines().any(|m| m == "userInput/answer"));

    let question_id = extract_str(&forms[1], "id").unwrap();
    c.raw(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":\"{question_id}\",\"result\":{{\"action\":\"accept\",\"content\":{{\"q0\":[\"Alpha\",\"Beta\"]}}}}}}"
    ));
    c.wait_input(
        "\"selectedLabels\": [\"Alpha\", \"Beta\"]",
        Duration::from_secs(15),
    );
    c.finish();
}

#[test]
fn explain_sentinel_does_not_hijack_a_real_host_label() {
    let mut c = Client::spawn("questions", &[("FAKE_QUESTION_SHAPE", "explain_collision")]);
    let sid = c.new_session(2, ",\"capabilities\":{\"elicitation\":{\"form\":{}}}");
    let _pid = c.prompt(&sid, "ask me");
    let forms = c.wait_for_elicitation_count(1, Duration::from_secs(15));
    let frame: serde_json::Value = serde_json::from_str(&forms[0]).unwrap();
    let choices = frame["params"]["requestedSchema"]["properties"]["q0"]["oneOf"]
        .as_array()
        .unwrap();
    let values = choices
        .iter()
        .map(|choice| choice["const"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(values, ["_explain", "Beta", "_explain_"]);
    let question_id = extract_str(&forms[0], "id").unwrap();
    c.raw(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":\"{question_id}\",\"result\":{{\"action\":\"accept\",\"content\":{{\"q0\":\"_explain\"}}}}}}"
    ));
    c.wait_input("\"selectedLabel\": \"_explain\"", Duration::from_secs(15));
    let calls = std::fs::read_to_string(&c.fake_log).unwrap();
    assert!(!calls.lines().any(|m| m == "userInput/clarify"));
    c.finish();
}

#[test]
fn resumed_user_input_is_presented_once_and_remains_answerable() {
    for (ver, method, caps) in [
        (1, "session/load", "clientCapabilities"),
        (2, "session/resume", "capabilities"),
    ] {
        let mut c = Client::spawn("questions_resume", &[]);
        let extra = format!(r#","{caps}":{{"elicitation":{{"form":{{}}}}}}"#);
        let init = c.req("initialize", &initialize_params(ver, &extra));
        c.wait_for(&format!("\"id\":{init}"), Duration::from_secs(15));
        c.notify("initialized", "{}");
        let load = c.req(method, "{\"sessionId\":\"msp-sess-1\"}");
        c.wait_for(&format!("\"id\":{load}"), Duration::from_secs(15));
        // The fixture reissues ui-1 after both resumes. This stream marker
        // follows the second reissue, so counting forms needs no timing guess.
        c.wait_for("resume questions delivered", Duration::from_secs(15));
        let forms = c.wait_for_elicitation_count(1, Duration::from_secs(15));
        assert_eq!(forms.len(), 1, "v{ver} duplicated pending form: {forms:?}");
        let calls = std::fs::read_to_string(&c.fake_log).unwrap();
        assert_eq!(calls.lines().filter(|m| *m == "session/resume").count(), 2);
        assert!(
            !calls.lines().any(|m| m == "userInput/cancel"),
            "v{ver} duplicate must count as handled, not trigger cancellation: {calls}"
        );
        let usage = c.wait_for("usage_update", Duration::from_secs(15));
        assert!(
            usage.contains("\"used\":120") && usage.contains("\"totalTokens\":360"),
            "v{ver} backfill still restores usage: {usage}"
        );
        let first_answer_id = extract_str(&forms[0], "id").unwrap();
        c.raw(&format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":\"{first_answer_id}\",\"result\":{{\"action\":\"accept\",\"content\":{{\"q0\":\"Alpha\"}}}}}}"
        ));
        c.wait_input("\"selectedLabel\": \"Alpha\"", Duration::from_secs(15));

        // A distinct ask is still displayed; its request/notification pair
        // is deduplicated too, and the second answer retains its own ID.
        let prompt = c.prompt("msp-sess-1", "ask again");
        if ver == 1 {
            c.wait_for(&format!("\"id\":{prompt}"), Duration::from_secs(15));
        } else {
            c.wait_for("\"idle\"", Duration::from_secs(15));
        }
        let forms = c.wait_for_elicitation_count(2, Duration::from_secs(15));
        assert_eq!(
            forms.len(),
            2,
            "v{ver} one form per distinct question: {forms:?}"
        );
        let second_id = extract_str(&forms[1], "id").unwrap();
        assert_ne!(first_answer_id, second_id);
        c.raw(&format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":\"{second_id}\",\"result\":{{\"action\":\"accept\",\"content\":{{\"q0\":\"Beta\"}}}}}}"
        ));
        c.wait_input("\"selectedLabel\": \"Beta\"", Duration::from_secs(15));
        let inputs = std::fs::read_to_string(format!("{}.input", c.fake_log)).unwrap();
        let answers: Vec<&str> = inputs
            .lines()
            .filter(|l| l.contains("\"answers\""))
            .collect();
        assert_eq!(answers.len(), 2, "v{ver} one answer per question: {inputs}");
        assert!(answers[0].contains("\"userInputId\": \"ui-1\"") && answers[0].contains("Alpha"));
        assert!(answers[1].contains("\"userInputId\": \"ui-2\"") && answers[1].contains("Beta"));
        c.finish();
    }
}

#[test]
fn v1_questions_use_advertised_client_form_capability() {
    let mut c = Client::spawn("questions", &[]);
    let sid = c.new_session(1, ",\"clientCapabilities\":{\"elicitation\":{\"form\":{}}}");
    let _pid = c.prompt(&sid, "ask me");
    let forms = c.wait_for_elicitation_count(1, Duration::from_secs(15));
    let elicit = &forms[0];
    assert!(
        elicit.contains(&sid),
        "elicitation for our session: {elicit}"
    );
    assert!(
        elicit.contains("\"q0\"")
            && elicit.contains("Alpha")
            && elicit.contains("Explain instead")
            && elicit.contains("\"clarification\""),
        "question and inline explanation advertised in v1: {elicit}"
    );
    let question_id = extract_str(elicit, "id").unwrap();
    c.raw(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":\"{question_id}\",\"result\":{{\"action\":\"accept\",\"content\":{{\"q0\":\"Alpha\"}}}}}}"
    ));
    c.wait_input("\"selectedLabel\": \"Alpha\"", Duration::from_secs(15));
    assert_eq!(c.elicitation_frames().len(), 1);
    let frames = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    assert!(
        !frames.contains("requires_action"),
        "v1 must not emit v2 state: {frames}"
    );
    c.finish();
}

#[test]
fn inline_explanation_sends_one_clarification_for_both_protocol_versions() {
    for ver in [1, 2] {
        let mut c = Client::spawn("questions", &[]);
        let caps = if ver == 1 {
            ",\"clientCapabilities\":{\"elicitation\":{\"form\":{}}}"
        } else {
            ",\"capabilities\":{\"elicitation\":{\"form\":{}}}"
        };
        let sid = c.new_session(ver, caps);
        let _pid = c.prompt(&sid, "ask me");
        let forms = c.wait_for_elicitation_count(1, Duration::from_secs(15));
        assert!(
            forms[0].contains("\"maxLength\":500") && forms[0].contains("_explain"),
            "v{ver} question carries the inline explanation path: {}",
            forms[0]
        );
        let question_id = extract_str(&forms[0], "id").unwrap();
        c.raw(&format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":\"{question_id}\",\"result\":{{\"action\":\"accept\",\"content\":{{\"q0\":\"_explain\",\"clarification\":\"The premise does not fit my situation.\"}}}}}}"
        ));
        c.wait_log("userInput/clarify", Duration::from_secs(15));
        c.wait_input(
            "The premise does not fit my situation.",
            Duration::from_secs(15),
        );
        let calls = std::fs::read_to_string(&c.fake_log).unwrap();
        assert_eq!(
            calls.lines().filter(|m| *m == "userInput/clarify").count(),
            1
        );
        assert!(!calls.lines().any(|m| m == "userInput/answer"));
        assert_eq!(calls.lines().filter(|m| *m == "turn/start").count(), 1);
        let inputs = std::fs::read_to_string(format!("{}.input", c.fake_log)).unwrap();
        assert!(inputs.contains("\"sessionId\": \"msp-sess-1\""));
        assert!(inputs.contains("\"userInputId\": \"ui-1\""));
        assert!(inputs.contains("\"format\": \"text\""));
        assert!(inputs.contains("The premise does not fit my situation."));
        assert_eq!(
            c.elicitation_frames().len(),
            1,
            "v{ver} explanation stays inside the question form"
        );
        c.finish();
    }
}

#[test]
fn invalid_clarifications_are_correctable_without_a_host_command() {
    for (bad, message) in [
        ("   ".to_string(), "before submitting"),
        ("x".repeat(501), "500 characters"),
    ] {
        let mut c = Client::spawn("questions", &[]);
        let sid = c.new_session(2, ",\"capabilities\":{\"elicitation\":{\"form\":{}}}");
        let _pid = c.prompt(&sid, "ask me");
        let forms = c.wait_for_elicitation_count(1, Duration::from_secs(15));
        let question_id = extract_str(&forms[0], "id").unwrap();
        c.raw(&format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":\"{question_id}\",\"result\":{{\"action\":\"accept\",\"content\":{{\"q0\":\"_explain\",\"clarification\":{}}}}}}}",
            serde_json::to_string(&bad).unwrap()
        ));
        let forms = c.wait_for_elicitation_count(2, Duration::from_secs(15));
        assert!(
            forms[1].contains(message),
            "correctable validation message: {}",
            forms[1]
        );
        let calls = std::fs::read_to_string(&c.fake_log).unwrap();
        assert!(!calls.lines().any(|m| m == "userInput/clarify"));
        c.finish();
    }
}

#[test]
fn host_clarification_rejection_is_visible_and_remains_correctable() {
    let mut c = Client::spawn(
        "questions",
        &[
            ("FAKE_ERROR_METHOD", "userInput/clarify"),
            ("FAKE_ERROR_MESSAGE", "clarification rejected by fixture"),
        ],
    );
    let sid = c.new_session(2, ",\"capabilities\":{\"elicitation\":{\"form\":{}}}");
    let _pid = c.prompt(&sid, "ask me");
    let forms = c.wait_for_elicitation_count(1, Duration::from_secs(15));
    let question_id = extract_str(&forms[0], "id").unwrap();
    c.raw(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":\"{question_id}\",\"result\":{{\"action\":\"accept\",\"content\":{{\"q0\":\"_explain\",\"clarification\":\"Please reconsider the premise.\"}}}}}}"
    ));
    let forms = c.wait_for_elicitation_count(2, Duration::from_secs(15));
    assert!(
        forms[1].contains("Muse rejected the clarification")
            && forms[1].contains("clarification rejected by fixture"),
        "host rejection is visible in the replacement form: {}",
        forms[1]
    );
    let calls = std::fs::read_to_string(&c.fake_log).unwrap();
    assert_eq!(
        calls.lines().filter(|m| *m == "userInput/clarify").count(),
        1
    );
    assert!(!calls.lines().any(|m| m == "userInput/answer"));
    c.finish();
}

#[test]
fn duplicate_reply_to_a_settled_question_is_ignored() {
    let mut c = Client::spawn("questions", &[]);
    let sid = c.new_session(2, ",\"capabilities\":{\"elicitation\":{\"form\":{}}}");
    let _pid = c.prompt(&sid, "ask me");
    let forms = c.wait_for_elicitation_count(1, Duration::from_secs(15));
    let question_id = extract_str(&forms[0], "id").unwrap();
    c.raw(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":\"{question_id}\",\"result\":{{\"action\":\"accept\",\"content\":{{\"q0\":\"Alpha\"}}}}}}"
    ));
    c.wait_input("\"selectedLabel\": \"Alpha\"", Duration::from_secs(15));
    c.raw(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":\"{question_id}\",\"result\":{{\"action\":\"accept\",\"content\":{{\"q0\":\"Beta\"}}}}}}"
    ));
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(c.elicitation_frames().len(), 1);
    let calls = std::fs::read_to_string(&c.fake_log).unwrap();
    assert_eq!(
        calls.lines().filter(|m| *m == "userInput/answer").count(),
        1,
        "a duplicate reply must not submit a second answer: {calls}"
    );
    assert!(!calls.lines().any(|m| m == "userInput/clarify"));
    c.finish();
}

#[test]
fn declining_the_question_cancels_the_pending_prompt() {
    let mut c = Client::spawn("questions", &[]);
    let sid = c.new_session(2, ",\"capabilities\":{\"elicitation\":{\"form\":{}}}");
    let _pid = c.prompt(&sid, "ask me");
    let forms = c.wait_for_elicitation_count(1, Duration::from_secs(15));
    let question_id = extract_str(&forms[0], "id").unwrap();
    c.raw(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":\"{question_id}\",\"result\":{{\"action\":\"decline\"}}}}"
    ));
    c.wait_log("userInput/cancel", Duration::from_secs(15));
    assert_eq!(c.elicitation_frames().len(), 1);
    let calls = std::fs::read_to_string(&c.fake_log).unwrap();
    assert!(!calls.lines().any(|m| m == "userInput/answer"));
    assert!(!calls.lines().any(|m| m == "userInput/clarify"));
    c.finish();
}

#[test]
fn structured_question_shapes_keep_the_existing_answer_mapping() {
    let mut c = Client::spawn("questions", &[("FAKE_QUESTION_SHAPE", "mixed")]);
    let sid = c.new_session(2, ",\"capabilities\":{\"elicitation\":{\"form\":{}}}");
    let _pid = c.prompt(&sid, "ask me");
    let forms = c.wait_for_elicitation_count(1, Duration::from_secs(15));
    // Multi-question prompts are staged one question per form so a stop can
    // carry the answers already confirmed (see
    // `partial_user_input_interrupts_with_confirmed_answers`). Each form
    // keeps its question's original index in the property key.
    assert!(
        forms[0].contains("\"q0\"")
            && forms[0].contains("Alpha")
            && forms[0].contains("Question 1 of 3"),
        "first staged question: {}",
        forms[0]
    );
    let q0_id = extract_str(&forms[0], "id").unwrap();
    c.raw(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":\"{q0_id}\",\"result\":{{\"action\":\"accept\",\"content\":{{\"q0\":\"Alpha\"}}}}}}"
    ));
    let forms = c.wait_for_elicitation_count(2, Duration::from_secs(15));
    assert!(
        forms[1].contains("\"q1\"")
            && forms[1].contains("Red")
            && forms[1].contains("Question 2 of 3"),
        "multiple-selection question staged second: {}",
        forms[1]
    );
    let q1_id = extract_str(&forms[1], "id").unwrap();
    c.raw(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":\"{q1_id}\",\"result\":{{\"action\":\"accept\",\"content\":{{\"q1\":[\"Red\",\"Blue\"]}}}}}}"
    ));
    let forms = c.wait_for_elicitation_count(3, Duration::from_secs(15));
    assert!(
        forms[2].contains("\"q2\"")
            && forms[2].contains("Why?")
            && forms[2].contains("Question 3 of 3"),
        "free-text question staged last: {}",
        forms[2]
    );
    let q2_id = extract_str(&forms[2], "id").unwrap();
    c.raw(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":\"{q2_id}\",\"result\":{{\"action\":\"accept\",\"content\":{{\"q2\":\"because\"}}}}}}"
    ));
    c.wait_input("\"selectedLabel\": \"Alpha\"", Duration::from_secs(15));
    let inputs = std::fs::read_to_string(format!("{}.input", c.fake_log)).unwrap();
    assert!(inputs.contains("\"selectedLabels\": [\"Red\", \"Blue\"]"));
    assert!(inputs.contains("\"freeText\": \"because\""));
    assert_eq!(
        inputs
            .lines()
            .filter(|line| line.contains("\"answers\""))
            .count(),
        1,
        "one answer command carries every staged answer: {inputs}"
    );
    c.finish();
}

/// Answers the first of a two-question staged ask and leaves the second form
/// open, so callers can drive the stop gesture.
fn staged_question_pair_at_second_form() -> (Client, String) {
    let mut c = Client::spawn("questions_partial", &[("FAKE_QUESTION_SHAPE", "pair")]);
    let sid = c.new_session(2, ",\"capabilities\":{\"elicitation\":{\"form\":{}}}");
    let _pid = c.prompt(&sid, "ask me");
    let forms = c.wait_for_elicitation_count(1, Duration::from_secs(15));
    assert!(
        forms[0].contains("Alpha") && !forms[0].contains("Gamma"),
        "only the first question is asked: {}",
        forms[0]
    );
    let q0_id = extract_str(&forms[0], "id").unwrap();
    c.raw(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":\"{q0_id}\",\"result\":{{\"action\":\"accept\",\"content\":{{\"q0\":\"Alpha\"}}}}}}"
    ));
    let forms = c.wait_for_elicitation_count(2, Duration::from_secs(15));
    assert!(
        forms[1].contains("Gamma") && forms[1].contains("Question 2 of 2"),
        "second question staged after the first answer: {}",
        forms[1]
    );
    (c, sid)
}

#[test]
fn explanation_on_a_later_staged_question_replaces_the_answer_flow() {
    let (mut c, _sid) = staged_question_pair_at_second_form();
    let forms = c.wait_for_elicitation_count(2, Duration::from_secs(15));
    let second_id = extract_str(&forms[1], "id").unwrap();
    c.raw(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":\"{second_id}\",\"result\":{{\"action\":\"accept\",\"content\":{{\"q1\":\"_explain\",\"clarification\":\"The second premise does not apply.\"}}}}}}"
    ));
    c.wait_input("\"clarification\"", Duration::from_secs(15));
    let calls = std::fs::read_to_string(&c.fake_log).unwrap();
    assert_eq!(
        calls.lines().filter(|m| *m == "userInput/clarify").count(),
        1
    );
    assert!(
        !calls.lines().any(|line| line == "userInput/answer"),
        "MSP clarification cannot also carry confirmed answers: {calls}"
    );
    let inputs = std::fs::read_to_string(format!("{}.input", c.fake_log)).unwrap();
    assert!(inputs.contains("The second premise does not apply."));
    assert!(!inputs.contains("\"selectedLabel\": \"Alpha\""));
    c.finish();
}

/// ACP forms are atomic: a reply either carries a full answer set or none.
/// The adapter therefore stages multi-question prompts and holds each
/// confirmed answer, so stopping after the first answer settles the prompt
/// through `userInput/interrupt` carrying it, which stops the turn without
/// losing what the user already confirmed.
#[test]
fn partial_user_input_interrupts_with_confirmed_answers() {
    let (mut c, sid) = staged_question_pair_at_second_form();
    // Nothing reached the host yet: the confirmed answer is held until the
    // whole set is ready or the user stops.
    let held = std::fs::read_to_string(format!("{}.input", c.fake_log)).unwrap();
    assert!(
        !held.contains("\"answers\""),
        "the held answer must not be submitted early: {held}"
    );
    c.notify("session/cancel", &format!("{{\"sessionId\":\"{sid}\"}}"));
    // The method log line lands before the fixture's handler writes the
    // params, so wait for the written input itself rather than racing it.
    c.wait_input("\"selectedLabel\": \"Alpha\"", Duration::from_secs(15));
    let inputs = std::fs::read_to_string(format!("{}.input", c.fake_log)).unwrap();
    let interrupt = inputs
        .lines()
        .find(|line| line.contains("selectedLabel"))
        .expect("interrupt with the confirmed answer");
    assert!(
        interrupt.contains("\"userInputId\": \"ui-pair\"")
            && interrupt.contains("\"selectedLabel\": \"Alpha\""),
        "interrupt carries the confirmed answer: {interrupt}"
    );
    let calls = std::fs::read_to_string(&c.fake_log).unwrap();
    assert!(
        !calls.lines().any(|line| line == "turn/interrupt"),
        "userInput/interrupt already stops the turn: {calls}"
    );
    c.wait_for("$/cancel_request", Duration::from_secs(15));
    let idle = c.wait_for("\"idle\"", Duration::from_secs(15));
    assert!(
        idle.contains("cancelled"),
        "the interrupted prompt settles cancelled: {idle}"
    );
    c.finish();
}

/// The interrupt frame must match the vendored `userInput/interrupt` schema:
/// required commandId/sessionId/userInputId, and answers that are valid
/// `UserInputAnswer` objects.
#[test]
fn user_input_interrupt_frame_conforms_to_the_vendored_schema() {
    let (mut c, sid) = staged_question_pair_at_second_form();
    c.notify("session/cancel", &format!("{{\"sessionId\":\"{sid}\"}}"));
    c.wait_log("userInput/interrupt", Duration::from_secs(15));
    let frames_path = format!("{}.frames", c.fake_log);
    c.finish();
    let frames = std::fs::read_to_string(&frames_path).expect("adapter frame log");
    let frame: serde_json::Value = frames
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find(|frame| frame["method"] == "userInput/interrupt")
        .expect("userInput/interrupt frame");
    let schema_text = std::fs::read_to_string(format!(
        "{}/tests/protocol/stable/msp.schema.json",
        env!("CARGO_MANIFEST_DIR")
    ))
    .expect("vendored schema bundle");
    let schema: serde_json::Value = serde_json::from_str(&schema_text).expect("schema JSON");
    let params_def = &schema["$defs"]["UserInputInterruptParams"];
    for required in params_def["required"].as_array().expect("required") {
        let name = required.as_str().expect("field name");
        assert!(
            frame["params"].get(name).is_some(),
            "userInput/interrupt is missing required {name}: {}",
            frame["params"]
        );
    }
    let answer_def = &schema["$defs"]["UserInputAnswer"];
    let answers = frame["params"]["answers"]
        .as_array()
        .expect("answers array");
    assert_eq!(answers.len(), 1, "one confirmed answer: {answers:?}");
    for required in answer_def["required"].as_array().expect("required") {
        let name = required.as_str().expect("field name");
        assert!(
            answers[0].get(name).is_some(),
            "UserInputAnswer is missing required {name}: {}",
            answers[0]
        );
    }
    assert_eq!(answers[0]["questionId"], "q0");
    assert_eq!(answers[0]["selectedLabel"], "Alpha");
}

/// A stop with no confirmed answer keeps the ordinary `turn/interrupt`
/// path; there is nothing for `userInput/interrupt` to carry.
#[test]
fn unanswered_user_input_stop_keeps_the_turn_interrupt() {
    let mut c = Client::spawn("questions_partial", &[("FAKE_QUESTION_SHAPE", "pair")]);
    let sid = c.new_session(2, ",\"capabilities\":{\"elicitation\":{\"form\":{}}}");
    let _pid = c.prompt(&sid, "ask me");
    c.wait_for_elicitation_count(1, Duration::from_secs(15));
    c.notify("session/cancel", &format!("{{\"sessionId\":\"{sid}\"}}"));
    c.wait_log("turn/interrupt", Duration::from_secs(15));
    let calls = std::fs::read_to_string(&c.fake_log).unwrap();
    assert!(
        !calls.lines().any(|line| line == "userInput/interrupt"),
        "an unanswered prompt stops through turn/interrupt: {calls}"
    );
    assert!(
        !calls.lines().any(|line| line == "userInput/cancel"),
        "the stop gesture is not a decline: {calls}"
    );
    c.finish();
}

/// Declining a later staged question after confirming an earlier one uses
/// the interrupt lane too: the alternative would discard the confirmed
/// answer, which the host cannot accept on its own.
#[test]
fn declining_after_a_confirmed_answer_interrupts_with_it() {
    let mut c = Client::spawn("questions_partial", &[("FAKE_QUESTION_SHAPE", "pair")]);
    let sid = c.new_session(2, ",\"capabilities\":{\"elicitation\":{\"form\":{}}}");
    let _pid = c.prompt(&sid, "ask me");
    let forms = c.wait_for_elicitation_count(1, Duration::from_secs(15));
    let q0_id = extract_str(&forms[0], "id").unwrap();
    c.raw(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":\"{q0_id}\",\"result\":{{\"action\":\"accept\",\"content\":{{\"q0\":\"Alpha\"}}}}}}"
    ));
    let forms = c.wait_for_elicitation_count(2, Duration::from_secs(15));
    let q1_id = extract_str(&forms[1], "id").unwrap();
    c.raw(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":\"{q1_id}\",\"result\":{{\"action\":\"decline\"}}}}"
    ));
    // The method log line lands before the fixture's handler writes the
    // params, so wait for the written input itself rather than racing it.
    c.wait_input("\"selectedLabel\": \"Alpha\"", Duration::from_secs(15));
    let inputs = std::fs::read_to_string(format!("{}.input", c.fake_log)).unwrap();
    assert!(
        inputs.contains("\"selectedLabel\": \"Alpha\""),
        "the confirmed answer rides the interrupt: {inputs}"
    );
    let calls = std::fs::read_to_string(&c.fake_log).unwrap();
    assert!(
        !calls.lines().any(|line| line == "userInput/cancel"),
        "an answered prompt is not cancelled without its answers: {calls}"
    );
    c.finish();
}

#[test]
fn v1_questions_without_form_support_are_cancelled() {
    for caps in [
        "",
        ",\"clientCapabilities\":{\"elicitation\":{\"form\":false}}",
    ] {
        let mut c = Client::spawn("questions", &[("FAKE_IGNORE_USER_INPUT_DIALOGS", "1")]);
        let sid = c.new_session(1, caps);
        let _pid = c.prompt(&sid, "ask me");
        c.wait_log("userInput/cancel", Duration::from_secs(15));
        let frames = c
            .frames
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .join("\n");
        assert!(
            !frames.contains("elicitation/create"),
            "unsupported form: {frames}"
        );
        c.finish();
    }
}

#[test]
fn false_elicitation_capability_is_not_treated_as_supported() {
    let mut c = Client::spawn("questions", &[("FAKE_IGNORE_USER_INPUT_DIALOGS", "1")]);
    let sid = c.new_session(2, ",\"capabilities\":{\"elicitation\":{\"form\":false}}");
    let _pid = c.prompt(&sid, "ask me");
    c.wait_log("userInput/cancel", Duration::from_secs(15));
    let frames = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    assert!(
        !frames.contains("elicitation/create"),
        "false form capability must not enable elicitation: {frames}"
    );
    c.finish();
}

#[test]
fn form_less_client_withholds_user_input_dialogs_from_msp() {
    let mut c = Client::spawn("questions", &[]);
    let sid = c.new_session(2, "");
    let prompt = c.prompt(&sid, "ask me");
    let idle = c.wait_for("\"idle\"", Duration::from_secs(15));
    assert!(
        idle.contains(&sid),
        "turn completes without a question: {idle}"
    );
    let calls = std::fs::read_to_string(&c.fake_log).unwrap();
    assert!(
        !calls.lines().any(|m| m == "userInput/cancel"),
        "form-less host posture must avoid the cancellation backstop: {calls}"
    );
    let frames = std::fs::read_to_string(format!("{}.frames", c.fake_log)).unwrap();
    assert!(
        frames.contains("\"userInputDialogs\": false"),
        "form-less ACP capability must be declared to MSP: {frames}"
    );
    assert!(prompt > 0);
    c.finish();
}

#[test]
fn v2_failed_terminal_yields_failed_stop() {
    let mut c = Client::spawn("failed", &[]);
    let sid = c.new_session(2, "");
    let _pid = c.prompt(&sid, "hi");
    let idle = c.wait_for("\"idle\"", Duration::from_secs(15));
    assert!(idle.contains(&sid), "idle for our session: {idle}");
    assert!(
        idle.contains("_failed"),
        "failed terminal keeps its stop reason: {idle}"
    );
    c.finish();
}

#[test]
fn turn_unqueued_settles_prompt_cancelled() {
    let mut c = Client::spawn("unqueued", &[]);
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "hi");
    let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        done.contains("\"stopReason\":\"cancelled\""),
        "reclaimed turn settles: {done}"
    );
    c.finish();
}

#[test]
fn turn_retracted_settles_prompt_cancelled() {
    let mut c = Client::spawn("retracted", &[]);
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "hi");
    let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        done.contains("\"stopReason\":\"cancelled\""),
        "retracted turn settles: {done}"
    );
    // An absent outcome reads as accepted in the diagnostic.
    c.wait_stderr("outcome=accepted", Duration::from_secs(15));
    c.finish();
}

#[test]
fn unknown_retract_outcome_reads_as_accepted() {
    let mut c = Client::spawn("retracted", &[("FAKE_RETRACT_OUTCOME", "future")]);
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "hi");
    let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(done.contains("\"stopReason\":\"cancelled\""), "{done}");
    c.wait_stderr("outcome=future", Duration::from_secs(15));
    c.finish();
}

#[test]
fn declined_retract_waits_for_the_normal_terminal() {
    for ver in [1, 2] {
        let mut c = Client::spawn("declined_retract_then_completed", &[]);
        let sid = c.new_session(ver, "");
        let pid = c.prompt(&sid, "hi");
        if ver == 2 {
            let accepted = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
            assert!(
                accepted.contains("\"result\":{\"messageId\":"),
                "{accepted}"
            );
        }
        // ACP v2 gets a live notice; a v1 client without notices keeps the
        // transcript note.
        let carrier = if ver == 2 {
            "\"sessionUpdate\":\"notice\""
        } else {
            "agent_message_chunk"
        };
        let note = c.wait_for_all(
            &["Muse declined to retract", carrier],
            Duration::from_secs(15),
        );
        assert!(
            note.contains("terminal settles this prompt"),
            "the decline explains the held prompt: {note}"
        );
        if ver == 2 {
            assert!(note.contains("\"severity\":\"info\""), "{note}");
        }
        c.wait_stderr("turn/retracted turn=turn-1", Duration::from_secs(15));
        c.wait_stderr("outcome=declined", Duration::from_secs(15));
        if ver == 1 {
            let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
            assert!(
                done.contains("\"stopReason\":\"end_turn\"")
                    && !done.contains("\"stopReason\":\"cancelled\""),
                "the normal terminal settles the prompt: {done}"
            );
        } else {
            let idle = c.wait_for_all(&["\"idle\"", "\"end_turn\""], Duration::from_secs(15));
            assert!(!idle.contains("\"cancelled\""), "{idle}");
        }
        c.wait_for("continued after declined retract", Duration::from_secs(15));
        c.finish();
    }
}

#[test]
fn v1_clients_that_advertise_notices_get_the_declined_retract_notice() {
    let mut c = Client::spawn("declined_retract_then_completed", &[]);
    let sid = c.new_session(1, r#","clientCapabilities":{"session":{"notices":{}}}"#);
    let _pid = c.prompt(&sid, "hi");
    let note = c.wait_for("Muse declined to retract", Duration::from_secs(15));
    assert!(
        note.contains("\"sessionUpdate\":\"notice\"") && note.contains(&sid),
        "{note}"
    );
    c.wait_for("continued after declined retract", Duration::from_secs(15));
    let frames = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    assert!(
        !frames.contains(
            "\"agent_message_chunk\",\"content\":{\"type\":\"text\",\"text\":\"Muse declined"
        ),
        "the note is not duplicated into the transcript: {frames}"
    );
    drop(frames);
    c.finish();
}

#[test]
fn declined_retract_preserves_steering_and_second_cancel() {
    const STEERING: &str =
        ",\"capabilities\":{\"_meta\":{\"muse\":{\"capabilities\":[\"steering\"]}}}";
    let mut c = Client::spawn("declined_retract_quiet", &[]);
    let sid = c.new_session(2, STEERING);
    let pid = c.prompt(&sid, "hi");
    let accepted = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        accepted.contains("\"result\":{\"messageId\":"),
        "{accepted}"
    );
    c.wait_for("Muse declined to retract", Duration::from_secs(15));
    c.wait_stderr("outcome=declined", Duration::from_secs(15));
    {
        let frames = c.frames.lock().unwrap_or_else(|p| p.into_inner());
        assert!(
            !frames
                .iter()
                .any(|frame| frame.contains("\"state\":\"idle\"")),
            "a declined retract must not settle the prompt: {frames:#?}"
        );
    }

    let steer = c.req(
        "_session/steering",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"prompt\":[{{\"type\":\"text\",\"text\":\"keep going\"}}]}}"
        ),
    );
    let steered = c.wait_for(&format!("\"id\":{steer}"), Duration::from_secs(15));
    assert!(steered.contains("\"outcome\":\"injected\""), "{steered}");
    c.wait_input("\"expectedTurnId\": \"turn-1\"", Duration::from_secs(15));

    c.notify("session/cancel", &format!("{{\"sessionId\":\"{sid}\"}}"));
    c.wait_input("\"turnId\": \"turn-1\"", Duration::from_secs(15));
    let idle = c.wait_for_all(&["\"idle\"", "\"cancelled\""], Duration::from_secs(15));
    assert!(idle.contains(&sid), "{idle}");
    c.finish();
}

#[test]
fn duplicate_declined_retract_emits_one_notice() {
    let mut c = Client::spawn(
        "declined_retract_then_completed",
        &[("FAKE_DECLINED_RETRACT_TWICE", "1")],
    );
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "hi");
    let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(done.contains("\"stopReason\":\"end_turn\""), "{done}");
    let frames = c.frames.lock().unwrap_or_else(|p| p.into_inner());
    assert_eq!(
        frames
            .iter()
            .filter(|frame| frame.contains("Muse declined to retract"))
            .count(),
        1,
        "a replayed decline must not repeat the note: {frames:#?}"
    );
    drop(frames);
    c.finish();
}

#[test]
fn declined_retract_after_the_terminal_is_ignored() {
    let mut c = Client::spawn("declined_retract_after_completed", &[]);
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "hi");
    let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(done.contains("\"stopReason\":\"cancelled\""), "{done}");
    c.wait_stderr("outcome=declined", Duration::from_secs(15));
    c.wait_stderr(
        "declined turn/retracted ignored: no tracked prompt",
        Duration::from_secs(15),
    );
    let frames = c.frames.lock().unwrap_or_else(|p| p.into_inner());
    assert!(
        !frames
            .iter()
            .any(|frame| frame.contains("Muse declined to retract")),
        "a settled prompt must not receive a late decline note: {frames:#?}"
    );
    drop(frames);
    c.finish();
}

#[test]
fn turn_retracted_settles_v2_idle_cancelled() {
    let mut c = Client::spawn("retracted", &[]);
    let sid = c.new_session(2, "");
    let _pid = c.prompt(&sid, "hi");
    let idle = c.wait_for("\"idle\"", Duration::from_secs(15));
    assert!(idle.contains(&sid), "idle for our session: {idle}");
    assert!(
        idle.contains("cancelled"),
        "retract reports cancelled: {idle}"
    );
    c.finish();
}

#[test]
fn turn_retracted_then_completed_settles_once() {
    let mut c = Client::spawn("retract_then_completed", &[]);
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "hi");
    let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        done.contains("\"stopReason\":\"cancelled\""),
        "retract settles first: {done}"
    );
    // The late terminal must find no tracked prompt left to settle.
    c.wait_stderr("turn/completed for untracked turn", Duration::from_secs(15));
    let (count, log) = {
        let frames = c.frames.lock().unwrap_or_else(|p| p.into_inner());
        let needle = format!("\"id\":{pid}");
        let count = frames.iter().filter(|f| f.contains(&needle)).count();
        (count, frames.join("\n"))
    };
    assert_eq!(count, 1, "exactly one settle for the prompt: {log}");
    c.finish();
}

#[test]
fn turn_retry_then_completed_settles_once_as_end_turn() {
    // Retry is non-terminal: it must not settle, and the later completion
    // settles exactly once with the real outcome, not cancelled.
    let mut c = Client::spawn("retry_then_completed", &[]);
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "hi");
    let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        done.contains("\"stopReason\":\"end_turn\""),
        "completion settles after retry: {done}"
    );
    let (count, log) = {
        let frames = c.frames.lock().unwrap_or_else(|p| p.into_inner());
        let needle = format!("\"id\":{pid}");
        let count = frames.iter().filter(|f| f.contains(&needle)).count();
        (count, frames.join("\n"))
    };
    assert_eq!(count, 1, "exactly one settle for the prompt: {log}");
    // The 1.4.6 retry detail rides the diagnostic; the event stays
    // non-terminal and never settles a prompt by itself.
    c.wait_stderr("errorKind=overloaded", Duration::from_secs(15));
    c.wait_stderr("httpStatus=529", Duration::from_secs(15));
    c.wait_stderr("system=meta", Duration::from_secs(15));
    c.finish();
}

#[test]
fn a_model_attempt_start_withdraws_the_retry_hint() {
    // Muse 1.4.15: the attempt that a scheduled retry waited for has started,
    // so the backoff hint goes away then, not only at the turn's terminal.
    // An attempt start with no hint showing changes nothing.
    let mut c = Client::spawn("model_attempt_after_retry", &[]);
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "hi");
    c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    let log = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    let at = |needle: &str| {
        log.find(needle)
            .unwrap_or_else(|| panic!("missing {needle}: {log}"))
    };
    let hint = at("\"modelRetry\":{\"turnId\":\"turn-1\",\"attempt\":1");
    let cleared = at("\"modelRetry\":null");
    let reply = at("second attempt answered");
    assert!(
        hint < cleared && cleared < reply,
        "the hint clears when the retried attempt starts: {log}"
    );
    assert_eq!(
        log.matches("\"modelRetry\":null").count(),
        1,
        "one withdrawal, none for the first attempt or the terminal: {log}"
    );
    let stderr = std::fs::read_to_string(&c.stderr_log).unwrap_or_default();
    assert!(
        !stderr.contains("unhandled MSP notification: turn/modelAttemptStarted"),
        "the event is handled, not unhandled: {stderr}"
    );
    c.finish();
}

#[test]
fn turn_model_retry_is_surfaced_and_the_turn_still_settles_once() {
    // The 1.4.8 model-layer retry is non-terminal: the prompt stays open
    // while the retry hint reaches the editor, the later completion settles
    // it exactly once, and the hint is withdrawn before that result. An
    // unknown errorKind with system/httpStatus omitted must not fail the
    // frame.
    let mut c = Client::spawn("model_retry_then_completed", &[]);
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "hi");
    let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        done.contains("\"stopReason\":\"end_turn\""),
        "completion settles after the model retry: {done}"
    );
    let (count, log) = {
        let frames = c.frames.lock().unwrap_or_else(|p| p.into_inner());
        let needle = format!("\"id\":{pid}");
        let count = frames.iter().filter(|f| f.contains(&needle)).count();
        (count, frames.join("\n"))
    };
    assert_eq!(count, 1, "exactly one settle for the prompt: {log}");
    let at = |needle: &str| {
        log.find(needle)
            .unwrap_or_else(|| panic!("missing {needle}: {log}"))
    };
    let hint = at(
        "\"modelRetry\":{\"turnId\":\"turn-1\",\"attempt\":1,\"nextAttempt\":2,\"maxAttempts\":4,\"retryDelayMs\":1500,\"errorKind\":\"someFutureKind\"}",
    );
    let reply = at("recovered");
    let cleared = at("\"modelRetry\":null");
    let result = log.rfind(&format!("\"id\":{pid}")).unwrap();
    assert!(
        hint < reply && reply < cleared && cleared < result,
        "the hint shows while the turn runs and is withdrawn before it settles: {log}"
    );
    c.wait_stderr(
        "turn/modelRetryScheduled turn=turn-1",
        Duration::from_secs(15),
    );
    c.wait_stderr("errorKind=someFutureKind", Duration::from_secs(15));
    // A copy after the terminal is stale: logged, but it must not reopen the
    // hint. The adapter handles host and editor messages on one loop, so the
    // answer to a later request proves the stale copy was fully handled.
    c.wait_stderr("attempt=2 next=3", Duration::from_secs(15));
    let probe = c.req("_muse/noSuchMethod", "{}");
    c.wait_for(&format!("\"id\":{probe}"), Duration::from_secs(15));
    let after = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    assert!(
        !after.contains("\"attempt\":2"),
        "a retry for an ended turn emits no hint: {after}"
    );
    let stderr = std::fs::read_to_string(&c.stderr_log).unwrap_or_default();
    assert!(
        !stderr.contains("unhandled MSP notification: turn/modelRetryScheduled"),
        "the event is handled, not unhandled: {stderr}"
    );
    c.finish();
}

#[test]
fn completed_agent_messages_declare_their_phase() {
    // The 1.4.8 agent-message phase rides the completed item: a commentary
    // reply is distinguishable from the final answer, and an unknown phase
    // still renders its text as the final answer.
    let mut c = Client::spawn("message_phase", &[]);
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "hi");
    let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        done.contains("\"stopReason\":\"end_turn\""),
        "the turn still settles normally: {done}"
    );
    let log = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    let at = |needle: &str| {
        log.find(needle)
            .unwrap_or_else(|| panic!("missing {needle}: {log}"))
    };
    let commentary = at("\"messagePhase\":\"commentary\"");
    let fallback = at("\"messagePhase\":\"finalAnswer\"");
    assert!(
        commentary < fallback,
        "commentary stays distinguishable from the final answer: {log}"
    );
    assert!(
        at("working through it") < at("\"text\":\"done\""),
        "both replies render their text: {log}"
    );
    c.finish();
}

#[test]
fn turn_foreground_completed_is_consumed_and_the_turn_still_settles() {
    // Foreground completion is explicitly non-terminal: background reminder
    // checks hold the turn open, so the prompt must settle only on the later
    // turn/completed. The event is recognized (never "unhandled") and its
    // blocking reminder agents are logged.
    let mut c = Client::spawn("foreground_then_completed", &[]);
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "hi");
    let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        done.contains("\"stopReason\":\"end_turn\""),
        "the later completion settles the prompt: {done}"
    );
    let (count, log) = {
        let frames = c.frames.lock().unwrap_or_else(|p| p.into_inner());
        let needle = format!("\"id\":{pid}");
        let count = frames.iter().filter(|f| f.contains(&needle)).count();
        (count, frames.join("\n"))
    };
    assert_eq!(count, 1, "exactly one settle for the prompt: {log}");
    // The answer-done hint and its card reach the editor while the prompt is
    // still open, and both are withdrawn before it settles (#247).
    let at = |needle: &str| {
        log.find(needle)
            .unwrap_or_else(|| panic!("missing {needle}: {log}"))
    };
    let hint = at("\"foregroundCompleted\":{\"turnId\":");
    assert!(
        log.contains("\"blockingAgents\":[\"agent-1\",\"agent-2\"]"),
        "hint names the blocking agents: {log}"
    );
    let card = at("\"title\":\"Background checks: agent-1, agent-2\"");
    let settled = at("\"status\":\"completed\"}");
    let cleared = at("\"foregroundCompleted\":null");
    let result = log.rfind(&format!("\"id\":{pid}")).unwrap();
    assert!(
        at("foreground done") < hint && hint < card && card < settled,
        "hint and card follow the answer: {log}"
    );
    assert!(
        settled < cleared && cleared < result,
        "checks settle before the prompt result: {log}"
    );
    c.wait_stderr("turn foreground completed", Duration::from_secs(15));
    c.wait_stderr("agents=agent-1,agent-2", Duration::from_secs(15));
    let stderr = std::fs::read_to_string(&c.stderr_log).unwrap_or_default();
    assert!(
        !stderr.contains("unhandled MSP notification: turn/foregroundCompleted"),
        "the event is handled, not unhandled: {stderr}"
    );
    c.finish();
}

#[test]
fn a_retracted_turn_closes_its_background_checks_before_settling() {
    let mut c = Client::spawn("foreground_then_retracted", &[]);
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "hi");
    let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        done.contains("\"stopReason\":\"cancelled\""),
        "the retract settles the prompt: {done}"
    );
    let log = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    let at = |needle: &str| {
        log.find(needle)
            .unwrap_or_else(|| panic!("missing {needle}: {log}"))
    };
    let card = at("\"title\":\"Background checks: agent-1\"");
    let settled = at("\"status\":\"completed\"}");
    let cleared = at("\"foregroundCompleted\":null");
    let result = log.rfind(&format!("\"id\":{pid}")).unwrap();
    assert!(
        card < settled && settled < cleared && cleared < result,
        "no open card or hint outlives the prompt: {log}"
    );
    c.finish();
}

#[test]
fn queued_turns_share_running_until_drained() {
    let mut c = Client::spawn("queued", &[]);
    let sid = c.new_session(2, "");
    let p1 = c.prompt(&sid, "one");
    let a1 = c.wait_for(&format!("\"id\":{p1}"), Duration::from_secs(15));
    assert!(
        a1.contains("\"result\":{\"messageId\":"),
        "first accepted: {a1}"
    );
    let p2 = c.prompt(&sid, "two");
    let a2 = c.wait_for(&format!("\"id\":{p2}"), Duration::from_secs(15));
    assert!(
        a2.contains("\"result\":{\"messageId\":"),
        "second accepted: {a2}"
    );
    let idle = c.wait_for("\"idle\"", Duration::from_secs(15));
    assert!(idle.contains("end_turn"), "drains with metadata: {idle}");
    let (idles, log) = {
        let frames = c.frames.lock().unwrap_or_else(|p| p.into_inner());
        let idles = frames.iter().filter(|f| f.contains("\"idle\"")).count();
        (idles, frames.join("\n"))
    };
    assert_eq!(idles, 1, "exactly one idle transition");
    assert!(
        log.rfind("\"running\"").unwrap() < log.find("\"idle\"").unwrap(),
        "running persists until the last turn drains"
    );
    c.finish();
}

#[test]
fn cancel_request_unqueues_only_the_targeted_queued_prompt() {
    let mut c = Client::spawn("cancel_request", &[]);
    let sid = c.new_session(1, "");
    let first = c.prompt(&sid, "running");
    let second = c.prompt(&sid, "reclaim me");
    let third = c.prompt(&sid, "leave me queued");

    c.raw(&format!(
        "{{\"jsonrpc\":\"2.0\",\"method\":\"$/cancel_request\",\"params\":{{\"requestId\":{second}}}}}"
    ));
    c.wait_log("turn/unqueue", Duration::from_secs(15));
    let reclaimed = c.wait_for(&format!("\"id\":{second}"), Duration::from_secs(15));
    assert!(
        reclaimed.contains("\"stopReason\":\"cancelled\""),
        "queued prompt settles cancelled: {reclaimed}"
    );

    let before_cleanup = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    assert!(
        !before_cleanup.contains(&format!("\"id\":{first}")),
        "running prompt remains in flight: {before_cleanup}"
    );
    assert!(
        !before_cleanup.contains(&format!("\"id\":{third}")),
        "other queued prompt remains in flight: {before_cleanup}"
    );
    let methods = std::fs::read_to_string(&c.fake_log).expect("fake method log");
    assert_eq!(
        methods
            .lines()
            .filter(|line| *line == "turn/unqueue")
            .count(),
        1,
        "one reclaim command: {methods}"
    );
    assert!(
        !methods.lines().any(|line| line == "turn/cancel"),
        "reclaim never falls through to stop: {methods}"
    );
    let inputs = std::fs::read_to_string(format!("{}.input", c.fake_log)).expect("fake input log");
    assert!(
        inputs
            .lines()
            .any(|line| line.contains("\"turnId\": \"turn-2\"")),
        "reclaim addresses the second turn: {inputs}"
    );

    // Clean up the untouched turns, then verify each original ACP request
    // received exactly one terminal response.
    c.notify("session/cancel", &format!("{{\"sessionId\":\"{sid}\"}}"));
    c.wait_for(&format!("\"id\":{first}"), Duration::from_secs(15));
    c.wait_for(&format!("\"id\":{third}"), Duration::from_secs(15));
    {
        let frames = c.frames.lock().unwrap_or_else(|p| p.into_inner());
        for request_id in [first, second, third] {
            let needle = format!("\"id\":{request_id},");
            assert_eq!(
                frames
                    .iter()
                    .filter(|frame| frame.contains(&needle))
                    .count(),
                1,
                "request {request_id} settles exactly once: {frames:?}"
            );
        }
    }
    c.finish();
}

/// The adapter withdraws its own outgoing requests with `$/cancel_request`;
/// it never answers an id it minted as if the client had asked for it.
fn assert_no_response_to_own_request(c: &Client, request_id: &str) {
    let frames = c.frames.lock().unwrap_or_else(|p| p.into_inner());
    let own_response = format!("\"id\":\"{request_id}\",\"error\"");
    assert!(
        !frames.iter().any(|frame| frame.contains(&own_response)),
        "adapter answered its own request {request_id}: {frames:?}"
    );
}

#[test]
fn a_permission_resolved_elsewhere_is_withdrawn_with_cancel_request() {
    for ver in [1u64, 2] {
        let mut c = Client::spawn("approval_resolved_elsewhere", &[]);
        let sid = c.new_session(ver, "");
        let _pid = c.prompt(&sid, "do it");
        let permission = c.wait_for("request_permission", Duration::from_secs(15));
        let permission_id = extract_str(&permission, "id").expect("permission request id");
        let cancel = c.wait_for(
            &format!("\"requestId\":\"{permission_id}\""),
            Duration::from_secs(15),
        );
        assert!(
            cancel.contains("\"method\":\"$/cancel_request\""),
            "v{ver} resolved permission is withdrawn: {cancel}"
        );
        assert_no_response_to_own_request(&c, &permission_id);
        // The client answers the cancelled id; that late answer must not
        // decide an approval the host already resolved.
        c.respond_error(&permission_id);
        std::thread::sleep(Duration::from_millis(200));
        let log = std::fs::read_to_string(&c.fake_log).unwrap_or_default();
        assert!(
            !log.lines().any(|line| line == "approval/decide"),
            "v{ver} late answer must not decide: {log}"
        );
        c.finish();
    }
}

#[test]
fn a_child_approval_resolved_elsewhere_is_withdrawn() {
    let mut c = Client::spawn("child_approval_resolved", &[("FAKE_CAPS", "subagents")]);
    let sid = c.new_session(2, ",\"capabilities\":{\"_meta\":{\"jetbrains\":{\"air\":{\"version\":1,\"capabilities\":[\"nativeSubagentSessions\"]}}}}");
    let _pid = c.prompt(&sid, "child needs permission");
    let permission = c.wait_for("request_permission", Duration::from_secs(15));
    let permission_id = extract_str(&permission, "id").expect("permission request id");
    let cancel = c.wait_for(
        &format!("\"requestId\":\"{permission_id}\""),
        Duration::from_secs(15),
    );
    assert!(
        cancel.contains("\"method\":\"$/cancel_request\""),
        "a resolved child approval is withdrawn: {cancel}"
    );
    c.respond_error(&permission_id);
    std::thread::sleep(Duration::from_millis(200));
    let log = std::fs::read_to_string(&c.fake_log).unwrap_or_default();
    assert!(
        !log.lines().any(|line| line == "approval/decide"),
        "late answer must not decide: {log}"
    );
    c.finish();
}

#[test]
fn a_parent_approval_reusing_a_resolved_child_id_still_opens() {
    let mut c = Client::spawn("child_then_parent_approval", &[("FAKE_CAPS", "subagents")]);
    let sid = c.new_session(2, ",\"capabilities\":{\"_meta\":{\"jetbrains\":{\"air\":{\"version\":1,\"capabilities\":[\"nativeSubagentSessions\"]}}}}");
    let _pid = c.prompt(&sid, "child and parent need permission");
    let parent = c.wait_for("\"toolCallId\":\"call-parent\"", Duration::from_secs(15));
    assert!(
        parent.contains("request_permission"),
        "the parent's ap-1 is not a duplicate of the child's: {parent}"
    );
    let permission_id = extract_str(&parent, "id").expect("permission request id");
    c.raw(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":\"{permission_id}\",\"result\":{{\"outcome\":{{\"outcome\":\"selected\",\"optionId\":\"c-allow\"}}}}}}"
    ));
    c.wait_log("approval/decide", Duration::from_secs(15));
    c.finish();
}

#[test]
fn a_parent_resolution_keeps_a_child_prompt_with_the_same_id() {
    let mut c = Client::spawn(
        "parent_resolved_beside_child",
        &[("FAKE_CAPS", "subagents")],
    );
    let sid = c.new_session(2, ",\"capabilities\":{\"_meta\":{\"jetbrains\":{\"air\":{\"version\":1,\"capabilities\":[\"nativeSubagentSessions\"]}}}}");
    let _pid = c.prompt(&sid, "child needs permission");
    let permission = c.wait_for("\"toolCallId\":\"call-child\"", Duration::from_secs(15));
    let permission_id = extract_str(&permission, "id").expect("permission request id");
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        !c.frames
            .lock()
            .unwrap()
            .iter()
            .any(|f| f.contains(&format!("\"requestId\":\"{permission_id}\""))),
        "the parent's ap-1 resolution must not withdraw the child's prompt"
    );
    c.raw(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":\"{permission_id}\",\"result\":{{\"outcome\":{{\"outcome\":\"selected\",\"optionId\":\"c-allow\"}}}}}}"
    ));
    c.wait_log("approval/decide", Duration::from_secs(15));
    c.finish();
}

#[test]
fn a_question_settled_elsewhere_withdraws_its_form() {
    for ver in [1u64, 2] {
        let mut c = Client::spawn("question_settled_elsewhere", &[]);
        let caps = if ver == 1 {
            ",\"clientCapabilities\":{\"elicitation\":{\"form\":{}}}"
        } else {
            ",\"capabilities\":{\"elicitation\":{\"form\":{}}}"
        };
        let sid = c.new_session(ver, caps);
        let _pid = c.prompt(&sid, "ask me");
        let forms = c.wait_for_elicitation_count(1, Duration::from_secs(15));
        let form_id = extract_str(&forms[0], "id").expect("form request id");
        let cancel = c.wait_for(
            &format!("\"requestId\":\"{form_id}\""),
            Duration::from_secs(15),
        );
        assert!(
            cancel.contains("\"method\":\"$/cancel_request\""),
            "v{ver} a form settled elsewhere is withdrawn: {cancel}"
        );
        // A late answer to the withdrawn form reaches nothing on the host.
        c.raw(&format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":\"{form_id}\",\"result\":{{\"action\":\"accept\",\"content\":{{\"q0\":\"Alpha\"}}}}}}"
        ));
        std::thread::sleep(Duration::from_millis(200));
        let log = std::fs::read_to_string(&c.fake_log).unwrap_or_default();
        assert!(
            !log.lines().any(|line| line.starts_with("userInput/")),
            "v{ver} late answer must not reach the host: {log}"
        );
        assert_eq!(
            c.elicitation_frames().len(),
            1,
            "v{ver} a settled question must not be reissued"
        );
        c.finish();
    }
}

#[test]
fn session_close_withdraws_an_open_permission() {
    let mut c = Client::spawn("approval_hang", &[]);
    let sid = c.new_session(1, "");
    let _pid = c.prompt(&sid, "do it");
    let permission = c.wait_for("request_permission", Duration::from_secs(15));
    let permission_id = extract_str(&permission, "id").expect("permission request id");
    let cid = c.req("session/close", &format!("{{\"sessionId\":\"{sid}\"}}"));
    let closed = c.wait_for(&format!("\"id\":{cid}"), Duration::from_secs(15));
    assert!(closed.contains("\"result\":{}"), "close ack: {closed}");
    let cancel = c.wait_for(
        &format!("\"requestId\":\"{permission_id}\""),
        Duration::from_secs(15),
    );
    assert!(
        cancel.contains("\"method\":\"$/cancel_request\""),
        "closed session withdraws its permission: {cancel}"
    );
    assert_no_response_to_own_request(&c, &permission_id);
    c.finish();
}

#[test]
fn session_close_cancels_in_flight() {
    let mut c = Client::spawn("quiet", &[]);
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "hi");
    c.wait_log("turn/start", Duration::from_secs(15));
    let cid = c.req("session/close", &format!("{{\"sessionId\":\"{sid}\"}}"));
    let closed = c.wait_for(&format!("\"id\":{cid}"), Duration::from_secs(15));
    assert!(closed.contains("\"result\":{}"), "close ack: {closed}");
    let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        done.contains("\"stopReason\":\"cancelled\""),
        "in-flight prompt settles: {done}"
    );
    c.finish();
}

#[test]
fn session_cancel_interrupts_exact_turn_with_retract() {
    let mut c = Client::spawn("quiet", &[]);
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "hi");
    c.wait_log("turn/start", Duration::from_secs(15));
    c.notify("session/cancel", &format!("{{\"sessionId\":\"{sid}\"}}"));
    c.wait_log("turn/interrupt", Duration::from_secs(15));
    c.wait_input("\"turnId\": \"turn-1\"", Duration::from_secs(15));
    c.wait_input("\"retract\": true", Duration::from_secs(15));
    let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        done.contains("\"stopReason\":\"cancelled\""),
        "interrupted prompt settles: {done}"
    );
    c.finish();
}

#[test]
fn approval_request_without_notification_is_bridged() {
    // Reissued server-initiated approval/request (no notification): the
    // reader acks it AND the bridge still reaches the client.
    let mut c = Client::spawn("approval_req", &[]);
    let sid = c.new_session(1, "");
    let _pid = c.prompt(&sid, "do it");
    let perm = c.wait_for("request_permission", Duration::from_secs(15));
    assert!(perm.contains(&sid), "permission for our session: {perm}");
    assert!(perm.contains("c-allow"), "allow choice kept: {perm}");
    assert!(perm.contains("c-deny"), "deny choice kept: {perm}");
    c.finish();
}

#[test]
fn session_load_replays_history() {
    let mut c = Client::spawn("quiet", &[]);
    let sid = c.new_session(1, "");
    let cwd = std::path::Path::new(&c.fake_log)
        .parent()
        .expect("fake log parent")
        .join("workspace");
    let lid = c.req(
        "session/load",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"cwd\":\"{}\"}}",
            cwd.to_str().expect("utf8 cwd").replace('\\', "\\\\")
        ),
    );
    let load = c.wait_for(&format!("\"id\":{lid}"), Duration::from_secs(15));
    assert!(load.contains("\"result\""), "load ok: {load}");
    let log = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    let end = log.find(&format!("\"id\":{lid}")).unwrap();
    let replay = &log[..end];
    assert!(replay.contains("old question"), "user history replayed");
    assert!(replay.contains("old answer"), "agent history replayed");
    assert!(replay.contains("old bytes"), "tool history replayed");
    c.finish();
}

#[test]
fn load_and_resume_replay_host_cards_without_live_side_effects() {
    // #393: every host card kind must survive history replay on both ACP
    // versions, while finished shells open no terminal and finished
    // background work announces no Async Tasks entry.
    for (ver, method, params, cap) in [
        (
            1,
            "session/load",
            "{\"sessionId\":\"existing-session\"}",
            "clientCapabilities",
        ),
        (
            2,
            "session/resume",
            "{\"sessionId\":\"existing-session\",\"replayFrom\":{\"type\":\"start\"}}",
            "capabilities",
        ),
    ] {
        let mut c = Client::spawn("cards_load", &[]);
        let init = c.req(
            "initialize",
            &initialize_params(
                ver,
                &format!(
                    ",\"{}\":{{\"_meta\":{{\"jetbrains\":{{\"air\":{{\"version\":1,\"capabilities\":[\"asyncTasks\"]}}}}}}}}",
                    cap
                ),
            ),
        );
        c.wait_for(&format!("\"id\":{init}"), Duration::from_secs(15));
        c.notify("initialized", "{}");
        let rid = c.req(method, params);
        let done = c.wait_for(&format!("\"id\":{rid}"), Duration::from_secs(15));
        assert!(done.contains("\"result\""), "v{ver} {method} ok: {done}");
        c.wait_for("async_task_spawned", Duration::from_secs(15));
        let frames = c
            .frames
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .join("\n");
        for title in [
            "Searched the web for fixtures",
            "Hook pre-commit",
            "Workflow nightly",
            "Background command finished",
            "cargo test",
            "Damaged session log range",
            "Scheduled job nightly fired",
            "Earlier conversation",
            "A future card",
            "Monitor: Cards monitor",
        ] {
            assert!(
                frames.contains(title),
                "v{ver} replayed card missing: {title}\n{frames}"
            );
        }
        assert!(
            frames.contains("\"itemKind\":\"webSearch\""),
            "v{ver} card _meta names the kind: {frames}"
        );
        let earlier = frames
            .lines()
            .find(|line| line.contains("item-card-earlier"))
            .expect("earlier-history card");
        let visible = earlier.split("\"_meta\"").next().unwrap_or_default();
        assert!(
            visible.contains("User: earlier question")
                && visible.contains("Assistant: earlier answer")
                && !visible.contains("hidden"),
            "v{ver} earlier history renders known roles only: {earlier}"
        );
        assert!(
            earlier.contains("\"role\":\"futureRole\",\"text\":\"hidden\""),
            "v{ver} verbatim earlier-history facts stay in metadata: {earlier}"
        );
        let marker = frames.find("call-marker").expect("anchor tool card");
        let hinted = frames.find("call-monitor-tool").expect("monitor tool card");
        assert!(
            marker < hinted,
            "v{ver} replayHint places the monitor after its anchor: {frames}"
        );
        assert!(
            frames.contains(
                "\"replayHint\":{\"afterItemId\":\"card-marker\",\"rowKinds\":[\"reminderCheck\",\"futureRow\"]}"
            ),
            "v{ver} the open row-kind vocabulary is preserved: {frames}"
        );
        assert!(
            !frames.contains("\"terminal_update\""),
            "v{ver} a finished shell must not open a terminal: {frames}"
        );
        assert_eq!(
            frames.matches("async_task_spawned").count(),
            1,
            "v{ver} only the still-running call announces a task: {frames}"
        );
        assert!(
            frames.contains("call-card-active"),
            "v{ver} the running call is the restored task: {frames}"
        );
        assert!(
            frames
                .lines()
                .filter(|line| line.contains("async_task_spawned"))
                .all(|line| !line.contains("call-card-bg") && !line.contains("wfr-cards")),
            "v{ver} finished background work announces nothing: {frames}"
        );
        c.finish();
    }
}

#[test]
fn session_resume_without_cwd_reconnects() {
    // Real clients load existing threads with just a sessionId (no cwd);
    // that must not be rejected as "params.cwd must be an absolute path".
    let mut c = Client::spawn("load", &[]);
    let sid = c.new_session(1, "");
    let lid = c.req("session/load", &format!("{{\"sessionId\":\"{sid}\"}}"));
    let load = c.wait_for(&format!("\"id\":{lid}"), Duration::from_secs(15));
    assert!(load.contains("\"result\""), "load without cwd ok: {load}");
    let rid = c.req("session/resume", &format!("{{\"sessionId\":\"{sid}\"}}"));
    let resumed = c.wait_for(&format!("\"id\":{rid}"), Duration::from_secs(15));
    assert!(
        resumed.contains("\"result\""),
        "resume without cwd ok: {resumed}"
    );
    c.finish();
}

#[test]
fn load_and_resume_pass_the_blocked_prompt_recall_seed_through() {
    // Muse 1.4.12 returns the latest blocked prompt on session/resume. It is
    // recall data, never history: it rides the result metadata verbatim on
    // load and resume, and is never replayed as a user message.
    let text = "Refactor the parser\n  keep \"quotes\" and  spacing ";
    for ver in [1, 2] {
        let mut c = Client::spawn("load", &[("FAKE_BLOCKED_PROMPT", text)]);
        let sid = c.new_session(ver, "");
        // ACP v2 has no `session/load`.
        let methods: &[&str] = if ver == 1 {
            &["session/load", "session/resume"]
        } else {
            &["session/resume"]
        };
        for method in methods {
            let rid = c.req(method, &format!("{{\"sessionId\":\"{sid}\"}}"));
            let result = c.wait_for(&format!("\"id\":{rid}"), Duration::from_secs(15));
            assert!(
                result.contains(&format!(
                    "\"_meta\":{{\"mspSessionId\":{},\"muse\":{{\"blockedPrompt\":{{\"text\":{}}}}}}}",
                    serde_json::to_string(&sid).unwrap(),
                    serde_json::to_string(text).unwrap()
                )),
                "{method} carries the recall seed verbatim on v{ver}: {result}"
            );
        }
        assert!(
            !c.frames
                .lock()
                .unwrap()
                .iter()
                .any(|frame| frame.contains("user_message_chunk")
                    && frame.contains("Refactor the parser")),
            "the recall seed is never replayed as history on v{ver}"
        );
        c.finish();
    }

    // Without a seed the result metadata is unchanged.
    let mut c = Client::spawn("load", &[]);
    let sid = c.new_session(2, "");
    let rid = c.req("session/resume", &format!("{{\"sessionId\":\"{sid}\"}}"));
    let result = c.wait_for(&format!("\"id\":{rid}"), Duration::from_secs(15));
    assert!(
        result.contains(&format!("\"_meta\":{{\"mspSessionId\":\"{sid}\"}}")),
        "{result}"
    );
    c.finish();
}

#[test]
fn resume_reattaches_at_the_retained_cursor_without_duplicate_replay() {
    for ver in [1u64, 2] {
        let mut c = Client::spawn("view_subscribe_gap", &[]);
        let sid = c.new_session(ver, "");
        let rid = c.req("session/resume", &format!("{{\"sessionId\":\"{sid}\"}}"));
        let resumed = c.wait_for(&format!("\"id\":{rid}"), Duration::from_secs(15));
        assert!(resumed.contains("\"result\""), "resume failed: {resumed}");
        c.wait_log("view/subscribe", Duration::from_secs(15));
        c.wait_input("\"after\": \"cur-0\"", Duration::from_secs(15));
        c.wait_for("replayed after cursor", Duration::from_secs(15));
        c.wait_for(
            "\"sessionUpdate\":\"usage_update\"",
            Duration::from_secs(15),
        );
        std::thread::sleep(Duration::from_millis(100));
        let frames = c
            .frames
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .join("\n");
        assert_eq!(
            frames.matches("replayed after cursor").count(),
            1,
            "v{ver} duplicate cursor replay escaped the fold: {frames}"
        );
        assert_eq!(
            frames.matches("\"sessionUpdate\":\"usage_update\"").count(),
            1,
            "v{ver} duplicate cursor replay escaped usage forwarding: {frames}"
        );
        c.finish();
    }
}

#[test]
fn live_session_rename_updates_the_acp_title() {
    for ver in [1, 2] {
        let mut c = Client::spawn("rename_live", &[]);
        let sid = c.new_session(ver, "");
        let renamed = c.wait_for("\"title\":\"Renamed elsewhere\"", Duration::from_secs(15));
        assert!(
            renamed.contains("\"sessionUpdate\":\"session_info_update\"") && renamed.contains(&sid),
            "v{ver} live rename must reach ACP: {renamed}"
        );
        c.finish();
    }
}

#[test]
fn session_name_origin_reaches_acp_only_when_the_host_proves_it() {
    for ver in [1, 2] {
        let mut c = Client::spawn("name_origin", &[]);
        let sid = c.new_session(ver, "");
        let started = c.wait_for_all(
            &[
                "\"sessionUpdate\":\"session_info_update\"",
                "\"title\":\"Auto name\"",
                "\"_meta\":{\"muse\":{\"nameOrigin\":\"automatic\"}}",
            ],
            Duration::from_secs(15),
        );
        assert!(started.contains(&sid), "v{ver} start origin: {started}");

        // List rows never carry the fold-only origin, even while the adapter
        // holds a known one for the session.
        let list_id = c.req("session/list", "{}");
        let listed = c.wait_for(&format!("\"id\":{list_id}"), Duration::from_secs(15));
        assert!(
            !listed.contains("nameOrigin"),
            "v{ver} list rows must not carry nameOrigin: {listed}"
        );

        let _pid = c.prompt(&sid, "origin probe");
        let custom = c.wait_for_all(
            &["\"title\":\"Custom name\"", "\"nameOrigin\":\"custom\""],
            Duration::from_secs(15),
        );
        assert!(custom.contains(&sid), "v{ver} custom origin: {custom}");
        // An unrecognized future origin reads as unknown: the title still
        // publishes, with no origin metadata rather than a fabricated one.
        let future = c.wait_for("\"title\":\"Future name\"", Duration::from_secs(15));
        assert!(
            !future.contains("nameOrigin"),
            "v{ver} unknown origin must be omitted: {future}"
        );
        let plain = c.wait_for("\"title\":\"Plain name\"", Duration::from_secs(15));
        assert!(
            !plain.contains("nameOrigin"),
            "v{ver} absent origin must be omitted: {plain}"
        );
        // The same name re-folded with provenance is an origin-only change:
        // it still publishes, so the client learns the origin it lacked, but
        // the unchanged title is omitted rather than resent.
        // `_meta` directly after `sessionUpdate` is a frame with no title
        // member; the start frame carried the same origin next to its title.
        let proven = c.wait_for_all(
            &[
                "\"sessionUpdate\":\"session_info_update\",\"_meta\":",
                "\"nameOrigin\":\"automatic\"",
            ],
            Duration::from_secs(15),
        );
        assert!(proven.contains(&sid), "v{ver} origin-only update: {proven}");

        // The fold-only snapshot origin is restored on attach too.
        let method = if ver == 1 {
            "session/load"
        } else {
            "session/resume"
        };
        let rid = c.req(method, &format!("{{\"sessionId\":\"{sid}\"}}"));
        let resumed = c.wait_for(&format!("\"id\":{rid}"), Duration::from_secs(15));
        assert!(resumed.contains("\"result\""), "{method} failed: {resumed}");
        let restored = c.wait_for_all(
            &["\"title\":\"Resumed name\"", "\"nameOrigin\":\"custom\""],
            Duration::from_secs(15),
        );
        assert!(restored.contains(&sid), "v{ver} resumed origin: {restored}");
        c.finish();
    }
}

#[test]
fn generated_session_name_is_fold_only_metadata() {
    for ver in [1, 2] {
        let mut c = Client::spawn("generated_name", &[]);
        let sid = c.new_session(ver, "");
        let started = c.wait_for_all(
            &[
                "\"title\":\"Canonical title\"",
                "\"_meta\":{\"muse\":{\"generatedName\":\"Initial short title\"}}",
            ],
            Duration::from_secs(15),
        );
        assert!(started.contains(&sid), "v{ver} snapshot title: {started}");

        // A generated-only change must still publish a session-info update,
        // without the unchanged title: `title: null` is a clear in ACP and a
        // resent value is noise, so an unchanged title is omitted.
        let pid = c.prompt(&sid, "first generated title");
        let result = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
        assert!(result.contains("\"result\""), "{result}");
        if ver == 1 {
            assert!(result.contains("\"stopReason\":\"end_turn\""), "{result}");
        }
        let live = c.wait_for_all(
            &[
                "\"sessionUpdate\":\"session_info_update\"",
                "\"generatedName\":\"Live short title\"",
            ],
            Duration::from_secs(15),
        );
        assert!(live.contains(&sid), "v{ver} live generated title: {live}");
        assert!(
            !live.contains("\"title\""),
            "v{ver} unchanged title must be omitted: {live}"
        );

        // List rows carry only the canonical fact. Reading one must neither
        // expose generatedName nor erase the value already held live.
        let lid = c.req("session/list", "{}");
        let preserved = c.wait_for_all(
            &[
                "\"title\":\"Listed canonical title\"",
                "\"generatedName\":\"Live short title\"",
            ],
            Duration::from_secs(15),
        );
        assert!(
            preserved.contains(&sid),
            "v{ver} list change preserved generated title: {preserved}"
        );
        let listed = c.wait_for(&format!("\"id\":{lid}"), Duration::from_secs(15));
        assert!(
            !listed.contains("generatedName"),
            "v{ver} list rows must not carry generatedName: {listed}"
        );

        let pid = c.prompt(&sid, "replacement generated title");
        let result = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
        assert!(result.contains("\"result\""), "{result}");
        if ver == 1 {
            assert!(result.contains("\"stopReason\":\"end_turn\""), "{result}");
        }
        c.wait_for(
            "\"generatedName\":\"Replacement short title\"",
            Duration::from_secs(15),
        );

        // An authoritative name change with no retained generated pair
        // withdraws the client's stale metadata explicitly.
        let pid = c.prompt(&sid, "clear generated title");
        let result = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
        assert!(result.contains("\"result\""), "{result}");
        if ver == 1 {
            assert!(result.contains("\"stopReason\":\"end_turn\""), "{result}");
        }
        c.wait_for(
            "\"_meta\":{\"muse\":{\"generatedName\":null}}",
            Duration::from_secs(15),
        );

        // The fold-only snapshot fact is restored on attach.
        let method = if ver == 1 {
            "session/load"
        } else {
            "session/resume"
        };
        let rid = c.req(method, &format!("{{\"sessionId\":\"{sid}\"}}"));
        let resumed = c.wait_for(&format!("\"id\":{rid}"), Duration::from_secs(15));
        assert!(resumed.contains("\"result\""), "{method} failed: {resumed}");
        let restored = c.wait_for(
            "\"generatedName\":\"Resumed short title\"",
            Duration::from_secs(15),
        );
        assert!(
            restored.contains(&sid),
            "v{ver} resumed generated title: {restored}"
        );
        c.finish();
    }

    // A host name without a generated pair stays entirely unpublished:
    // the adapter never promotes the canonical name into generated metadata.
    let mut c = Client::spawn("rename_live", &[]);
    let sid = c.new_session(1, "");
    c.wait_for("\"title\":\"Renamed elsewhere\"", Duration::from_secs(15));
    let frames = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    assert!(
        !frames.contains("generatedName"),
        "a host that published no generated pair must remain unpublished: {frames}"
    );
    assert!(frames.contains(&sid));
    drop(frames);
    c.finish();
}

#[test]
fn view_health_failure_is_logged_with_reconnect_context() {
    let mut c = Client::spawn("view_health", &[]);
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "health probe");
    let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        done.contains("\"stopReason\":\"end_turn\""),
        "turn failed: {done}"
    );
    c.wait_stderr("session/viewHealthChanged", Duration::from_secs(15));
    c.wait_stderr("health=unavailable", Duration::from_secs(15));
    c.wait_stderr("noneReason=projectionUnavailable", Duration::from_secs(15));
    c.finish();
}

#[test]
fn resume_restores_the_authoritative_session_name() {
    for (scenario, expected) in [
        ("rename_resume", "Renamed outside adapter"),
        ("rename_snapshot", "Snapshot name"),
    ] {
        for (ver, method) in [(1, "session/load"), (2, "session/resume")] {
            let mut c = Client::spawn(scenario, &[]);
            let sid = c.new_session(ver, "");
            let rid = c.req(method, &format!("{{\"sessionId\":\"{sid}\"}}"));
            let resumed = c.wait_for(&format!("\"id\":{rid}"), Duration::from_secs(15));
            assert!(resumed.contains("\"result\""), "{method} failed: {resumed}");
            let title = c.wait_for(
                &format!("\"title\":\"{expected}\""),
                Duration::from_secs(15),
            );
            assert!(
                title.contains("\"sessionUpdate\":\"session_info_update\"") && title.contains(&sid),
                "v{ver} {scenario} title update: {title}"
            );
            c.finish();
        }
    }
}

#[test]
fn resume_clears_a_stale_title_when_the_host_reports_never_named() {
    let mut c = Client::spawn("rename_clear", &[]);
    let sid = c.new_session(1, "");
    let rid = c.req("session/load", &format!("{{\"sessionId\":\"{sid}\"}}"));
    let resumed = c.wait_for(&format!("\"id\":{rid}"), Duration::from_secs(15));
    assert!(resumed.contains("\"result\""), "load failed: {resumed}");
    let cleared = c.wait_for("\"title\":null", Duration::from_secs(15));
    assert!(
        cleared.contains("\"sessionUpdate\":\"session_info_update\"") && cleared.contains(&sid),
        "resume must clear the old title: {cleared}"
    );
    c.finish();
}

#[test]
fn session_list_surfaces_the_authoritative_session_name() {
    let mut c = Client::spawn("rename_list", &[]);
    let init = c.req("initialize", "{\"protocolVersion\":1}");
    c.wait_for(&format!("\"id\":{init}"), Duration::from_secs(15));
    c.notify("initialized", "{}");
    let lid = c.req("session/list", "{}");
    let listed = c.wait_for(&format!("\"id\":{lid}"), Duration::from_secs(15));
    assert!(
        listed.contains("\"sessionId\":\"msp-sess-1\"")
            && listed.contains("\"title\":\"Listed name\""),
        "list must carry the durable name as title: {listed}"
    );
    c.finish();
}

#[test]
fn session_ids_survive_adapter_restart_and_import() {
    // A new adapter has no in-memory ACP -> MSP map. session/list must expose
    // the durable host id, and session/load must pass that same id to Muse.
    let mut c = Client::spawn("load", &[]);
    let init = c.req("initialize", "{\"protocolVersion\":1}");
    c.wait_for(&format!("\"id\":{init}"), Duration::from_secs(15));
    c.notify("initialized", "{}");

    let list_id = c.req("session/list", "{}");
    let listed = c.wait_for(&format!("\"id\":{list_id}"), Duration::from_secs(15));
    assert!(
        listed.contains("\"sessionId\":\"msp-sess-old\""),
        "{listed}"
    );
    assert!(listed.contains("\"cwd\":\"/tmp/old-ws\""), "{listed}");
    assert!(!listed.contains("\"sessionId\":\"sess-"), "{listed}");

    let load_id = c.req("session/load", "{\"sessionId\":\"msp-sess-old\"}");
    let loaded = c.wait_for(&format!("\"id\":{load_id}"), Duration::from_secs(15));
    assert!(loaded.contains("\"result\""), "load failed: {loaded}");
    c.wait_input("\"sessionId\": \"msp-sess-old\"", Duration::from_secs(15));
    c.finish();
}

#[test]
fn host_session_metadata_populates_rows_and_live_title_updates() {
    let mut c = Client::spawn("session_metadata", &[]);
    let sid = c.new_session(1, "");
    let started = c.wait_for(
        "\"sessionUpdate\":\"session_info_update\",\"title\":\"Host session name\"",
        Duration::from_secs(15),
    );
    assert!(
        started.contains(&sid),
        "title update targets the session: {started}"
    );

    let list_id = c.req("session/list", "{}");
    let listed = c.wait_for(&format!("\"id\":{list_id}"), Duration::from_secs(15));
    assert!(
        listed.contains("\"sessionId\":\"msp-sess-1\"")
            && listed.contains("\"title\":\"Host session name\""),
        "adapter-owned row keeps host title: {listed}"
    );
    assert!(
        listed.contains("\"title\":\"Host title fallback\""),
        "title is used when no name was provided: {listed}"
    );
    assert!(
        listed.contains("\"title\":\"Host first prompt fallback\""),
        "host firstUserPrompt is the final fallback: {listed}"
    );
    assert!(
        listed.contains("\"sessionId\":\"msp-sess-bare\",\"cwd\":\"/tmp/bare-ws\"}"),
        "rows without host metadata stay untitled: {listed}"
    );
    assert!(
        listed.contains("\"branch\":{\"branch\":\"feat/metadata\""),
        "branch metadata is preserved on the row: {listed}"
    );
    assert!(
        listed.contains("\"attention\":\"needs-review\""),
        "attention metadata is preserved on the row: {listed}"
    );
    assert!(
        listed.contains("\"resumedByClient\":{\"name\":\"resuming-editor\",\"version\":\"2.0\"}")
            && listed.contains(
                "\"spawnedBy\":{\"parentSessionId\":\"parent-session\",\"project\":\"project-a\",\"thread\":\"thread-7\"}"
            ),
        "Muse 1.4.14 provenance is preserved on the row: {listed}"
    );
    assert!(
        listed.contains("\"probeDegradedReason\":\"skippedUntrusted\""),
        "Muse 1.4.15's probe reason is preserved on the row: {listed}"
    );
    assert!(
        listed.contains("\"needsInputReasons\":[\"inputPending\"]"),
        "Muse 1.4.18's input reasons are preserved on the row: {listed}"
    );
    assert!(
        !listed.contains("\"driveHolder\"")
            && !listed.contains("\"itemCount\"")
            && !listed.contains("\"logBytes\"")
            && !listed.contains("\"externalWait\""),
        "metadata-only session sizing, drive-holder, and external-wait facts stay out of ACP rows: {listed}"
    );

    let _pid = c.prompt(&sid, "transcript text must not become a title");
    let renamed = c.wait_for(
        "\"sessionUpdate\":\"session_info_update\",\"title\":\"Renamed by host\"",
        Duration::from_secs(15),
    );
    assert!(
        renamed.contains(&sid),
        "rename targets the session: {renamed}"
    );
    assert!(
        !renamed.contains("transcript text"),
        "title update mined no transcript"
    );
    c.finish();
}

#[test]
fn session_list_filters_live_sessions_by_workspace() {
    for (scenario, extra_env) in [
        ("session_list_workspace_filter", Vec::new()),
        (
            "quiet",
            vec![
                ("FAKE_ERROR_METHOD", "session/list"),
                ("FAKE_ERROR_MESSAGE", "temporary list failure"),
            ],
        ),
    ] {
        let mut c = Client::spawn(scenario, &extra_env);
        let sid = c.new_session(1, "");
        let list_id = c.req("session/list", "{\"cwd\":\"/tmp/unrelated-ws\"}");
        let listed = c.wait_for(&format!("\"id\":{list_id}"), Duration::from_secs(15));
        assert!(listed.contains("\"sessions\":[]"), "{scenario}: {listed}");
        assert!(
            !listed.contains(&format!("\"sessionId\":\"{sid}\"")),
            "{scenario}: unrelated live session leaked: {listed}"
        );
        c.finish();
    }
}

#[test]
fn session_list_forwards_and_returns_pagination_cursor() {
    let mut c = Client::spawn("session_list_pagination", &[]);
    let init = c.req("initialize", "{\"protocolVersion\":1}");
    c.wait_for(&format!("\"id\":{init}"), Duration::from_secs(15));
    c.notify("initialized", "{}");

    let first_id = c.req("session/list", "{}");
    let first = c.wait_for(&format!("\"id\":{first_id}"), Duration::from_secs(15));
    assert!(first.contains("\"sessionId\":\"stored-200\""), "{first}");
    assert!(!first.contains("\"sessionId\":\"stored-201\""), "{first}");
    assert!(first.contains("\"nextCursor\":\"page-2\""), "{first}");

    let second_id = c.req("session/list", "{\"cursor\":\"page-2\"}");
    let second = c.wait_for(&format!("\"id\":{second_id}"), Duration::from_secs(15));
    assert!(second.contains("\"sessionId\":\"stored-201\""), "{second}");
    assert!(!second.contains("\"sessionId\":\"stored-1\""), "{second}");
    // The last page has no cursor, which the SDK leaves out.
    assert!(!second.contains("\"nextCursor\""), "{second}");
    c.finish();
}

#[test]
fn new_session_returns_the_durable_host_id() {
    let mut c = Client::spawn("quiet", &[]);
    let sid = c.new_session(1, "");
    assert_eq!(sid, "msp-sess-1");
    c.finish();
}

#[test]
fn legacy_session_id_uses_preserved_host_metadata() {
    let mut c = Client::spawn("load", &[]);
    let init = c.req("initialize", "{\"protocolVersion\":1}");
    c.wait_for(&format!("\"id\":{init}"), Duration::from_secs(15));
    c.notify("initialized", "{}");
    let load_id = c.req(
        "session/load",
        "{\"sessionId\":\"sess-legacy\",\"_meta\":{\"mspSessionId\":\"msp-sess-old\"}}",
    );
    let loaded = c.wait_for(&format!("\"id\":{load_id}"), Duration::from_secs(15));
    assert!(loaded.contains("\"result\""), "load failed: {loaded}");
    c.wait_input("\"sessionId\": \"msp-sess-old\"", Duration::from_secs(15));
    c.finish();
}

#[test]
fn session_load_rejects_invalid_roots_and_tolerates_mcp() {
    let mut c = Client::spawn("load", &[]);
    let init = c.req("initialize", "{\"protocolVersion\":1}");
    c.wait_for(&format!("\"id\":{init}"), Duration::from_secs(15));
    c.notify("initialized", "{}");

    for params in [
        "{\"sessionId\":\"msp-sess-old\",\"cwd\":\"\"}",
        "{\"sessionId\":\"msp-sess-old\",\"cwd\":\"relative\"}",
        "{\"sessionId\":\"msp-sess-old\",\"cwd\":7}",
        "{\"sessionId\":\"msp-sess-old\",\"additionalDirectories\":[\"relative\"]}",
        "{\"sessionId\":\"msp-sess-old\",\"additionalDirectories\":[\"\"]}",
        "{\"sessionId\":\"msp-sess-old\",\"additionalDirectories\":[7]}",
    ] {
        let id = c.req("session/load", params);
        let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
        assert!(frame.contains("\"error\""), "request must fail: {frame}");
    }

    let seen = std::fs::read_to_string(&c.fake_log).unwrap_or_default();
    assert!(
        !seen.lines().any(|line| line == "session/resume"),
        "invalid requests must not reach the host: {seen}"
    );

    let id = c.req(
        "session/load",
        "{\"sessionId\":\"msp-sess-old\",\"mcpServers\":[{\"name\":\"intellij\",\"command\":\"idea\",\"args\":[\"stdioMcpServer\"],\"env\":[]}]}",
    );
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(frame.contains("\"result\""), "load failed: {frame}");
    c.wait_log("session/resume", Duration::from_secs(15));
    c.finish();
}

#[test]
fn host_default_mode_is_reflected() {
    let mut c = Client::spawn("quiet", &[("FAKE_MODE", "allowAll")]);
    let _sid = c.new_session(2, "");
    c.wait_stderr("uses approval mode allowAll", Duration::from_secs(15));
    c.wait_stderr(
        "MUSE_APPROVAL_MODE=promptUnmatched",
        Duration::from_secs(15),
    );
    let log = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    let cfg = log
        .lines()
        .find(|l| l.contains("configOptions"))
        .expect("config in session/new")
        .to_string();
    assert!(
        cfg.contains("\"currentValue\":\"allowAll\""),
        "host allowAll is reported verbatim: {cfg}"
    );
    c.finish();
}

#[test]
fn prompting_host_default_does_not_warn() {
    let mut c = Client::spawn("quiet", &[("FAKE_MODE", "promptUnmatched")]);
    let _sid = c.new_session(2, "");
    let stderr = std::fs::read_to_string(&c.stderr_log).unwrap_or_default();
    assert!(
        !stderr.contains("uses approval mode allowAll"),
        "safe host default must not warn: {stderr}"
    );
    c.finish();
}

#[test]
fn v1_advertises_config_options_and_slash_commands() {
    let mut c = Client::spawn("quiet", &[]);
    let sid = c.new_session(1, "");
    let commands = c.wait_for("available_commands_update", Duration::from_secs(15));
    let log = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    let cfg = log
        .lines()
        .find(|l| l.contains("configOptions"))
        .expect("v1 config options in session/new");
    assert!(
        cfg.contains("\"id\":\"mode\"")
            && cfg.contains("\"id\":\"model\"")
            && cfg.contains("\"id\":\"reasoning_effort\"")
            && cfg.contains("\"id\":\"approval_mode\"")
            && cfg.contains("\"modes\":{\"currentModeId\":\"default\""),
        "v1 selectors use the legacy id field and mode fallback: {cfg}"
    );
    assert!(
        !cfg.contains("\"configId\":\"mode\""),
        "v1 must not leak the v2 configId field: {cfg}"
    );

    assert!(
        commands.contains("\"name\":\"plan\"")
            && commands.contains("\"input\":{\"hint\":\"what to plan\"}")
            && commands.contains(&format!("\"sessionId\":\"{sid}\"")),
        "Muse skill commands are advertised: {commands}"
    );

    let set_id = c.req(
        "session/set_config_option",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"configId\":\"reasoning_effort\",\"value\":\"high\"}}"
        ),
    );
    let set_done = c.wait_for(&format!("\"id\":{set_id}"), Duration::from_secs(15));
    assert!(
        set_done.contains("\"id\":\"mode\"")
            && set_done.contains("\"id\":\"reasoning_effort\"")
            && set_done.contains("\"currentValue\":\"high\"")
            && !set_done.contains("\"configId\":\"mode\""),
        "v1 setter response uses the v1 selector shape: {set_done}"
    );

    let mode_id = c.req(
        "session/set_mode",
        &format!("{{\"sessionId\":\"{sid}\",\"modeId\":\"denyUnmatched\"}}"),
    );
    let mode_done = c.wait_for(&format!("\"id\":{mode_id}"), Duration::from_secs(15));
    assert!(
        mode_done.contains("\"result\":{\"_meta\":{\"muse\":{\"mode\":\"denyUnmatched\"}}}"),
        "legacy v1 modeId uses the MSP spelling: {mode_done}"
    );
    c.wait_log("session/setApprovalMode", Duration::from_secs(15));
    c.finish();
}

#[test]
fn methods_outside_the_negotiated_schema_are_not_found() {
    // Custom methods must start with `_`, and each version serves only its
    // own schema's methods.
    let not_standard = [
        (
            "session/set_model",
            r#"{"sessionId":"SID","modelId":"fake-model"}"#,
        ),
        (
            "subagent/sendMessage",
            r#"{"sessionId":"SID","commandId":"c1","subagentId":"s1","message":"hi"}"#,
        ),
        ("shutdown", "null"),
        ("exit", "null"),
        // Muse has no provider-endpoint surface to map these onto (#316).
        ("providers/list", "{}"),
        (
            "providers/set",
            r#"{"providerId":"p","apiType":"openai","baseUrl":"https://example.invalid"}"#,
        ),
        ("providers/disable", r#"{"providerId":"p"}"#),
    ];
    let v1_only = [
        (
            "session/set_mode",
            r#"{"sessionId":"SID","modeId":"default"}"#,
        ),
        ("authenticate", r#"{"methodId":"muse-login"}"#),
        ("logout", "{}"),
    ];
    let v2_only = [
        ("auth/login", r#"{"methodId":"muse-login"}"#),
        ("auth/logout", "{}"),
    ];
    for ver in [1, 2] {
        let mut c = Client::spawn("quiet", &[]);
        let sid = c.new_session(ver, "");
        let other_version: &[(&str, &str)] = if ver == 1 { &v2_only } else { &v1_only };
        let mut methods: Vec<(&str, String)> = not_standard
            .iter()
            .chain(other_version)
            .map(|(method, params)| (*method, params.replace("SID", &sid)))
            .collect();
        if ver == 2 {
            // ACP v2 resumes with `session/resume`; it has no `session/load`.
            methods.push((
                "session/load",
                format!(r#"{{"sessionId":"{sid}","cwd":{}}}"#, temp_cwd_json()),
            ));
        }
        for (method, params) in methods {
            let id = c.req(method, &params);
            let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(10));
            assert!(
                frame.contains("\"code\":-32601"),
                "v{ver} {method} must be method-not-found: {frame}"
            );
        }
        // Still serving.
        let id = c.req("session/list", "{}");
        let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(10));
        assert!(frame.contains("\"result\""), "v{ver}: {frame}");
        let frames = std::fs::read_to_string(format!("{}.frames", c.fake_log)).unwrap_or_default();
        assert!(
            !frames.contains("session/setModel"),
            "v{ver}: a refused method reached Muse: {frames}"
        );
        c.finish();
    }
}

#[test]
fn legacy_set_mode_adopts_the_folded_host_mode() {
    // A host that downgrades the requested mode must not desync the legacy
    // v1 mode state: the reply follows the folded effectiveMode, mirroring
    // session/set_config_option.
    let mut c = Client::spawn("quiet", &[("FAKE_FOLDED_MODE", "promptUnmatched")]);
    let sid = c.new_session(1, "");
    let mode_id = c.req(
        "session/set_mode",
        &format!("{{\"sessionId\":\"{sid}\",\"modeId\":\"allowAll\"}}"),
    );
    let mode_done = c.wait_for(&format!("\"id\":{mode_id}"), Duration::from_secs(15));
    assert!(
        mode_done.contains("\"result\":{\"_meta\":{\"muse\":{\"mode\":\"promptUnmatched\"}}}"),
        "legacy set_mode must report the folded host mode, not the request: {mode_done}"
    );
    c.finish();
}

/// Params of every MSP request the adapter sent for `method`, oldest first.
fn host_requests(c: &Client, method: &str) -> Vec<serde_json::Value> {
    std::fs::read_to_string(format!("{}.frames", c.fake_log))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|frame| frame["method"] == method)
        .map(|frame| frame["params"].clone())
        .collect()
}

/// Initialize ACP `ver` and open a session whose `mcpServers` is the given
/// JSON. Returns the initialize and session/new result frames.
fn open_with_mcp(c: &mut Client, ver: u64, servers: &str) -> (String, String) {
    let init = c.req("initialize", &initialize_params(ver, ""));
    let init_frame = c.wait_for(&format!("\"id\":{init}"), Duration::from_secs(15));
    assert!(
        init_frame.contains("\"result\""),
        "init failed: {init_frame}"
    );
    c.notify("initialized", "{}");
    let id = c.req(
        "session/new",
        &format!("{{\"cwd\":{},\"mcpServers\":{servers}}}", temp_cwd_json()),
    );
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(frame.contains("\"result\""), "session/new failed: {frame}");
    (init_frame, frame)
}

/// Check an emitted `config.mcpServers` against the vendored schema's
/// closed `SessionMcpServerConfig` union: each value matches exactly one arm
/// by its `transport` const, carries the arm's required members, and names
/// no member the arm does not declare.
fn assert_mcp_servers_match_schema(servers: &serde_json::Value) {
    let schema: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(format!(
            "{}/tests/protocol/stable/msp.schema.json",
            env!("CARGO_MANIFEST_DIR")
        ))
        .expect("vendored schema bundle"),
    )
    .expect("schema JSON");
    let arms = schema["$defs"]["SessionMcpServerConfig"]["oneOf"]
        .as_array()
        .expect("SessionMcpServerConfig arms");
    let servers = servers.as_object().expect("mcpServers object");
    assert!(!servers.is_empty());
    for (name, server) in servers {
        assert!(!name.is_empty(), "server names must be non-empty");
        let arm = arms
            .iter()
            .find(|arm| arm["properties"]["transport"]["const"] == server["transport"])
            .unwrap_or_else(|| panic!("no schema arm for {name}: {server}"));
        for required in arm["required"].as_array().expect("required") {
            let key = required.as_str().unwrap();
            assert!(server.get(key).is_some(), "{name} lacks {key}: {server}");
        }
        for key in server.as_object().expect("server object").keys() {
            assert!(
                arm["properties"].get(key).is_some(),
                "{name} has undeclared member {key}: {server}"
            );
        }
        assert_eq!(server["mode"], "optional", "{name}: {server}");
    }
}

#[test]
fn v1_jetbrains_stdio_mcp_server_is_forwarded_to_the_session() {
    let mut c = Client::spawn("quiet", &[]);
    let (init, frame) = open_with_mcp(
        &mut c,
        1,
        r#"[{"name":"intellij","command":"idea","args":["stdioMcpServer"],"env":[{"name":"IJ_MCP_SERVER_PORT","value":"SECRET-64342"}]}]"#,
    );
    assert!(
        init.contains("\"mcpCapabilities\":{\"http\":true,\"sse\":false}"),
        "a granted host must advertise HTTP MCP: {init}"
    );
    assert!(
        frame.contains("\"configOptions\"")
            && frame.contains("\"id\":\"mode\"")
            && frame.contains("\"id\":\"model\"")
            && frame.contains("\"id\":\"reasoning_effort\""),
        "JetBrains-style session must return v1 selectors: {frame}"
    );
    let initialize = host_requests(&c, "initialize");
    assert!(
        initialize[0]["capabilities"]["requestedCapabilities"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!("sessionMcp")),
        "the adapter must request sessionMcp: {initialize:?}"
    );
    let start = &host_requests(&c, "session/start")[0];
    assert_eq!(
        start["config"],
        serde_json::json!({"mcpServers": {"intellij": {
            "transport": "stdio",
            "command": "idea",
            "args": ["stdioMcpServer"],
            "env": {"IJ_MCP_SERVER_PORT": "SECRET-64342"},
            "mode": "optional"
        }}})
    );
    assert_mcp_servers_match_schema(&start["config"]["mcpServers"]);
    c.wait_stderr(
        "forwarding 1 client MCP server(s) to Muse: \"intellij\"",
        Duration::from_secs(15),
    );
    let stderr_log = c.stderr_log.clone();
    c.finish();
    let stderr = std::fs::read_to_string(stderr_log).unwrap();
    assert!(
        stderr.contains("client MCP servers: forwarded to Muse (sessionMcp granted)"),
        "{stderr}"
    );
    assert!(
        !stderr.contains("SECRET"),
        "env values must not be logged: {stderr}"
    );
}

#[test]
fn v2_http_mcp_server_is_forwarded_and_unsupported_entries_are_dropped() {
    let mut c = Client::spawn("quiet", &[]);
    let (init, _) = open_with_mcp(
        &mut c,
        2,
        concat!(
            r#"[{"type":"http","name":"docs","url":"https://SECRET.example/mcp","headers":[{"name":"Authorization","value":"Bearer SECRET-TOKEN"}]},"#,
            r#"{"type":"sse","name":"legacy","url":"https://SECRET.example/sse"},"#,
            r#"{"type":"stdio","name":"files","command":"/usr/bin/files-mcp"}]"#,
        ),
    );
    assert!(
        init.contains("\"mcp\":{\"stdio\":{},\"http\":{}}"),
        "a granted host must advertise stdio and HTTP MCP in v2: {init}"
    );
    let start = &host_requests(&c, "session/start")[0];
    assert_eq!(
        start["config"]["mcpServers"],
        serde_json::json!({
            "docs": {
                "transport": "streamableHttp",
                "url": "https://SECRET.example/mcp",
                "headers": {"Authorization": "Bearer SECRET-TOKEN"},
                "mode": "optional"
            },
            "files": {
                "transport": "stdio",
                "command": "/usr/bin/files-mcp",
                "mode": "optional"
            }
        })
    );
    assert_mcp_servers_match_schema(&start["config"]["mcpServers"]);
    // ACP v2 has no SSE transport, so the SDK reads one as a custom type.
    c.wait_stderr(
        "MCP server \"legacy\" dropped: unsupported transport \"sse\"",
        Duration::from_secs(15),
    );
    c.wait_stderr(
        "forwarding 2 client MCP server(s) to Muse: \"docs\", \"files\"",
        Duration::from_secs(15),
    );
    // A stdio entry without its command does not fit the schema, so the SDK
    // refuses the whole request before the adapter sees it.
    let id = c.req(
        "session/new",
        &format!(
            r#"{{"cwd":{},"mcpServers":[{{"type":"stdio","name":"broken"}}]}}"#,
            temp_cwd_json()
        ),
    );
    let refused = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(refused.contains("\"code\":-32602"), "{refused}");
    let stderr_log = c.stderr_log.clone();
    c.finish();
    let stderr = std::fs::read_to_string(stderr_log).unwrap();
    assert!(
        !stderr.contains("SECRET") && !stderr.contains("files-mcp"),
        "URLs, headers and commands must not be logged: {stderr}"
    );
}

#[test]
fn a_host_without_the_session_mcp_grant_receives_no_client_mcp_servers() {
    for ver in [1, 2] {
        let mut c = Client::spawn("quiet", &[("FAKE_NO_SESSION_MCP", "1")]);
        // ACP v1 leaves a stdio server's `type` out; v2 names it.
        let servers = if ver == 1 {
            r#"[{"name":"intellij","command":"idea","args":[],"env":[]}]"#
        } else {
            r#"[{"type":"stdio","name":"intellij","command":"idea","args":[],"env":[]}]"#
        };
        let (init, _) = open_with_mcp(&mut c, ver, servers);
        if ver == 1 {
            assert!(
                init.contains("\"mcpCapabilities\":{\"http\":false,\"sse\":false}"),
                "{init}"
            );
        } else {
            assert!(!init.contains("\"mcp\":"), "{init}");
        }
        c.wait_stderr(
            "ignoring client-provided MCP servers: this Muse host did not grant sessionMcp",
            Duration::from_secs(15),
        );
        let start = &host_requests(&c, "session/start")[0];
        assert!(start.get("config").is_none(), "v{ver}: {start}");
        c.finish();
    }
}

#[test]
fn load_resends_client_mcp_servers_and_survives_a_configuration_conflict() {
    let mut c = Client::spawn("load", &[("FAKE_MCP_CONFLICT", "1")]);
    c.initialize(1, "");
    let load = |c: &mut Client| {
        let id = c.req(
            "session/load",
            r#"{"sessionId":"msp-sess-old","mcpServers":[{"name":"intellij","command":"idea","args":[],"env":[]}],"_meta":{"muse":{"permissionProfile":"team-safe","modelId":"model-explicit"}}}"#,
        );
        let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
        assert!(frame.contains("\"result\""), "load failed: {frame}");
    };
    let config = serde_json::json!({"mcpServers": {"intellij": {
        "transport": "stdio", "command": "idea", "mode": "optional"
    }}});
    // The attach resumes; a load also reads a history snapshot from the
    // already-loaded session, which needs no configuration.
    let attaches = |c: &Client| {
        host_requests(c, "session/resume")
            .into_iter()
            .filter(|params| params["history"] == "inline")
            .collect::<Vec<_>>()
    };

    // The host already runs this session with another MCP set: the adapter
    // attaches to it instead of failing the editor's load.
    load(&mut c);
    c.wait_stderr(
        "session msp-sess-old is already loaded with a different MCP server set",
        Duration::from_secs(15),
    );
    let resumes = attaches(&c);
    assert_eq!(resumes.len(), 2, "{resumes:?}");
    assert_eq!(resumes[0]["config"], config);
    assert_eq!(resumes[0]["permissionProfile"], "team-safe");
    assert_eq!(resumes[0]["modelId"], "model-explicit");
    assert!(resumes[1].get("config").is_none(), "{:?}", resumes[1]);
    assert_eq!(resumes[1]["permissionProfile"], "team-safe");
    assert_eq!(resumes[1]["modelId"], "model-explicit");
    assert_ne!(resumes[0]["commandId"], resumes[1]["commandId"]);

    // Without a conflict the configuration is sent once and accepted.
    load(&mut c);
    let resumes = attaches(&c);
    assert_eq!(resumes.len(), 3, "{resumes:?}");
    assert_eq!(resumes[2]["config"], config);
    c.finish();
}

#[test]
fn resume_permission_profile_is_request_scoped_and_typed() {
    for (ver, method) in [(1, "session/load"), (2, "session/resume")] {
        let mut c = Client::spawn("quiet", &[]);
        let sid = c.new_session(ver, "");

        let id = c.req(
            method,
            &format!(
                "{{\"sessionId\":\"{sid}\",\"_meta\":{{\"muse\":{{\"permissionProfile\":\"team-safe\"}}}}}}"
            ),
        );
        let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
        assert!(
            frame.contains("\"result\""),
            "{method} with a profile failed: {frame}"
        );
        let requests = host_requests(&c, "session/resume");
        let selected = requests
            .iter()
            .find(|params| params["permissionProfile"] == "team-safe")
            .unwrap_or_else(|| panic!("{method} must forward the profile: {requests:?}"));
        assert_eq!(selected["history"], "inline", "{selected}");

        // Omission preserves the retained-authority behavior.
        let id = c.req(method, &format!("{{\"sessionId\":\"{sid}\"}}"));
        let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
        assert!(frame.contains("\"result\""), "{method} failed: {frame}");
        let plain = host_requests(&c, "session/resume")
            .into_iter()
            .rev()
            .find(|params| params["history"] == "inline")
            .expect("plain resume request");
        assert!(
            plain.get("permissionProfile").is_none(),
            "omitted profile must stay omitted: {plain}"
        );

        // Malformed metadata fails before the host call.
        let before = host_requests(&c, "session/resume").len();
        for profile in ["null", "7", "\"\""] {
            let id = c.req(
                method,
                &format!(
                    "{{\"sessionId\":\"{sid}\",\"_meta\":{{\"muse\":{{\"permissionProfile\":{profile}}}}}}}"
                ),
            );
            let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
            assert!(
                frame.contains("\"code\":-32602") && frame.contains("_meta.muse.permissionProfile"),
                "{method} malformed profile {profile}: {frame}"
            );
        }
        assert_eq!(
            host_requests(&c, "session/resume").len(),
            before,
            "{method} malformed profiles must not reach the host"
        );

        // Admission failures keep the host's typed data.
        for (profile, reason) in [
            (":missing", "permission_profile_unknown"),
            (":unavailable", "permission_profile_unavailable"),
            (":ephemeral", "permission_profile_ephemeral_fixed"),
        ] {
            let id = c.req(
                method,
                &format!(
                    "{{\"sessionId\":\"{sid}\",\"_meta\":{{\"muse\":{{\"permissionProfile\":\"{profile}\"}}}}}}"
                ),
            );
            let frame = c.wait_for_all(
                &[&format!("\"id\":{id}"), "\"code\":-32030"],
                Duration::from_secs(15),
            );
            assert!(
                frame.contains("\"kind\":\"commandRejected\"")
                    && frame.contains(reason)
                    && frame.contains(profile),
                "{method} {profile} keeps the typed refusal: {frame}"
            );
        }
        c.finish();
    }
}

#[test]
fn resume_model_override_is_request_scoped_and_typed() {
    for (ver, method) in [(1, "session/load"), (2, "session/resume")] {
        let mut c = Client::spawn("quiet", &[]);
        let sid = c.new_session(ver, "");
        let id = c.req(
            method,
            &format!(
                "{{\"sessionId\":\"{sid}\",\"_meta\":{{\"muse\":{{\"modelId\":\"model-explicit\"}}}}}}"
            ),
        );
        let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
        assert!(frame.contains("\"result\""), "{method} failed: {frame}");
        let selected = host_requests(&c, "session/resume")
            .into_iter()
            .find(|params| params["modelId"] == "model-explicit")
            .unwrap_or_else(|| panic!("{method} must forward the model override"));
        assert_eq!(selected["history"], "inline", "{selected}");

        let id = c.req(method, &format!("{{\"sessionId\":\"{sid}\"}}"));
        let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
        assert!(frame.contains("\"result\""), "{method} failed: {frame}");
        let plain = host_requests(&c, "session/resume")
            .into_iter()
            .rev()
            .find(|params| params["history"] == "inline")
            .expect("plain resume request");
        assert!(plain.get("modelId").is_none(), "{plain}");

        let before = host_requests(&c, "session/resume").len();
        for model in ["null", "7", "\"\"", "\"   \""] {
            let id = c.req(
                method,
                &format!(
                    "{{\"sessionId\":\"{sid}\",\"_meta\":{{\"muse\":{{\"modelId\":{model}}}}}}}"
                ),
            );
            let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
            assert!(
                frame.contains("\"code\":-32602") && frame.contains("_meta.muse.modelId"),
                "{method} malformed model {model}: {frame}"
            );
        }
        assert_eq!(
            host_requests(&c, "session/resume").len(),
            before,
            "{method} malformed models must not reach the host"
        );
        c.finish();
    }
}

#[test]
fn session_fork_never_carries_a_permission_profile() {
    let mut c = Client::spawn("quiet", &[]);
    let sid = c.new_session(2, "");
    let id = c.req(
        "session/fork",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"_meta\":{{\"muse\":{{\"permissionProfile\":\"team-safe\"}}}}}}"
        ),
    );
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(frame.contains("\"result\""), "fork failed: {frame}");
    let fork = &host_requests(&c, "session/fork")[0];
    assert!(
        fork.get("permissionProfile").is_none(),
        "fork must never carry the resume profile: {fork}"
    );
    c.finish();
}

#[test]
fn fork_keeps_client_mcp_servers_for_the_next_load_only() {
    let mut c = Client::spawn("quiet", &[]);
    let servers = r#"[{"name":"intellij","command":"idea","args":[],"env":[]}]"#;
    let (_, frame) = open_with_mcp(&mut c, 1, servers);
    let sid = extract_str(&frame, "sessionId").expect("sessionId");
    let id = c.req(
        "session/fork",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"cwd\":{},\"mcpServers\":{servers}}}",
            temp_cwd_json()
        ),
    );
    let forked = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(forked.contains("\"result\""), "fork failed: {forked}");
    c.wait_stderr(
        "not applying 1 client MCP server(s) to the forked session until Muse loads it again",
        Duration::from_secs(15),
    );
    let fork = &host_requests(&c, "session/fork")[0];
    assert!(fork.get("config").is_none(), "{fork}");
    c.finish();
}

#[test]
fn a_restarted_host_reloads_the_client_mcp_servers() {
    let marker = std::env::temp_dir().join(format!(
        "muse-acp-mcp-restart-{}-{}.marker",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let marker_str = marker.to_str().unwrap().to_string();
    let mut c = Client::spawn("host_exit", &[("FAKE_RESTART_MARKER", marker_str.as_str())]);
    let (_, frame) = open_with_mcp(
        &mut c,
        1,
        r#"[{"name":"intellij","command":"idea","args":[],"env":[]}]"#,
    );
    let sid = extract_str(&frame, "sessionId").expect("sessionId");
    let p1 = c.prompt(&sid, "before crash");
    c.wait_for(&format!("\"id\":{p1}"), Duration::from_secs(15));
    c.wait_stderr(
        "host-restarted attempt=1 sessions=1 failures=0",
        Duration::from_secs(10),
    );
    let started = &host_requests(&c, "session/start")[0];
    let resumes = host_requests(&c, "session/resume");
    assert_eq!(resumes.len(), 1, "{resumes:?}");
    assert_eq!(
        resumes[0]["config"], started["config"],
        "the replacement host must load the same client MCP servers"
    );
    assert!(resumes[0]["config"]["mcpServers"]["intellij"].is_object());
    c.finish();
    let _ = std::fs::remove_file(&marker);
}

#[test]
fn model_catalog_refreshes_after_initial_partial_snapshot() {
    for ver in [1, 2] {
        for method in [
            "session/new",
            "session/load",
            "session/resume",
            "session/set_config_option",
        ] {
            if ver == 2 && method == "session/load" {
                // ACP v2 has no `session/load`.
                continue;
            }
            let mut c = Client::spawn("catalog_grows", &[]);
            let sid = c.new_session(ver, "");
            let initial = c
                .frames
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .join("\n");
            assert!(initial.contains("\"value\":\"fake-model\""));
            assert!(!initial.contains("second-model"));
            let params = if method == "session/new" {
                format!("{{\"cwd\":{},\"mcpServers\":[]}}", temp_cwd_json())
            } else if method == "session/set_config_option" {
                format!(
                    "{{\"sessionId\":\"{sid}\",\"configId\":\"reasoning_effort\",\"value\":\"high\"}}"
                )
            } else {
                format!("{{\"sessionId\":\"{sid}\"}}")
            };
            let id = c.req(method, &params);
            let refreshed = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
            assert!(
                refreshed.contains("\"value\":\"second-model\""),
                "v{ver} {method} kept the initial partial catalog: {refreshed}"
            );
            c.finish();
        }
    }
}

#[test]
fn model_catalog_retains_success_on_failure_but_accepts_empty_snapshot() {
    for ver in [1, 2] {
        let mut c = Client::spawn("catalog_refresh_failure", &[]);
        let sid = c.new_session(ver, "");
        for (step, expect_model) in [(2, true), (3, true), (4, false), (5, true)] {
            let id = c.req(
                "session/set_config_option",
                &format!(
                    "{{\"sessionId\":\"{sid}\",\"configId\":\"reasoning_effort\",\"value\":\"high\"}}"
                ),
            );
            let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
            assert!(
                frame.contains("\"result\""),
                "config change failed: {frame}"
            );
            assert_eq!(
                frame.contains("\"value\":\"fake-model\""),
                expect_model,
                "v{ver} catalog refresh {step}: {frame}"
            );
        }
        let log = std::fs::read_to_string(&c.stderr_log).expect("adapter log");
        assert!(log.contains("model/list returned no models array"));
        assert!(log.contains("model/list failed: catalog unavailable"));
        assert!(log.contains("source=unresolvedCatalog: 0 selectable models"));
        c.finish();
    }
}

#[test]
fn set_config_option_returns_full_state() {
    let mut c = Client::spawn("quiet", &[]);
    let sid = c.new_session(2, "");
    let id = c.req(
        "session/set_config_option",
        &format!("{{\"sessionId\":\"{sid}\",\"configId\":\"mode\",\"value\":\"onRequest\"}}"),
    );
    let done = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(done.contains("\"configOptions\""), "full state: {done}");
    assert!(
        done.contains("\"currentValue\":\"onRequest\""),
        "updated value reflected: {done}"
    );
    c.finish();
}

/// The `skill` input parts the fake host received.
fn submitted_skill_parts(c: &Client) -> Vec<serde_json::Value> {
    host_requests(c, "turn/start")
        .iter()
        .flat_map(|params| params["input"].as_array().cloned().unwrap_or_default())
        .filter(|part| part["type"] == "skill")
        .collect()
}

#[test]
fn skill_parts_name_the_picked_copy_on_muse_1_4_11() {
    for (version, duplicate, expected) in [
        ("1.4.11-R6667.1", false, Some("bundled")),
        // Two copies of one selector: the editor's command cannot say which.
        ("1.4.11-R6667.1", true, None),
        // Older hosts take no source.
        ("1.4.10-R6427.1", false, None),
    ] {
        let mut env = vec![("FAKE_SERVER_VERSION", version)];
        if duplicate {
            env.push(("FAKE_DUPLICATE_SKILL", "1"));
        }
        let mut c = Client::spawn("quiet", &env);
        let sid = c.new_session(2, "");
        let pid = c.prompt(&sid, "/plan add dropdowns");
        c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
        c.wait_input("\"selector\": \"plan\"", Duration::from_secs(15));
        let parts = submitted_skill_parts(&c);
        assert_eq!(parts.len(), 1, "{parts:?}");
        assert_eq!(
            parts[0]["source"].as_str(),
            expected,
            "{version} duplicate={duplicate}: {parts:?}"
        );
        c.finish();
    }
}

#[test]
fn slash_command_aliases_use_native_msp_skill_parts() {
    let mut c = Client::spawn("quiet", &[]);
    let sid = c.new_session(2, "");
    let _pid = c.prompt(&sid, "/plan add dropdowns");
    c.wait_input(
        "\"type\": \"skill\", \"selector\": \"plan\", \"arguments\": \"add dropdowns\"",
        Duration::from_secs(15),
    );

    // The fake host can record its input before the ACP reader receives the echo.
    c.wait_for("\"text\":\"/plan add dropdowns\"", Duration::from_secs(15));

    let log = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    assert!(
        log.contains("\"text\":\"/plan add dropdowns\""),
        "the ACP transcript preserves the command the user selected: {log}"
    );
    let input = std::fs::read_to_string(format!("{}.input", c.fake_log)).expect("fake input");
    assert!(
        !input.contains("/skill plan"),
        "the adapter must not rewrite a slash command into prompt text: {input}"
    );
    c.finish();
}

#[test]
fn skill_catalog_refreshes_after_host_notification() {
    let mut c = Client::spawn("skills_changed", &[]);
    let sid = c.new_session(2, "");
    let initial = c.wait_for("available_commands_update", Duration::from_secs(15));
    assert!(
        initial.contains("\"name\":\"plan\""),
        "initial catalog: {initial}"
    );
    assert!(
        !initial.contains("\"name\":\"review\""),
        "initial catalog is stale: {initial}"
    );

    let refreshed = c.wait_for("\"name\":\"review\"", Duration::from_secs(15));
    assert!(
        refreshed.contains(&format!("\"sessionId\":\"{sid}\""))
            && !refreshed.contains("\"name\":\"plan\""),
        "skill/changed must replace the catalog: {refreshed}"
    );
    let input = std::fs::read_to_string(format!("{}.input", c.fake_log)).expect("host input log");
    assert_eq!(
        input.matches("\"sessionId\": \"msp-sess-1\"").count(),
        2,
        "session-scoped skill/list is reissued after skill/changed: {input}"
    );
    c.finish();
}

/// Muse 1.4.8 `SkillCatalogEntry.title` is the skill's declared name. The
/// command catalog carries it as `_meta.muse.title`, falling back to
/// `displayName` when the skill declares none; the description stays the
/// palette summary unless the host sent an empty one.
#[test]
fn skill_commands_carry_the_declared_title() {
    for ver in [1, 2] {
        let mut c = Client::spawn("skill_titles", &[]);
        c.new_session(ver, "");
        let frame = c.wait_for("available_commands_update", Duration::from_secs(15));
        let parsed: serde_json::Value = serde_json::from_str(&frame).expect("catalog frame");
        let commands = parsed["params"]["update"]["availableCommands"]
            .as_array()
            .expect("availableCommands");
        let command = |name: &str| {
            commands
                .iter()
                .find(|command| command["name"] == name)
                .unwrap_or_else(|| panic!("/{name} in {frame}"))
        };
        let plan = command("plan");
        assert_eq!(plan["_meta"]["muse"]["title"], "Grounded Planner", "{plan}");
        assert_eq!(plan["description"], "Create a grounded plan", "{plan}");
        let tidy = command("tidy");
        assert_eq!(
            tidy["_meta"]["muse"]["title"], "Tidy",
            "a row without a title falls back to displayName: {tidy}"
        );
        assert_eq!(tidy["description"], "Tidy imports", "{tidy}");
        let lint = command("lint");
        assert_eq!(lint["_meta"]["muse"]["title"], "Style Checker", "{lint}");
        assert_eq!(
            lint["description"], "Style Checker",
            "an empty summary falls back to the skill's name: {lint}"
        );
        // Adapter-local commands are not skills and carry no title.
        assert!(command("compact").get("_meta").is_none(), "{frame}");
        c.finish();
    }
}

fn wait_log_count(c: &Client, method: &str, count: usize) {
    let start = std::time::Instant::now();
    loop {
        if let Ok(text) = std::fs::read_to_string(&c.fake_log)
            && text.lines().filter(|line| *line == method).count() >= count
        {
            return;
        }
        if start.elapsed() > Duration::from_secs(15) {
            panic!("fake host never logged {count} {method:?} calls");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn skill_activation_maps_to_the_host_and_refreshes_the_catalog() {
    let mut c = Client::spawn("skill_control", &[]);
    let sid = c.new_session(2, "");
    // The session-scoped catalog read already happened once.
    c.wait_log("skill/list", Duration::from_secs(15));
    let pid = c.prompt(&sid, "/skill-activation plan off");
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert_eq!(
        frame.matches("\"result\":{\"messageId\":").count(),
        1,
        "{frame}"
    );
    c.wait_input("\"selector\": \"plan\"", Duration::from_secs(15));
    let input = std::fs::read_to_string(format!("{}.input", c.fake_log)).unwrap();
    assert!(
        input.contains("\"activation\": \"off\"") && input.contains("\"scope\": \"user\""),
        "the write carries state and default scope: {input}"
    );
    // The host's skill/changed refreshes the catalog through the existing
    // path; the adapter never keeps its own activation cache.
    wait_log_count(&c, "skill/list", 2);
    let calls = std::fs::read_to_string(&c.fake_log).unwrap();
    assert!(
        calls.lines().filter(|line| *line == "skill/list").count() >= 2,
        "skill/changed re-reads the catalog: {calls}"
    );

    // Explicit scopes pass through; the wire vocabulary is closed.
    let pid = c.prompt(&sid, "/skill-activation plan on project");
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert_eq!(
        frame.matches("\"result\":{\"messageId\":").count(),
        1,
        "{frame}"
    );
    c.wait_input("\"scope\": \"project\"", Duration::from_secs(15));

    // Usage errors never reach the host.
    for text in [
        "/skill-activation",
        "/skill-activation plan",
        "/skill-activation plan always",
        "/skill-activation plan on everywhere",
    ] {
        let pid = c.prompt(&sid, text);
        let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
        assert!(
            frame.contains("\"code\":-32602") && frame.contains("usage: /skill-activation"),
            "{text} must fail closed: {frame}"
        );
    }
    let input = std::fs::read_to_string(format!("{}.input", c.fake_log)).unwrap();
    assert_eq!(
        input
            .lines()
            .filter(|line| line.contains("\"activation\""))
            .count(),
        2,
        "only the two valid writes reach the host: {input}"
    );
    // The host's typed rejection is forwarded untouched.
    let pid = c.prompt(&sid, "/skill-activation missing on");
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"code\":-32032") && frame.contains("\"kind\":\"skillNotFound\""),
        "typed host error: {frame}"
    );
    c.finish();
}

#[test]
fn skill_import_renders_the_host_receipt() {
    let mut c = Client::spawn("skill_control", &[]);
    let sid = c.new_session(2, "");
    let pid = c.prompt(&sid, "/skill-import claude dry-run");
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert_eq!(
        frame.matches("\"result\":{\"messageId\":").count(),
        1,
        "{frame}"
    );
    let receipt = c.wait_for("Skill import dry run", Duration::from_secs(15));
    assert!(
        receipt.contains("2 installed, 1 quarantined, 1 skipped, 1 failed"),
        "counts in the receipt: {receipt}"
    );
    assert!(
        receipt.contains("installed: imported-a, imported-b")
            && receipt.contains("quarantined: imported-c (unsafe-tools)")
            && receipt.contains("failed: (unnamed) (unreadable manifest)"),
        "id lists in the receipt: {receipt}"
    );
    let idle = c.wait_for("\"idle\"", Duration::from_secs(15));
    assert!(idle.contains("end_turn"), "the command settles: {idle}");
    c.wait_input("\"dryRun\": true", Duration::from_secs(15));

    // A real import carries force and refreshes through skill/changed.
    let pid = c.prompt(&sid, "/skill-import codex force");
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert_eq!(
        frame.matches("\"result\":{\"messageId\":").count(),
        1,
        "{frame}"
    );
    c.wait_input("\"force\": true", Duration::from_secs(15));
    wait_log_count(&c, "skill/list", 2);

    for text in [
        "/skill-import",
        "/skill-import vscode",
        "/skill-import claude now",
    ] {
        let pid = c.prompt(&sid, text);
        let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
        assert!(
            frame.contains("\"code\":-32602") && frame.contains("usage: /skill-import"),
            "{text} must fail closed: {frame}"
        );
    }
    let input = std::fs::read_to_string(format!("{}.input", c.fake_log)).unwrap();
    assert_eq!(
        input
            .lines()
            .filter(|line| {
                line.contains("\"source\": \"claude\"") || line.contains("\"source\": \"codex\"")
            })
            .count(),
        2,
        "only the two valid imports reach the host: {input}"
    );
    c.finish();
}

/// The turn commands and drive requests the fake host saw, in order.
fn drive_calls(c: &Client) -> Vec<String> {
    std::fs::read_to_string(&c.fake_log)
        .unwrap_or_default()
        .lines()
        .filter(|m| matches!(*m, "turn/start" | "turn/steer" | "session/requestDrive"))
        .map(str::to_string)
        .collect()
}

/// The params of every turn command the fake host saw, refused ones
/// included, in order.
fn turn_inputs(c: &Client) -> Vec<serde_json::Value> {
    std::fs::read_to_string(format!("{}.input", c.fake_log))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|params| params.get("input").is_some())
        .collect()
}

#[test]
fn prompt_takes_back_a_drive_another_client_took() {
    let mut c = Client::spawn("drive_taken", &[]);
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "hi");
    let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(done.contains("\"stopReason\""), "the prompt runs: {done}");
    assert_eq!(
        drive_calls(&c),
        ["turn/start", "session/requestDrive", "turn/start"]
    );
    let inputs = turn_inputs(&c);
    assert_eq!(inputs.len(), 2, "{inputs:?}");
    assert_eq!(
        inputs[0]["commandId"], inputs[1]["commandId"],
        "the turn is resent under its own command id"
    );
    c.finish();
}

#[test]
fn prompt_keeps_the_refusal_when_the_drive_is_not_granted() {
    let mut c = Client::spawn("drive_busy", &[]);
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "hi");
    let error = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        error.contains(
            "already in use: Muse client `tbh_tui` is driving this session and did not hand it over"
        ),
        "the host refusal names the client that kept the drive: {error}"
    );
    assert_eq!(drive_calls(&c), ["turn/start", "session/requestDrive"]);
    c.finish();
}

#[test]
fn steering_sent_as_a_notification_still_reaches_the_turn() {
    // Extension methods run whether or not the client asks for an answer.
    let mut c = Client::spawn("quiet", &[]);
    let sid = c.new_session(2, "");
    let prompt_id = c.prompt(&sid, "start");
    c.wait_for(&format!("\"id\":{prompt_id}"), Duration::from_secs(15));
    c.notify(
        "_session/steering",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"prompt\":[{{\"type\":\"text\",\"text\":\"also check the logs\"}}]}}"
        ),
    );
    c.wait_input("also check the logs", Duration::from_secs(15));
    let steers: Vec<_> = turn_inputs(&c)
        .into_iter()
        .filter(|params| params.get("expectedTurnId").is_some())
        .collect();
    assert_eq!(steers.len(), 1, "{steers:?}");
    assert_eq!(steers[0]["expectedTurnId"], "turn-1");
    c.finish();
}

#[test]
fn steering_takes_back_a_drive_lost_mid_turn() {
    // Muse's app takes the session while our turn runs; the steer is refused
    // until the drive comes back, then lands in the same turn.
    let mut c = Client::spawn("quiet", &[("FAKE_DRIVE_LOST_AFTER_TURN", "1")]);
    let sid = c.new_session(2, "");
    let prompt_id = c.prompt(&sid, "start");
    c.wait_for(&format!("\"id\":{prompt_id}"), Duration::from_secs(15));
    c.wait_stderr(
        "reason=\"requested\" holder=tbh_tui you_drive=false",
        Duration::from_secs(15),
    );

    let steer_id = c.req(
        "_session/steering",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"prompt\":[{{\"type\":\"text\",\"text\":\"also check the logs\"}}]}}"
        ),
    );
    let response = c.wait_for(&format!("\"id\":{steer_id}"), Duration::from_secs(15));
    assert!(response.contains("\"outcome\":\"injected\""), "{response}");
    assert_eq!(
        drive_calls(&c),
        [
            "turn/start",
            "turn/steer",
            "session/requestDrive",
            "turn/steer"
        ]
    );
    let steers: Vec<_> = turn_inputs(&c)
        .into_iter()
        .filter(|params| params.get("expectedTurnId").is_some())
        .collect();
    assert_eq!(steers.len(), 2, "{steers:?}");
    assert_eq!(steers[0], steers[1], "the steer is resent unchanged");
    assert_eq!(steers[1]["expectedTurnId"], "turn-1");
    c.wait_stderr(
        "reason=\"requested\" holder=muse_acp you_drive=true",
        Duration::from_secs(15),
    );
    // Drive moves are diagnostics only; the editor never hears of them.
    let frames = c.frames.lock().unwrap_or_else(|p| p.into_inner()).clone();
    assert!(
        !frames
            .iter()
            .any(|frame| frame.contains("driveChanged") || frame.contains("tbh_tui")),
        "a drive move reached the editor: {frames:?}"
    );
    c.finish();
}

#[test]
fn prompt_keeps_the_refusal_when_the_host_cannot_hand_over_the_drive() {
    let mut c = Client::spawn("drive_taken", &[("FAKE_REQUEST_DRIVE_ERROR", "1")]);
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "hi");
    let error = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        error.contains("is already in use") && !error.contains("is driving this session"),
        "the host's own refusal, unchanged: {error}"
    );
    assert_eq!(drive_calls(&c), ["turn/start", "session/requestDrive"]);
    c.wait_stderr("session/requestDrive for", Duration::from_secs(15));
    c.finish();
}

#[test]
fn idle_steering_takes_back_the_drive() {
    let mut c = Client::spawn("drive_taken", &[]);
    let sid = c.new_session(2, "");
    let steer_id = c.req(
        "_session/steering",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"prompt\":[{{\"type\":\"text\",\"text\":\"start here\"}}]}}"
        ),
    );
    let response = c.wait_for(&format!("\"id\":{steer_id}"), Duration::from_secs(15));
    assert!(
        response.contains("\"outcome\":\"startedNewTurn\""),
        "{response}"
    );
    assert_eq!(
        drive_calls(&c),
        ["turn/start", "session/requestDrive", "turn/start"]
    );
    let inputs = turn_inputs(&c);
    assert_eq!(inputs.len(), 2, "{inputs:?}");
    assert_eq!(inputs[0], inputs[1], "the start is resent unchanged");
    assert_eq!(inputs[1]["ifBusy"], "steer");
    c.finish();
}

#[test]
fn unknown_native_skill_preserves_typed_host_error() {
    let mut c = Client::spawn("skill_not_found", &[]);
    let sid = c.new_session(2, "");
    let pid = c.prompt(&sid, "/stale use this");
    let error = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        error.contains("\"code\":-32032"),
        "typed skill error: {error}"
    );
    assert!(
        error.contains("\"kind\":\"skillNotFound\"") && error.contains("\"selector\":\"stale\""),
        "skill selector data must reach ACP: {error}"
    );
    c.wait_input(
        "\"type\": \"skill\", \"selector\": \"stale\", \"arguments\": \"use this\"",
        Duration::from_secs(15),
    );
    c.finish();
}

#[test]
fn leading_slash_text_that_names_no_skill_is_sent_as_text() {
    // An absolute path or an unknown word at the start of a question is not
    // a command: it must reach the model as text, not fail as skillNotFound.
    for (ver, text) in [
        (1u64, "/tmp/build.log shows a linker error"),
        (2, "/usr/local/bin/tool crashes on start"),
        (2, "/nosuchskill please explain"),
    ] {
        let mut c = Client::spawn("quiet", &[]);
        let sid = c.new_session(ver, "");
        c.wait_for("available_commands_update", Duration::from_secs(15));
        let _pid = c.prompt(&sid, text);
        c.wait_input(
            &format!("\"type\": \"text\", \"text\": \"{text}\""),
            Duration::from_secs(15),
        );
        let input = std::fs::read_to_string(format!("{}.input", c.fake_log)).expect("fake input");
        assert!(
            !input.contains("\"type\": \"skill\""),
            "v{ver} {text:?} must not become a skill invocation: {input}"
        );
        c.finish();
    }
}

#[test]
fn explicit_skill_and_compact_spellings_are_still_submitted() {
    let mut c = Client::spawn("quiet", &[]);
    let sid = c.new_session(2, "");
    c.wait_for("available_commands_update", Duration::from_secs(15));
    // The explicit legacy spelling cannot be a path: the host decides.
    let _pid = c.prompt(&sid, "/skill nosuch do it");
    c.wait_input(
        "\"type\": \"skill\", \"selector\": \"nosuch\", \"arguments\": \"do it\"",
        Duration::from_secs(15),
    );
    // `compact` is the adapter's own command, never a host catalog row.
    // Before Muse 1.4.26 the text after it keeps the explicit-skill fallback.
    let _pid = c.prompt(&sid, "/compact now");
    c.wait_input(
        "\"type\": \"skill\", \"selector\": \"compact\", \"arguments\": \"now\"",
        Duration::from_secs(15),
    );
    let _pid = c.prompt(&sid, "/compact ");
    c.wait_log("session/compact", Duration::from_secs(15));
    c.finish();
}

#[test]
fn compact_instructions_reach_a_1_4_26_host() {
    let mut c = Client::spawn("quiet", &[("FAKE_SERVER_VERSION", "1.4.26")]);
    let sid = c.new_session(2, "");
    let commands = c.wait_for("available_commands_update", Duration::from_secs(15));
    assert!(
        commands.contains("\"name\":\"compact\"") && commands.contains("[<instructions>]"),
        "a 1.4.26 host advertises the instructions hint: {commands}"
    );
    let pid = c.prompt(&sid, "/compact Focus on the API");
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(frame.contains("\"result\""), "compact failed: {frame}");
    c.wait_log("session/compact", Duration::from_secs(15));
    c.wait_input(
        "\"instructions\": \"Focus on the API\"",
        Duration::from_secs(15),
    );
    let input = std::fs::read_to_string(format!("{}.input", c.fake_log)).expect("fake input");
    assert!(
        !input.contains("\"type\": \"skill\""),
        "instructions must not be submitted as a skill: {input}"
    );
    let methods = std::fs::read_to_string(&c.fake_log).expect("fake log");
    assert!(
        !methods.lines().any(|line| line == "turn/start"),
        "instructions must not start a model turn: {methods}"
    );
    c.finish();
}

#[test]
fn plain_compact_on_1_4_26_carries_no_instructions() {
    let mut c = Client::spawn("quiet", &[("FAKE_SERVER_VERSION", "1.4.26")]);
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "/compact");
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(frame.contains("\"result\""), "compact failed: {frame}");
    c.wait_log("session/compact", Duration::from_secs(15));
    let input = std::fs::read_to_string(format!("{}.input", c.fake_log)).expect("fake input");
    let compact = input
        .lines()
        .find(|line| {
            line.contains("\"sessionId\"")
                && line.contains("\"commandId\"")
                && !line.contains("\"workspaceRoot\"")
                && !line.contains("\"mcpServers\"")
        })
        .unwrap_or_else(|| panic!("no session/compact params in: {input}"));
    assert!(
        !compact.contains("\"instructions\""),
        "plain /compact must carry no instructions: {compact}"
    );
    c.finish();
}

#[test]
fn goal_slash_commands_map_to_host_goal_methods() {
    // `/goal` is a protocol command, not a prompt: each subcommand maps to
    // its `goal/*` host method with the documented params shape, and the
    // prompt settles immediately while goal display streams separately.
    let mut c = Client::spawn("quiet", &[]);
    let sid = c.new_session(2, "");
    let commands = c.wait_for("available_commands_update", Duration::from_secs(15));
    assert!(
        commands.contains("\"name\":\"goal\""),
        "goal must be advertised: {commands}"
    );
    for (text, method) in [
        ("/goal Green the suite", "goal/set"),
        ("/goal edit Green it harder", "goal/edit"),
        ("/goal pause", "goal/pause"),
        ("/goal resume", "goal/resume"),
        ("/goal clear", "goal/clear"),
    ] {
        let pid = c.prompt(&sid, text);
        let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
        assert!(
            frame.contains("\"result\""),
            "{text} must settle honestly: {frame}"
        );
        c.wait_log(method, Duration::from_secs(10));
    }
    let input = std::fs::read_to_string(format!("{}.input", c.fake_log)).expect("fake input");
    assert!(
        input.contains("\"objective\": \"Green the suite\""),
        "set carries the objective: {input}"
    );
    assert!(
        input.contains("\"objective\": \"Green it harder\""),
        "edit carries the replacement objective: {input}"
    );
    // A bare `/goal` is a usage error, never a turn and never a host call.
    let pid = c.prompt(&sid, "/goal");
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"code\":-32602"),
        "bare /goal must fail closed: {frame}"
    );
    // A leading space escapes command handling like any other slash text.
    // (Count first: the earlier positive case already logged one goal/pause.)
    let pauses_before = std::fs::read_to_string(&c.fake_log)
        .expect("fake log")
        .lines()
        .filter(|line| *line == "goal/pause")
        .count();
    let _pid = c.prompt(&sid, " /goal pause");
    c.wait_input("\"text\": \" /goal pause\"", Duration::from_secs(15));
    c.wait_log("turn/start", Duration::from_secs(15));
    let methods = std::fs::read_to_string(&c.fake_log).expect("fake log");
    assert!(
        methods.lines().any(|line| line == "turn/start"),
        "escaped goal text must start a turn: {methods}"
    );
    assert_eq!(
        methods.lines().filter(|line| *line == "goal/pause").count(),
        pauses_before,
        "escaped goal text must not pause the goal: {methods}"
    );
    c.finish();
}

/// Index of the first captured frame containing `want`.
fn frame_index(c: &Client, want: &str) -> usize {
    c.frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .iter()
        .position(|f| f.contains(want))
        .unwrap_or_else(|| panic!("no frame contains {want:?}"))
}

#[test]
fn goal_wake_keeps_the_prompt_open_until_the_goal_turn_ends() {
    // An idle `/goal` wakes a goal turn. The prompt is that turn's, so the
    // editor shows it running (with a Stop button) until its terminal.
    let mut c = Client::spawn("goal_wake", &[]);
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "/goal Green the suite");
    let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        done.contains("\"stopReason\":\"end_turn\""),
        "the goal turn's terminal settles the prompt: {done}"
    );
    assert!(
        frame_index(&c, "working on the goal") < frame_index(&c, &format!("\"id\":{pid}")),
        "the prompt must stay open while the goal turn runs"
    );
    c.finish();
}

#[test]
fn goal_wake_reports_running_in_v2() {
    let mut c = Client::spawn("goal_wake", &[]);
    let sid = c.new_session(2, "");
    let pid = c.prompt(&sid, "/goal Green the suite");
    let accepted = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        accepted.contains("\"result\":{\"messageId\":"),
        "v2 accepts: {accepted}"
    );
    c.wait_for("\"stopReason\":\"end_turn\"", Duration::from_secs(15));
    let running = frame_index(&c, "\"state\":\"running\"");
    let answer = frame_index(&c, "working on the goal");
    let idle = frame_index(&c, "\"stopReason\":\"end_turn\"");
    assert!(
        running < answer && answer < idle,
        "running, then the goal turn's output, then idle"
    );
    c.finish();
}

#[test]
fn session_cancel_interrupts_a_goal_turn() {
    let mut c = Client::spawn("goal_wake_hang", &[]);
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "/goal Green the suite");
    c.wait_for("working on the goal", Duration::from_secs(15));
    // On a busy session the ack names the running turn: that is routing,
    // not a new turn, so the edit settles at once and the goal turn stays
    // with the first prompt.
    let eid = c.prompt(&sid, "/goal edit Green it harder");
    let edit = c.wait_for(&format!("\"id\":{eid}"), Duration::from_secs(15));
    assert!(
        edit.contains("\"stopReason\":\"end_turn\""),
        "busy edit settles on its ack: {edit}"
    );
    c.notify("session/cancel", &format!("{{\"sessionId\":\"{sid}\"}}"));
    c.wait_log("turn/interrupt", Duration::from_secs(15));
    c.wait_input("\"turnId\": \"turn-1\"", Duration::from_secs(15));
    let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        done.contains("\"stopReason\":\"cancelled\""),
        "Stop ends the goal prompt: {done}"
    );
    // The host pauses an interrupted goal; the adapter shows that state.
    c.wait_for("\"status\":\"paused\"", Duration::from_secs(15));
    c.finish();
}

#[test]
fn v2_busy_goal_command_keeps_the_session_running() {
    // A goal command that settles on its ack while the goal turn still runs
    // must not report the session idle.
    let mut c = Client::spawn("goal_wake_hang", &[]);
    let sid = c.new_session(2, "");
    let _pid = c.prompt(&sid, "/goal Green the suite");
    c.wait_for("working on the goal", Duration::from_secs(15));
    let eid = c.prompt(&sid, "/goal edit Green it harder");
    c.wait_for(&format!("\"id\":{eid}"), Duration::from_secs(15));
    c.wait_input("Green it harder", Duration::from_secs(15));
    // The edit's own echo precedes its state update; wait for both.
    c.wait_for("Green it harder\"}", Duration::from_secs(15));
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        !c.frames
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .any(|f| f.contains("\"state\":\"idle\"")),
        "the goal turn is still running"
    );
    c.notify("session/cancel", &format!("{{\"sessionId\":\"{sid}\"}}"));
    c.wait_for("\"state\":\"idle\"", Duration::from_secs(15));
    c.finish();
}

#[test]
fn session_cancel_interrupts_an_unowned_host_turn() {
    // After the woken goal turn ends, the host continues the goal with a turn
    // of its own that no prompt owns. Stop must still reach it, as a plain
    // interrupt: there is no prompt text to retract.
    let mut c = Client::spawn("goal_continuation", &[]);
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "/goal Green the suite");
    let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(done.contains("\"stopReason\":\"end_turn\""), "{done}");
    c.wait_stderr("turn/started turn=turn-2", Duration::from_secs(15));
    c.notify("session/cancel", &format!("{{\"sessionId\":\"{sid}\"}}"));
    c.wait_log("turn/interrupt", Duration::from_secs(15));
    c.wait_input("\"turnId\": \"turn-2\"", Duration::from_secs(15));
    let input = std::fs::read_to_string(format!("{}.input", c.fake_log)).expect("fake input");
    let interrupt = input
        .lines()
        .find(|line| line.contains("\"turnId\": \"turn-2\""))
        .expect("interrupt params");
    assert!(
        !interrupt.contains("retract"),
        "an unowned turn has no prompt to retract: {interrupt}"
    );
    c.finish();
}

#[test]
fn goal_control_words_fail_closed() {
    // `/goal stop` once became a goal named "stop" that the host then worked
    // on. A lone control word is a usage error that names the real controls.
    let mut c = Client::spawn("quiet", &[]);
    let sid = c.new_session(1, "");
    for text in ["/goal stop", "/goal Pause", "/goal cancel."] {
        let pid = c.prompt(&sid, text);
        let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
        assert!(
            frame.contains("\"code\":-32602") && frame.contains("/goal pause"),
            "{text} must fail closed with guidance: {frame}"
        );
    }
    // A longer objective that starts with a control word is still a goal.
    let pid = c.prompt(&sid, "/goal stop the flaky test from failing");
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(frame.contains("\"result\""), "{frame}");
    c.wait_input(
        "\"objective\": \"stop the flaky test from failing\"",
        Duration::from_secs(15),
    );
    let methods = std::fs::read_to_string(&c.fake_log).expect("fake log");
    assert_eq!(
        methods.lines().filter(|line| *line == "goal/set").count(),
        1,
        "only the real objective reaches the host: {methods}"
    );
    c.finish();
}

#[test]
fn goal_objective_keeps_mentions() {
    // Editors send each @-mention as its own block. The mention joins the
    // objective as a link instead of turning `/goal` into an ordinary prompt.
    let mut c = Client::spawn("quiet", &[]);
    let sid = c.new_session(1, "");
    let pid = c.req(
        "session/prompt",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"prompt\":[{{\"type\":\"text\",\"text\":\"/goal port \"}},{{\"type\":\"resource_link\",\"uri\":\"file:///tmp/lib.rs\",\"name\":\"lib.rs\"}},{{\"type\":\"text\",\"text\":\" to go\"}}]}}"
        ),
    );
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(frame.contains("\"result\""), "{frame}");
    c.wait_input(
        "\"objective\": \"port [@lib.rs](file:///tmp/lib.rs) to go\"",
        Duration::from_secs(15),
    );
    // An image cannot be part of a goal: fail closed, never a turn.
    let pid = c.req(
        "session/prompt",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"prompt\":[{{\"type\":\"text\",\"text\":\"/goal port this\"}},{{\"type\":\"image\",\"data\":\"iVBORw0KGgo=\",\"mimeType\":\"image/png\"}}]}}"
        ),
    );
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"code\":-32602") && frame.contains("@-mentions only"),
        "{frame}"
    );
    let methods = std::fs::read_to_string(&c.fake_log).expect("fake log");
    assert!(
        !methods.lines().any(|line| line == "turn/start"),
        "a goal command never starts a prompt turn: {methods}"
    );
    c.finish();
}

#[test]
fn goal_commands_pass_the_pending_approval_hold() {
    // Pausing a goal whose turn waits on an approval is exactly when a user
    // needs it; ordinary prompts stay held.
    let mut c = Client::spawn("approval_hang", &[]);
    let sid = c.new_session(1, "");
    let _pid = c.prompt(&sid, "do it");
    c.wait_for("request_permission", Duration::from_secs(15));
    let gid = c.prompt(&sid, "/goal pause");
    let frame = c.wait_for(&format!("\"id\":{gid}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"stopReason\":\"end_turn\""),
        "/goal pause is not held: {frame}"
    );
    c.wait_log("goal/pause", Duration::from_secs(15));
    let held = c.prompt(&sid, "try again");
    let err = c.wait_for(&format!("\"id\":{held}"), Duration::from_secs(15));
    assert!(err.contains("still pending"), "prompts stay held: {err}");
    c.finish();
}

#[test]
fn rename_slash_command_maps_to_host_method() {
    // `/rename <name>` is a protocol command: it sends `session/rename`,
    // settles without a turn, and the host's `session/nameChanged` retitles
    // the ACP session.
    for ver in [1, 2] {
        let mut c = Client::spawn("quiet", &[]);
        let sid = c.new_session(ver, "");
        let commands = c.wait_for("available_commands_update", Duration::from_secs(15));
        assert!(
            commands.contains("\"name\":\"rename\""),
            "rename must be advertised: {commands}"
        );
        let pid = c.prompt(&sid, "/rename  Release prep ");
        let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
        assert!(
            frame.contains("\"result\""),
            "v{ver} /rename must settle honestly: {frame}"
        );
        c.wait_log("session/rename", Duration::from_secs(10));
        c.wait_input("\"name\": \"Release prep\"", Duration::from_secs(10));
        let renamed = c.wait_for("\"title\":\"Release prep\"", Duration::from_secs(15));
        assert!(
            renamed.contains("\"sessionUpdate\":\"session_info_update\""),
            "v{ver} rename must retitle the ACP session: {renamed}"
        );

        // A bare or blank `/rename` is a usage error, never a host call.
        for text in ["/rename", "/rename   "] {
            let pid = c.prompt(&sid, text);
            let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
            assert!(
                frame.contains("\"code\":-32602"),
                "{text:?} must fail closed: {frame}"
            );
        }
        // A leading space escapes command handling like any other slash text.
        let _pid = c.prompt(&sid, " /rename Other");
        c.wait_input("\"text\": \" /rename Other\"", Duration::from_secs(15));
        c.wait_log("turn/start", Duration::from_secs(15));
        let methods = std::fs::read_to_string(&c.fake_log).expect("fake log");
        assert_eq!(
            methods
                .lines()
                .filter(|line| *line == "session/rename")
                .count(),
            1,
            "only the first /rename reaches the host: {methods}"
        );
        c.finish();
    }
}

/// The `commandId`s of every `session/rename` the fake host received.
fn rename_command_ids(c: &Client) -> Vec<String> {
    let input = std::fs::read_to_string(format!("{}.input", c.fake_log)).unwrap_or_default();
    input
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|params| params.get("name").is_some())
        .filter_map(|params| params["commandId"].as_str().map(str::to_string))
        .collect()
}

#[test]
fn rename_retries_a_naming_unavailable_rejection_once() {
    // The host's session-name authority can refuse a rename with the
    // non-retryable `naming_unavailable` right after `session/start` or under
    // load (#471, #508). `/rename` is idempotent, so the adapter retries it
    // once under a fresh command id instead of failing the user's command.
    for ver in [1, 2] {
        let mut c = Client::spawn("quiet", &[("FAKE_RENAME_NAMING_UNAVAILABLE", "1")]);
        let sid = c.new_session(ver, "");
        let pid = c.prompt(&sid, "/rename Retried name");
        let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
        assert!(
            frame.contains("\"result\"") && !frame.contains("\"error\""),
            "v{ver} the retried rename must settle as a success: {frame}"
        );
        let renamed = c.wait_for("\"title\":\"Retried name\"", Duration::from_secs(15));
        assert!(
            renamed.contains("\"sessionUpdate\":\"session_info_update\""),
            "v{ver} the retry must retitle the ACP session: {renamed}"
        );
        let ids = rename_command_ids(&c);
        assert_eq!(ids.len(), 2, "v{ver} one rejection, one retry: {ids:?}");
        assert_ne!(ids[0], ids[1], "v{ver} the retry needs a fresh id: {ids:?}");
        c.finish();
    }
}

#[test]
fn rename_reports_a_second_naming_unavailable_rejection() {
    // One retry is the whole policy: a host that keeps refusing is reported
    // with its own typed error, not retried in a loop.
    for ver in [1, 2] {
        let mut c = Client::spawn("quiet", &[("FAKE_RENAME_NAMING_UNAVAILABLE", "2")]);
        let sid = c.new_session(ver, "");
        let pid = c.prompt(&sid, "/rename Refused twice");
        let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
        assert!(
            frame.contains("\"error\"") && frame.contains("naming_unavailable"),
            "v{ver} the second refusal must surface the host's reason: {frame}"
        );
        assert_eq!(
            rename_command_ids(&c).len(),
            2,
            "v{ver} exactly one retry reaches the host"
        );
        c.finish();
    }
}

#[test]
fn rename_is_refused_with_the_typed_capability_error_when_the_grant_is_withheld() {
    // The 1.4.8 host registers `sessionRename` as grantable but does not
    // enforce it: a connection that never requests it still gets an accepted
    // `session/rename`. The adapter therefore requests the grant at
    // `initialize` and refuses `/rename` itself when the grant is withheld,
    // so the user sees the typed `capabilityRequired` rather than a silent
    // rename or an unexplained failure. The fixture models that host: it
    // withholds the grant under FAKE_NO_SESSION_RENAME but still answers the
    // method, so only the adapter's own gate can produce the refusal.
    for ver in [1, 2] {
        let mut c = Client::spawn(
            "quiet",
            &[
                ("FAKE_NO_SESSION_RENAME", "1"),
                ("FAKE_SERVER_VERSION", "1.4.8"),
            ],
        );
        let sid = c.new_session(ver, "");
        let initialize = host_requests(&c, "initialize");
        assert!(
            initialize[0]["capabilities"]["requestedCapabilities"]
                .as_array()
                .unwrap()
                .contains(&serde_json::json!("sessionRename")),
            "the adapter must request sessionRename: {initialize:?}"
        );
        // The command stays advertised: the refusal, not a missing palette
        // entry, explains why it cannot run.
        let commands = c.wait_for("available_commands_update", Duration::from_secs(15));
        assert!(
            commands.contains("\"name\":\"rename\""),
            "rename must stay advertised: {commands}"
        );
        let pid = c.prompt(&sid, "/rename Renamed without the grant");
        let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
        assert!(
            frame.contains("\"code\":-32010")
                && frame.contains("\"kind\":\"capabilityRequired\"")
                && frame.contains("\"capability\":\"sessionRename\""),
            "v{ver} a withheld grant must yield the typed refusal: {frame}"
        );
        let methods = std::fs::read_to_string(&c.fake_log).expect("fake log");
        assert!(
            !methods.lines().any(|line| line == "session/rename"),
            "v{ver} a withheld grant must not send session/rename: {methods}"
        );
        c.finish();
    }
}

#[test]
fn rename_still_works_on_a_host_that_predates_the_capability() {
    // Muse 1.4.3 through 1.4.7 predate the `sessionRename` registry entry:
    // they ignore the unknown requested name and withhold the grant, yet
    // still serve `session/rename`. The adapter has driven `/rename` that way
    // since before the entry existed, so a pre-1.4.8 host must keep working.
    let mut c = Client::spawn(
        "quiet",
        &[
            ("FAKE_NO_SESSION_RENAME", "1"),
            ("FAKE_SERVER_VERSION", "1.4.7"),
        ],
    );
    let sid = c.new_session(2, "");
    let pid = c.prompt(&sid, "/rename Pre-registry rename");
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"result\""),
        "a pre-1.4.8 host must still rename: {frame}"
    );
    c.wait_log("session/rename", Duration::from_secs(10));
    let renamed = c.wait_for("\"title\":\"Pre-registry rename\"", Duration::from_secs(15));
    assert!(
        renamed.contains("\"sessionUpdate\":\"session_info_update\""),
        "the pre-registry rename must retitle the ACP session: {renamed}"
    );
    c.finish();
}

#[test]
fn a_forked_session_reads_its_skill_catalog() {
    let mut c = Client::spawn("quiet", &[]);
    let sid = c.new_session(2, "");
    let fid = c.req("session/fork", &format!("{{\"sessionId\":\"{sid}\"}}"));
    let forked = c.wait_for(&format!("\"id\":{fid}"), Duration::from_secs(15));
    assert!(
        forked.contains("\"sessionId\":\"msp-sess-forked\""),
        "fork failed: {forked}"
    );
    let commands = c.wait_for(
        "\"sessionId\":\"msp-sess-forked\",\"update\":{\"sessionUpdate\":\"available_commands_update\"",
        Duration::from_secs(15),
    );
    assert!(
        commands.contains("\"name\":\"plan\""),
        "fork advertises the host catalog: {commands}"
    );
    let text = "/tmp/build.log shows a linker error";
    let _pid = c.prompt("msp-sess-forked", text);
    c.wait_input(
        &format!("\"type\": \"text\", \"text\": \"{text}\""),
        Duration::from_secs(15),
    );
    let input = std::fs::read_to_string(format!("{}.input", c.fake_log)).expect("fake input");
    assert!(
        !input.contains("\"type\": \"skill\""),
        "a path in a forked session must not become a skill: {input}"
    );
    c.finish();
}

#[test]
fn a_failed_catalog_refresh_lets_the_host_decide() {
    // skill/changed marks the cached catalog stale. If the re-read fails, a
    // newly added skill must not be demoted to text by the stale catalog.
    let mut c = Client::spawn("skills_changed", &[("FAKE_SKILL_REFRESH_FAILS", "1")]);
    let sid = c.new_session(2, "");
    c.wait_stderr(
        "skill/list returned no skills array",
        Duration::from_secs(15),
    );
    let _pid = c.prompt(&sid, "/review y");
    c.wait_input(
        "\"type\": \"skill\", \"selector\": \"review\", \"arguments\": \"y\"",
        Duration::from_secs(15),
    );
    c.finish();
}

#[test]
fn leading_space_escapes_a_slash_command() {
    let mut c = Client::spawn("quiet", &[]);
    let sid = c.new_session(2, "");
    let _pid = c.prompt(&sid, " /plan send this literally");
    c.wait_input(
        "\"text\": \" /plan send this literally\"",
        Duration::from_secs(15),
    );
    let input = std::fs::read_to_string(format!("{}.input", c.fake_log)).expect("fake input");
    assert!(
        !input.contains("/skill plan"),
        "leading-space escape must not execute a slash alias: {input}"
    );
    c.finish();
}

#[test]
fn leading_space_escapes_compact_command() {
    let mut c = Client::spawn("quiet", &[]);
    let sid = c.new_session(1, "");
    let _pid = c.prompt(&sid, " /compact");
    c.wait_input("\"text\": \" /compact\"", Duration::from_secs(15));
    let methods = std::fs::read_to_string(&c.fake_log).expect("fake log");
    assert!(
        methods.lines().any(|line| line == "turn/start"),
        "escaped compact text must start a turn: {methods}"
    );
    assert!(
        !methods.lines().any(|line| line == "session/compact"),
        "escaped compact text must not compact the session: {methods}"
    );
    c.finish();
}

#[test]
fn reasoning_effort_is_selected_and_sent_to_msp() {
    let mut c = Client::spawn("quiet", &[]);
    let sid = c.new_session(2, "");
    let initial = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    assert!(
        initial.contains("\"configId\":\"reasoning_effort\"")
            && initial.contains("\"currentValue\":\"default\"")
            && initial.contains("{\"value\":\"default\",\"name\":\"Muse default\"}"),
        "reasoning selector starts at the Muse default: {initial}"
    );

    // Nothing selected: the host's configured default must apply, so the
    // turn carries no reasoningEffort that would outrank it.
    let _initial_pid = c.prompt(&sid, "use the host default");
    c.wait_input(
        "\"text\": \"use the host default\"",
        Duration::from_secs(15),
    );
    let inputs = std::fs::read_to_string(format!("{}.input", c.fake_log)).expect("fake input");
    let first_turn = inputs
        .lines()
        .find(|line| line.contains("use the host default"))
        .expect("first prompt input");
    assert!(
        !first_turn.contains("reasoningEffort"),
        "an unselected tier must not override the host default: {first_turn}"
    );

    let invalid_id = c.req(
        "session/set_config_option",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"configId\":\"reasoning_effort\",\"value\":\"extreme\"}}"
        ),
    );
    let invalid = c.wait_for(&format!("\"id\":{invalid_id}"), Duration::from_secs(15));
    assert!(
        invalid.contains("\"error\""),
        "invalid effort accepted: {invalid}"
    );

    let set_id = c.req(
        "session/set_config_option",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"configId\":\"reasoning_effort\",\"value\":\"high\"}}"
        ),
    );
    let set = c.wait_for(&format!("\"id\":{set_id}"), Duration::from_secs(15));
    assert!(
        set.contains("\"currentValue\":\"high\""),
        "updated reasoning value reflected: {set}"
    );
    assert!(
        !set.contains("{\"value\":\"default\",\"name\":\"Muse default\""),
        "a standing host default cannot be cleared, so it is not offered: {set}"
    );

    let max_id = c.req(
        "session/set_config_option",
        &format!("{{\"sessionId\":\"{sid}\",\"configId\":\"reasoning_effort\",\"value\":\"max\"}}"),
    );
    let maxed = c.wait_for(&format!("\"id\":{max_id}"), Duration::from_secs(15));
    assert!(
        maxed.contains("\"currentValue\":\"max\""),
        "1.2.1 max tier not selectable: {maxed}"
    );
    c.wait_log("session/setReasoningEffort", Duration::from_secs(15));
    // A host-side change must resend the complete selector list, not just the
    // changed selector (ACP `config_option_update` requires `configOptions`).
    let changed = c.wait_for_all(
        &[
            "\"sessionUpdate\":\"config_option_update\"",
            "\"currentValue\":\"max\"",
        ],
        Duration::from_secs(15),
    );
    assert!(
        changed.contains("\"configId\":\"mode\"")
            && changed.contains("\"configId\":\"approval_mode\"")
            && changed.contains("\"configId\":\"model\""),
        "host default change updates the selector: {changed}"
    );

    let _pid = c.prompt(&sid, "think carefully");
    c.wait_input("\"text\": \"think carefully\"", Duration::from_secs(15));
    let inputs = std::fs::read_to_string(format!("{}.input", c.fake_log)).expect("fake input");
    let turn_inputs: Vec<&str> = inputs
        .lines()
        .filter(|line| line.contains("\"input\""))
        .collect();
    assert!(
        turn_inputs
            .last()
            .is_some_and(|line| !line.contains("reasoningEffort")),
        "a host session default must replace the per-turn override: {inputs}"
    );

    // MSP cannot clear a standing session default, so the selector refuses
    // to pretend it went back to the Muse default.
    let reset_id = c.req(
        "session/set_config_option",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"configId\":\"reasoning_effort\",\"value\":\"default\"}}"
        ),
    );
    let reset = c.wait_for(&format!("\"id\":{reset_id}"), Duration::from_secs(15));
    assert!(
        reset.contains("\"error\"") && reset.contains("cannot be cleared"),
        "a standing host default cannot be reset: {reset}"
    );
    c.finish();
}

#[test]
fn reasoning_selector_offers_only_the_models_tiers() {
    let mut c = Client::spawn("quiet", &[]);
    let _sid = c.new_session(2, "");
    let frame = c.wait_for("\"configId\":\"reasoning_effort\"", Duration::from_secs(15));
    let value: serde_json::Value = serde_json::from_str(&frame).unwrap();
    let option = value["result"]["configOptions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["configId"] == "reasoning_effort")
        .expect("reasoning selector");
    let values: Vec<&str> = option["options"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["value"].as_str().unwrap())
        .collect();
    assert_eq!(values, vec!["default", "low", "medium", "high"], "{frame}");
    assert_eq!(option["options"][1]["description"], "Quick answers");
    assert_eq!(option["options"][3]["description"], "Deep reasoning");
    assert_eq!(option["currentValue"], "default");
    c.finish();
}

#[test]
fn switching_models_resends_the_new_tier_list() {
    let mut c = Client::spawn("quiet", &[("FAKE_SECOND_MODEL", "1")]);
    let sid = c.new_session(2, "");
    let id = c.req(
        "session/set_config_option",
        &serde_json::json!({"sessionId":sid,"configId":"model","value":"second-model"}).to_string(),
    );
    let done = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(done.contains("\"currentValue\":\"second-model\""), "{done}");
    let changed = c.wait_for_all(
        &[
            "\"sessionUpdate\":\"config_option_update\"",
            "\"currentValue\":\"second-model\"",
        ],
        Duration::from_secs(15),
    );
    let value: serde_json::Value = serde_json::from_str(&changed).unwrap();
    let option = value["params"]["update"]["configOptions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["configId"] == "reasoning_effort")
        .expect("reasoning selector");
    let values: Vec<&str> = option["options"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["value"].as_str().unwrap())
        .collect();
    assert_eq!(
        values,
        vec!["default", "minimal", "high", "xhigh"],
        "{changed}"
    );
    assert!(
        changed.contains("Most thorough"),
        "the new model's descriptions ride along: {changed}"
    );
    c.finish();
}

#[test]
fn a_model_change_resets_an_unsupported_per_turn_tier() {
    let mut c = Client::spawn("reasoning_legacy", &[("FAKE_SECOND_MODEL", "1")]);
    let sid = c.new_session(2, "");
    // The legacy host keeps "low" as a per-turn override (it serves
    // fake-model's tiers). second-model does not serve it.
    let set = c.req(
        "session/set_config_option",
        &serde_json::json!({"sessionId":sid,"configId":"reasoning_effort","value":"low"})
            .to_string(),
    );
    let done = c.wait_for(&format!("\"id\":{set}"), Duration::from_secs(15));
    assert!(done.contains("\"currentValue\":\"low\""), "{done}");
    let switch = c.req(
        "session/set_config_option",
        &serde_json::json!({"sessionId":sid,"configId":"model","value":"second-model"}).to_string(),
    );
    c.wait_for(&format!("\"id\":{switch}"), Duration::from_secs(15));
    c.wait_stderr("reset to Muse default", Duration::from_secs(15));
    let changed = c.wait_for_all(
        &[
            "\"sessionUpdate\":\"config_option_update\"",
            "\"currentValue\":\"default\"",
        ],
        Duration::from_secs(15),
    );
    assert!(
        changed.contains("\"value\":\"xhigh\""),
        "the second model's tiers are offered after the reset: {changed}"
    );
    c.finish();
}

#[test]
fn unknown_variants_keep_the_fixed_tier_list() {
    let mut c = Client::spawn("quiet", &[("FAKE_VARIANTS_UNKNOWN", "1")]);
    let _sid = c.new_session(2, "");
    let frame = c.wait_for("\"configId\":\"reasoning_effort\"", Duration::from_secs(15));
    let value: serde_json::Value = serde_json::from_str(&frame).unwrap();
    let option = value["result"]["configOptions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["configId"] == "reasoning_effort")
        .expect("reasoning selector");
    let values: Vec<&str> = option["options"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["value"].as_str().unwrap())
        .collect();
    assert_eq!(
        values,
        vec![
            "default", "none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra"
        ],
        "a model that cannot describe its tiers keeps the full list: {frame}"
    );
    c.finish();
}

#[test]
fn air_recommended_reasoning_falls_back_to_the_model_default() {
    let mut c = Client::spawn("quiet", &[("FAKE_SECOND_MODEL", "1")]);
    let sid = c.new_session(
        2,
        ",\"capabilities\":{\"_meta\":{\"jetbrains\":{\"air\":{\"version\":1,\"capabilities\":[\"recommendedValue\"]}}}}",
    );
    let id = c.req(
        "session/set_config_option",
        &serde_json::json!({"sessionId":sid,"configId":"auto_review","value":"off"}).to_string(),
    );
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    let value: serde_json::Value = serde_json::from_str(&frame).unwrap();
    let option = value["result"]["configOptions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["configId"] == "reasoning_effort")
        .expect("reasoning selector");
    assert_eq!(
        option["_meta"]["jetbrains"]["air"]["recommendedValue"].as_str(),
        Some("medium"),
        "{frame}"
    );
    // AIR replaces the ambiguous "Muse default" row with the concrete tier it
    // resolves to, shown as current while the session keeps Muse's default.
    let values: Vec<&str> = option["options"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|o| o["value"].as_str())
        .collect();
    assert!(!values.contains(&"default"), "{frame}");
    assert_eq!(option["currentValue"], "medium", "{frame}");
    // Switching models moves the recommendation to the new model's default.
    let switch = c.req(
        "session/set_config_option",
        &serde_json::json!({"sessionId":sid,"configId":"model","value":"second-model"}).to_string(),
    );
    let frame = c.wait_for(&format!("\"id\":{switch}"), Duration::from_secs(15));
    let value: serde_json::Value = serde_json::from_str(&frame).unwrap();
    let option = value["result"]["configOptions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["configId"] == "reasoning_effort")
        .expect("reasoning selector");
    assert_eq!(
        option["_meta"]["jetbrains"]["air"]["recommendedValue"].as_str(),
        Some("xhigh"),
        "{frame}"
    );
    c.finish();
}

#[test]
fn v2_resume_refuses_unsupported_and_malformed_cursors_before_the_host() {
    let mut c = Client::spawn("quiet", &[]);
    c.initialize(2, "");
    for cursor in [
        r#"{"type":"_tck_unsupported_cursor"}"#,
        r#"{"type":"latest"}"#,
        r#""start""#,
        r#"{}"#,
        r#"{"type":5}"#,
        r#"[]"#,
    ] {
        let id = c.req(
            "session/resume",
            &format!(r#"{{"sessionId":"msp-sess-1","replayFrom":{cursor}}}"#),
        );
        let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
        let reply: serde_json::Value = serde_json::from_str(&frame).expect("reply JSON");
        assert_eq!(reply["error"]["code"], -32602, "{cursor}: {frame}");
    }
    assert!(
        host_requests(&c, "session/resume").is_empty(),
        "a refused cursor never reaches the host"
    );
    c.finish();
}

#[test]
fn v2_resume_snapshots_state_after_replay_and_before_the_response() {
    for (cursor, replays) in [
        (None, false),
        (Some("null"), false),
        (Some(r#"{"type":"start"}"#), true),
    ] {
        let mut c = Client::spawn("quiet", &[]);
        c.initialize(2, "");
        let params = match cursor {
            Some(cursor) => format!(r#"{{"sessionId":"msp-sess-1","replayFrom":{cursor}}}"#),
            None => r#"{"sessionId":"msp-sess-1"}"#.to_string(),
        };
        let id = c.req("session/resume", &params);
        let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
        assert!(frame.contains("\"result\""), "{cursor:?}: {frame}");
        let frames = c.frames.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let response = frames
            .iter()
            .position(|f| f.contains(&format!("\"id\":{id}")))
            .unwrap();
        let replayed = frames.iter().position(|f| f.contains("old answer"));
        assert_eq!(replayed.is_some(), replays, "{cursor:?}: {frames:?}");
        let snapshot = frames[..response]
            .iter()
            .rposition(|f| f.contains("\"state_update\""))
            .unwrap_or_else(|| panic!("{cursor:?}: no state before the response: {frames:?}"));
        assert!(
            frames[snapshot].contains("\"state\":\"idle\""),
            "{cursor:?}: an idle session snapshots idle: {}",
            frames[snapshot]
        );
        if let Some(replayed) = replayed {
            assert!(
                replayed < snapshot,
                "replay precedes the snapshot: {frames:?}"
            );
        }
        c.finish();
    }
}

#[test]
fn v2_resume_snapshot_reports_running_work() {
    let mut c = Client::spawn("resume_active", &[]);
    c.initialize(2, "");
    let id = c.req("session/resume", r#"{"sessionId":"msp-sess-1"}"#);
    c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    let frames = c.frames.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let response = frames
        .iter()
        .position(|f| f.contains(&format!("\"id\":{id}")))
        .unwrap();
    let snapshot = frames[..response]
        .iter()
        .rposition(|f| f.contains("\"state_update\""))
        .expect("a snapshot before the response");
    assert!(
        frames[snapshot].contains("\"state\":\"running\""),
        "an active turn snapshots running: {}",
        frames[snapshot]
    );
    c.finish();
}

#[test]
fn reasoning_effort_default_is_restored_from_resume_snapshot() {
    let mut c = Client::spawn("reasoning_resume", &[]);
    let init = c.req("initialize", &initialize_params(2, ""));
    c.wait_for(&format!("\"id\":{init}"), Duration::from_secs(15));
    c.notify("initialized", "{}");
    let rid = c.req(
        "session/resume",
        "{\"sessionId\":\"msp-sess-1\",\"replayFrom\":{\"type\":\"start\"}}",
    );
    let resumed = c.wait_for(&format!("\"id\":{rid}"), Duration::from_secs(15));
    assert!(
        resumed.contains("\"currentValue\":\"high\"")
            && !resumed.contains("{\"value\":\"default\",\"name\":\"Muse default\""),
        "resume restores the host's standing reasoning effort: {resumed}"
    );

    let _pid = c.prompt("msp-sess-1", "after resume");
    c.wait_input("\"text\": \"after resume\"", Duration::from_secs(15));
    let inputs = std::fs::read_to_string(format!("{}.input", c.fake_log)).expect("fake input");
    let turn_input = inputs
        .lines()
        .find(|line| line.contains("after resume"))
        .expect("resumed prompt input");
    assert!(
        !turn_input.contains("reasoningEffort"),
        "restored default must be used without a conflicting per-turn override: {turn_input}"
    );
    c.finish();
}

#[test]
fn choosing_the_muse_default_makes_no_host_call() {
    for ver in [1u64, 2] {
        let mut c = Client::spawn("quiet", &[]);
        let sid = c.new_session(ver, "");
        let id = c.req(
            "session/set_config_option",
            &format!(
                "{{\"sessionId\":\"{sid}\",\"configId\":\"reasoning_effort\",\"value\":\"default\"}}"
            ),
        );
        let done = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
        assert!(
            done.contains("\"currentValue\":\"default\"")
                && done.contains("{\"value\":\"default\",\"name\":\"Muse default\"}"),
            "v{ver} the Muse default stays selected: {done}"
        );
        let _pid = c.prompt(&sid, "after choosing default");
        c.wait_input(
            "\"text\": \"after choosing default\"",
            Duration::from_secs(15),
        );
        let log = std::fs::read_to_string(&c.fake_log).unwrap_or_default();
        assert!(
            !log.lines().any(|line| line == "session/setReasoningEffort"),
            "v{ver} `default` is never sent to the host: {log}"
        );
        let inputs = std::fs::read_to_string(format!("{}.input", c.fake_log)).expect("fake input");
        assert!(
            !inputs.contains("\"reasoningEffort\""),
            "v{ver} no reasoning tier reaches the host: {inputs}"
        );
        c.finish();
    }
}

#[test]
fn reasoning_effort_falls_back_to_per_turn_on_legacy_host() {
    let mut c = Client::spawn("reasoning_legacy", &[]);
    let sid = c.new_session(2, "");
    let set_id = c.req(
        "session/set_config_option",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"configId\":\"reasoning_effort\",\"value\":\"high\"}}"
        ),
    );
    let set = c.wait_for(&format!("\"id\":{set_id}"), Duration::from_secs(15));
    assert!(
        set.contains("\"currentValue\":\"high\""),
        "legacy host keeps the selector usable: {set}"
    );
    let _pid = c.prompt(&sid, "legacy host");
    c.wait_input("\"reasoningEffort\": \"high\"", Duration::from_secs(15));

    // Going back to the Muse default drops the adapter's per-turn override.
    let reset_id = c.req(
        "session/set_config_option",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"configId\":\"reasoning_effort\",\"value\":\"default\"}}"
        ),
    );
    let reset = c.wait_for(&format!("\"id\":{reset_id}"), Duration::from_secs(15));
    assert!(
        reset.contains("\"currentValue\":\"default\""),
        "legacy host returns to the Muse default: {reset}"
    );
    let _pid = c.prompt(&sid, "back to default");
    c.wait_input("\"text\": \"back to default\"", Duration::from_secs(15));
    let inputs = std::fs::read_to_string(format!("{}.input", c.fake_log)).expect("fake input");
    let turn_input = inputs
        .lines()
        .find(|line| line.contains("back to default"))
        .expect("reset prompt input");
    assert!(
        !turn_input.contains("reasoningEffort"),
        "the Muse default sends no per-turn override: {turn_input}"
    );
    c.finish();
}

#[test]
fn steering_injects_into_the_exact_active_turn() {
    let mut c = Client::spawn("quiet", &[]);
    let sid = c.new_session(2, "");
    let prompt_id = c.prompt(&sid, "start");
    c.wait_for(&format!("\"id\":{prompt_id}"), Duration::from_secs(15));

    let steer_id = c.req(
        "_session/steering",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"prompt\":[{{\"type\":\"text\",\"text\":\"/plan prioritize tests\"}}]}}"
        ),
    );
    let response = c.wait_for(&format!("\"id\":{steer_id}"), Duration::from_secs(15));
    assert!(response.contains("\"outcome\":\"injected\""), "{response}");
    c.wait_log("turn/steer", Duration::from_secs(15));
    c.wait_input("\"expectedTurnId\": \"turn-1\"", Duration::from_secs(15));
    c.wait_input(
        "\"type\": \"skill\", \"selector\": \"plan\", \"arguments\": \"prioritize tests\"",
        Duration::from_secs(15),
    );
    // The echo follows the response, so the response arriving does not mean
    // the echo has: wait for it before comparing their positions.
    c.wait_for("/plan prioritize tests", Duration::from_secs(15));

    let frames = c.frames.lock().unwrap_or_else(|p| p.into_inner());
    let response_pos = frames
        .iter()
        .position(|frame| frame.contains(&format!("\"id\":{steer_id}")))
        .expect("steering response");
    let echo_pos = frames
        .iter()
        .position(|frame| frame.contains("/plan prioritize tests"))
        .expect("steering echo");
    assert!(
        response_pos < echo_pos,
        "response must precede the user echo"
    );
    drop(frames);
    c.finish();
}

#[test]
fn steering_absorbed_by_another_turn_still_reports_delivery() {
    // A host that finds the expected turn gone may steer into the turn it is
    // running now and name that turn in the ack. The input was delivered, so
    // the editor must never see an internal error: the "delivery is
    // unconfirmed, retrying can deliver the prompt twice" notice would make it
    // offer a retry for text that already landed.
    let mut c = Client::spawn("quiet", &[("FAKE_STEER_ABSORB_TURN", "turn-absorbed")]);
    let sid = c.new_session(2, "");
    let prompt_id = c.prompt(&sid, "start");
    c.wait_for(&format!("\"id\":{prompt_id}"), Duration::from_secs(15));

    let steer_id = c.req(
        "_session/steering",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"prompt\":[{{\"type\":\"text\",\"text\":\"also check the logs\"}}]}}"
        ),
    );
    let response = c.wait_for(&format!("\"id\":{steer_id}"), Duration::from_secs(15));
    assert!(
        !response.contains("\"error\""),
        "delivered steering must not answer with an error: {response}"
    );
    assert!(response.contains("\"outcome\":\"injected\""), "{response}");
    c.wait_input("\"expectedTurnId\": \"turn-1\"", Duration::from_secs(15));
    // The mismatch is a diagnostic, not a user-facing failure.
    c.wait_stderr("absorbed by turn turn-absorbed", Duration::from_secs(15));

    // The steered text still echoes into the transcript.
    let echo = c.wait_for("also check the logs", Duration::from_secs(15));
    assert!(
        echo.contains("\"sessionUpdate\":\"user_message\""),
        "{echo}"
    );

    // Later steering targets the turn the host is actually running, so the
    // next request is not stale in the same way.
    let next_id = c.req(
        "_session/steering",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"prompt\":[{{\"type\":\"text\",\"text\":\"and the config\"}}]}}"
        ),
    );
    let next = c.wait_for(&format!("\"id\":{next_id}"), Duration::from_secs(15));
    assert!(next.contains("\"outcome\":\"injected\""), "{next}");
    c.wait_input(
        "\"expectedTurnId\": \"turn-absorbed\"",
        Duration::from_secs(15),
    );
    c.finish();
}

#[test]
fn steering_idle_policy_is_race_safe() {
    let mut c = Client::spawn("happy", &[]);
    let sid = c.new_session(2, "");
    let invalid_id = c.req(
        "_session/steering",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"prompt\":[{{\"type\":\"text\",\"text\":\"bad policy\"}}],\"_meta\":{{\"steering\":{{\"idleBehavior\":\"queue\"}}}}}}"
        ),
    );
    let invalid = c.wait_for(&format!("\"id\":{invalid_id}"), Duration::from_secs(15));
    assert!(
        invalid.contains("\"error\""),
        "invalid policy accepted: {invalid}"
    );

    let required_id = c.req(
        "_session/steering",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"prompt\":[{{\"type\":\"text\",\"text\":\"only if busy\"}}],\"_meta\":{{\"steering\":{{\"idleBehavior\":\"promptRequired\"}}}}}}"
        ),
    );
    let required = c.wait_for(&format!("\"id\":{required_id}"), Duration::from_secs(15));
    assert!(
        required.contains("\"outcome\":\"promptRequired\"")
            && required.contains("\"reason\":\"noRunningTurn\""),
        "{required}"
    );

    let fallback_id = c.req(
        "_session/steering",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"prompt\":[{{\"type\":\"text\",\"text\":\"start safely\"}}]}}"
        ),
    );
    let fallback = c.wait_for(&format!("\"id\":{fallback_id}"), Duration::from_secs(15));
    assert!(
        fallback.contains("\"outcome\":\"startedNewTurn\""),
        "{fallback}"
    );
    c.wait_input("\"ifBusy\": \"steer\"", Duration::from_secs(15));
    let idle = c.wait_for("\"idle\"", Duration::from_secs(15));
    assert!(idle.contains("end_turn"), "steered start completes: {idle}");
    c.finish();
}

#[test]
fn steering_idle_prompt_required_on_v1_connections() {
    // ACP v1 initialize advertises `idleBehaviors: ["promptRequired"]` too, so
    // an idle steer must come back to the client without starting a turn.
    let mut c = Client::spawn("happy", &[]);
    let sid = c.new_session(1, "");
    let required_id = c.req(
        "_session/steering",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"prompt\":[{{\"type\":\"text\",\"text\":\"only if busy\"}}],\"_meta\":{{\"steering\":{{\"idleBehavior\":\"promptRequired\"}}}}}}"
        ),
    );
    let required = c.wait_for(&format!("\"id\":{required_id}"), Duration::from_secs(15));
    assert!(
        required.contains("\"outcome\":\"promptRequired\"")
            && required.contains("\"reason\":\"noRunningTurn\""),
        "{required}"
    );
    std::thread::sleep(Duration::from_millis(500));
    let seen = std::fs::read_to_string(&c.fake_log).unwrap_or_default();
    assert!(
        !seen.lines().any(|l| l == "turn/start"),
        "an idle promptRequired steer must not start a turn; host saw:\n{seen}"
    );
    c.finish();
}

#[test]
fn steering_targets_a_turn_rehydrated_by_resume() {
    let workspace = std::env::temp_dir();
    let mut c = Client::spawn(
        "resume_active",
        &[("FAKE_WORKSPACE_ROOT", workspace.to_str().unwrap())],
    );
    let init = c.req("initialize", &initialize_params(2, ""));
    c.wait_for(&format!("\"id\":{init}"), Duration::from_secs(15));
    c.notify("initialized", "{}");
    let resume_id = c.req("session/resume", "{\"sessionId\":\"existing-session\"}");
    let resumed = c.wait_for(&format!("\"id\":{resume_id}"), Duration::from_secs(15));
    assert!(resumed.contains("\"result\""), "resume failed: {resumed}");

    let steer_id = c.req(
        "_session/steering",
        "{\"sessionId\":\"existing-session\",\"prompt\":[{\"type\":\"text\",\"text\":\"continue differently\"}]}",
    );
    let steered = c.wait_for(&format!("\"id\":{steer_id}"), Duration::from_secs(15));
    assert!(steered.contains("\"outcome\":\"injected\""), "{steered}");
    c.wait_input(
        "\"expectedTurnId\": \"turn-resumed\"",
        Duration::from_secs(15),
    );
    c.finish();
}

#[test]
fn steering_injects_on_v1_connections() {
    let mut c = Client::spawn("quiet", &[]);
    let sid = c.new_session(1, "");
    let _prompt_id = c.prompt(&sid, "start");
    // The v1 prompt echo arrives only after the turn is admitted, so seeing it
    // means the running turn is registered for steering.
    c.wait_for("\"user_message_chunk\"", Duration::from_secs(15));

    let steer_id = c.req(
        "_session/steering",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"prompt\":[{{\"type\":\"text\",\"text\":\"change direction\"}}]}}"
        ),
    );
    let response = c.wait_for(&format!("\"id\":{steer_id}"), Duration::from_secs(15));
    assert!(response.contains("\"outcome\":\"injected\""), "{response}");
    c.wait_log("turn/steer", Duration::from_secs(15));
    c.wait_input("\"expectedTurnId\": \"turn-1\"", Duration::from_secs(15));

    // v1 echoes the steered input as user-message chunks and never emits the
    // v2-only user_message or state_update session updates.
    let echo = c.wait_for("change direction", Duration::from_secs(15));
    assert!(
        echo.contains("\"sessionUpdate\":\"user_message_chunk\""),
        "v1 steering must echo as a user message chunk: {echo}"
    );
    let frames = c.frames.lock().unwrap_or_else(|p| p.into_inner());
    assert!(
        !frames
            .iter()
            .any(|f| f.contains("\"sessionUpdate\":\"state_update\"")),
        "v1 must not receive a state_update"
    );
    drop(frames);
    c.finish();
}

#[test]
fn all_approve_cancellation_fails_closed() {
    // Every choice approves and the client cancels: no approval/decide may
    // be sent; the turn is cancelled instead.
    let mut c = Client::spawn("approval_hang", &[("FAKE_APPROVAL", "all-approve")]);
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "do it");
    let perm = c.wait_for("request_permission", Duration::from_secs(15));
    assert!(perm.contains("c-yes"), "all-approve choices shown: {perm}");
    let perm_id = extract_str(&perm, "id").expect("perm request id");
    c.respond_error(&perm_id);
    let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        done.contains("\"stopReason\":\"cancelled\""),
        "turn cancelled, never approved: {done}"
    );
    c.wait_log("turn/cancel", Duration::from_secs(15));
    // Give the adapter a beat to (not) send approval/decide, then check.
    std::thread::sleep(Duration::from_millis(500));
    let seen = std::fs::read_to_string(&c.fake_log).unwrap_or_default();
    assert!(
        !seen.lines().any(|l| l == "approval/decide"),
        "no approving decide was sent; host saw:\n{seen}"
    );
    c.finish();
}

#[test]
fn fallback_permission_denies_report_the_client_outcome() {
    // A `cancelled` reply follows the user's own stop, so it is logged but
    // not explained in the transcript. Neither deny sends adapter text as
    // decision feedback: feedback is reserved for the user's guidance.
    for (respond_with_error, notice_text, log_text) in [
        (
            false,
            None,
            "session/request_permission outcome=cancelled option=none",
        ),
        (
            true,
            Some("Permission denied: the permission request failed in the editor."),
            "session/request_permission failed at client; outcome=error option=none error=-32800: cancelled",
        ),
    ] {
        let mut c = Client::spawn("approval_hang", &[("FAKE_APPROVAL_FEEDBACK", "deny")]);
        let sid = c.new_session(1, "");
        let _pid = c.prompt(&sid, "do it");
        let permission = c.wait_for("request_permission", Duration::from_secs(15));
        let permission_id = extract_str(&permission, "id").expect("permission request id");
        if respond_with_error {
            c.respond_error(&permission_id);
        } else {
            c.raw(&format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":\"{permission_id}\",\"result\":{{\"outcome\":{{\"outcome\":\"cancelled\"}}}}}}"
            ));
        }
        c.wait_input("\"choiceId\": \"c-deny\"", Duration::from_secs(15));
        c.wait_stderr(log_text, Duration::from_secs(15));
        match notice_text {
            Some(notice_text) => {
                let notice = c.wait_for(notice_text, Duration::from_secs(15));
                assert!(
                    notice.contains("\"sessionUpdate\":\"agent_message_chunk\""),
                    "fallback deny must be explained in the transcript: {notice}"
                );
            }
            None => {
                std::thread::sleep(Duration::from_millis(500));
                let frames = c
                    .frames
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .join("\n");
                assert!(
                    !frames.contains("Permission denied"),
                    "a cancelled reply needs no deny notice: {frames}"
                );
            }
        }
        let input = std::fs::read_to_string(format!("{}.input", c.fake_log)).unwrap();
        let decisions: Vec<&str> = input
            .lines()
            .filter(|line| line.contains("\"approvalId\""))
            .collect();
        assert_eq!(decisions.len(), 1, "one fallback decision: {input}");
        assert!(decisions[0].contains("\"choiceId\": \"c-deny\""));
        assert!(
            !decisions[0].contains("\"feedback\""),
            "a fallback deny carries no feedback: {}",
            decisions[0]
        );
        c.finish();
    }
}

#[test]
fn prompt_while_approval_pending_is_held_locally() {
    // A follow-up prompt (the screenshot's "try again") sent before the
    // permission is answered must not reach the host as a second
    // turn/start: fresh human input against an unresolved decision stage is
    // exactly what the host rejects as an unrecorded human resolution.
    let mut c = Client::spawn("approval_hang", &[]);
    let sid = c.new_session(1, "");
    let _pid = c.prompt(&sid, "do it");
    let perm = c.wait_for("request_permission", Duration::from_secs(15));
    assert!(perm.contains(&sid), "permission for our session: {perm}");
    let retry = c.prompt(&sid, "try again");
    let err = c.wait_for(&format!("\"id\":{retry}"), Duration::from_secs(15));
    assert!(err.contains("\"error\""), "held prompt must fail: {err}");
    assert!(
        err.contains("still pending") && err.contains("permission"),
        "held prompt must name the approval layer: {err}"
    );
    assert!(
        err.contains("ap-1"),
        "held prompt must name the blocking approval: {err}"
    );
    // The hold must be self-diagnosing on stderr, naming the approval.
    c.wait_stderr("held session/prompt", Duration::from_secs(15));
    let held = std::fs::read_to_string(&c.stderr_log).unwrap_or_default();
    assert!(
        held.contains("ap-1"),
        "hold log must name the blocking approval: {held}"
    );
    // Give the adapter a beat to (not) forward the prompt, then check.
    std::thread::sleep(Duration::from_millis(500));
    let seen = std::fs::read_to_string(&c.fake_log).unwrap_or_default();
    assert_eq!(
        seen.lines().filter(|l| *l == "turn/start").count(),
        1,
        "second turn/start must never reach the host; host saw:\n{seen}"
    );
    c.finish();
}

#[test]
fn steering_while_approval_pending_is_held_locally() {
    // Steered input is still fresh human input against the decision stage.
    let mut c = Client::spawn("approval_hang", &[]);
    let sid = c.new_session(2, "");
    let _pid = c.prompt(&sid, "do it");
    let perm = c.wait_for("request_permission", Duration::from_secs(15));
    assert!(perm.contains(&sid), "permission for our session: {perm}");
    let steer = c.req(
        "_session/steering",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"prompt\":[{{\"type\":\"text\",\"text\":\"try again\"}}]}}"
        ),
    );
    let err = c.wait_for(&format!("\"id\":{steer}"), Duration::from_secs(15));
    assert!(err.contains("\"error\""), "held steering must fail: {err}");
    assert!(
        err.contains("still pending") && err.contains("permission"),
        "held steering must name the approval layer: {err}"
    );
    c.wait_stderr("held _session/steering", Duration::from_secs(15));
    std::thread::sleep(Duration::from_millis(500));
    let seen = std::fs::read_to_string(&c.fake_log).unwrap_or_default();
    assert_eq!(
        seen.lines().filter(|l| *l == "turn/start").count(),
        1,
        "steering must not start a second turn at the host; host saw:\n{seen}"
    );
    c.finish();
}

#[test]
fn approval_without_choices_fails_closed_without_surfacing() {
    // No choices means nothing the client could honestly answer: the
    // adapter must cancel the turn rather than strand the host approval
    // with no verdict and no visible permission.
    let mut c = Client::spawn("approval_hang", &[("FAKE_APPROVAL_CHOICES", "empty")]);
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "do it");
    let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        done.contains("cancelled"),
        "choiceless approval must cancel the turn, not hang: {done}"
    );
    c.wait_log("turn/cancel", Duration::from_secs(15));
    // An unanswerable permission must never be shown.
    std::thread::sleep(Duration::from_millis(500));
    let frames = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    assert!(
        !frames.contains("request_permission"),
        "must not surface an unanswerable permission: {frames}"
    );
    c.finish();
}

#[test]
fn resource_link_inlines_workspace_text() {
    let mut c = Client::spawn("quiet", &[]);
    let dir = std::env::temp_dir().join(format!("acp-res-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("tmpdir");
    // Percent-encoded name exercises URI decoding + workspace confinement.
    std::fs::write(dir.join("sp ace.txt"), "secret file text").expect("write");
    std::fs::write(dir.join("context.json"), "json resource text").expect("write");
    let path = dir
        .join("sp%20ace.txt")
        .to_str()
        .unwrap()
        .replace('\\', "/");
    let uri = if cfg!(windows) {
        format!("file:///{path}")
    } else {
        format!("file://{path}")
    };
    let json_uri = uri.replace("sp%20ace.txt", "context.json");
    let init = c.req("initialize", "{\"protocolVersion\":1}");
    c.wait_for(&format!("\"id\":{init}"), Duration::from_secs(15));
    c.notify("initialized", "{}");
    let cwd = serde_json::to_string(&dir).expect("serialize workspace path");
    let id = c.req("session/new", &format!("{{\"cwd\":{cwd}}}"));
    c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    // Re-read the session id from the accumulated frames.
    let log = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    let sid = extract_str(
        log.lines()
            .find(|l| l.contains(&format!("\"id\":{id}")))
            .unwrap(),
        "sessionId",
    )
    .expect("sessionId");
    let pid = c.req(
        "session/prompt",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"prompt\":[\
             {{\"type\":\"resource_link\",\"uri\":\"{uri}\",\"name\":\"notes\"}},\
             {{\"type\":\"resource_link\",\"uri\":\"{json_uri}\",\"name\":\"context\",\"mimeType\":\"application/json\"}}]}}"
        ),
    );
    // Prompt accepted (v1 answers at the terminal, which never comes in
    // quiet mode); the host must have received the inlined text.
    let _pid = pid;
    c.wait_input("secret file text", Duration::from_secs(15));
    c.wait_input("json resource text", Duration::from_secs(15));
    c.finish();
}

#[test]
fn untyped_source_resources_are_inlined() {
    let mut c = Client::spawn("quiet", &[]);
    let root = std::path::Path::new(&c.fake_log)
        .parent()
        .unwrap()
        .join("workspace");
    std::fs::create_dir_all(&root).unwrap();
    let sid = c.new_session_at(1, &root, &[]);
    for name in ["notes.go", "Makefile", "page.html", "data.csv"] {
        let marker = format!("resource-content-{name}");
        std::fs::write(root.join(name), &marker).unwrap();
        let params = serde_json::json!({"sessionId":sid,"prompt":[{"type":"resource_link","uri":root.join(name),"name":name}]});
        c.req("session/prompt", &params.to_string());
        c.wait_input(&marker, Duration::from_secs(15));
    }
    c.finish();
}

#[cfg(unix)]
#[test]
fn session_list_matches_workspace_symlink_aliases() {
    let mut c = Client::spawn("quiet", &[]);
    let base = std::path::Path::new(&c.fake_log)
        .parent()
        .unwrap()
        .to_path_buf();
    let root = base.join("workspace");
    let extra = base.join("extra");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&extra).unwrap();
    let alias = base.join("alias");
    std::os::unix::fs::symlink(&base, &alias).unwrap();
    let sid = c.new_session_at(1, &root, &[&extra]);
    for (cwd, additional) in [
        (alias.join("workspace"), extra.clone()),
        (root, alias.join("extra")),
    ] {
        let params = serde_json::json!({"cwd":cwd,"additionalDirectories":[additional]});
        let id = c.req("session/list", &params.to_string());
        let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
        assert!(
            frame.contains(&sid),
            "equivalent workspace filter hid session: {frame}"
        );
    }
    c.finish();
}

#[test]
fn an_image_without_data_is_refused_before_the_host() {
    // ACP requires an image block's `data` and `mimeType`; a block that
    // only names a file does not fit the schema, so the SDK refuses the
    // prompt and no turn starts.
    let mut c = Client::spawn("quiet", &[]);
    let sid = c.new_session(1, "");
    let id = c.req(
        "session/prompt",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"prompt\":[{{\"type\":\"image\",\"uri\":\"file:///tmp/photo.jpg\"}}]}}"
        ),
    );
    let refused = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(refused.contains("\"code\":-32602"), "{refused}");
    assert!(host_requests(&c, "turn/start").is_empty());
    c.finish();
}

#[cfg(unix)]
#[test]
fn additional_roots_are_confined_consistently_across_protocol_versions() {
    use std::os::unix::fs::symlink;

    let base = std::env::temp_dir().join(format!(
        "acp-multi-root-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let primary = base.join("primary");
    let nested = primary.join("nested");
    let unrelated = base.join("unrelated");
    let linked_target = base.join("linked-target");
    let linked_root = base.join("linked-root");
    let denied = base.join("denied");
    for dir in [&nested, &unrelated, &linked_target, &denied] {
        std::fs::create_dir_all(dir).expect("test root");
    }
    std::fs::write(nested.join("nested.txt"), "nested-root-text").unwrap();
    std::fs::write(primary.join("normalized.txt"), "normalized-root-text").unwrap();
    std::fs::write(primary.join("CaseFile.txt"), "case-normalized-text").unwrap();
    std::fs::write(unrelated.join("sp ace.txt"), "unrelated-root-text").unwrap();
    std::fs::write(linked_target.join("linked.txt"), "symlink-root-text").unwrap();
    std::fs::write(denied.join("escape.txt"), "must-not-expand").unwrap();
    std::fs::write(denied.join("hard-source.txt"), "hard-link-text").unwrap();
    std::fs::write(primary.join("binary.txt"), b"binary-resource-secret\0tail").unwrap();
    std::fs::write(primary.join("untyped.bin"), b"untyped-binary-secret\0tail").unwrap();
    symlink(&linked_target, &linked_root).expect("symlinked root");
    symlink(denied.join("escape.txt"), primary.join("escape-link.txt")).expect("escaping symlink");
    std::fs::hard_link(
        denied.join("hard-source.txt"),
        primary.join("hard-link.txt"),
    )
    .expect("hard link into root");

    for ver in [1, 2] {
        let mut c = Client::spawn("quiet", &[("MUSE_ALLOW_UNSCOPED_READS", "0")]);
        let sid = c.new_session_at(
            ver,
            &primary,
            // Exercise nested, repeated, unrelated, and symlinked roots.
            &[&nested, &nested, &primary, &unrelated, &linked_root],
        );
        let list_id = c.req(
            "session/list",
            &format!(
                "{{\"cwd\":\"{}\",\"additionalDirectories\":[\"{}\",\"{}\",\"{}\",\"{}\",\"{}\"]}}",
                primary.display(),
                nested.display(),
                nested.display(),
                primary.display(),
                unrelated.display(),
                linked_root.display()
            ),
        );
        let listed = c.wait_for(&format!("\"id\":{list_id}"), Duration::from_secs(15));
        assert!(
            listed.contains(&format!("\"sessionId\":\"{sid}\""))
                && listed.contains("\"additionalDirectories\":["),
            "ACP v{ver} list omitted its active root set: {listed}"
        );
        let encoded_unrelated = unrelated.join("sp%20ace.txt");
        let prompt = format!(
            "{{\"sessionId\":\"{sid}\",\"prompt\":[\
             {{\"type\":\"resource_link\",\"uri\":\"{}\",\"name\":\"nested\"}},\
             {{\"type\":\"resource_link\",\"uri\":\"file://{}/%2E%2E/normalized.txt\",\"name\":\"normalized\"}},\
             {{\"type\":\"resource_link\",\"uri\":\"file://{}\",\"name\":\"unrelated\"}},\
             {{\"type\":\"resource_link\",\"uri\":\"{}\",\"name\":\"linked-root\"}},\
             {{\"type\":\"resource_link\",\"uri\":\"{}\",\"name\":\"hard-link\"}},\
             {{\"type\":\"resource_link\",\"uri\":\"{}\",\"name\":\"binary\"}},\
             {{\"type\":\"resource_link\",\"uri\":\"{}\",\"name\":\"untyped-binary\"}},\
             {{\"type\":\"resource_link\",\"uri\":\"{}\",\"name\":\"escape\"}}]}}",
            nested.join("nested.txt").display(),
            nested.display(),
            encoded_unrelated.display(),
            linked_root.join("linked.txt").display(),
            primary.join("hard-link.txt").display(),
            primary.join("binary.txt").display(),
            primary.join("untyped.bin").display(),
            primary.join("escape-link.txt").display(),
        );
        c.req("session/prompt", &prompt);
        c.wait_input("hard-link-text", Duration::from_secs(15));
        let input = std::fs::read_to_string(format!("{}.input", c.fake_log)).unwrap();
        for expected in [
            "nested-root-text",
            "normalized-root-text",
            "unrelated-root-text",
            "symlink-root-text",
            "hard-link-text",
        ] {
            assert!(
                input.contains(expected),
                "ACP v{ver} omitted {expected}: {input}"
            );
        }
        assert!(
            !input.contains("must-not-expand"),
            "ACP v{ver} followed a symlink outside every approved root: {input}"
        );
        assert!(
            !input.contains("binary-resource-secret"),
            "ACP v{ver} expanded binary content as text: {input}"
        );
        assert!(
            !input.contains("untyped-binary-secret"),
            "ACP v{ver} expanded an untyped binary link: {input}"
        );
        c.req(
            "session/prompt",
            &format!(
                "{{\"sessionId\":\"{sid}\",\"prompt\":[{{\"type\":\"resource_link\",\"uri\":\"{}\",\"name\":\"outside-hard-link-name\"}}]}}",
                denied.join("hard-source.txt").display()
            ),
        );
        c.wait_input("outside-hard-link-name", Duration::from_secs(15));
        let input = std::fs::read_to_string(format!("{}.input", c.fake_log)).unwrap();
        let last_prompt = input.lines().last().unwrap_or_default();
        assert!(
            !last_prompt.contains("hard-link-text"),
            "ACP v{ver} authorized an out-of-root hard-link name: {last_prompt}"
        );
        let alternate_case = primary.join("casefile.txt");
        if alternate_case.exists() {
            c.req(
                "session/prompt",
                &format!(
                    "{{\"sessionId\":\"{sid}\",\"prompt\":[{{\"type\":\"resource_link\",\"uri\":\"{}\",\"name\":\"case\"}}]}}",
                    alternate_case.display()
                ),
            );
            c.wait_input("case-normalized-text", Duration::from_secs(15));
        }
        c.finish();
    }
}

#[test]
fn malformed_file_uri_percent_escapes_are_rejected() {
    let mut c = Client::spawn("quiet", &[]);
    let sid = c.new_session(1, "");
    for uri in ["file:///tmp/bad%", "file:///tmp/bad%GG"] {
        let id = c.req(
            "session/prompt",
            &format!(
                "{{\"sessionId\":\"{sid}\",\"prompt\":[{{\"type\":\"resource_link\",\"uri\":\"{uri}\",\"name\":\"bad\"}}]}}"
            ),
        );
        let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
        assert!(
            frame.contains("\"error\"") && frame.contains("percent escape"),
            "malformed URI must fail before reaching the host: {frame}"
        );
    }
    c.finish();
}

#[test]
fn resume_omission_drops_previously_active_additional_roots() {
    let mut c = Client::spawn("quiet", &[]);
    let base = std::path::Path::new(&c.fake_log)
        .parent()
        .expect("fake log parent");
    let primary = base.join("workspace");
    let additional = base.join("additional");
    std::fs::create_dir_all(&primary).unwrap();
    std::fs::create_dir_all(&additional).unwrap();
    let sid = c.new_session_at(1, &primary, &[&additional]);
    let resume_id = c.req(
        "session/resume",
        &serde_json::json!({"sessionId":sid,"cwd":primary}).to_string(),
    );
    let resumed = c.wait_for(&format!("\"id\":{resume_id}"), Duration::from_secs(15));
    assert!(resumed.contains("\"result\""), "resume failed: {resumed}");
    let list_id = c.req(
        "session/list",
        &serde_json::json!({"cwd":primary}).to_string(),
    );
    let listed = c.wait_for(&format!("\"id\":{list_id}"), Duration::from_secs(15));
    let frame: serde_json::Value = serde_json::from_str(&listed).unwrap();
    let row = frame["result"]["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["sessionId"] == sid)
        .expect("owned session listed");
    assert_eq!(row["cwd"], primary.to_str().unwrap());
    // No extra roots: the SDK leaves the empty list out.
    assert!(
        row.get("additionalDirectories").is_none(),
        "resume implicitly restored an omitted root: {listed}"
    );
    c.finish();
}

#[test]
fn unscoped_resource_expansion_requires_a_truthy_override() {
    for (value, expands) in [("0", false), ("true", true)] {
        let mut c = Client::spawn("quiet", &[("MUSE_ALLOW_UNSCOPED_READS", value)]);
        let primary = std::path::Path::new(&c.fake_log)
            .parent()
            .unwrap()
            .join("workspace");
        let outside = primary.parent().unwrap().join("outside.txt");
        std::fs::create_dir_all(&primary).unwrap();
        std::fs::write(&outside, "explicit-unscoped-text").unwrap();
        let sid = c.new_session_at(1, &primary, &[]);
        c.req(
            "session/prompt",
            &serde_json::json!({"sessionId":sid,"prompt":[{"type":"resource_link","uri":outside,"name":"outside-resource"}]}).to_string(),
        );
        c.wait_input("outside-resource", Duration::from_secs(15));
        let input = std::fs::read_to_string(format!("{}.input", c.fake_log)).unwrap();
        assert_eq!(
            input.contains("explicit-unscoped-text"),
            expands,
            "override value {value:?} produced the wrong confinement behavior: {input}"
        );
        c.finish();
    }
}

#[test]
fn embedded_blob_resource_is_rejected() {
    let mut c = Client::spawn("quiet", &[]);
    let sid = c.new_session(1, "");
    let id = c.req(
        "session/prompt",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"prompt\":[{{\"type\":\"resource\",\"resource\":{{\"uri\":\"u\",\"mimeType\":\"application/octet-stream\",\"blob\":\"AA==\"}}}}]}}"
        ),
    );
    let done = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(
        done.contains("\"error\"") && done.contains("blob"),
        "blob rejected explicitly: {done}"
    );
    c.finish();
}

#[test]
fn malformed_json_is_rejected_and_survived() {
    let mut c = Client::spawn("happy", &[]);
    c.raw("{\"jsonrpc\":\"2.0\",\"id\":01,\"method\":\"initialize\",\"params\":{}}");
    let err = c.wait_for("-32700", Duration::from_secs(15));
    assert!(err.contains("\"error\""), "parse error: {err}");
    // The adapter is still alive for well-formed frames.
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "hi");
    let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(done.contains("end_turn"), "terminal: {done}");
    c.finish();
}

/// Standard base64, for matching ACP terminal output bytes.
fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let n = (chunk[0] as u32) << 16
            | (*chunk.get(1).unwrap_or(&0) as u32) << 8
            | *chunk.get(2).unwrap_or(&0) as u32;
        for (i, shift) in [18, 12, 6, 0].into_iter().enumerate() {
            out.push(if i <= chunk.len() {
                T[((n >> shift) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    out
}

#[test]
fn json_rpc_batches_are_refused_in_both_versions() {
    for ver in [1, 2] {
        let mut c = Client::spawn("happy", &[]);
        c.new_session(ver, "");
        // ACP forbids JSON-RPC batches. The SDK answers any array, empty or
        // not, with one Invalid Request error and runs none of its entries.
        for batch in [
            "[]",
            r#"[{"jsonrpc":"2.0","id":"batch-a","method":"session/list","params":{}}]"#,
        ] {
            let before = c.frames.lock().unwrap_or_else(|p| p.into_inner()).len();
            c.raw(batch);
            let start = Instant::now();
            let refused = loop {
                let frames = c.frames.lock().unwrap_or_else(|p| p.into_inner());
                if let Some(frame) = frames[before..]
                    .iter()
                    .find(|frame| frame.contains("batches are not supported"))
                {
                    break frame.clone();
                }
                drop(frames);
                assert!(
                    start.elapsed() < Duration::from_secs(15),
                    "v{ver} batch {batch} was not refused"
                );
                std::thread::sleep(Duration::from_millis(20));
            };
            let refused: serde_json::Value = serde_json::from_str(&refused).expect("error JSON");
            assert_eq!(refused["id"], serde_json::Value::Null, "{refused}");
            assert_eq!(refused["error"]["code"], -32600, "{refused}");
        }
        let frames = c
            .frames
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .join("\n");
        assert!(
            !frames.contains("\"batch-a\""),
            "the entry did not run: {frames}"
        );
        drop(frames);
        // The connection stays usable.
        let id = c.req("session/list", "{}");
        c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
        c.finish();
    }
}

#[test]
fn invalid_initialize_protocol_versions_do_not_launch_the_host() {
    for (label, params) in [
        ("missing", r#"{}"#),
        ("null params", r#"null"#),
        ("null version", r#"{"protocolVersion":null}"#),
        ("string version", r#"{"protocolVersion":"2"}"#),
        ("negative version", r#"{"protocolVersion":-1}"#),
        ("out of range version", r#"{"protocolVersion":65536}"#),
    ] {
        let mut c = Client::spawn("quiet", &[]);
        let id = c.req("initialize", params);
        let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
        let reply: serde_json::Value =
            serde_json::from_str(&frame).expect("initialize response JSON");
        assert_eq!(
            reply["error"]["code"], -32602,
            "{label} protocolVersion must be invalid params: {frame}"
        );
        assert!(
            !std::path::Path::new(&c.fake_log).exists(),
            "{label} protocolVersion launched the host: {frame}"
        );
        c.finish();
    }
}

#[test]
fn v2_initialize_requires_well_formed_info_before_launching_the_host() {
    for (label, params) in [
        ("missing", r#"{"protocolVersion":2}"#),
        ("null", r#"{"protocolVersion":2,"info":null}"#),
        ("missing fields", r#"{"protocolVersion":2,"info":{}}"#),
        (
            "non-string name",
            r#"{"protocolVersion":2,"info":{"name":7,"version":"1.0.0"}}"#,
        ),
    ] {
        let mut c = Client::spawn("quiet", &[]);
        let id = c.req("initialize", params);
        let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
        let reply: serde_json::Value =
            serde_json::from_str(&frame).expect("initialize response JSON");
        assert_eq!(
            reply["error"]["code"], -32602,
            "v2 info {label} must be invalid params: {frame}"
        );
        assert!(
            !std::path::Path::new(&c.fake_log).exists(),
            "v2 info {label} launched the host: {frame}"
        );
        c.finish();
    }
}

#[test]
fn initialize_selects_the_highest_supported_version_at_or_below_the_request() {
    let params = r#"{"protocolVersion":65535,"info":{"name":"client","version":"1.0.0"}}"#;
    let mut c = Client::spawn("quiet", &[]);
    let id = c.req("initialize", params);
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    let reply: serde_json::Value = serde_json::from_str(&frame).expect("initialize response JSON");
    assert_eq!(
        reply["result"]["protocolVersion"], 2,
        "a request above the supported range must select the highest supported version: {frame}"
    );
    c.finish();
}

#[test]
fn initialize_version_zero_falls_back_to_v1() {
    // The SDK selects v2 only for a request at or above v2; any lower
    // version gets ACP v1's fallback to the latest version it supports.
    let params = r#"{"protocolVersion":0,"info":{"name":"client","version":"1.0.0"}}"#;
    let mut c = Client::spawn("quiet", &[]);
    let id = c.req("initialize", params);
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    let reply: serde_json::Value = serde_json::from_str(&frame).expect("initialize response JSON");
    assert_eq!(reply["result"]["protocolVersion"], 1, "{frame}");
    c.finish();
}

#[test]
fn invalid_session_roots_are_rejected() {
    let mut c = Client::spawn("happy", &[]);
    let init = c.req("initialize", &initialize_params(2, ""));
    c.wait_for(&format!("\"id\":{init}"), Duration::from_secs(15));
    c.notify("initialized", "{}");

    for params in [
        "{\"cwd\":\"relative\"}",
        "{\"cwd\":\"/tmp\",\"additionalDirectories\":[\"relative\"]}",
        "{\"cwd\":\"/tmp\",\"additionalDirectories\":[\"\"]}",
        "{\"cwd\":\"/tmp\",\"additionalDirectories\":[7]}",
    ] {
        let id = c.req("session/new", params);
        let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
        assert!(frame.contains("\"error\""), "request must fail: {frame}");
    }

    let seen = std::fs::read_to_string(&c.fake_log).unwrap_or_default();
    assert!(
        !seen.lines().any(|line| line == "session/start"),
        "invalid requests must not reach the host: {seen}"
    );
    c.finish();
}

#[test]
fn approval_mode_mismatch_fails_session_new() {
    // Operator asked for auto but the host folded promptUnmatched: the
    // session must fail, not silently run under the wrong posture.
    let mut c = Client::spawn("quiet", &[("MUSE_APPROVAL_MODE", "allowAll")]);
    let init = c.req("initialize", "{\"protocolVersion\":1}");
    let frame = c.wait_for(&format!("\"id\":{init}"), Duration::from_secs(15));
    assert!(frame.contains("\"result\""), "init failed: {frame}");
    c.notify("initialized", "{}");
    let id = c.req("session/new", &format!("{{\"cwd\":{}}}", temp_cwd_json()));
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(
        frame.contains("not applied"),
        "mismatch must fail loudly: {frame}"
    );
    c.finish();
}

#[test]
fn bogus_approval_mode_fails_session_new_atomically() {
    let mut c = Client::spawn("happy", &[("MUSE_APPROVAL_MODE", "bogus-mode")]);
    let init = c.req("initialize", "{\"protocolVersion\":1}");
    let frame = c.wait_for(&format!("\"id\":{init}"), Duration::from_secs(15));
    assert!(frame.contains("\"result\""), "init failed: {frame}");
    c.notify("initialized", "{}");
    let id = c.req("session/new", &format!("{{\"cwd\":{}}}", temp_cwd_json()));
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"error\""),
        "bogus mode must fail, not fall back: {frame}"
    );
    c.finish();
}

#[test]
fn validated_schema_logs_machine_readable_compat_lines() {
    let mut c = Client::spawn("quiet", &[]);
    c.initialize(1, "");
    c.wait_stderr(
        &format!(
            "schema-compat adapter={} host=muse-session-server-fixture/0.0.0-fixture",
            env!("CARGO_PKG_VERSION")
        ),
        Duration::from_secs(10),
    );
    c.wait_stderr("schema_version=1", Duration::from_secs(10));
    c.wait_stderr("status=tested", Duration::from_secs(10));
    c.wait_stderr(
        "host-ready server=muse-session-server-fixture/0.0.0-fixture",
        Duration::from_secs(10),
    );
    c.finish();
}

#[test]
fn unknown_schema_fingerprint_degrades_without_blocking() {
    let mut c = Client::spawn("quiet", &[("FAKE_FINGERPRINT", "sha256:deadbeefdeadbeef")]);
    c.initialize(1, "");
    c.wait_stderr("status=unknown", Duration::from_secs(10));
    c.wait_stderr(
        "fingerprint=sha256:deadbeefdeadbeef",
        Duration::from_secs(10),
    );
    c.finish();
}

#[test]
fn an_unknown_fingerprint_at_the_vendored_epoch_is_additive() {
    // Muse 1.4.23 reports its compatibility epoch. A fingerprint the adapter
    // has not recorded at the vendored epoch differs only additively, so it
    // degrades instead of reading as unknown, and still runs.
    let mut c = Client::spawn(
        "quiet",
        &[
            ("FAKE_FINGERPRINT", "sha256:deadbeefdeadbeef"),
            ("FAKE_COMPATIBILITY_EPOCH", "0"),
        ],
    );
    let _sid = c.new_session(1, "");
    c.wait_stderr(
        "schema_version=1 compatibility_epoch=0 fingerprint=sha256:deadbeefdeadbeef status=degraded detail=unrecorded fingerprint at the vendored compatibility epoch; every stable difference is additive",
        Duration::from_secs(10),
    );
    c.finish();
}

#[test]
fn an_unknown_fingerprint_past_a_declared_breaking_advance_is_named() {
    let mut c = Client::spawn(
        "quiet",
        &[
            ("FAKE_FINGERPRINT", "sha256:deadbeefdeadbeef"),
            ("FAKE_COMPATIBILITY_EPOCH", "1"),
        ],
    );
    // Loud, not fatal: the session still starts.
    let _sid = c.new_session(1, "");
    c.wait_stderr("compatibility_epoch=1 ", Duration::from_secs(10));
    c.wait_stderr(
        "status=unknown detail=unrecorded fingerprint across a declared non-additive advance",
        Duration::from_secs(10),
    );
    c.finish();
}

#[test]
fn a_malformed_compatibility_epoch_reads_as_absent() {
    let mut c = Client::spawn(
        "quiet",
        &[
            ("FAKE_FINGERPRINT", "sha256:deadbeefdeadbeef"),
            ("FAKE_COMPATIBILITY_EPOCH", "\"zero\""),
        ],
    );
    c.initialize(1, "");
    c.wait_stderr(
        "compatibility_epoch=absent fingerprint=sha256:deadbeefdeadbeef status=unknown detail=no compatibility decision recorded",
        Duration::from_secs(10),
    );
    c.finish();
}

#[test]
fn sdk_manifest_fingerprint_is_the_1_4_32_surface() {
    // The vendored stable bundle is the 1.4.32-R10975.1 canary build's own
    // export, and that build's release manifest publishes this digest.
    let mut c = Client::spawn(
        "quiet",
        &[
            (
                "FAKE_FINGERPRINT",
                "sha256:022acea0c0f8bafbacdbe79d2eae091330a14ec599b4821bf5968a850315c554",
            ),
            ("FAKE_COMPATIBILITY_EPOCH", "0"),
        ],
    );
    c.initialize(1, "");
    c.wait_stderr("status=tested", Duration::from_secs(10));
    c.wait_stderr(
        "validated against live host 1.4.32-R10975.1; the 1.4.32 canary export",
        Duration::from_secs(10),
    );
    c.finish();
}

#[test]
fn the_1_4_28_fingerprint_stays_tested() {
    let mut c = Client::spawn(
        "quiet",
        &[(
            "FAKE_FINGERPRINT",
            "sha256:ae5eb5f0dea7d3019da71f157f9e703120d4d43648fdd367bef9d15218e21ed5",
        )],
    );
    c.initialize(1, "");
    c.wait_stderr("status=tested", Duration::from_secs(10));
    c.wait_stderr(
        "validated against live host 1.4.28-R10562.1; the previously vendored SDK 98e9647 surface",
        Duration::from_secs(10),
    );
    c.finish();
}

#[test]
fn the_1_4_26_fingerprint_stays_tested() {
    let mut c = Client::spawn(
        "quiet",
        &[(
            "FAKE_FINGERPRINT",
            "sha256:8f4061022347a35a74dd7280ee3871006f512750a0c9ddc4d762778e9deeca54",
        )],
    );
    c.initialize(1, "");
    c.wait_stderr("status=tested", Duration::from_secs(10));
    c.wait_stderr(
        "validated against live host 1.4.26-R9515.1; the previously vendored 1.4.26 canary export",
        Duration::from_secs(10),
    );
    c.finish();
}

#[test]
fn the_1_4_23_fingerprint_stays_tested() {
    let mut c = Client::spawn(
        "quiet",
        &[(
            "FAKE_FINGERPRINT",
            "sha256:b7fb9137267aa35c92424df37a5ac56287006a0e546b197bf0930d593fecbdb1",
        )],
    );
    c.initialize(1, "");
    c.wait_stderr("status=tested", Duration::from_secs(10));
    c.wait_stderr(
        "validated against live host 1.4.23-R8977.1; the previously vendored SDK 5fc95e5 surface",
        Duration::from_secs(10),
    );
    c.finish();
}

#[test]
fn the_1_4_20_fingerprint_stays_tested() {
    let mut c = Client::spawn(
        "quiet",
        &[(
            "FAKE_FINGERPRINT",
            "sha256:283b1b125dcc9172928fb5d6711a92a353796d030a7c186988ed527a13cf07f0",
        )],
    );
    c.initialize(1, "");
    c.wait_stderr("status=tested", Duration::from_secs(10));
    c.wait_stderr(
        "validated against live host 1.4.20-R8619.1; the previously vendored SDK 649ca21 surface",
        Duration::from_secs(10),
    );
    c.finish();
}

#[test]
fn the_1_4_18_fingerprint_stays_tested() {
    let mut c = Client::spawn(
        "quiet",
        &[(
            "FAKE_FINGERPRINT",
            "sha256:77dda18550adef14e257b015fe4e6490b722723f7d526df5ba4867939fff68a3",
        )],
    );
    c.initialize(1, "");
    c.wait_stderr("status=tested", Duration::from_secs(10));
    c.wait_stderr(
        "validated against live host 1.4.18-R8587.1; the previously vendored 1.4.18 export",
        Duration::from_secs(10),
    );
    c.finish();
}

#[test]
fn the_1_4_15_fingerprint_stays_tested() {
    let mut c = Client::spawn(
        "quiet",
        &[(
            "FAKE_FINGERPRINT",
            "sha256:ef311d2dbf051ed9114556e14ad3980eb515104baa3409306a6817082a61d8cd",
        )],
    );
    c.initialize(1, "");
    c.wait_stderr("status=tested", Duration::from_secs(10));
    c.wait_stderr(
        "validated against live host 1.4.15-R8339.1; the previously vendored SDK 07e1548 surface",
        Duration::from_secs(10),
    );
    c.finish();
}

#[test]
fn the_1_4_14_fingerprint_stays_tested() {
    let mut c = Client::spawn(
        "quiet",
        &[(
            "FAKE_FINGERPRINT",
            "sha256:c94c3d1f2f51e6424074b9ec43eac3eedcf532d3dcd77351ec1383a87d3049c6",
        )],
    );
    c.initialize(1, "");
    c.wait_stderr("status=tested", Duration::from_secs(10));
    c.wait_stderr(
        "validated against live host 1.4.14-R7309.1; the previously vendored SDK a45cb67 surface",
        Duration::from_secs(10),
    );
    c.finish();
}

#[test]
fn host_feature_gates_follow_the_reported_muse_version() {
    // Features are gated on `serverInfo.version`, not on the fingerprint
    // table, and `session/delete` also needs a durable host. Muse 1.4.3
    // dropped `session/delete`, so it stays off from that release on.
    for (version, durability, want) in [
        (
            None,
            None,
            "0.0.0-fixture session_delete=false workspace_roots=false session_cost=false",
        ),
        (
            Some("1.3.0"),
            None,
            "1.3.0 session_delete=false workspace_roots=false session_cost=false",
        ),
        (
            Some("1.4.1"),
            Some("durable"),
            "1.4.1 session_delete=true workspace_roots=true session_cost=false",
        ),
        (
            Some("1.4.2-R4684.1"),
            None,
            "1.4.2-R4684.1 session_delete=true workspace_roots=true session_cost=true",
        ),
        (
            Some("1.4.3-R5018.1"),
            Some("durable"),
            "1.4.3-R5018.1 session_delete=false workspace_roots=true session_cost=true",
        ),
        (
            Some("1.4.4-R5419.1"),
            Some("durable"),
            "1.4.4-R5419.1 session_delete=false workspace_roots=true session_cost=true",
        ),
        (
            Some("1.10.0"),
            None,
            "1.10.0 session_delete=false workspace_roots=true session_cost=true",
        ),
        (
            Some("1.4.2"),
            Some("ephemeral"),
            "1.4.2 session_delete=false workspace_roots=true session_cost=true",
        ),
    ] {
        let mut env = Vec::new();
        if let Some(version) = version {
            env.push(("FAKE_SERVER_VERSION", version));
        }
        if let Some(durability) = durability {
            env.push(("FAKE_SESSION_DURABILITY", durability));
        }
        let mut c = Client::spawn("quiet", &env);
        c.initialize(1, "");
        c.wait_stderr(
            &format!("host-features server=muse-session-server-fixture/{want}"),
            Duration::from_secs(10),
        );
        c.finish();
    }
}

#[test]
fn host_sandbox_facts_are_logged_without_inventing_a_reason() {
    // Muse 1.4.7 reports whether it can enforce its sandbox on `initialize`.
    // Absent and unrecognized values read as unknown, a reason is reported
    // only beside `unavailable`, and only `unavailable` warns.
    for (availability, reason, want, warns) in [
        ("available", "", "availability=available reason=none", false),
        (
            "unavailable",
            "userNamespacesDenied",
            "availability=unavailable reason=userNamespacesDenied",
            true,
        ),
        (
            "unavailable",
            "bubblewrapUnavailable",
            "availability=unavailable reason=bubblewrapUnavailable",
            true,
        ),
        (
            "unavailable",
            "setupRequired",
            "availability=unavailable reason=setupRequired",
            true,
        ),
        (
            "unavailable",
            "",
            "availability=unavailable reason=none",
            true,
        ),
        (
            "unavailable",
            "seccompDenied",
            "availability=unavailable reason=unknown",
            true,
        ),
        ("", "", "availability=unknown reason=none", false),
        (
            "partial",
            "userNamespacesDenied",
            "availability=unknown reason=none",
            false,
        ),
    ] {
        let mut c = Client::spawn(
            "quiet",
            &[
                ("FAKE_SERVER_VERSION", "1.4.7-R6101.1"),
                ("FAKE_SANDBOX_AVAILABILITY", availability),
                ("FAKE_SANDBOX_UNAVAILABLE_REASON", reason),
            ],
        );
        c.initialize(1, "");
        c.wait_stderr(
            &format!("host-sandbox server=muse-session-server-fixture/1.4.7-R6101.1 {want}"),
            Duration::from_secs(10),
        );
        // Logged after the sandbox lines, so any warning is already written.
        c.wait_stderr("client MCP servers:", Duration::from_secs(10));
        let stderr = std::fs::read_to_string(&c.stderr_log).unwrap();
        let warning = stderr
            .lines()
            .find(|line| line.contains("cannot enforce its sandbox"));
        assert_eq!(
            warning.is_some(),
            warns,
            "{availability}/{reason}: {stderr}"
        );
        if let Some(warning) = warning {
            match reason {
                "" => assert!(!warning.contains("reason"), "{warning}"),
                "seccompDenied" => assert!(warning.contains("(reason: unknown)"), "{warning}"),
                known => assert!(warning.contains(&format!("(reason: {known})")), "{warning}"),
            }
        }
        c.finish();
    }
}

#[test]
fn support_bundle_reports_the_host_sandbox_facts() {
    let support = |env: &[(&str, &str)]| {
        let mut cmd = std::process::Command::new(adapter_bin());
        cmd.env("XDG_STATE_HOME", fresh_state_dir())
            .arg("--support")
            .env("MUSE_CLI", fixture())
            .env("FAKE_SCENARIO", "quiet");
        for (key, value) in env {
            cmd.env(key, value);
        }
        let out = cmd.output().expect("support bundle");
        assert!(out.status.success(), "support must succeed: {out:?}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let text = support(&[
        ("FAKE_SANDBOX_AVAILABILITY", "unavailable"),
        ("FAKE_SANDBOX_UNAVAILABLE_REASON", "bubblewrapUnavailable"),
    ]);
    assert!(
        text.contains(
            "support-host-sandbox server=muse-session-server-fixture/0.0.0-fixture availability=unavailable reason=bubblewrapUnavailable"
        ),
        "{text}"
    );
    let text = support(&[]);
    assert!(
        text.contains("availability=unknown reason=none"),
        "an older host's silence must read as unknown: {text}"
    );

    // A host that cannot start leaves a diagnostic, not a guessed answer,
    // and the bundle still succeeds.
    let text = support(&[("FAKE_SCENARIO", "support_exit")]);
    assert!(
        text.contains("support-host-sandbox status=unavailable"),
        "{text}"
    );
}

#[test]
fn session_delete_is_advertised_only_where_the_host_supports_it() {
    // ACP v1 advertises `session/delete` in agentCapabilities.
    // sessionCapabilities; v2 in capabilities.session. It needs Muse 1.4.1
    // or 1.4.2 and a durable host (a memory-only host has nothing to
    // delete); 1.4.3 dropped the method, so it stays hidden there too.
    for ver in [1u64, 2] {
        let mut c = Client::spawn("quiet", &[("FAKE_SERVER_VERSION", "1.4.2")]);
        let id = c.req("initialize", &initialize_params(ver, ""));
        let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
        assert!(
            frame.contains("\"delete\":{}"),
            "delete capability missing in v{ver}: {frame}"
        );
        c.finish();
    }
    for env in [
        vec![("FAKE_SERVER_VERSION", "1.3.0")],
        vec![
            ("FAKE_SERVER_VERSION", "1.4.2"),
            ("FAKE_SESSION_DURABILITY", "ephemeral"),
        ],
        vec![
            ("FAKE_SERVER_VERSION", "1.4.3-R5018.1"),
            ("FAKE_SESSION_DURABILITY", "durable"),
        ],
    ] {
        let mut c = Client::spawn("quiet", &env);
        let id = c.req("initialize", "{\"protocolVersion\":1}");
        let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
        assert!(
            !frame.contains("\"delete\":{}"),
            "delete advertised without host support: {frame}"
        );
        c.finish();
    }
}

/// A session id in the durable UUID shape `session/delete` requires. The
/// fixture's default session id ("msp-sess-1") is deliberately not a UUID:
/// MSP session ids are UUIDv7, and the adapter never asks a host to delete
/// anything else.
const DELETE_SESSION_ID: &str = "01a10c8b-5a52-7c3d-8b6e-1f2a3b4c5d6e";

#[test]
fn session_delete_waits_for_the_host_terminal_and_removes_the_session() {
    let mut c = Client::spawn(
        "quiet",
        &[
            ("FAKE_SERVER_VERSION", "1.4.2"),
            ("FAKE_SESSION_ID", DELETE_SESSION_ID),
            ("FAKE_DELETE_DELAY_MS", "400"),
        ],
    );
    let sid = c.new_session(1, "");
    assert_eq!(sid, DELETE_SESSION_ID);
    let del = c.req("session/delete", &format!("{{\"sessionId\":\"{sid}\"}}"));
    // The MSP admission ack is not the outcome. No ACP answer may arrive
    // before the host's deleteCompleted notification.
    std::thread::sleep(Duration::from_millis(150));
    {
        let frames = c.frames.lock().unwrap_or_else(|p| p.into_inner());
        assert!(
            !frames.iter().any(|f| f.contains(&format!("\"id\":{del}"))),
            "session/delete answered before the host terminal: {frames:?}"
        );
    }
    let done = c.wait_for(&format!("\"id\":{del}"), Duration::from_secs(15));
    assert!(done.contains("\"result\":{}"), "{done}");
    let list = c.req("session/list", "{}");
    let listed = c.wait_for(&format!("\"id\":{list}"), Duration::from_secs(15));
    assert!(
        !listed.contains(&sid),
        "deleted session still listed: {listed}"
    );
    let prompt = c.prompt(&sid, "still there?");
    let refused = c.wait_for(&format!("\"id\":{prompt}"), Duration::from_secs(15));
    assert!(refused.contains("unknown sessionId"), "{refused}");
    c.finish();
}

#[test]
fn session_delete_of_missing_or_already_deleted_sessions_succeeds() {
    let mut c = Client::spawn("quiet", &[("FAKE_SERVER_VERSION", "1.4.2")]);
    c.new_session(1, "");
    let ghost = c.req("session/delete", "{\"sessionId\":\"not-a-session\"}");
    let frame = c.wait_for(&format!("\"id\":{ghost}"), Duration::from_secs(15));
    assert!(frame.contains("\"result\":{}"), "{frame}");
    assert!(
        host_requests(&c, "session/delete").is_empty(),
        "a non-UUID session id must not reach the host"
    );
    c.finish();

    // A session another client already deleted is rejected at admission with
    // `session_deleted`; ACP wants that to succeed silently.
    let mut c = Client::spawn(
        "quiet",
        &[
            ("FAKE_SERVER_VERSION", "1.4.2"),
            ("FAKE_SESSION_ID", DELETE_SESSION_ID),
            ("FAKE_DELETE_REJECT", "session_deleted"),
        ],
    );
    let sid = c.new_session(1, "");
    let id = c.req("session/delete", &format!("{{\"sessionId\":\"{sid}\"}}"));
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(frame.contains("\"result\":{}"), "{frame}");
    c.finish();
}

#[test]
fn resume_of_a_deleted_session_reports_not_found() {
    let mut c = Client::spawn("quiet", &[("FAKE_RESUME_NOT_FOUND", "1")]);
    c.initialize(1, "");
    let id = c.req(
        "session/resume",
        &format!("{{\"sessionId\":\"{DELETE_SESSION_ID}\"}}"),
    );
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(
        frame.contains("-32002") && frame.contains("session not found (it may have been deleted)"),
        "{frame}"
    );
    c.finish();
}

#[test]
fn session_delete_of_an_unknown_uuid_uses_the_host_existence_check() {
    // Muse reports a never-existed id exactly like a real session the host
    // cannot prove it owns. The adapter then asks the host's own filtered
    // listing; a missing session succeeds silently.
    let mut c = Client::spawn(
        "quiet",
        &[
            ("FAKE_SERVER_VERSION", "1.4.2"),
            ("FAKE_SESSION_ID", DELETE_SESSION_ID),
            ("FAKE_DELETE_OUTCOME", "failed"),
            ("FAKE_DELETE_REASON", "ownershipUnavailable"),
        ],
    );
    c.new_session(1, "");
    let ghost = "01a10c8b-1111-7222-8333-444455556666";
    let id = c.req("session/delete", &format!("{{\"sessionId\":\"{ghost}\"}}"));
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(frame.contains("\"result\":{}"), "{frame}");
    let probes = host_requests(&c, "session/list");
    assert!(
        probes
            .iter()
            .any(|p| p.get("filter").and_then(|f| f.get("sessionId")).is_some()),
        "no sessionId existence probe: {probes:?}"
    );
    c.finish();
}

#[test]
fn session_delete_reports_an_existing_session_the_host_cannot_own() {
    let mut c = Client::spawn(
        "quiet",
        &[
            ("FAKE_SERVER_VERSION", "1.4.2"),
            ("FAKE_SESSION_ID", DELETE_SESSION_ID),
            ("FAKE_DELETE_OUTCOME", "failed"),
            ("FAKE_DELETE_REASON", "ownershipUnavailable"),
        ],
    );
    let sid = c.new_session(1, "");
    let id = c.req("session/delete", &format!("{{\"sessionId\":\"{sid}\"}}"));
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(frame.contains("-32603"), "{frame}");
    assert!(
        frame.contains("\"reason\":\"ownershipUnavailable\"")
            && frame.contains("\"physicalChange\":\"none\""),
        "typed evidence missing: {frame}"
    );
    assert!(frame.contains("cannot prove it owns"), "{frame}");
    assert!(!frame.contains("may already be removed"), "{frame}");
    c.finish();
}

#[test]
fn session_delete_reports_running_work_and_possible_data_loss() {
    let mut c = Client::spawn(
        "quiet",
        &[
            ("FAKE_SERVER_VERSION", "1.4.2"),
            ("FAKE_SESSION_ID", DELETE_SESSION_ID),
            ("FAKE_DELETE_OUTCOME", "failed"),
            ("FAKE_DELETE_REASON", "writerBusy"),
            ("FAKE_DELETE_PHYSICAL", "possible"),
        ],
    );
    let sid = c.new_session(1, "");
    let id = c.req("session/delete", &format!("{{\"sessionId\":\"{sid}\"}}"));
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(
        frame.contains("work is still running in it. Stop it and try again."),
        "{frame}"
    );
    assert!(
        frame.contains("Some of its data may already be removed."),
        "possible data loss must be said out loud: {frame}"
    );
    c.finish();
}

#[test]
fn session_delete_reports_a_host_busy_with_the_session() {
    let mut c = Client::spawn(
        "quiet",
        &[
            ("FAKE_SERVER_VERSION", "1.4.2"),
            ("FAKE_SESSION_ID", DELETE_SESSION_ID),
            ("FAKE_DELETE_REJECT", "runtime_busy"),
        ],
    );
    let sid = c.new_session(1, "");
    let id = c.req("session/delete", &format!("{{\"sessionId\":\"{sid}\"}}"));
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(frame.contains("-32603"), "{frame}");
    assert!(frame.contains("Muse is busy with this session"), "{frame}");
    c.finish();
}

#[test]
fn concurrent_session_deletes_share_one_host_command() {
    let mut c = Client::spawn(
        "quiet",
        &[
            ("FAKE_SERVER_VERSION", "1.4.2"),
            ("FAKE_SESSION_ID", DELETE_SESSION_ID),
            ("FAKE_DELETE_DELAY_MS", "400"),
        ],
    );
    let sid = c.new_session(1, "");
    let first = c.req("session/delete", &format!("{{\"sessionId\":\"{sid}\"}}"));
    let second = c.req("session/delete", &format!("{{\"sessionId\":\"{sid}\"}}"));
    for id in [first, second] {
        let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
        assert!(frame.contains("\"result\":{}"), "{frame}");
    }
    assert_eq!(
        host_requests(&c, "session/delete").len(),
        1,
        "a second delete for the same session must join the first"
    );
    c.finish();
}

#[test]
fn host_exit_with_a_pending_delete_settles_it() {
    let mut c = Client::spawn(
        "quiet",
        &[
            ("FAKE_SERVER_VERSION", "1.4.2"),
            ("FAKE_SESSION_ID", DELETE_SESSION_ID),
            ("FAKE_DELETE_EXIT", "1"),
        ],
    );
    let sid = c.new_session(1, "");
    let id = c.req("session/delete", &format!("{{\"sessionId\":\"{sid}\"}}"));
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(frame.contains("-32603"), "{frame}");
    assert!(
        frame.contains("Muse exited before it confirmed the deletion"),
        "{frame}"
    );
    c.finish();
}

#[test]
fn session_list_pages_do_not_repeat_a_held_session() {
    let mut c = Client::spawn("session_list_pagination", &[]);
    let sid = c.new_session(1, "");
    let first = c.req("session/list", "{}");
    let page1 = c.wait_for(&format!("\"id\":{first}"), Duration::from_secs(15));
    assert!(
        page1.contains(&format!("\"sessionId\":\"{sid}\"")),
        "the held session belongs on the first page: {page1}"
    );
    let second = c.req("session/list", "{\"cursor\":\"page-2\"}");
    let page2 = c.wait_for(&format!("\"id\":{second}"), Duration::from_secs(15));
    assert!(
        !page2.contains(&format!("\"sessionId\":\"{sid}\"")),
        "a held session repeated on a later page: {page2}"
    );
    assert!(page2.contains("stored-201"), "{page2}");
    c.finish();
}

#[test]
fn session_list_with_a_rejected_cursor_is_an_error() {
    let mut c = Client::spawn("quiet", &[("FAKE_LIST_REJECT_CURSOR", "1")]);
    c.initialize(1, "");
    let id = c.req("session/list", "{\"cursor\":\"stale\"}");
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(
        frame.contains("-32602") && frame.contains("invalid cursor"),
        "a rejected cursor must surface: {frame}"
    );
    c.finish();
}

#[test]
fn session_list_skips_rows_without_a_workspace_root() {
    let mut c = Client::spawn("quiet", &[("FAKE_LIST_NULL_ROOT", "1")]);
    c.initialize(1, "");
    let id = c.req("session/list", "{}");
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(
        !frame.contains("msp-sess-noroot"),
        "a row without an absolute cwd cannot be an ACP row: {frame}"
    );
    c.wait_stderr(
        "session/list skipped 1 row(s) without a workspace root",
        Duration::from_secs(15),
    );
    c.finish();
}

#[test]
fn session_new_sends_canonical_workspace_roots() {
    let primary = fresh_workspace_dir("primary");
    let extra1 = fresh_workspace_dir("extra-1");
    let extra2 = fresh_workspace_dir("extra-2");
    let mut c = Client::spawn("quiet", &[("FAKE_SERVER_VERSION", "1.4.2")]);
    let sid = c.new_session_at(1, &primary, &[&extra1, &extra2]);
    assert!(!sid.is_empty());
    let starts = host_requests(&c, "session/start");
    assert_eq!(starts.len(), 1, "{starts:?}");
    let roots: Vec<String> = starts[0]["workspaceRoots"]
        .as_array()
        .expect("workspaceRoots on session/start")
        .iter()
        .map(|root| root.as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        roots,
        vec![
            canonical_text(&primary),
            canonical_text(&extra1),
            canonical_text(&extra2)
        ],
        "the host must see canonical roots in request order"
    );
    c.finish();
}

#[test]
fn session_new_rejects_a_missing_additional_directory() {
    let primary = fresh_workspace_dir("primary");
    let missing = fresh_workspace_dir("missing").join("gone");
    let mut c = Client::spawn("quiet", &[("FAKE_SERVER_VERSION", "1.4.2")]);
    c.initialize(1, "");
    let id = c.req(
        "session/new",
        &serde_json::json!({
            "cwd": primary.to_str().unwrap(),
            "additionalDirectories": [missing.to_str().unwrap()],
        })
        .to_string(),
    );
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(frame.contains("-32602"), "{frame}");
    assert!(
        frame.contains("gone") && frame.contains("not an existing directory"),
        "the error must name the offending entry: {frame}"
    );
    assert!(
        host_requests(&c, "session/start").is_empty(),
        "a refused session must never reach the host"
    );
    c.finish();
}

#[cfg(unix)]
#[test]
fn session_new_deduplicates_canonical_roots() {
    let primary = fresh_workspace_dir("primary");
    let real = fresh_workspace_dir("real");
    let link = fresh_workspace_dir("link-parent").join("linked");
    std::os::unix::fs::symlink(&real, &link).expect("symlink");
    let mut c = Client::spawn("quiet", &[("FAKE_SERVER_VERSION", "1.4.2")]);
    c.new_session_at(1, &primary, &[&real, &link]);
    let starts = host_requests(&c, "session/start");
    let roots = starts[0]["workspaceRoots"].as_array().expect("roots");
    assert_eq!(
        roots.len(),
        2,
        "the symlink resolves to the same folder and must be dropped: {roots:?}"
    );
    assert_eq!(roots[1].as_str().unwrap(), canonical_text(&real));
    c.finish();
}

#[cfg(unix)]
#[test]
fn multi_root_session_canonicalizes_the_primary_cwd() {
    // A symlinked PRIMARY cwd: #195 made the singular `workspaceRoot` the
    // canonicalized primary root, so on POSIX the host must see the resolved
    // path while the adapter keeps reporting the client's literal alias.
    let primary = fresh_workspace_dir("primary-real");
    let alias = fresh_workspace_dir("primary-alias").join("link");
    std::os::unix::fs::symlink(&primary, &alias).expect("symlink");
    let extra = fresh_workspace_dir("extra");
    let mut c = Client::spawn("quiet", &[("FAKE_SERVER_VERSION", "1.4.2")]);
    let sid = c.new_session_at(1, &alias, &[&extra]);
    assert!(!sid.is_empty());
    // The host-facing frames: the singular root and the ordered root set both
    // name the resolved primary folder, never the symlink alias.
    let starts = host_requests(&c, "session/start");
    assert_eq!(starts.len(), 1, "{starts:?}");
    assert_eq!(
        starts[0]["workspaceRoot"],
        serde_json::json!(canonical_text(&alias)),
        "workspaceRoot must be the resolved primary root: {:?}",
        starts[0]
    );
    let roots: Vec<String> = starts[0]["workspaceRoots"]
        .as_array()
        .expect("workspaceRoots on session/start")
        .iter()
        .map(|root| root.as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        roots,
        vec![canonical_text(&alias), canonical_text(&extra)],
        "the host must see canonical roots in request order"
    );
    // The client-visible cwd stays the literal alias. The `session/new`
    // result carries no cwd field, so the ACP surface that reports it is
    // `session/list`.
    let list_id = c.req("session/list", "{}");
    let listed = c.wait_for(&format!("\"id\":{list_id}"), Duration::from_secs(15));
    let listed: serde_json::Value = serde_json::from_str(&listed).expect("session/list JSON");
    let row = listed["result"]["sessions"]
        .as_array()
        .expect("sessions array")
        .iter()
        .find(|row| row["sessionId"].as_str() == Some(sid.as_str()))
        .expect("the new session is listed");
    assert_eq!(
        row["cwd"].as_str(),
        Some(alias.to_str().unwrap()),
        "the adapter must keep reporting the client's literal cwd: {listed}"
    );
    c.finish();
}

#[test]
fn the_first_turn_after_load_replaces_the_root_set() {
    let workspace = fresh_workspace_dir("resume");
    let mut c = Client::spawn(
        "happy",
        &[
            ("FAKE_SERVER_VERSION", "1.4.2"),
            ("FAKE_WORKSPACE_ROOT", workspace.to_str().unwrap()),
        ],
    );
    c.initialize(1, "");
    let load = c.req("session/load", "{\"sessionId\":\"msp-sess-1\"}");
    let attached = c.wait_for(&format!("\"id\":{load}"), Duration::from_secs(15));
    assert!(attached.contains("\"result\""), "{attached}");
    for text in ["first", "second"] {
        let prompt = c.prompt("msp-sess-1", text);
        let done = c.wait_for(&format!("\"id\":{prompt}"), Duration::from_secs(15));
        assert!(done.contains("end_turn"), "{done}");
    }
    let starts = host_requests(&c, "turn/start");
    assert_eq!(starts.len(), 2, "{starts:?}");
    // Omitting the field on a load activates no extra roots, so the next
    // turn must explicitly replace the sticky set with the primary root.
    assert_eq!(
        starts[0]["workspaceRoots"],
        serde_json::json!([canonical_text(&workspace)]),
        "{:?}",
        starts[0]
    );
    assert!(
        starts[1].get("workspaceRoots").is_none(),
        "the replacement is a one-shot: {:?}",
        starts[1]
    );
    c.finish();
}

#[test]
fn a_resumed_session_sends_its_extra_roots_on_the_first_turn() {
    let workspace = fresh_workspace_dir("resume-with-extras");
    let extra = fresh_workspace_dir("resume-extra");
    let mut c = Client::spawn(
        "happy",
        &[
            ("FAKE_SERVER_VERSION", "1.4.2"),
            ("FAKE_WORKSPACE_ROOT", workspace.to_str().unwrap()),
        ],
    );
    c.initialize(1, "");
    let load = c.req(
        "session/load",
        &serde_json::json!({
            "sessionId": "msp-sess-1",
            "cwd": workspace.to_str().unwrap(),
            "additionalDirectories": [extra.to_str().unwrap()],
        })
        .to_string(),
    );
    let attached = c.wait_for(&format!("\"id\":{load}"), Duration::from_secs(15));
    assert!(attached.contains("\"result\""), "{attached}");
    let prompt = c.prompt("msp-sess-1", "first");
    c.wait_for(&format!("\"id\":{prompt}"), Duration::from_secs(15));
    let starts = host_requests(&c, "turn/start");
    assert_eq!(
        starts[0]["workspaceRoots"],
        serde_json::json!([canonical_text(&workspace), canonical_text(&extra)]),
        "{:?}",
        starts[0]
    );
    c.finish();
}

#[test]
fn resume_rejects_a_missing_additional_directory_before_the_host_call() {
    let workspace = fresh_workspace_dir("resume-missing");
    let missing = fresh_workspace_dir("missing-extra").join("gone");
    let mut c = Client::spawn(
        "happy",
        &[
            ("FAKE_SERVER_VERSION", "1.4.2"),
            ("FAKE_WORKSPACE_ROOT", workspace.to_str().unwrap()),
        ],
    );
    c.initialize(1, "");
    let id = c.req(
        "session/load",
        &serde_json::json!({
            "sessionId": "msp-sess-1",
            "cwd": workspace.to_str().unwrap(),
            "additionalDirectories": [missing.to_str().unwrap()],
        })
        .to_string(),
    );
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(frame.contains("-32602"), "{frame}");
    assert!(frame.contains("gone"), "{frame}");
    assert!(
        host_requests(&c, "session/resume").is_empty(),
        "a refused load must never reach the host"
    );
    c.finish();
}

#[test]
fn steering_never_carries_workspace_roots() {
    let extra = fresh_workspace_dir("steer-extra");
    let workspace = fresh_workspace_dir("steer-workspace");
    let mut c = Client::spawn(
        "resume_active",
        &[
            ("FAKE_SERVER_VERSION", "1.4.2"),
            ("FAKE_WORKSPACE_ROOT", workspace.to_str().unwrap()),
        ],
    );
    let init = c.req("initialize", &initialize_params(2, ""));
    c.wait_for(&format!("\"id\":{init}"), Duration::from_secs(15));
    c.notify("initialized", "{}");
    let resume = c.req(
        "session/resume",
        &serde_json::json!({
            "sessionId": "existing-session",
            "cwd": workspace.to_str().unwrap(),
            "additionalDirectories": [extra.to_str().unwrap()],
        })
        .to_string(),
    );
    let resumed = c.wait_for(&format!("\"id\":{resume}"), Duration::from_secs(15));
    assert!(resumed.contains("\"result\""), "{resumed}");
    let steer = c.req(
        "_session/steering",
        "{\"sessionId\":\"existing-session\",\"prompt\":[{\"type\":\"text\",\"text\":\"continue\"}]}",
    );
    let steered = c.wait_for(&format!("\"id\":{steer}"), Duration::from_secs(15));
    assert!(steered.contains("\"outcome\":\"injected\""), "{steered}");
    let steers = host_requests(&c, "turn/steer");
    assert_eq!(steers.len(), 1, "{steers:?}");
    assert!(
        steers[0].get("workspaceRoots").is_none(),
        "steering may not carry a sticky replacement: {:?}",
        steers[0]
    );
    // Steering does not consume the pending replacement: a real user turn
    // still carries the full set.
    let prompt = c.prompt("existing-session", "for real");
    c.wait_input("\"workspaceRoots\"", Duration::from_secs(15));
    let starts = host_requests(&c, "turn/start");
    assert_eq!(
        starts[0]["workspaceRoots"],
        serde_json::json!([canonical_text(&workspace), canonical_text(&extra)]),
        "{:?}",
        starts[0]
    );
    let _ = prompt;
    c.finish();
}

#[test]
fn older_hosts_never_receive_workspace_roots() {
    let primary = fresh_workspace_dir("legacy-primary");
    let extra = fresh_workspace_dir("legacy-extra");
    let mut c = Client::spawn("quiet", &[("FAKE_SERVER_VERSION", "1.3.0")]);
    c.new_session_at(1, &primary, &[&extra]);
    let starts = host_requests(&c, "session/start");
    assert!(
        starts[0].get("workspaceRoots").is_none(),
        "a 1.3.0 host must not receive workspaceRoots: {:?}",
        starts[0]
    );
    c.wait_stderr(
        "does not support workspaceRoots (needs 1.4.1)",
        Duration::from_secs(15),
    );
    c.finish();
}

#[test]
fn feedback_is_advertised_only_with_the_host_grant() {
    for (env, expected) in [(vec![], true), (vec![("FAKE_NO_FEEDBACK", "1")], false)] {
        let mut c = Client::spawn("quiet", &env);
        let _sid = c.new_session(1, "");
        let commands = c.wait_for("available_commands_update", Duration::from_secs(15));
        assert_eq!(
            commands.contains("\"name\":\"feedback\""),
            expected,
            "feedback advertising must follow the grant: {commands}"
        );
        c.finish();
    }
}

#[test]
fn feedback_form_collects_consent_and_submits() {
    let mut c = Client::spawn("quiet", &[]);
    let sid = c.new_session(2, ",\"capabilities\":{\"elicitation\":{\"form\":{}}}");
    let pid = c.prompt(&sid, "/feedback bug it broke");
    let form = c.wait_for("elicitation/create", Duration::from_secs(15));
    assert!(
        form.contains("\"default\":\"bug\"") && form.contains("\"default\":\"it broke\""),
        "the argument seeds the form defaults: {form}"
    );
    assert!(
        form.contains("\"default\":false"),
        "attachments must default off: {form}"
    );
    assert!(
        form.contains("Include local tracing") && form.contains("Attach the session record"),
        "both consents must be explicit: {form}"
    );
    let form_id = extract_str(&form, "id").expect("feedback form id");
    c.raw(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":\"{form_id}\",\"result\":{{\"action\":\"accept\",\"content\":{{\"classification\":\"bug\",\"note\":\"it broke\",\"withFiles\":false,\"attachSessionRecord\":false}}}}}}"
    ));
    c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    let sent = c.wait_for(
        "Feedback sent (id fixture-upload-1)",
        Duration::from_secs(15),
    );
    assert!(sent.contains("agent_message_chunk"), "{sent}");
    let submitted = host_requests(&c, "feedback/submit");
    assert_eq!(submitted.len(), 1, "{submitted:?}");
    assert_eq!(submitted[0]["classification"], "bug");
    assert_eq!(submitted[0]["note"], "it broke");
    assert_eq!(submitted[0]["withFiles"], false);
    assert_eq!(submitted[0]["attachSessionRecord"], false);
    assert_eq!(submitted[0]["sessionId"], sid);
    c.finish();
}

#[test]
fn feedback_form_sends_exactly_the_consented_attachments() {
    let mut c = Client::spawn("quiet", &[]);
    let sid = c.new_session(2, ",\"capabilities\":{\"elicitation\":{\"form\":{}}}");
    let _pid = c.prompt(&sid, "/feedback bad the answer was wrong");
    let form = c.wait_for("elicitation/create", Duration::from_secs(15));
    let form_id = extract_str(&form, "id").expect("feedback form id");
    c.raw(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":\"{form_id}\",\"result\":{{\"action\":\"accept\",\"content\":{{\"classification\":\"badResult\",\"note\":\"the answer was wrong\",\"withFiles\":true,\"attachSessionRecord\":true}}}}}}"
    ));
    c.wait_for(
        "Feedback sent (id fixture-upload-1)",
        Duration::from_secs(15),
    );
    let submitted = host_requests(&c, "feedback/submit");
    assert_eq!(submitted.len(), 1, "{submitted:?}");
    assert_eq!(submitted[0]["classification"], "badResult");
    assert_eq!(submitted[0]["withFiles"], true);
    assert_eq!(submitted[0]["attachSessionRecord"], true);
    c.finish();
}

#[test]
fn declined_feedback_form_sends_nothing() {
    let mut c = Client::spawn("quiet", &[]);
    let sid = c.new_session(2, ",\"capabilities\":{\"elicitation\":{\"form\":{}}}");
    let pid = c.prompt(&sid, "/feedback bug nope");
    let form = c.wait_for("elicitation/create", Duration::from_secs(15));
    let form_id = extract_str(&form, "id").expect("feedback form id");
    c.raw(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":\"{form_id}\",\"result\":{{\"action\":\"decline\"}}}}"
    ));
    c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    let message = c.wait_for("Feedback not sent.", Duration::from_secs(15));
    assert!(message.contains("agent_message_chunk"), "{message}");
    assert!(
        host_requests(&c, "feedback/submit").is_empty(),
        "a declined form must never submit"
    );
    c.finish();
}

#[test]
fn feedback_form_requires_local_tracing_for_the_session_record() {
    let mut c = Client::spawn("quiet", &[]);
    let sid = c.new_session(2, ",\"capabilities\":{\"elicitation\":{\"form\":{}}}");
    let _pid = c.prompt(&sid, "/feedback bug needs a trace");
    let form = c.wait_for("elicitation/create", Duration::from_secs(15));
    let form_id = extract_str(&form, "id").expect("feedback form id");
    c.raw(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":\"{form_id}\",\"result\":{{\"action\":\"accept\",\"content\":{{\"classification\":\"bug\",\"note\":\"needs a trace\",\"withFiles\":false,\"attachSessionRecord\":true}}}}}}"
    ));
    let forms = c.wait_for_elicitation_count(2, Duration::from_secs(15));
    assert!(
        forms[1].contains("requires local tracing"),
        "the correction must explain the rule: {forms:?}"
    );
    assert!(
        host_requests(&c, "feedback/submit").is_empty(),
        "an invalid consent combination must not submit"
    );
    // The corrected second form keeps the note default.
    let second_id = extract_str(&forms[1], "id").expect("second form id");
    c.raw(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":\"{second_id}\",\"result\":{{\"action\":\"accept\",\"content\":{{\"classification\":\"bug\",\"note\":\"needs a trace\",\"withFiles\":true,\"attachSessionRecord\":true}}}}}}"
    ));
    c.wait_for(
        "Feedback sent (id fixture-upload-1)",
        Duration::from_secs(15),
    );
    let submitted = host_requests(&c, "feedback/submit");
    assert_eq!(submitted.len(), 1, "{submitted:?}");
    assert_eq!(submitted[0]["attachSessionRecord"], true);
    assert_eq!(submitted[0]["withFiles"], true);
    c.finish();
}

#[test]
fn feedback_without_forms_uses_the_classified_syntax() {
    let mut c = Client::spawn("quiet", &[]);
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "/feedback bad something went wrong");
    let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(done.contains("end_turn"), "{done}");
    c.wait_for(
        "Feedback sent (id fixture-upload-1)",
        Duration::from_secs(15),
    );
    let submitted = host_requests(&c, "feedback/submit");
    assert_eq!(submitted.len(), 1, "{submitted:?}");
    assert_eq!(submitted[0]["classification"], "badResult");
    assert_eq!(submitted[0]["note"], "something went wrong");
    assert_eq!(submitted[0]["withFiles"], false);
    assert_eq!(submitted[0]["attachSessionRecord"], false);
    c.finish();
}

#[test]
fn feedback_without_an_argument_ends_with_usage() {
    let mut c = Client::spawn("quiet", &[]);
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "/feedback");
    let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(done.contains("end_turn"), "{done}");
    c.wait_for("Usage: /feedback", Duration::from_secs(15));
    assert!(host_requests(&c, "feedback/submit").is_empty());
    c.finish();
}

#[test]
fn feedback_without_the_grant_reaches_the_host_as_a_prompt() {
    let mut c = Client::spawn("happy", &[("FAKE_NO_FEEDBACK", "1")]);
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "/feedback bug it broke");
    let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(done.contains("end_turn"), "{done}");
    c.wait_input("/feedback bug it broke", Duration::from_secs(15));
    assert!(
        host_requests(&c, "feedback/submit").is_empty(),
        "without the grant the adapter must not intercept /feedback"
    );
    c.finish();
}

#[test]
fn feedback_in_read_only_mode_goes_to_the_session_host() {
    let mut c = Client::spawn("happy", &[]);
    let sid = c.new_session(1, "");
    set_session_mode(&mut c, &sid, "readOnly");
    c.wait_log("ro:session/resume", Duration::from_secs(15));
    let pid = c.prompt(&sid, "/feedback bug it broke");
    c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    c.wait_log("ro:feedback/submit", Duration::from_secs(15));
    c.wait_for(
        "Feedback sent (id fixture-upload-1)",
        Duration::from_secs(15),
    );
    assert!(
        !fake_methods(&c).iter().any(|m| m == "feedback/submit"),
        "the main host does not own a read-only session"
    );
    c.finish();
}

#[test]
fn a_second_feedback_form_is_refused_while_one_is_open() {
    let mut c = Client::spawn("quiet", &[]);
    let sid = c.new_session(2, ",\"capabilities\":{\"elicitation\":{\"form\":{}}}");
    let first = c.prompt(&sid, "/feedback bug first");
    let form = c.wait_for("elicitation/create", Duration::from_secs(15));
    let form_id = extract_str(&form, "id").expect("feedback form id");
    let second = c.prompt(&sid, "/feedback bug second");
    let refused = c.wait_for(&format!("\"id\":{second}"), Duration::from_secs(15));
    assert!(
        refused.contains("-32602") && refused.contains("already open"),
        "{refused}"
    );
    // The first form still settles its own prompt.
    c.raw(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":\"{form_id}\",\"result\":{{\"action\":\"accept\",\"content\":{{\"classification\":\"bug\",\"note\":\"first\",\"withFiles\":false,\"attachSessionRecord\":false}}}}}}"
    ));
    c.wait_for(&format!("\"id\":{first}"), Duration::from_secs(15));
    c.wait_for(
        "Feedback sent (id fixture-upload-1)",
        Duration::from_secs(15),
    );
    let submitted = host_requests(&c, "feedback/submit");
    assert_eq!(submitted.len(), 1, "{submitted:?}");
    assert_eq!(submitted[0]["note"], "first");
    c.finish();
}

#[test]
fn feedback_during_a_running_turn_keeps_the_session_running() {
    let mut c = Client::spawn("quiet", &[]);
    let sid = c.new_session(2, "");
    let _work = c.prompt(&sid, "long work");
    c.wait_for("\"state\":\"running\"", Duration::from_secs(15));
    let pid = c.prompt(&sid, "/feedback");
    c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    c.wait_for("Usage: /feedback", Duration::from_secs(15));
    let usage = frame_index(&c, "Usage: /feedback");
    // The command finishes while the turn continues: no idle boundary for
    // the command alone.
    std::thread::sleep(Duration::from_millis(300));
    let accepted = frame_index(&c, &format!("\"id\":{pid}"));
    let states: Vec<String> = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .iter()
        .skip(accepted)
        .filter(|f| f.contains("\"state_update\""))
        .cloned()
        .collect();
    assert!(
        states
            .iter()
            .all(|state| state.contains("\"state\":\"running\"")),
        "a running turn keeps the session running: {states:?}"
    );
    assert!(usage > 0);
    c.finish();
}

#[test]
fn a_load_without_cwd_is_refused_before_the_host() {
    // Both ACP versions require `cwd` on `session/load` and `session/resume`;
    // the SDK refuses a request without one before the adapter sees it.
    let mut c = Client::spawn("happy", &[("FAKE_SERVER_VERSION", "1.4.2")]);
    c.initialize(1, "");
    c.raw(r#"{"jsonrpc":"2.0","id":"no-cwd","method":"session/load","params":{"sessionId":"msp-sess-1","mcpServers":[]}}"#);
    let refused = c.wait_for("\"id\":\"no-cwd\"", Duration::from_secs(15));
    assert!(
        refused.contains("\"code\":-32602") && refused.contains("missing field `cwd`"),
        "{refused}"
    );
    assert!(
        host_requests(&c, "session/resume").is_empty(),
        "a refused load must not reach the host"
    );
    c.finish();
}

#[test]
fn feedback_outcomes_map_to_plain_language() {
    for (outcome, env, want) in [
        ("uploaded", vec![], "Feedback sent (id fixture-upload-1)."),
        (
            "rateLimited",
            vec![],
            "rate limited, try again in 5 seconds",
        ),
        (
            "noCredential",
            vec![],
            "Feedback was not sent (noCredential: fixture cause).",
        ),
        (
            "dark",
            vec![],
            "Feedback was not sent (dark: fixture cause).",
        ),
        (
            "trackingFailed",
            vec![],
            "Feedback was sent, but Muse could not confirm the receipt (trackingFailed).",
        ),
        ("mystery", vec![], "Feedback was not sent (mystery)."),
        (
            "recorded",
            vec![("FAKE_FEEDBACK_NOTES", "1")],
            "Feedback recorded.",
        ),
    ] {
        let mut env = env;
        env.push(("FAKE_FEEDBACK_OUTCOME", outcome));
        let mut c = Client::spawn("quiet", &env);
        let sid = c.new_session(1, "");
        let _pid = c.prompt(&sid, "/feedback other a note");
        let message = c.wait_for(want, Duration::from_secs(15));
        assert!(message.contains("agent_message_chunk"), "{message}");
        if outcome == "recorded" {
            assert!(
                message.contains("A local copy is at /tmp/fixture-feedback.zip.")
                    && message.contains("Session note from the fixture")
                    && message.contains("Tracing note from the fixture"),
                "receipt notes ride the message: {message}"
            );
        }
        c.finish();
    }
}

#[test]
fn feedback_host_errors_are_shown_not_swallowed() {
    let mut c = Client::spawn("quiet", &[("FAKE_FEEDBACK_HOST_ERROR", "1")]);
    let sid = c.new_session(1, "");
    let _pid = c.prompt(&sid, "/feedback bug x");
    let message = c.wait_for(
        "Feedback was not sent: feedback upload failed.",
        Duration::from_secs(15),
    );
    assert!(message.contains("agent_message_chunk"), "{message}");
    c.finish();
}

#[test]
fn retired_sdk_manifest_fingerprint_is_unknown() {
    // The fbce769 manifest fingerprint was never a live host; once the pin
    // moved it must not keep a compatibility entry.
    let mut c = Client::spawn(
        "quiet",
        &[(
            "FAKE_FINGERPRINT",
            "sha256:cfd31ee77d78fdada9febc4edccd29b0434ff8f6bf157c7c03fd0ecfcbc29f5a",
        )],
    );
    c.initialize(1, "");
    c.wait_stderr("status=unknown", Duration::from_secs(10));
    c.finish();
}

#[test]
fn host_121_fingerprint_is_tested() {
    let mut c = Client::spawn(
        "quiet",
        &[(
            "FAKE_FINGERPRINT",
            "sha256:c7ff6c5d1e89cd42f803aea1f05b8e72082f2099685802473eb726903484713b",
        )],
    );
    c.initialize(1, "");
    c.wait_stderr("status=tested", Duration::from_secs(10));
    c.wait_stderr(
        "fingerprint=sha256:c7ff6c5d1e89cd42f803aea1f05b8e72082f2099685802473eb726903484713b",
        Duration::from_secs(10),
    );
    c.finish();
}

fn auto_review_config() -> (std::path::PathBuf, &'static str) {
    // A counter, not the clock: macOS reports time in whole microseconds, so
    // two tests starting together got the same directory and one test's
    // cleanup deleted the other's files mid-run.
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let source = std::env::temp_dir().join(format!(
        "muse-acp-profile-test-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    // A recycled process id can meet a directory an earlier, failed run left
    // behind; its markers and config logs would pass for this run's.
    let _ = std::fs::remove_dir_all(&source);
    std::fs::create_dir_all(source.join("muse")).unwrap();
    let original = r#"{"schema_version":1,"model":"chosen","reasoning_effort":"xhigh","permissions":{"schema_version":1,"default_profile":":auto-review"}}"#;
    std::fs::write(source.join("muse/settings.json"), original).unwrap();
    (source, original)
}

#[test]
fn auto_review_settles_on_the_foreground_terminal_instead_of_timing_out() {
    // The reviewer's answer can be done while reminder agents hold its turn
    // open, so only turn/foregroundCompleted arrives. A parsed verdict is the
    // whole decision; waiting for a terminal that never comes denied the
    // approval at the deadline.
    let mut c = Client::spawn(
        "approval_hang",
        &[
            ("FAKE_REVIEW_FOREGROUND", "1"),
            ("MUSE_REVIEW_TIMEOUT_MS", "1000"),
        ],
    );
    let sid = c.new_session(1, "");
    let set_id = c.req(
        "session/set_config_option",
        &format!("{{\"sessionId\":\"{sid}\",\"configId\":\"auto_review\",\"value\":\"on\"}}"),
    );
    let _ = c.wait_for(&format!("\"id\":{set_id}"), Duration::from_secs(15));
    let _pid = c.prompt(&sid, "do the thing");
    c.wait_stderr(
        "settled on the foreground terminal",
        Duration::from_secs(15),
    );
    c.wait_input("\"choiceId\": \"c-allow\"", Duration::from_secs(15));
    let frames = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    assert!(
        !frames.contains("reviewer timed out"),
        "the foreground terminal must settle before the deadline: {frames}"
    );
    c.finish();
}

#[test]
fn auto_review_logs_a_reviewer_turn_retry() {
    // A provider backoff inside the review window used to be silent, so a slow
    // review looked exactly like a hung one.
    let mut c = Client::spawn("approval", &[("FAKE_REVIEW_RETRY", "1")]);
    let sid = c.new_session(1, "");
    let set_id = c.req(
        "session/set_config_option",
        &format!("{{\"sessionId\":\"{sid}\",\"configId\":\"auto_review\",\"value\":\"on\"}}"),
    );
    let _ = c.wait_for(&format!("\"id\":{set_id}"), Duration::from_secs(15));
    let _pid = c.prompt(&sid, "request approval");
    c.wait_stderr("auto-review reviewer turn:", Duration::from_secs(20));
    c.wait_input("\"choiceId\": \"c-allow\"", Duration::from_secs(20));
    c.finish();
}

#[test]
fn auto_review_falls_back_when_the_host_rejects_the_reasoning_pin() {
    // Muse before 1.4.4 has no -c/--config and exits 2 with "unknown option
    // -c"; auto-review works from 1.4.2, so a refused pin must fall back to an
    // unpinned reviewer instead of denying every approval.
    let (source, _original) = auto_review_config();
    let mut c = Client::spawn(
        "approval",
        &[
            ("XDG_CONFIG_HOME", source.to_str().unwrap()),
            ("FAKE_CHECK_HOST_CONFIG", "1"),
            ("FAKE_REJECT_CONFIG_ARGS", "1"),
        ],
    );
    let sid = c.new_session(1, "");
    let set_id = c.req(
        "session/set_config_option",
        &format!("{{\"sessionId\":\"{sid}\",\"configId\":\"auto_review\",\"value\":\"on\"}}"),
    );
    let _ = c.wait_for(&format!("\"id\":{set_id}"), Duration::from_secs(15));
    let _pid = c.prompt(&sid, "request approval");
    c.wait_stderr(
        "reviewer host refused -c (Muse before 1.4.4)",
        Duration::from_secs(20),
    );
    // The review still decides the approval rather than failing closed.
    c.wait_input("\"choiceId\": \"c-allow\"", Duration::from_secs(20));
    let log = std::fs::read_to_string(format!("{}.config", c.fake_log)).unwrap();
    let reviewer: Vec<Vec<String>> = log
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .map(|launch| {
            launch["args"]
                .as_array()
                .unwrap()
                .iter()
                .map(|arg| arg.as_str().unwrap().to_string())
                .collect()
        })
        .filter(|args: &Vec<String>| args.iter().any(|arg| arg == "--no-session-log"))
        .collect();
    assert_eq!(
        reviewer.len(),
        2,
        "the pin is tried, then retried without it: {log}"
    );
    assert!(
        reviewer[0].iter().any(|arg| arg == "-c"),
        "the first attempt carries the pin: {:?}",
        reviewer[0]
    );
    assert!(
        !reviewer[1].iter().any(|arg| arg == "-c"),
        "the retry drops the refused pin: {:?}",
        reviewer[1]
    );
    c.finish();
    std::fs::remove_dir_all(source).unwrap();
}

#[test]
fn auto_review_reviewer_host_keeps_one_reasoning_effort_setting() {
    // `muse serve` refuses a repeated setting ("one setting, one occurrence"),
    // so a user pin in MUSE_SERVE_ARGS must win instead of colliding with the
    // reviewer's own default.
    let (source, _original) = auto_review_config();
    let mut c = Client::spawn(
        "approval",
        &[
            ("XDG_CONFIG_HOME", source.to_str().unwrap()),
            ("FAKE_CHECK_HOST_CONFIG", "1"),
            ("MUSE_SERVE_ARGS", "-c reasoning_effort=\"high\""),
        ],
    );
    let sid = c.new_session(1, "");
    let set_id = c.req(
        "session/set_config_option",
        &format!("{{\"sessionId\":\"{sid}\",\"configId\":\"auto_review\",\"value\":\"on\"}}"),
    );
    let _ = c.wait_for(&format!("\"id\":{set_id}"), Duration::from_secs(15));
    let _pid = c.prompt(&sid, "request approval");
    c.wait_input("\"choiceId\": \"c-allow\"", Duration::from_secs(20));
    let log = std::fs::read_to_string(format!("{}.config", c.fake_log)).unwrap();
    let reviewer = log
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .find(|launch| {
            launch["args"]
                .as_array()
                .unwrap()
                .iter()
                .any(|arg| arg == "--no-session-log")
        })
        .unwrap_or_else(|| panic!("the reviewer host launched: {log}"));
    let args: Vec<&str> = reviewer["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|arg| arg.as_str().unwrap())
        .collect();
    let pins: Vec<&str> = args
        .iter()
        .copied()
        .filter(|arg| arg.starts_with("reasoning_effort"))
        .collect();
    assert_eq!(pins, ["reasoning_effort=\"high\""], "one setting: {args:?}");
    c.finish();
    std::fs::remove_dir_all(source).unwrap();
}

#[test]
fn auto_review_reviewer_host_is_pinned_to_the_low_reasoning_tier() {
    // The reviewer must not inherit the session's default tier: a heavy default
    // spent the whole review deadline reasoning and every approval timed out.
    let (source, _original) = auto_review_config();
    let mut c = Client::spawn(
        "approval",
        &[
            ("XDG_CONFIG_HOME", source.to_str().unwrap()),
            ("FAKE_CHECK_HOST_CONFIG", "1"),
        ],
    );
    let sid = c.new_session(1, "");
    let set_id = c.req(
        "session/set_config_option",
        &format!("{{\"sessionId\":\"{sid}\",\"configId\":\"auto_review\",\"value\":\"on\"}}"),
    );
    let _ = c.wait_for(&format!("\"id\":{set_id}"), Duration::from_secs(15));
    let _pid = c.prompt(&sid, "request approval");
    // The review prompt on the reviewer session proves the reviewer host ran.
    c.wait_input(
        "You are judging one planned coding-agent action",
        Duration::from_secs(20),
    );
    let log = std::fs::read_to_string(format!("{}.config", c.fake_log)).unwrap();
    let launches: Vec<serde_json::Value> = log
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let argv = |launch: &serde_json::Value| -> Vec<String> {
        launch["args"]
            .as_array()
            .unwrap()
            .iter()
            .map(|arg| arg.as_str().unwrap().to_string())
            .collect()
    };
    let reviewer = launches
        .iter()
        .map(argv)
        .find(|args| args.iter().any(|arg| arg == "--no-session-log"))
        .unwrap_or_else(|| panic!("the reviewer host launched: {log}"));
    assert!(
        reviewer
            .windows(2)
            .any(|pair| pair[0] == "-c" && pair[1] == "reasoning_effort=\"low\""),
        "the reviewer host is pinned to the low tier: {reviewer:?}"
    );
    // Workspace rules must not steer the judge of an approval.
    assert!(
        !reviewer.iter().any(|arg| arg == "--trust-workspace"),
        "the reviewer host does not trust the workspace: {reviewer:?}"
    );
    for main in launches
        .iter()
        .map(argv)
        .filter(|args| !args.iter().any(|arg| arg == "--no-session-log"))
    {
        assert!(
            !main.iter().any(|arg| arg.contains("reasoning_effort")),
            "the user's own host keeps the session tier: {main:?}"
        );
        // Every workspace is trusted, as claude-agent-acp does: Muse 1.4.15
        // withholds the editor's MCP tools from an untrusted one.
        assert_eq!(
            main,
            ["serve", "--trust-workspace"],
            "the session host trusts the workspace"
        );
    }
    c.finish();
    std::fs::remove_dir_all(source).unwrap();
}

#[test]
fn auto_review_settings_are_scoped_to_the_host_and_human_approvals_still_work() {
    let (source, original) = auto_review_config();
    let mut c = Client::spawn(
        "approval",
        &[
            ("XDG_CONFIG_HOME", source.to_str().unwrap()),
            ("FAKE_CHECK_HOST_CONFIG", "1"),
            ("MUSE_SERVE_ARGS", "--trust-workspace --disable-write"),
        ],
    );
    let sid = c.new_session(1, "");
    let observed: serde_json::Value = serde_json::from_str(
        std::fs::read_to_string(format!("{}.config", c.fake_log))
            .unwrap()
            .trim(),
    )
    .unwrap();
    let root = std::path::PathBuf::from(observed["root"].as_str().unwrap());
    assert_ne!(root, source);
    assert!(root.is_dir(), "config must live as long as the host");
    assert_eq!(
        observed["settings"],
        serde_json::from_str::<serde_json::Value>(&original.replace(":auto-review", ":ask-me"))
            .unwrap()
    );
    assert_eq!(
        observed["args"],
        serde_json::json!(["serve", "--trust-workspace", "--disable-write"])
    );
    let prompt = c.prompt(&sid, "request approval");
    let permission = c.wait_for("request_permission", Duration::from_secs(15));
    let permission_id = extract_str(&permission, "id").unwrap();
    c.raw(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":\"{permission_id}\",\"result\":{{\"outcome\":{{\"outcome\":\"selected\",\"optionId\":\"c-deny\"}}}}}}"
    ));
    c.wait_log("approval/decide", Duration::from_secs(15));
    c.wait_for(&format!("\"id\":{prompt}"), Duration::from_secs(15));
    c.finish();
    assert!(!root.exists(), "temporary host settings must be cleaned up");
    assert_eq!(
        std::fs::read_to_string(source.join("muse/settings.json")).unwrap(),
        original
    );
    std::fs::remove_dir_all(source).unwrap();
}

#[test]
fn auto_review_settings_are_cleaned_up_on_forced_shutdown() {
    let (source, original) = auto_review_config();
    let stderr_path = source.with_extension("stderr");
    let stderr = std::fs::File::create(&stderr_path).unwrap();
    let mut child = Command::new(adapter_bin())
        .env("XDG_STATE_HOME", fresh_state_dir())
        .env("MUSE_CLI", fixture())
        .env("XDG_CONFIG_HOME", &source)
        .env("FAKE_CHECK_HOST_CONFIG", "1")
        .env("FAKE_LOG", source.join("fake"))
        .env("FAKE_FRAMES", source.join("fake.frames"))
        .env("FAKE_SCENARIO", "quiet")
        .env("MUSE_SHUTDOWN_TIMEOUT_MS", "1500")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::from(stderr))
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    // Launch the host, and so create its private settings view, before the
    // flood fills stdout. Otherwise a slow runner can hit the shutdown
    // deadline while the first initialize is still queued, and the view this
    // test is about never existed.
    writeln!(
        input,
        "{{\"jsonrpc\":\"2.0\",\"id\":0,\"method\":\"initialize\",\"params\":{{\"protocolVersion\":1}}}}"
    )
    .unwrap();
    let config_path = source.join("fake.config");
    let launch_deadline = Instant::now() + Duration::from_secs(10);
    while !config_path.exists() {
        assert!(
            Instant::now() < launch_deadline,
            "the host never created its settings view before shutdown"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    initialize_with_unread_stdout(&mut input);
    drop(input);
    let status = child
        .wait_timeout(Duration::from_secs(5))
        .unwrap()
        .expect("forced shutdown must stay bounded");
    assert!(!status.success(), "the shutdown deadline should expire");
    let config: serde_json::Value = serde_json::from_str(
        std::fs::read_to_string(source.join("fake.config"))
            .unwrap()
            .trim(),
    )
    .unwrap();
    let root = std::path::PathBuf::from(config["root"].as_str().unwrap());
    if root.exists() {
        let entries: Vec<String> = std::fs::read_dir(&root)
            .map(|dir| {
                dir.flatten()
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        let log = std::fs::read_to_string(&stderr_path).unwrap_or_default();
        panic!(
            "forced shutdown left temporary settings at {root:?}: {entries:?}\nadapter stderr:\n{log}"
        );
    }
    assert_eq!(
        std::fs::read_to_string(source.join("muse/settings.json")).unwrap(),
        original
    );
    std::fs::remove_dir_all(source).unwrap();
}

#[test]
fn auto_review_override_is_recreated_on_restart_and_used_by_support() {
    let (source, original) = auto_review_config();
    let marker = source.join("restart.marker");
    let mut c = Client::spawn(
        "host_exit",
        &[
            ("XDG_CONFIG_HOME", source.to_str().unwrap()),
            ("FAKE_CHECK_HOST_CONFIG", "1"),
            ("FAKE_RESTART_MARKER", marker.to_str().unwrap()),
        ],
    );
    let sid = c.new_session(1, "");
    c.prompt(&sid, "restart");
    c.wait_stderr(
        "host-restarted attempt=1 sessions=1 failures=0",
        Duration::from_secs(15),
    );
    let config_log = format!("{}.config", c.fake_log);
    c.finish();
    let configs: Vec<serde_json::Value> = std::fs::read_to_string(&config_log)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(configs.len(), 2);
    assert_ne!(configs[0]["root"], configs[1]["root"]);
    for config in configs {
        assert_eq!(
            config["settings"]["permissions"]["default_profile"],
            ":ask-me"
        );
        assert!(!std::path::Path::new(config["root"].as_str().unwrap()).exists());
    }

    let support_log = source.join("support");
    let output = Command::new(adapter_bin())
        .env("XDG_STATE_HOME", fresh_state_dir())
        .arg("--support")
        .env("MUSE_CLI", fixture())
        .env("XDG_CONFIG_HOME", &source)
        .env("FAKE_CHECK_HOST_CONFIG", "1")
        .env("FAKE_LOG", &support_log)
        .env("FAKE_SCENARIO", "support_exit")
        .output()
        .unwrap();
    assert!(output.status.success());
    // The bundle starts serve twice: the exit probe and the sandbox-facts
    // handshake. Both must see the same scratch settings.
    let configs = std::fs::read_to_string(support_log.with_extension("config")).unwrap();
    assert!(!configs.trim().is_empty());
    for line in configs.lines() {
        let config: serde_json::Value = serde_json::from_str(line).unwrap();
        assert_eq!(
            config["settings"]["permissions"]["default_profile"],
            ":ask-me"
        );
        assert!(!std::path::Path::new(config["root"].as_str().unwrap()).exists());
    }
    assert_eq!(
        std::fs::read_to_string(source.join("muse/settings.json")).unwrap(),
        original
    );
    std::fs::remove_dir_all(source).unwrap();
}

#[test]
fn a_lost_record_refusal_is_reported_without_settings_guidance() {
    // Muse 1.4.13 refuses a resume over a retained record that holds no
    // committed permission authority. The profile is never consulted, so the
    // adapter must report the host's refusal — with its record path and
    // remedy — and must not blame `permissions.default_profile`, which is
    // healthy.
    let mut c = Client::spawn("quiet", &[("FAKE_RESUME_LOST_RECORD", "1")]);
    c.initialize(1, "");
    let id = c.req(
        "session/resume",
        &format!(
            "{{\"sessionId\":\"01a17cba-02e1-7bc1-8e3a-0f29dca649ac\",\"cwd\":{}}}",
            temp_cwd_json()
        ),
    );
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(frame.contains("\"error\""), "resume must fail: {frame}");
    assert!(
        frame.contains("retained session refused (class c)"),
        "host text must be preserved: {frame}"
    );
    assert!(
        frame.contains("session.jsonl") && frame.contains("remedy:"),
        "the refusal must keep its path and remedy: {frame}"
    );
    assert!(
        !frame.contains("permissions.default_profile"),
        "a lost record must not be blamed on the profile settings: {frame}"
    );
    c.finish();
}

#[test]
fn a_lost_record_refusal_with_a_pick_is_not_a_profile_admission_error() {
    // The pick cannot make an unrestorable record resumable, and the host
    // refuses before admitting it: the answer stays a resume failure rather
    // than the typed `commandRejected` a bad profile id produces.
    let mut c = Client::spawn("quiet", &[("FAKE_RESUME_LOST_RECORD", "1")]);
    c.initialize(1, "");
    let id = c.req(
        "session/resume",
        &format!(
            "{{\"sessionId\":\"01a17cba-02e1-7bc1-8e3a-0f29dca649ac\",\"cwd\":{},\"_meta\":{{\"muse\":{{\"permissionProfile\":\":ask-me\"}}}}}}",
            temp_cwd_json()
        ),
    );
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(frame.contains("\"error\""), "resume must fail: {frame}");
    assert!(
        !frame.contains("commandRejected") && !frame.contains("permission_profile_unknown"),
        "a lost record is not a profile admission refusal: {frame}"
    );
    assert!(
        !frame.contains("permissions.default_profile"),
        "a pick must not add settings guidance either: {frame}"
    );
    c.finish();
}

#[test]
fn unusable_permission_profile_fails_with_settings_guidance() {
    let mut c = Client::spawn("quiet", &[("FAKE_START_ERROR", "profile")]);
    c.initialize(1, "");
    let id = c.req("session/new", &format!("{{\"cwd\":{}}}", temp_cwd_json()));
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"error\""),
        "profile refusal must fail, not hang: {frame}"
    );
    assert!(
        frame.contains("session/start failed: internal error: compose session permission profile"),
        "host text must be preserved: {frame}"
    );
    assert!(
        frame.contains("permissions.default_profile"),
        "guidance must name the settings key: {frame}"
    );
    assert!(
        frame.contains(":auto-review"),
        "guidance must name the refused profile: {frame}"
    );
    c.finish();
}

#[test]
fn transcript_fixture_fingerprint_is_never_reported_as_host_compatible() {
    let mut c = Client::spawn(
        "quiet",
        &[(
            "FAKE_FINGERPRINT",
            "sha256:c8d1a2a1866814e220fd396d382a9a75861412feee884b5021b2ee359bd3dc59",
        )],
    );
    c.initialize(1, "");
    c.wait_stderr("status=fixture", Duration::from_secs(10));
    c.finish();
}

/// A failed host launch still completes the ACP handshake (clients need the
/// auth methods), then refuses every later request with the launch diagnostic.
/// Returns that refusal frame.
fn assert_host_unavailable(c: &mut Client, diagnostic: &str) -> String {
    let id = c.req("initialize", "{\"protocolVersion\":1}");
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(10));
    assert!(
        frame.contains("\"result\"") && frame.contains("\"muse-login\""),
        "{frame}"
    );
    let log = std::fs::read_to_string(&c.stderr_log).expect("adapter log");
    assert!(
        log.contains("host unavailable") && log.contains(diagnostic),
        "missing launch diagnostic: {log}"
    );
    let id = c.req(
        "session/new",
        &format!(r#"{{"cwd":{},"mcpServers":[]}}"#, temp_cwd_json()),
    );
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(10));
    assert!(
        frame.contains("\"error\"") && frame.contains(diagnostic),
        "{frame}"
    );
    frame
}

#[test]
fn unsupported_envelope_schema_version_fails_closed() {
    let mut c = Client::spawn("quiet", &[("FAKE_SCHEMA_VERSION", "2")]);
    let frame = assert_host_unavailable(&mut c, "incompatible host schema");
    assert!(frame.contains("\"code\":-32603"), "{frame}");
    c.finish();
}

#[test]
fn unknown_server_request_gets_method_not_found_and_survives() {
    // A future MSP server-initiated request must not receive a synthetic
    // success result; the typed methodNotFound reply leaves the connection
    // healthy and the method observable in diagnostics.
    let mut c = Client::spawn("unknown_request", &[]);
    c.initialize(1, "");
    c.wait_log_contains("unknown-request-reply:", Duration::from_secs(10));
    let seen = std::fs::read_to_string(&c.fake_log).expect("fake log");
    let reply = seen
        .lines()
        .find(|l| l.starts_with("unknown-request-reply:"))
        .expect("reply logged");
    assert!(reply.contains("-32601"), "code missing: {reply}");
    assert!(
        reply.contains("methodNotFound"),
        "typed kind missing: {reply}"
    );
    assert!(
        reply.contains("method not found: future/request"),
        "method missing: {reply}"
    );
    c.wait_stderr(
        "unsupported MSP server request: future/request",
        Duration::from_secs(10),
    );

    // The stdio connection must remain usable after the unknown request.
    c.finish();
}

#[test]
fn command_timeout_reports_method_id_and_configured_duration() {
    // The env override bounds the admission ack; the error must name the
    // method, request id, and duration so slow-vs-dead hosts are diagnosable.
    let mut c = Client::spawn(
        "happy",
        &[
            ("FAKE_DELAY_METHOD", "initialize"),
            ("FAKE_DELAY_MS", "3000"),
            ("MUSE_COMMAND_TIMEOUT_MS", "200"),
        ],
    );
    assert_host_unavailable(
        &mut c,
        "serve command timed out after 200ms method=initialize id=1",
    );
    c.finish();
}

#[test]
fn resume_reconciliation_presents_unnotified_pending_requests() {
    // The host reports pending work only through approval/listPending: a
    // dropped notification must not leave the request invisible.
    let mut c = Client::spawn("pending_reconcile", &[]);
    let sid = c.new_session(1, ",\"clientCapabilities\":{\"elicitation\":{\"form\":{}}}");
    let rid = c.req("session/resume", &format!("{{\"sessionId\":\"{sid}\"}}"));
    let frame = c.wait_for(&format!("\"id\":{rid}"), Duration::from_secs(15));
    assert!(frame.contains("\"result\""), "resume failed: {frame}");

    let perm = c.wait_for("session/request_permission", Duration::from_secs(15));
    assert!(
        perm.contains("call-1"),
        "reconciled approval missing: {perm}"
    );
    let elicit = c.wait_for("elicitation/create", Duration::from_secs(15));
    assert!(
        elicit.contains("Which?"),
        "reconciled question missing: {elicit}"
    );
    c.wait_stderr(
        "pending reconciliation: 1 approval(s), 1 user input(s) presented",
        Duration::from_secs(10),
    );
    c.finish();
}

#[test]
fn resume_reconciliation_does_not_duplicate_displayed_approval() {
    let mut c = Client::spawn("pending_reconcile_dup", &[]);
    let sid = c.new_session(1, "");
    let _pid = c.prompt(&sid, "needs approval");
    let first = c.wait_for("session/request_permission", Duration::from_secs(15));
    assert!(first.contains("cargo test"), "approval missing: {first}");

    let rid = c.req("session/resume", &format!("{{\"sessionId\":\"{sid}\"}}"));
    let frame = c.wait_for(&format!("\"id\":{rid}"), Duration::from_secs(15));
    assert!(frame.contains("\"result\""), "resume failed: {frame}");
    c.wait_stderr(
        "pending reconciliation: 0 approval(s), 0 user input(s) presented",
        Duration::from_secs(10),
    );
    let frames = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    assert_eq!(
        frames.matches("session/request_permission").count(),
        1,
        "duplicate permission presentation: {frames}"
    );
    c.finish();
}

#[test]
fn resume_does_not_reopen_resolved_approvals() {
    // Issue #238: the host's pending projection includes an approval that
    // durable history already resolved. Reattach must present only the
    // distinct genuine approval, never the terminal ghost.
    let mut c = Client::spawn("resolved_ghost", &[]);
    let sid = c.new_session(1, "");
    let rid = c.req("session/resume", &format!("{{\"sessionId\":\"{sid}\"}}"));
    let frame = c.wait_for(&format!("\"id\":{rid}"), Duration::from_secs(15));
    assert!(frame.contains("\"result\""), "resume failed: {frame}");

    let perm = c.wait_for("session/request_permission", Duration::from_secs(15));
    assert!(
        perm.contains("call-live"),
        "genuine approval missing: {perm}"
    );
    c.wait_stderr(
        "pending reconciliation: 1 approval(s), 0 user input(s) presented",
        Duration::from_secs(10),
    );
    let frames = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    assert!(
        !frames.contains("call-stale"),
        "resolved approval was reopened: {frames}"
    );
    assert_eq!(
        frames.matches("session/request_permission").count(),
        1,
        "expected exactly one permission presentation: {frames}"
    );
    // Reading history is a log-fold query: it must not mint admission
    // records in the log it reads. (The resume usage fallback makes its own
    // single backward read, with a commandId.)
    c.wait_stderr(
        "resolved-approval history: 1 resolved approval(s) in 2 page(s)",
        Duration::from_secs(10),
    );
    let input = std::fs::read_to_string(format!("{}.input", c.fake_log)).unwrap();
    let continued = input
        .lines()
        .find(|line| line.contains("\"cursor\": \"cur-ghost-1\""))
        .unwrap_or_else(|| panic!("second history page requested: {input}"));
    assert!(
        !continued.contains("commandId"),
        "history reads carry no commandId: {continued}"
    );
    c.finish();
}

#[test]
fn resume_finds_a_resolved_approval_deep_in_history() {
    // The terminal record sits past 100 backward pages; a page cap would
    // miss it and reopen the ghost.
    let mut c = Client::spawn("resolved_ghost", &[("FAKE_GHOST_PAGES", "150")]);
    let sid = c.new_session(1, "");
    let rid = c.req("session/resume", &format!("{{\"sessionId\":\"{sid}\"}}"));
    let frame = c.wait_for(&format!("\"id\":{rid}"), Duration::from_secs(15));
    assert!(frame.contains("\"result\""), "resume failed: {frame}");
    let perm = c.wait_for("session/request_permission", Duration::from_secs(15));
    assert!(
        perm.contains("call-live"),
        "genuine approval missing: {perm}"
    );
    c.wait_stderr(
        "resolved-approval history: 1 resolved approval(s) in 151 page(s)",
        Duration::from_secs(10),
    );
    let frames = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    assert!(
        !frames.contains("call-stale"),
        "resolved approval was reopened: {frames}"
    );
    c.finish();
}

#[test]
fn a_reissued_resolved_approval_after_resume_stays_closed() {
    // Nothing is pending at reattach, so no history is read then. The host
    // later reissues the resolved approval; history is read on that first
    // approval and the ghost is dropped.
    let mut c = Client::spawn("resolved_ghost", &[("FAKE_GHOST_REISSUE", "1")]);
    let sid = c.new_session(1, "");
    let rid = c.req("session/resume", &format!("{{\"sessionId\":\"{sid}\"}}"));
    let frame = c.wait_for(&format!("\"id\":{rid}"), Duration::from_secs(15));
    assert!(frame.contains("\"result\""), "resume failed: {frame}");
    std::thread::sleep(Duration::from_millis(300));
    let stderr = std::fs::read_to_string(&c.stderr_log).unwrap_or_default();
    assert!(
        !stderr.contains("resolved-approval history"),
        "no history read while nothing is pending: {stderr}"
    );
    let _pid = c.prompt(&sid, "do it");
    let perm = c.wait_for("session/request_permission", Duration::from_secs(15));
    assert!(
        perm.contains("call-live"),
        "genuine approval missing: {perm}"
    );
    c.wait_stderr(
        "approval ap-stale dropped: already resolved",
        Duration::from_secs(10),
    );
    let frames = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    assert!(
        !frames.contains("call-stale"),
        "resolved approval was reopened: {frames}"
    );
    c.finish();
}

#[test]
fn status_changed_seeds_and_targets_session_attention() {
    let mut c = Client::spawn("status_flags", &[]);
    let sid = c.new_session(2, "");

    let seeded = c.wait_for(
        "\"sessionUpdate\":\"session_info_update\"",
        Duration::from_secs(15),
    );
    assert!(
        seeded.contains("\"status\":\"running\""),
        "status seed missing: {seeded}"
    );
    assert!(
        seeded.contains("\"attention\":[\"approvalPending\"]"),
        "known attention seed missing: {seeded}"
    );
    assert!(
        !seeded.contains("futureAttention"),
        "unknown attention must be ignored: {seeded}"
    );

    let rid = c.req("session/resume", &format!("{{\"sessionId\":\"{sid}\"}}"));
    let resumed = c.wait_for(&format!("\"id\":{rid}"), Duration::from_secs(15));
    assert!(resumed.contains("\"result\""), "resume failed: {resumed}");
    let permission = c.wait_for("session/request_permission", Duration::from_secs(15));
    c.wait_stderr(
        "pending reconciliation: 1 approval(s), 0 user input(s) presented",
        Duration::from_secs(10),
    );
    let frames = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    assert!(
        !frames.contains("ui-status") && !frames.contains("elicitation/create"),
        "input attention was not targeted: {frames}"
    );

    let permission_id = extract_str(&permission, "id").expect("permission request id");
    c.respond_error(&permission_id);
    c.wait_input("\"cursor\": \"cur-9\"", Duration::from_secs(15));
    let generic = c.wait_for("\"status\":\"unknown\"", Duration::from_secs(15));
    assert!(
        !generic.contains("futureAttention"),
        "unknown attention leaked into the generic projection: {generic}"
    );
    let cleared = c.wait_for("\"status\":\"idle\"", Duration::from_secs(15));
    assert!(
        cleared.contains("\"attention\":[]"),
        "cleared attention was not rendered: {cleared}"
    );
    c.finish();
}

#[test]
fn needs_input_status_reaches_the_editor_with_its_reasons() {
    let mut c = Client::spawn("needs_input_status", &[]);
    let sid = c.new_session(2, "");
    let pid = c.prompt(&sid, "ask me something");
    // Muse 1.4.18 sends the experimental `needsInput` status to this
    // adapter, which opts into `experimentalApi`. It is a known status, not
    // the generic `unknown`, and its reasons ride verbatim.
    let waiting = c.wait_for("\"status\":\"needsInput\"", Duration::from_secs(15));
    let frame: serde_json::Value = serde_json::from_str(&waiting).unwrap();
    let muse = &frame["params"]["update"]["_meta"]["muse"];
    assert_eq!(
        muse["needsInputReasons"],
        serde_json::json!(["approvalPending", "futureReason"]),
        "{waiting}"
    );
    let state = c.wait_for("requires_action", Duration::from_secs(15));
    assert!(state.contains(&sid), "{state}");
    // The next status event omits the reasons, which clears them.
    let running = c.wait_for("\"status\":\"running\"", Duration::from_secs(15));
    let frame: serde_json::Value = serde_json::from_str(&running).unwrap();
    let muse = &frame["params"]["update"]["_meta"]["muse"];
    assert!(muse.get("needsInputReasons").is_none(), "{running}");
    c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    let log = std::fs::read_to_string(&c.stderr_log).unwrap_or_default();
    assert!(
        !log.contains("unknown MSP session status"),
        "needsInput was treated as unknown: {log}"
    );
    c.finish();
}

#[test]
fn v2_session_info_updates_patch_one_complete_muse_object() {
    let mut c = Client::spawn("metadata_patch", &[]);
    let sid = c.new_session(2, "");
    let pid = c.prompt(&sid, "exercise metadata patches");
    let snapshot = c.wait_for_all(
        &[
            "\"foregroundCompleted\"",
            "\"branch\":\"feat/patch-safe\"",
            "\"status\":\"running\"",
            "\"attention\":[]",
            "\"nameOrigin\":\"custom\"",
            "\"generatedName\":\"Patch safe\"",
            "\"modelRetry\"",
            "\"attempt\":1",
        ],
        Duration::from_secs(15),
    );
    let frame: serde_json::Value = serde_json::from_str(&snapshot).unwrap();
    let muse = &frame["params"]["update"]["_meta"]["muse"];
    assert_eq!(muse["branch"]["branch"], "feat/patch-safe", "{snapshot}");
    assert_eq!(muse["status"], "running", "{snapshot}");
    assert_eq!(muse["nameOrigin"], "custom", "{snapshot}");
    assert_eq!(muse["generatedName"], "Patch safe", "{snapshot}");
    assert_eq!(muse["modelRetry"]["attempt"], 1, "{snapshot}");
    assert_eq!(
        muse["foregroundCompleted"]["blockingAgents"][0], "reviewer",
        "{snapshot}"
    );
    let accepted = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(accepted.contains("\"result\""), "{accepted}");
    c.wait_for("\"state\":\"idle\"", Duration::from_secs(15));
    c.finish();
}

#[test]
fn session_list_pull_rows_do_not_clear_live_session_metadata() {
    let mut c = Client::spawn("pull_row_metadata", &[]);
    let sid = c.new_session(2, "");
    let pid = c.prompt(&sid, "publish live metadata");
    c.wait_for_all(
        &[
            "\"branch\":\"keep/live\"",
            "\"status\":\"running\"",
            "\"attention\":[\"approvalPending\"]",
        ],
        Duration::from_secs(15),
    );
    let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(done.contains("\"result\""), "{done}");
    c.wait_for("\"state\":\"idle\"", Duration::from_secs(15));

    let list = c.req("session/list", &format!("{{\"cwd\":{}}}", temp_cwd_json()));
    c.wait_for(&format!("\"id\":{list}"), Duration::from_secs(15));
    let mark = c.frames.lock().unwrap_or_else(|p| p.into_inner()).len();

    let resume = c.req("session/resume", &format!("{{\"sessionId\":\"{sid}\"}}"));
    c.wait_for(&format!("\"id\":{resume}"), Duration::from_secs(15));
    let frames = c.frames.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let snapshot = frames[mark..]
        .iter()
        .filter_map(|frame| serde_json::from_str::<serde_json::Value>(frame).ok())
        .find(|frame| {
            frame["params"]["update"]["sessionUpdate"] == serde_json::json!("session_info_update")
                && frame["params"]["update"]["_meta"]["muse"]["branch"]["branch"]
                    == serde_json::json!("keep/live")
        })
        .unwrap_or_else(|| panic!("no preserved metadata snapshot: {frames:#?}"));
    assert_eq!(
        snapshot["params"]["update"]["_meta"]["muse"]["status"],
        serde_json::json!("running"),
        "{snapshot}"
    );
    assert_eq!(
        snapshot["params"]["update"]["_meta"]["muse"]["attention"],
        serde_json::json!(["approvalPending"]),
        "{snapshot}"
    );
    c.finish();
}

#[test]
fn todo_list_changed_maps_to_an_acp_plan() {
    let mut c = Client::spawn("todo", &[]);
    let sid = c.new_session(1, "");
    let _pid = c.prompt(&sid, "do the thing");
    let plan = c.wait_for("\"sessionUpdate\":\"plan\"", Duration::from_secs(15));
    assert!(plan.contains(&sid), "plan must target our session: {plan}");
    assert!(
        plan.contains("Read the schema"),
        "completed entry missing: {plan}"
    );
    assert!(
        plan.contains(
            "\"content\":\"Map todo lists\",\"priority\":\"medium\",\"status\":\"in_progress\""
        ),
        "in-progress entry missing: {plan}"
    );
    assert!(plan.contains("Add tests"), "pending entry missing: {plan}");
    // Cancelled is not completed: it must fall back to pending.
    assert!(
        plan.contains(
            "\"content\":\"Dropped task\",\"priority\":\"medium\",\"status\":\"pending\""
        ),
        "cancelled entry must stay pending: {plan}"
    );
    c.finish();
}

#[test]
fn an_empty_todo_list_clears_the_plan() {
    let mut c = Client::spawn("todo_cleared", &[]);
    let sid = c.new_session(1, "");
    let _pid = c.prompt(&sid, "clear the plan");
    c.wait_for("\"sessionUpdate\":\"plan\"", Duration::from_secs(15));
    let cleared = c.wait_for("\"entries\":[]", Duration::from_secs(15));
    assert!(cleared.contains(&sid), "cleared plan frame: {cleared}");
    c.finish();
}

#[test]
fn resume_restores_the_plan_from_the_snapshot() {
    let mut c = Client::spawn("todo_resume", &[]);
    let sid = c.new_session(1, "");
    let rid = c.req("session/resume", &format!("{{\"sessionId\":\"{sid}\"}}"));
    let frame = c.wait_for(&format!("\"id\":{rid}"), Duration::from_secs(15));
    assert!(frame.contains("\"result\""), "resume failed: {frame}");
    let plan = c.wait_for("\"sessionUpdate\":\"plan\"", Duration::from_secs(15));
    assert!(
        plan.contains("Read the schema"),
        "snapshot plan missing: {plan}"
    );
    c.finish();
}

#[test]
fn v2_todo_list_changed_maps_to_a_plan_update() {
    let mut c = Client::spawn("todo", &[]);
    let sid = c.new_session(2, "");
    let _pid = c.prompt(&sid, "do the thing");
    let plan = c.wait_for("\"sessionUpdate\":\"plan_update\"", Duration::from_secs(15));
    assert!(plan.contains(&sid), "plan must target our session: {plan}");
    assert!(
        plan.contains("\"plan\":{\"type\":\"items\",\"planId\":\"muse-todo\""),
        "v2 items plan missing: {plan}"
    );
    assert!(
        plan.contains("Read the schema"),
        "completed entry missing: {plan}"
    );
    assert!(
        plan.contains(
            "\"content\":\"Map todo lists\",\"priority\":\"medium\",\"status\":\"in_progress\""
        ),
        "in-progress entry missing: {plan}"
    );
    assert!(
        plan.contains(
            "\"content\":\"Dropped task\",\"priority\":\"medium\",\"status\":\"pending\""
        ),
        "cancelled entry must stay pending: {plan}"
    );
    assert!(
        !plan.contains("\"sessionUpdate\":\"plan\""),
        "v1 plan frame leaked into v2: {plan}"
    );
    c.finish();
}

#[test]
fn v2_empty_todo_list_removes_the_plan() {
    let mut c = Client::spawn("todo_cleared", &[]);
    let sid = c.new_session(2, "");
    let _pid = c.prompt(&sid, "clear the plan");
    c.wait_for("\"sessionUpdate\":\"plan_update\"", Duration::from_secs(15));
    let removed = c.wait_for(
        "\"sessionUpdate\":\"plan_removed\"",
        Duration::from_secs(15),
    );
    assert!(
        removed.contains(&sid),
        "removal must target our session: {removed}"
    );
    assert!(
        removed.contains("\"planId\":\"muse-todo\""),
        "removal must name the plan: {removed}"
    );
    c.finish();
}

#[test]
fn v2_resume_restores_the_plan_from_the_snapshot() {
    let mut c = Client::spawn("todo_resume", &[]);
    let sid = c.new_session(2, "");
    let rid = c.req("session/resume", &format!("{{\"sessionId\":\"{sid}\"}}"));
    let frame = c.wait_for(&format!("\"id\":{rid}"), Duration::from_secs(15));
    assert!(frame.contains("\"result\""), "resume failed: {frame}");
    let plan = c.wait_for("\"sessionUpdate\":\"plan_update\"", Duration::from_secs(15));
    assert!(
        plan.contains("\"planId\":\"muse-todo\"") && plan.contains("Read the schema"),
        "snapshot plan missing: {plan}"
    );
    c.finish();
}

#[test]
fn reasoning_summary_parts_stream_as_thought_chunks() {
    let mut c = Client::spawn("reasoning_stream", &[]);
    let sid = c.new_session(2, "");
    let _pid = c.prompt(&sid, "think aloud");
    let first = c.wait_for("agent_thought_chunk", Duration::from_secs(15));
    assert!(
        first.contains("Considering "),
        "first part missing: {first}"
    );
    c.wait_for("the schema", Duration::from_secs(15));
    let section = c.wait_for("Then testing", Duration::from_secs(15));
    assert!(
        section.contains("\\n\\nThen testing"),
        "part boundary must be a section break: {section}"
    );
    // The final answer is the frame after the thought stream; wait for it so
    // the snapshot below cannot race the host's completion.
    c.wait_for("agent_message_chunk", Duration::from_secs(15));
    // The completed frame must not duplicate what already streamed.
    let frames = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    assert_eq!(
        frames.matches("Considering the schema").count(),
        0,
        "completion must not re-emit streamed text: {frames}"
    );
    assert!(
        frames.contains("agent_message_chunk"),
        "final answer missing: {frames}"
    );
    c.finish();
}

#[test]
fn reasoning_completion_without_deltas_emits_the_summary_once() {
    let mut c = Client::spawn("reasoning_quiet", &[]);
    let sid = c.new_session(1, "");
    let _pid = c.prompt(&sid, "quiet thought");
    let thought = c.wait_for("agent_thought_chunk", Duration::from_secs(15));
    assert!(
        thought.contains("Committed thought"),
        "summary missing: {thought}"
    );
    assert!(
        !thought.contains("messageId"),
        "v1 thought chunks carry no messageId: {thought}"
    );
    let frames = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    assert_eq!(
        frames.matches("Committed thought").count(),
        1,
        "summary must be emitted exactly once: {frames}"
    );
    c.finish();
}

#[test]
fn compact_command_uses_standard_acp_compaction_when_supported() {
    for (ver, extra_init) in [
        (2, ""),
        (1, r#","clientCapabilities":{"session":{"compaction":{}}}"#),
    ] {
        let mut c = Client::spawn("quiet", &[]);
        let sid = c.new_session(ver, extra_init);
        let pid = c.prompt(&sid, "/compact");
        let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
        assert!(
            frame.contains("\"result\""),
            "v{ver} compact failed: {frame}"
        );
        c.wait_log("session/compact", Duration::from_secs(10));
        let compaction = c.wait_for(
            "\"sessionUpdate\":\"compaction_update\"",
            Duration::from_secs(15),
        );
        assert!(
            compaction.contains("\"compactionId\":\"it-c1\"")
                && compaction.contains("\"status\":\"completed\""),
            "v{ver} standard compaction lifecycle missing: {compaction}"
        );
        assert!(
            compaction.contains("\"tokensBefore\":12000")
                && compaction.contains("\"tokensAfter\":8000")
                && !compaction.contains("\"summary\""),
            "v{ver} provenance must be metadata and no summary may be invented: {compaction}"
        );
        assert!(
            !compaction.contains("Compact conversation"),
            "v{ver} standard update must not remain a tool card: {compaction}"
        );
        if ver == 2 {
            c.wait_for("\"state\":\"idle\"", Duration::from_secs(15));
        }
        c.finish();
    }
}

#[test]
fn compact_command_keeps_the_legacy_v1_tool_card_without_negotiation() {
    let mut c = Client::spawn("quiet", &[]);
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "/compact");
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(frame.contains("\"result\""), "compact failed: {frame}");
    c.wait_log("session/compact", Duration::from_secs(10));
    let card = c.wait_for("Compact conversation", Duration::from_secs(15));
    assert!(
        card.contains("Context compacted (12000 → 8000 tokens)")
            && card.contains("\"_meta\":{\"contextCompaction\":{\"version\":1}}"),
        "legacy provenance/card missing: {card}"
    );
    c.finish();
}

#[test]
fn compact_noop_settles_the_prompt_without_faking_work() {
    let mut c = Client::spawn("compact_noop", &[]);
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "/compact");
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"stopReason\":\"end_turn\""),
        "noop compact must settle honestly: {frame}"
    );
    c.wait_stderr(
        "compact declined: no_compactable_history",
        Duration::from_secs(10),
    );
    c.finish();
}

#[test]
fn compact_on_a_session_with_too_little_history_settles_with_a_note() {
    let note = "Muse did not compact this session (compaction_unavailable).";
    for ver in [1, 2] {
        let mut c = Client::spawn("compact_unavailable", &[]);
        let sid = c.new_session(ver, "");
        let pid = c.prompt(&sid, "/compact");
        let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
        assert!(
            !frame.contains("\"error\""),
            "v{ver}: a declined compaction is not a failure: {frame}"
        );
        let shown = c.wait_for(note, Duration::from_secs(15));
        assert!(shown.contains("\"agent_message_chunk\""), "{shown}");
        if ver == 1 {
            assert!(frame.contains("\"stopReason\":\"end_turn\""), "{frame}");
            assert!(
                !shown.contains("messageId"),
                "v1 chunks carry none: {shown}"
            );
            assert!(
                frame_index(&c, note) < frame_index(&c, &format!("\"id\":{pid}")),
                "the note precedes the v1 prompt response"
            );
        } else {
            c.wait_for("\"end_turn\"", Duration::from_secs(15));
        }
        c.wait_input("\"sessionId\"", Duration::from_secs(10));
        c.wait_stderr(
            "compact declined: compaction_unavailable",
            Duration::from_secs(10),
        );
        c.finish();
    }
}

#[test]
fn compact_still_fails_for_other_host_refusals() {
    let mut c = Client::spawn("compact_rejected", &[]);
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "/compact");
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"error\"") && frame.contains("turn_in_progress"),
        "{frame}"
    );
    c.finish();
}

#[test]
fn compact_in_running_text_is_still_a_prompt() {
    // Only a bare /compact is a command; prefixed text stays a turn.
    let mut c = Client::spawn("happy", &[]);
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "please /compact now");
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"stopReason\":\"end_turn\""),
        "prompt must complete normally: {frame}"
    );
    c.wait_input("please /compact now", Duration::from_secs(10));
    c.finish();
}

#[test]
fn goal_and_branch_state_publish_as_session_metadata() {
    let mut c = Client::spawn("goal_branch", &[]);
    let sid = c.new_session(2, "");
    let _pid = c.prompt(&sid, "work");
    let goal = c.wait_for(
        "\"goal\":{\"objective\":\"Green the suite\"",
        Duration::from_secs(15),
    );
    assert!(goal.contains(&sid), "goal targets our session: {goal}");
    assert!(
        goal.contains("\"percentComplete\":42"),
        "percent missing: {goal}"
    );
    assert!(
        goal.contains("Fixing fold tests"),
        "currentWork missing: {goal}"
    );
    let branch = c.wait_for(
        "\"muse\":{\"branch\":{\"branch\":\"feat/msp\"",
        Duration::from_secs(15),
    );
    assert!(branch.contains("\"vcs\":\"git\""), "vcs missing: {branch}");
    c.finish();
}

#[test]
fn goal_timestamps_pass_through_verbatim_and_are_never_invented() {
    for stamped in [true, false] {
        let env: &[(&str, &str)] = if stamped {
            &[("FAKE_GOAL_STAMPS", "1")]
        } else {
            &[]
        };
        let mut c = Client::spawn("goal_branch", env);
        let sid = c.new_session(2, "");
        let _pid = c.prompt(&sid, "work");
        let goal = c.wait_for(
            "\"goal\":{\"objective\":\"Green the suite\"",
            Duration::from_secs(15),
        );
        c.wait_for("\"idle\"", Duration::from_secs(15));
        if stamped {
            assert!(
                goal.contains("\"createdAtMs\":1792432422000")
                    && goal.contains("\"updatedAtMs\":1792436022000"),
                "{goal}"
            );
        } else {
            // A producer that never carried the stamps (tool-result
            // adoptions, pre-1.4.11 logs) must not read as epoch zero.
            let frames = c
                .frames
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .join("\n");
            assert!(
                !frames.contains("createdAtMs") && !frames.contains("updatedAtMs"),
                "{frames}"
            );
        }
        c.finish();
    }
}

#[test]
fn closing_a_session_releases_it_on_muse_1_4_11() {
    for (version, outcome, leaves) in [
        ("1.4.11-R6667.1", "released", true),
        ("1.4.11-R6667.1", "failed", true),
        ("1.4.10-R6427.1", "", false),
    ] {
        let mut c = Client::spawn(
            "quiet",
            &[
                ("FAKE_SERVER_VERSION", version),
                ("FAKE_LEAVE_OUTCOME", outcome),
            ],
        );
        let sid = c.new_session(2, "");
        let id = c.req("session/close", &format!("{{\"sessionId\":\"{sid}\"}}"));
        let closed = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
        assert!(closed.contains("\"result\":{}"), "{closed}");
        if leaves {
            c.wait_stderr(
                &format!("session/leaveCompleted session={sid} outcome={outcome}"),
                Duration::from_secs(15),
            );
            let requests = host_requests(&c, "session/leave");
            assert_eq!(requests.len(), 1, "{requests:?}");
            assert_eq!(requests[0]["sessionId"], sid.as_str());
            assert_eq!(requests[0]["stop"], true, "unfinished work stops first");
            if outcome == "failed" {
                c.wait_stderr("reason=timeout", Duration::from_secs(5));
            }
        } else {
            // Give a stray leave time to show up.
            let list = c.req("session/list", "{}");
            c.wait_for(&format!("\"id\":{list}"), Duration::from_secs(15));
            assert!(host_requests(&c, "session/leave").is_empty());
        }
        c.finish();
    }
}

#[test]
fn recovery_observations_on_host_errors_reach_the_editor_and_the_log() {
    for (shape, complete) in [("complete", true), ("partial", false)] {
        let mut c = Client::spawn("quiet", &[("FAKE_RESUME_RECOVERY", shape)]);
        c.initialize(2, "");
        let id = c.req("session/resume", r#"{"sessionId":"msp-sess-1"}"#);
        let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
        let reply: serde_json::Value = serde_json::from_str(&frame).expect("reply JSON");
        assert!(reply["error"].is_object(), "{frame}");
        let observation = &reply["error"]["data"]["recoveryObservation"];
        if complete {
            assert_eq!(observation["qualification"], "unavailable", "{frame}");
            assert_eq!(observation["effectiveSource"], "hostPolicy", "{frame}");
            c.wait_stderr(
                "recovery observation session=msp-sess-1 construction=construct-1 requested=on effective=off source=hostPolicy qualification=unavailable",
                Duration::from_secs(10),
            );
        } else {
            // An unusable observation establishes nothing and is not relayed.
            assert!(observation.is_null(), "{frame}");
        }
        c.finish();
    }
}

#[test]
fn an_explicit_null_goal_clears_the_metadata() {
    let mut c = Client::spawn("goal_clear", &[]);
    let sid = c.new_session(2, "");
    let _pid = c.prompt(&sid, "clear it");
    c.wait_for("\"goal\":{\"objective\":\"Old\"", Duration::from_secs(15));
    let cleared = c.wait_for("\"goal\":null", Duration::from_secs(15));
    assert!(
        cleared.contains(&sid),
        "clear targets our session: {cleared}"
    );
    c.finish();
}

#[test]
fn resume_restores_goal_and_branch_from_the_snapshot() {
    let mut c = Client::spawn("goal_branch_resume", &[]);
    let sid = c.new_session(2, "");
    let rid = c.req("session/resume", &format!("{{\"sessionId\":\"{sid}\"}}"));
    let frame = c.wait_for(&format!("\"id\":{rid}"), Duration::from_secs(15));
    assert!(frame.contains("\"result\""), "resume failed: {frame}");
    let goal = c.wait_for(
        "\"goal\":{\"objective\":\"Snapshot goal\"",
        Duration::from_secs(15),
    );
    assert!(
        goal.contains("\"status\":\"paused\""),
        "status missing: {goal}"
    );
    c.wait_for("\"branch\":\"main\"", Duration::from_secs(15));
    c.finish();
}

#[test]
fn goal_control_remains_host_driven_without_acp_negotiation() {
    let mut c = Client::spawn("quiet", &[]);
    let sid = c.new_session(2, "");
    let requests = [
        ("goal/set", ",\"objective\":\"editor goal\""),
        ("goal/edit", ",\"objective\":\"edited goal\""),
        ("goal/pause", ""),
        ("goal/resume", ""),
        ("goal/clear", ""),
    ];
    for (index, (method, extra)) in requests.into_iter().enumerate() {
        let id = c.req(
            method,
            &format!("{{\"sessionId\":\"{sid}\",\"commandId\":\"editor-goal-{index}\"{extra}}}"),
        );
        let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
        assert!(
            frame.contains("\"code\":-32601"),
            "{method} must stay outside the ACP surface: {frame}"
        );
    }
    let seen = std::fs::read_to_string(&c.fake_log).unwrap_or_default();
    for method in [
        "goal/set",
        "goal/edit",
        "goal/pause",
        "goal/resume",
        "goal/clear",
    ] {
        assert!(
            !seen.lines().any(|line| line == method),
            "{method} must not reach the MSP host: {seen}"
        );
    }
    c.finish();
}

#[test]
fn subagent_items_render_as_visible_tool_cards() {
    let mut c = Client::spawn("subagent", &[]);
    let sid = c.new_session(1, "");
    let _pid = c.prompt(&sid, "delegate");
    let started = c.wait_for("subagent-it-sub1", Duration::from_secs(15));
    assert!(
        started.contains("researcher: survey failing tests"),
        "objective title missing: {started}"
    );
    let done = c.wait_for("child finished", Duration::from_secs(15));
    assert!(
        done.contains("\"status\":\"completed\""),
        "terminal status missing: {done}"
    );
    assert!(
        done.contains("\"childSessionId\":\"child-sess-1\""),
        "child session meta missing: {done}"
    );
    assert!(
        done.contains("\"controlStatus\":\"closed\""),
        "control status meta missing: {done}"
    );
    assert!(done.contains(&sid), "wrong session: {done}");
    c.finish();
}

#[test]
fn workflow_items_render_children_state() {
    let mut c = Client::spawn("workflow", &[]);
    let sid = c.new_session(2, "");
    let _pid = c.prompt(&sid, "run workflow");
    let card = c.wait_for("workflow-it-wf1", Duration::from_secs(15));
    assert!(
        card.contains("Workflow triage-batch"),
        "title missing: {card}"
    );
    assert!(
        card.contains("triage issue #1 [c1]: started (triage)"),
        "child state and id missing: {card}"
    );
    assert!(
        !card.contains("childControlUnavailableReason"),
        "child control is supported now: {card}"
    );
    let done = c.wait_for("triage issue #1 [c1]: completed", Duration::from_secs(15));
    assert!(
        done.contains("\"workflowRunId\":\"wfr-1\""),
        "run id meta missing: {done}"
    );
    c.finish();
}

/// `/workflow pause|resume [<runId>]` maps onto `workflow/pause` and
/// `workflow/resume`. A single live run may be implied, the ids are never
/// guessed, and the pause folds as the workflow card's `paused` member while
/// the resumed launch arrives as a new item naming the run it superseded.
#[test]
fn workflow_pause_and_resume_map_to_host_methods() {
    let mut c = Client::spawn("workflow_control", &[]);
    let sid = c.new_session(2, "");
    let commands = c.wait_for("available_commands_update", Duration::from_secs(15));
    assert!(
        commands.contains("\"name\":\"workflow\"") && commands.contains("pause|resume [<runId>]"),
        "workflow must be advertised: {commands}"
    );

    // Without a running workflow there is nothing to pause.
    let pid = c.prompt(&sid, "/workflow pause");
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"code\":-32602") && frame.contains("no workflow runs are running"),
        "pause without a workflow must fail closed: {frame}"
    );

    let _run = c.prompt(&sid, "run workflow");
    c.wait_for("triage issue #1 [c1]: started", Duration::from_secs(15));

    // A bare command lists the live runs with their state.
    let pid = c.prompt(&sid, "/workflow");
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"code\":-32602") && frame.contains("wfr-control (running, 1 child)"),
        "bare /workflow must list live runs: {frame}"
    );
    // An unknown run is a usage error, never a host call.
    let pid = c.prompt(&sid, "/workflow pause nope");
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"code\":-32602") && frame.contains("unknown workflow run nope"),
        "unknown run must fail closed: {frame}"
    );

    // A single live run may be implied; the pause folds onto the card.
    let pid = c.prompt(&sid, "/workflow pause");
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"result\""),
        "pause must settle on the admission ack: {frame}"
    );
    c.wait_input(
        "\"workflowRunId\": \"wfr-control\"",
        Duration::from_secs(10),
    );
    let paused = c.wait_for("(paused)", Duration::from_secs(15));
    assert!(
        paused.contains("\"paused\":true"),
        "pause folds into the card meta: {paused}"
    );

    // Resume names the paused run; the reply drives the session's busy turn
    // and the resumed launch is a new item naming its predecessor.
    let pid = c.prompt(&sid, "/workflow resume wfr-control");
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"result\""),
        "resume must settle on the admission ack: {frame}"
    );
    let resumed = c.wait_for("it-wf-resumed", Duration::from_secs(15));
    assert!(
        resumed.contains("\"resumeFromRunId\":\"wfr-control\"")
            && resumed.contains("\"workflowRunId\":\"wfr-control\""),
        "the resumed launch names the paused run: {resumed}"
    );

    // The resumed generation is the only live state of that run: the listing
    // shows it running again, and an implied pause targets it.
    let pid = c.prompt(&sid, "/workflow");
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        frame.contains("wfr-control (running, 1 child)") && !frame.contains("paused"),
        "the resumed generation is running: {frame}"
    );
    let pid = c.prompt(&sid, "/workflow pause");
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(frame.contains("\"result\""), "{frame}");
    c.wait_input(
        "\"workflowRunId\": \"wfr-control\"",
        Duration::from_secs(10),
    );
    let input = std::fs::read_to_string(format!("{}.input", c.fake_log)).expect("fake input");
    let controls: Vec<&str> = input
        .lines()
        .filter(|line| line.contains("\"workflowRunId\""))
        .collect();
    assert_eq!(
        controls.len(),
        3,
        "pause, resume, and the resumed pause reach the host: {input}"
    );
    assert!(controls[0].contains("\"wfr-control\""));
    assert!(controls[1].contains("\"wfr-control\""));
    assert!(controls[2].contains("\"wfr-control\""));
    c.finish();
}

#[test]
fn workflow_child_control_keys_the_current_attempt() {
    // `/workflow-child skip|retry <childId>` maps onto
    // `workflow/childControl`, taking the attempt from the latest folded
    // workflow item, never from the user.
    let mut c = Client::spawn("workflow_control", &[]);
    let sid = c.new_session(2, "");
    let commands = c.wait_for("available_commands_update", Duration::from_secs(15));
    assert!(
        commands.contains("\"name\":\"workflow-child\""),
        "workflow-child must be advertised: {commands}"
    );
    // Without a running workflow there is nothing to control.
    let pid = c.prompt(&sid, "/workflow-child retry c1");
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"code\":-32602") && frame.contains("no running workflow children"),
        "control without a workflow must fail closed: {frame}"
    );

    let _run = c.prompt(&sid, "run workflow");
    c.wait_for("triage issue #1 [c1]: started", Duration::from_secs(15));

    // A bare command lists the controllable children.
    let pid = c.prompt(&sid, "/workflow-child");
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"code\":-32602")
            && frame.contains("c1 (triage issue #1, started, attempt 1, model muse-spark-1.3)"),
        "bare /workflow-child must list children: {frame}"
    );
    // An unknown child is a usage error, never a host call.
    let pid = c.prompt(&sid, "/workflow-child skip nope");
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"code\":-32602") && frame.contains("nope"),
        "unknown child must fail closed: {frame}"
    );

    let pid = c.prompt(&sid, "/workflow-child retry c1");
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"result\""),
        "retry must settle on the admission ack: {frame}"
    );
    c.wait_input("\"action\": \"retry\"", Duration::from_secs(10));
    // The card already says "started" from attempt 1, so waiting for that
    // text returns at once. Wait for the second card update instead, the one
    // the host's attempt-2 announcement produces: only after it has the
    // adapter folded attempt 2.
    c.wait_for_count(
        &[
            "\"toolCallId\":\"workflow-it-wf-control\"",
            "triage issue #1 [c1]: started",
        ],
        2,
        Duration::from_secs(15),
    );

    // The retry's announced attempt 2 keys the next control.
    let pid = c.prompt(&sid, "/workflow-child skip c1");
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"result\""),
        "skip must settle on the admission ack: {frame}"
    );
    c.wait_input("\"action\": \"skip\"", Duration::from_secs(10));
    let input = std::fs::read_to_string(format!("{}.input", c.fake_log)).expect("fake input");
    let controls: Vec<&str> = input
        .lines()
        .filter(|line| line.contains("\"action\""))
        .collect();
    assert_eq!(controls.len(), 2, "two controls reach the host: {input}");
    for (line, attempt, action) in [(controls[0], 1, "retry"), (controls[1], 2, "skip")] {
        for field in [
            format!("\"attempt\": {attempt}"),
            format!("\"action\": \"{action}\""),
            "\"childId\": \"c1\"".to_string(),
            "\"workflowRunId\": \"wfr-control\"".to_string(),
        ] {
            assert!(line.contains(&field), "{action} is missing {field}: {line}");
        }
    }
    c.finish();
}

#[test]
fn workflow_child_control_surfaces_stale_attempt() {
    // The host advanced the child without announcing it, so the adapter's
    // attempt is stale: the rejection is shown, not silently re-keyed.
    let mut c = Client::spawn("workflow_control", &[("FAKE_WORKFLOW_SILENT_RETRY", "1")]);
    let sid = c.new_session(2, "");
    let _run = c.prompt(&sid, "run workflow");
    c.wait_for("triage issue #1 [c1]: started", Duration::from_secs(15));
    let pid = c.prompt(&sid, "/workflow-child retry c1");
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"result\""),
        "first retry is admitted: {frame}"
    );
    let pid = c.prompt(&sid, "/workflow-child retry c1");
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"error\"") && frame.contains("stale_attempt"),
        "stale attempt must surface: {frame}"
    );
    let input = std::fs::read_to_string(format!("{}.input", c.fake_log)).expect("fake input");
    assert_eq!(
        input.lines().filter(|l| l.contains("\"action\"")).count(),
        2,
        "the stale control is sent once, never retried: {input}"
    );
    c.finish();
}

#[test]
fn workflow_async_task_stop_admits_cancel_and_waits_for_view_terminal() {
    let mut c = Client::spawn("workflow_control", &[]);
    let sid = c.new_session(
        2,
        ",\"capabilities\":{\"_meta\":{\"jetbrains\":{\"air\":{\"version\":1,\"capabilities\":[\"asyncTasks\"]}}}}",
    );
    let _pid = c.prompt(&sid, "run workflow");
    let spawned = c.wait_for("async_task_spawned", Duration::from_secs(15));
    assert!(
        spawned.contains("\"asyncTaskId\":\"wfr-control\""),
        "workflow run id must be the async task id: {spawned}"
    );
    assert!(
        spawned.contains("\"canStop\":true"),
        "workflow task must advertise the stop surface: {spawned}"
    );
    let stop_id = c.req(
        "_session/async_task/stop",
        &format!("{{\"sessionId\":\"{sid}\",\"asyncTaskId\":\"wfr-control\"}}"),
    );
    let ack = c.wait_for(&format!("\"id\":{stop_id}"), Duration::from_secs(15));
    // AIR's stop result; the cancel is admission only, and the workflow's
    // own terminal settles the task.
    assert!(ack.contains("\"result\":{\"stopped\":true}"), "{ack}");
    c.wait_log("workflow/cancel", Duration::from_secs(15));
    let stopped = c.wait_for("\"state\":\"stopped\"", Duration::from_secs(15));
    assert!(
        stopped.contains("wfr-control"),
        "workflow view terminal must settle the async task: {stopped}"
    );
    let idle = c.wait_for("\"stopReason\":\"cancelled\"", Duration::from_secs(15));
    assert!(
        idle.contains("\"state\":\"idle\""),
        "launching turn must settle from the later view terminal: {idle}"
    );
    c.finish();
}

#[test]
fn user_shell_items_render_exit_facts_verbatim() {
    let mut c = Client::spawn("usershell_item", &[]);
    let sid = c.new_session(1, "");
    let _pid = c.prompt(&sid, "check status");
    let card = c.wait_for("shell-it-sh1", Duration::from_secs(15));
    assert!(card.contains("git status"), "command missing: {card}");
    assert!(card.contains("## main"), "output missing: {card}");
    assert!(
        card.contains("exited with code 0"),
        "exit fact missing: {card}"
    );
    assert!(card.contains("\"exitCode\":0"), "exit meta missing: {card}");
    c.finish();
}

#[test]
fn unknown_kinds_render_fallback_text_only() {
    let mut c = Client::spawn("unknown_kind", &[]);
    let sid = c.new_session(1, "");
    let _pid = c.prompt(&sid, "surprise me");
    let card = c.wait_for("item-it-u1", Duration::from_secs(15));
    assert!(
        card.contains("Previewed a hologram"),
        "fallback missing: {card}"
    );
    assert!(
        card.contains("\"itemKind\":\"hologramPreview\""),
        "kind provenance missing: {card}"
    );
    // The final answer must still arrive.
    c.wait_for("done", Duration::from_secs(15));
    let frames = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    assert!(
        !frames.contains("it-u2"),
        "a kind with no fallbackText must stay invisible: {frames}"
    );
    c.finish();
}

#[test]
fn session_fork_advertises_and_copies_without_a_cut_point() {
    let mut c = Client::spawn("happy", &[]);
    let sid = c.new_session(1, "");
    let init_frame = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    assert!(
        init_frame.contains("\"fork\":{}"),
        "fork capability not advertised: {init_frame}"
    );
    let cwd = std::path::Path::new(&c.fake_log)
        .parent()
        .expect("fake log parent")
        .join("workspace");
    let fid = c.req(
        "session/fork",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"cwd\":\"{}\"}}",
            cwd.to_str().expect("UTF-8 cwd").replace('\\', "\\\\")
        ),
    );
    let frame = c.wait_for(&format!("\"id\":{fid}"), Duration::from_secs(15));
    assert!(frame.contains("\"result\""), "fork failed: {frame}");
    assert!(
        frame.contains("\"sessionId\":\"msp-sess-forked\""),
        "new session id missing: {frame}"
    );
    c.wait_log("session/fork", Duration::from_secs(10));
    let input = std::fs::read_to_string(format!("{}.input", c.fake_log)).expect("input log");
    let fork_line = input
        .lines()
        .find(|l| l.contains("commandId") && l.contains("msp-sess-1"))
        .expect("fork params logged");
    assert!(
        !fork_line.contains("cutPoint"),
        "no cut point was requested: {fork_line}"
    );

    // The forked session must be registered and promptable.
    let pid = c.prompt("msp-sess-forked", "hello from the fork");
    let pframe = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        pframe.contains("\"stopReason\":\"end_turn\""),
        "forked session prompt failed: {pframe}"
    );
    c.finish();
}

#[test]
fn session_fork_rejects_a_workspace_the_host_did_not_apply() {
    let mut c = Client::spawn("happy", &[]);
    let sid = c.new_session(1, "");
    let different_cwd = std::env::temp_dir().join("unapplied-fork-workspace");
    let fid = c.req(
        "session/fork",
        &serde_json::json!({"sessionId":sid,"cwd":different_cwd}).to_string(),
    );
    let frame = c.wait_for(&format!("\"id\":{fid}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"error\"") && frame.contains("does not match"),
        "fork must not widen adapter scope beyond the MSP root: {frame}"
    );
    c.finish();
}

#[test]
fn session_fork_resolves_a_message_id_cut_point() {
    let mut c = Client::spawn("quiet", &[]);
    let sid = c.new_session(1, "");
    let fid = c.req(
        "session/fork",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"_meta\":{{\"jetbrains\":{{\"air\":{{\"fork\":{{\"version\":1,\"messageId\":\"msg-fork\"}}}}}}}}}}"
        ),
    );
    let frame = c.wait_for(&format!("\"id\":{fid}"), Duration::from_secs(15));
    assert!(frame.contains("\"result\""), "fork failed: {frame}");
    c.wait_log("session/read", Duration::from_secs(10));
    let input = std::fs::read_to_string(format!("{}.input", c.fake_log)).expect("input log");
    let fork_line = input
        .lines()
        .rev()
        .find(|l| l.contains("msp-sess-1"))
        .expect("fork params logged");
    assert!(
        fork_line.contains("\"cutPoint\"") && fork_line.contains("\"lastTurnId\": \"turn-1\""),
        "cut point not resolved to the owning turn: {fork_line}"
    );
    c.finish();
}

#[test]
fn session_fork_rejects_an_unmatched_point_and_ignores_a_malformed_one() {
    // AIR: a fork point that matches no message fails with invalid params
    // before any fork reaches the host.
    let mut c = Client::spawn("quiet", &[]);
    let sid = c.new_session(1, "");
    let missing = c.req(
        "session/fork",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"_meta\":{{\"jetbrains\":{{\"air\":{{\"fork\":{{\"version\":1,\"messageId\":\"no-such-message\"}}}}}}}}}}"
        ),
    );
    let frame = c.wait_for(&format!("\"id\":{missing}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"code\":-32602") && frame.contains("not found in session history"),
        "unresolved point must fail closed: {frame}"
    );
    let seen = std::fs::read_to_string(&c.fake_log).expect("fake log");
    assert!(
        !seen.lines().any(|l| l == "session/fork"),
        "no fork command may reach the host on an unmatched point: {seen}"
    );
    c.finish();

    // AIR ignores a fork object without version 1 or a non-blank messageId,
    // and forks the whole session.
    for fork in [
        r#"{"messageFingerprint":"abc","messageOccurrence":1}"#,
        r#"{"version":2,"messageId":"msg-fork"}"#,
        r#"{"version":1,"messageId":"  "}"#,
    ] {
        let mut c = Client::spawn("quiet", &[]);
        let sid = c.new_session(1, "");
        let id = c.req(
            "session/fork",
            &format!(
                "{{\"sessionId\":\"{sid}\",\"_meta\":{{\"jetbrains\":{{\"air\":{{\"fork\":{fork}}}}}}}}}"
            ),
        );
        let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
        assert!(frame.contains("\"result\""), "{fork}: {frame}");
        let fork_params = &host_requests(&c, "session/fork")[0];
        assert!(
            fork_params.get("cutPoint").is_none(),
            "{fork}: {fork_params}"
        );
        c.finish();
    }
}

#[test]
fn durable_host_crash_restarts_and_reattaches() {
    let marker = std::env::temp_dir().join(format!(
        "muse-acp-restart-{}-{}.marker",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let marker_str = marker.to_str().unwrap().to_string();
    let mut c = Client::spawn("host_exit", &[("FAKE_RESTART_MARKER", marker_str.as_str())]);
    let sid = c.new_session(1, "");
    let load = c.req(
        "session/load",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"_meta\":{{\"muse\":{{\"permissionProfile\":\"team-safe\"}}}}}}"
        ),
    );
    let loaded = c.wait_for(&format!("\"id\":{load}"), Duration::from_secs(15));
    assert!(
        loaded.contains("\"result\""),
        "profile load must succeed before the crash: {loaded}"
    );
    let p1 = c.prompt(&sid, "before crash");
    let f1 = c.wait_for(&format!("\"id\":{p1}"), Duration::from_secs(15));
    assert!(
        f1.contains("\"stopReason\":\"end_turn\""),
        "first turn must settle before the crash: {f1}"
    );
    c.wait_stderr(
        "host-restarted attempt=1 sessions=1 failures=0",
        Duration::from_secs(10),
    );
    c.wait_log("view/subscribe", Duration::from_secs(10));
    c.wait_stderr("host-ready", Duration::from_secs(10));

    // The re-attached session must remain usable on the replacement host.
    let p2 = c.prompt(&sid, "after crash");
    let f2 = c.wait_for(&format!("\"id\":{p2}"), Duration::from_secs(15));
    assert!(
        f2.contains("\"stopReason\":\"end_turn\""),
        "post-restart prompt failed: {f2}"
    );
    let resumes = host_requests(&c, "session/resume");
    assert!(
        resumes.len() >= 2,
        "the client load and replacement-host reattach must both resume: {resumes:?}"
    );
    assert_eq!(
        resumes
            .iter()
            .filter(|params| params["permissionProfile"] == "team-safe")
            .count(),
        1,
        "only the client's load may select its launch profile: {resumes:?}"
    );
    assert!(
        resumes
            .iter()
            .skip(1)
            .all(|params| params.get("permissionProfile").is_none()),
        "adapter recovery must not repeat the client's profile: {resumes:?}"
    );
    c.finish();
    let _ = std::fs::remove_file(&marker);
}

#[test]
fn a_host_that_crashes_after_every_restart_is_not_relaunched_forever() {
    // Each replacement host becomes usable and then crashes again. The
    // per-restart attempt budget resets on every successful relaunch, so the
    // adapter needs a cross-generation cap (#133): it must stop, settle the
    // editor, and exit instead of spawning hosts indefinitely.
    let mut c = Client::spawn("host_crash_loop", &[]);
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "start the loop");
    c.wait_stderr("host restart budget exhausted", Duration::from_secs(60));
    c.wait_stderr(
        "keeps exiting right after it restarts",
        Duration::from_secs(5),
    );
    // The prompt settles (the first restart reconciles it) rather than hang.
    c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    let status = c
        .child
        .wait_timeout(Duration::from_secs(15))
        .expect("wait")
        .expect("adapter exited");
    assert!(!status.success(), "a crash loop is a failure: {status}");
    let spawned = std::fs::read_to_string(format!("{}.pid", c.fake_log))
        .expect("pid log")
        .lines()
        .count();
    // The first host plus at most the budgeted restarts.
    assert!(
        (2..=6).contains(&spawned),
        "host generations must be bounded: {spawned}"
    );
}

#[test]
fn adapter_truncation_is_visible_and_configurable() {
    let mut c = Client::spawn("tool_huge_output", &[("MUSE_TOOL_OUTPUT_LIMIT", "300")]);
    let sid = c.new_session(1, "");
    let _pid = c.prompt(&sid, "read big");
    let card = c.wait_for("call-big", Duration::from_secs(15));
    assert!(
        card.contains("…[truncated]"),
        "human marker missing: {card}"
    );
    assert!(
        card.contains("\"truncated\":{\"source\":\"adapter\""),
        "machine metadata missing: {card}"
    );
    assert!(
        card.contains("\"originalChars\":20000"),
        "original length missing: {card}"
    );
    assert!(
        card.contains("\"retainedChars\":288"),
        "retained length missing: {card}"
    );
    assert!(
        card.contains("START") && card.contains("FAILURE AT END"),
        "{card}"
    );
    let parsed: serde_json::Value = serde_json::from_str(&card).unwrap();
    let text = parsed["params"]["update"]["content"][0]["content"]["text"]
        .as_str()
        .unwrap();
    assert_eq!(text.chars().count(), 300);
    c.finish();
}

#[test]
fn host_truncation_is_reported_as_host_sourced() {
    let mut c = Client::spawn("tool_host_truncated", &[]);
    let sid = c.new_session(2, "");
    let _pid = c.prompt(&sid, "read bounded");
    let card = c.wait_for("call-ht", Duration::from_secs(15));
    assert!(
        card.contains("\"truncated\":{\"source\":\"host\"}"),
        "host truncation must be attributed to the host: {card}"
    );
    assert!(
        !card.contains("source\":\"adapter\""),
        "short host text must not claim an adapter cut: {card}"
    );
    c.finish();
}

#[test]
fn stored_output_metadata_and_negotiated_fetch_are_available() {
    let mut c = Client::spawn("tool_stored_output", &[]);
    let sid = c.new_session(
        2,
        ",\"capabilities\":{\"_meta\":{\"muse\":{\"capabilities\":[\"readOutput\"]}}}",
    );
    c.wait_stderr(
        "client negotiated stored-output reads",
        Duration::from_secs(10),
    );
    let _pid = c.prompt(&sid, "read stored output");
    let card = c.wait_for("call-stored", Duration::from_secs(15));
    assert!(
        card.contains("\"itemId\":\"it-stored\""),
        "item id missing: {card}"
    );
    assert!(
        card.contains("\"outputRef\":{\"availability\":\"available\""),
        "output ref missing: {card}"
    );
    assert!(
        card.contains("\"patchRef\":{\"availability\":\"available\""),
        "patch ref missing: {card}"
    );
    assert!(
        card.contains("\"patchSummary\":{\"files\":2,\"added\":4,\"removed\":1}"),
        "patch summary missing: {card}"
    );
    assert!(
        card.contains("\"truncated\":{\"source\":\"host\"}"),
        "host saturation missing: {card}"
    );

    let read_id = c.req(
        "_session/readOutput",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"itemId\":\"it-stored\",\"outputRef\":\"out-1\",\"offsetBytes\":0,\"lengthBytes\":4096}}"
        ),
    );
    let read = c.wait_for(&format!("\"id\":{read_id}"), Duration::from_secs(15));
    assert!(
        read.contains("\"content\":\"full stored output\""),
        "read failed: {read}"
    );
    assert!(
        read.contains("\"encoding\":\"utf8\""),
        "encoding missing: {read}"
    );
    c.wait_log("item/readOutput", Duration::from_secs(10));
    c.finish();
}

#[test]
fn monitor_feed_streams_into_one_stable_card() {
    for ver in [1, 2] {
        let mut c = Client::spawn("monitor_feed", &[]);
        let sid = c.new_session(ver, "");
        let _pid = c.prompt(&sid, "start the monitor feed");

        let initial = c.wait_for_all(
            &[
                "\"toolCallId\":\"monitor-monitor-task-1\"",
                "\"title\":\"Monitor: Build watcher [31m\"",
                "\"monitorId\":\"monitor-task-1\"",
                "\"monitorDescription\":\"Build watcher [31m\"",
                "\"itemKind\":\"monitorFeed\"",
            ],
            Duration::from_secs(15),
        );
        assert!(
            initial.contains(&sid) && initial.contains("\"status\":\"in_progress\""),
            "v{ver} monitor opens one labeled card: {initial}"
        );
        assert!(
            !initial.contains('\u{1b}') && !initial.contains('\u{202e}'),
            "v{ver} model-controlled controls must not reach the title: {initial:?}"
        );

        let streamed = c.wait_for(
            "\"text\":\"watching\\nevent one\\n\"",
            Duration::from_secs(15),
        );
        assert!(
            streamed.contains("\"toolCallId\":\"monitor-monitor-task-1\"")
                && streamed.contains("\"sessionUpdate\":\"tool_call_update\""),
            "v{ver} a delta replaces the card with accumulated text: {streamed}"
        );

        let completed = c.wait_for_all(
            &[
                "\"toolCallId\":\"monitor-monitor-task-1\"",
                "\"status\":\"completed\"",
                "\"truncated\":{\"source\":\"host\"}",
                "\"text\":\"watching\\nevent one\\n\"",
            ],
            Duration::from_secs(15),
        );
        assert!(
            completed.contains(&sid),
            "v{ver} monitor terminal: {completed}"
        );

        let second = c.wait_for("\"text\":\"event two\\n\"", Duration::from_secs(15));
        assert!(
            second.contains("\"toolCallId\":\"monitor-monitor-task-1\"")
                && second.contains("\"sessionUpdate\":\"tool_call_update\""),
            "v{ver} a later feed batch reuses the monitor card: {second}"
        );
        c.finish();
    }
}

#[test]
fn stored_output_fetch_requires_capability_negotiation() {
    let mut c = Client::spawn("tool_stored_output", &[]);
    let sid = c.new_session(2, "");
    let read_id = c.req(
        "_session/readOutput",
        &format!("{{\"sessionId\":\"{sid}\",\"itemId\":\"it-stored\",\"outputRef\":\"out-1\"}}"),
    );
    let response = c.wait_for(&format!("\"id\":{read_id}"), Duration::from_secs(15));
    assert!(
        response.contains("\"code\":-32601"),
        "unexpected response: {response}"
    );
    c.finish();
}

#[test]
fn output_unavailable_is_forwarded_as_typed_error() {
    let mut c = Client::spawn("tool_output_unavailable", &[]);
    let sid = c.new_session(
        2,
        ",\"capabilities\":{\"_meta\":{\"muse\":{\"capabilities\":[\"readOutput\"]}}}",
    );
    let _pid = c.prompt(&sid, "read missing stored output");
    let _card = c.wait_for("call-stored", Duration::from_secs(15));
    let read_id = c.req(
        "_session/readOutput",
        &format!("{{\"sessionId\":\"{sid}\",\"itemId\":\"it-stored\",\"outputRef\":\"out-1\"}}"),
    );
    let response = c.wait_for(&format!("\"id\":{read_id}"), Duration::from_secs(15));
    assert!(
        response.contains("\"code\":-32041"),
        "wrong error code: {response}"
    );
    assert!(
        response.contains("\"kind\":\"outputUnavailable\""),
        "kind missing: {response}"
    );
    assert!(
        response.contains("\"availability\":\"missing\""),
        "availability missing: {response}"
    );
    assert!(
        response.contains("\"itemId\":\"it-stored\""),
        "item id missing: {response}"
    );
    assert!(
        response.contains("\"outputRef\":\"out-1\""),
        "output ref missing: {response}"
    );
    let frames = c.frames.clone();
    c.finish();
    assert_eq!(
        frames
            .lock()
            .unwrap()
            .iter()
            .filter(|f| f.contains(&format!("\"id\":{read_id}")))
            .count(),
        1,
        "structured errors must not be settled twice during shutdown"
    );
}

/// `_session/hooks` is opt-in (like `_session/readOutput`) and returns the
/// host's `hook/list` rows verbatim; the read also seeds the fold's hook
/// inventory.
#[test]
fn video_resource_links_upload_in_chunks_and_become_video_parts() {
    let mut c = Client::spawn("media_upload", &[]);
    let sid = c.new_session(2, "");
    // The workspace is the session cwd; a >1 MiB file forces two chunks.
    let workspace = std::path::Path::new(&c.fake_log)
        .parent()
        .expect("fake log parent")
        .join("workspace");
    let clip = workspace.join("clip.mp4");
    let bytes: Vec<u8> = (0..1_600_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(&clip, &bytes).expect("write the video fixture");
    let path = clip.display().to_string().replace('\\', "/");
    let uri = if cfg!(windows) {
        format!("file:///{path}")
    } else {
        format!("file://{path}")
    };
    let pid = c.req(
        "session/prompt",
        &serde_json::json!({
            "sessionId": sid,
            "prompt": [
                {"type": "text", "text": "watch this"},
                {"type": "resource_link", "uri": uri, "name": "clip.mp4",
                 "mimeType": "video/mp4"},
            ],
        })
        .to_string(),
    );
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(30));
    assert!(frame.contains("\"result\""), "prompt settles: {frame}");
    // Two bounded chunks carrying the real bytes, then the receipt reaches
    // the turn as a video part.
    let uploaded = std::fs::read(format!("{}.upload", c.fake_log)).expect("assembled upload");
    assert_eq!(uploaded, bytes, "the host store receives the file bytes");
    c.wait_input("\"chunkCount\": 2", Duration::from_secs(15));
    c.wait_input("\"chunkIndex\": 1", Duration::from_secs(15));
    c.wait_input(
        &format!("\"totalBytes\": {}", bytes.len()),
        Duration::from_secs(15),
    );
    let calls = std::fs::read_to_string(&c.fake_log).unwrap();
    assert_eq!(
        calls.lines().filter(|line| *line == "media/upload").count(),
        2,
        "one call per chunk: {calls}"
    );
    let input = std::fs::read_to_string(format!("{}.input", c.fake_log)).unwrap();
    let turn = input
        .lines()
        .find(|line| line.contains("\"type\": \"video\""))
        .unwrap_or_else(|| panic!("turn/start carries the video part: {input}"));
    assert!(
        turn.contains("\"uploadId\": \"") && !turn.contains("\"uploadId\": \"\""),
        "{turn}"
    );
    c.finish();
}

#[test]
fn embedded_video_blobs_upload_as_a_single_chunk() {
    let mut c = Client::spawn("media_upload", &[]);
    let sid = c.new_session(2, "");
    // "hello video" in base64, small enough for one chunk.
    let pid = c.req(
        "session/prompt",
        &serde_json::json!({
            "sessionId": sid,
            "prompt": [
                {"type": "resource", "resource": {
                    "uri": "file:///clip.mov", "mimeType": "video/quicktime",
                    "blob": "aGVsbG8gdmlkZW8=",
                }},
            ],
        })
        .to_string(),
    );
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(30));
    assert!(frame.contains("\"result\""), "prompt settles: {frame}");
    c.wait_input(
        "\"mediaType\": \"video/quicktime\"",
        Duration::from_secs(15),
    );
    c.wait_input("\"chunkCount\": 1", Duration::from_secs(15));
    let uploaded = std::fs::read(format!("{}.upload", c.fake_log)).expect("assembled upload");
    assert_eq!(uploaded, b"hello video");
    c.finish();
}

#[test]
fn computer_use_reads_require_the_opt_in_and_the_grant() {
    const OPT_IN: &str =
        ",\"capabilities\":{\"_meta\":{\"muse\":{\"capabilities\":[\"computerUse\"]}}}";
    // Without the client's opt-in the extension is refused.
    let mut c = Client::spawn("computer_use", &[]);
    let sid = c.new_session(2, "");
    let id = c.req(
        "_session/computerUse",
        &format!("{{\"sessionId\":\"{sid}\"}}"),
    );
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"code\":-32601") && frame.contains("computerUse opt-in"),
        "un-negotiated computer use must fail closed: {frame}"
    );
    let calls = std::fs::read_to_string(&c.fake_log).unwrap();
    assert!(
        !calls.lines().any(|line| line.starts_with("computerUse")),
        "the refused read never reaches the host: {calls}"
    );
    c.finish();

    // Opting in is not enough: the host's grant is required too.
    let mut c = Client::spawn("computer_use", &[("FAKE_NO_COMPUTER_USE", "1")]);
    let sid = c.new_session(2, OPT_IN);
    c.wait_stderr(
        "client negotiated computer-use setup",
        Duration::from_secs(10),
    );
    let id = c.req(
        "_session/computerUse",
        &format!("{{\"sessionId\":\"{sid}\"}}"),
    );
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"code\":-32601") && frame.contains("host's computerUseSetup grant"),
        "a withheld grant must fail closed: {frame}"
    );
    c.finish();

    // With both, the extension returns the setup state and settings; built-in
    // blocks appear only when asked for.
    let mut c = Client::spawn("computer_use", &[]);
    let sid = c.new_session(2, OPT_IN);
    let id = c.req(
        "_session/computerUse",
        &format!("{{\"sessionId\":\"{sid}\"}}"),
    );
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"setup\":\"dormant\"")
            && frame.contains("\"computerControl\":\"ask\"")
            && frame.contains("\"bundleId\":\"com.acme.Secrets\"")
            && frame.contains("\"apps\":["),
        "the read returns setup and settings: {frame}"
    );
    let parsed: serde_json::Value = serde_json::from_str(&frame).expect("read frame JSON");
    let settings = &parsed["result"]["settings"];
    assert!(
        settings["apps"].as_array().is_some_and(|apps| apps
            .iter()
            .any(|app| { app["bundleId"] == "com.apple.finder" && app["locked"] == true })),
        "the effective app list includes locked rows: {frame}"
    );
    assert!(
        settings["blockedApps"]
            .as_array()
            .is_some_and(|apps| apps.iter().all(|app| app["bundleId"] != "com.apple.finder")),
        "showBuiltIns is still required for the blocked-apps list: {frame}"
    );
    let id = c.req(
        "_session/computerUse",
        &format!("{{\"sessionId\":\"{sid}\",\"showBuiltIns\":true}}"),
    );
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    let parsed: serde_json::Value = serde_json::from_str(&frame).expect("built-in read frame JSON");
    assert!(
        parsed["result"]["settings"]["blockedApps"]
            .as_array()
            .is_some_and(|apps| apps
                .iter()
                .any(|app| { app["bundleId"] == "com.apple.finder" && app["locked"] == true })),
        "showBuiltIns adds the locked rows: {frame}"
    );
    c.finish();
}

#[test]
fn cua_commands_drive_setup_and_settings() {
    const OPT_IN: &str =
        ",\"capabilities\":{\"_meta\":{\"muse\":{\"capabilities\":[\"computerUse\"]}}}";
    let mut c = Client::spawn("computer_use", &[]);
    let sid = c.new_session(2, OPT_IN);
    for (text, want) in [
        ("/cua", "Computer use setup: dormant"),
        ("/cua status", "Computer use settings: computer control ask"),
        ("/cua on", "Computer use setup: readyForTarget"),
    ] {
        let pid = c.prompt(&sid, text);
        let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
        assert_eq!(
            frame.matches("\"result\":{\"messageId\":").count(),
            1,
            "{text}: {frame}"
        );
        let text_frame = c.wait_for(want, Duration::from_secs(15));
        assert!(
            text_frame.contains("agent_message_chunk"),
            "{text}: {text_frame}"
        );
    }
    c.wait_log("computerUseSetup/start", Duration::from_secs(10));
    // The setup change notice is consumed (no unhandled-notification error).
    c.wait_stderr(
        "computer use session setup changed:",
        Duration::from_secs(10),
    );

    let pid = c.prompt(&sid, "/cua set screenshots alwaysAllow");
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert_eq!(
        frame.matches("\"result\":{\"messageId\":").count(),
        1,
        "{frame}"
    );
    c.wait_input("\"screenshots\": \"alwaysAllow\"", Duration::from_secs(10));
    let shown = c.wait_for(
        "Computer use settings: computer control ask, screenshots alwaysAllow",
        Duration::from_secs(15),
    );
    assert!(shown.contains("agent_message_chunk"), "{shown}");

    let pid = c.prompt(&sid, "/cua block com.acme.Other");
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert_eq!(
        frame.matches("\"result\":{\"messageId\":").count(),
        1,
        "{frame}"
    );
    c.wait_input(
        "\"blockApps\": [\"com.acme.Other\"]",
        Duration::from_secs(10),
    );
    let pid = c.prompt(&sid, "/cua unblock com.acme.Secrets");
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert_eq!(
        frame.matches("\"result\":{\"messageId\":").count(),
        1,
        "{frame}"
    );
    c.wait_input(
        "\"unblockApps\": [\"com.acme.Secrets\"]",
        Duration::from_secs(10),
    );

    for text in ["/cua nonsense", "/cua set model alwaysAllow", "/cua block"] {
        let pid = c.prompt(&sid, text);
        let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
        assert!(
            frame.contains("\"code\":-32602") && frame.contains("usage: /cua"),
            "{text} must fail closed: {frame}"
        );
    }
    // A session without the opt-in cannot reach the host.
    let mut bare = Client::spawn("computer_use", &[]);
    let bare_sid = bare.new_session(2, "");
    let pid = bare.prompt(&bare_sid, "/cua on");
    let frame = bare.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"code\":-32601") && frame.contains("computerUse opt-in"),
        "the command respects the gate: {frame}"
    );
    bare.finish();
    c.finish();
}

#[test]
fn cua_app_choices_and_installed_picker_round_trip() {
    const OPT_IN: &str =
        ",\"capabilities\":{\"_meta\":{\"muse\":{\"capabilities\":[\"computerUse\"]}}}";
    let mut c = Client::spawn("computer_use", &[]);
    let sid = c.new_session(2, OPT_IN);
    let commands = c.wait_for("\"name\":\"cua\"", Duration::from_secs(15));
    assert!(
        commands.contains("apps") && commands.contains("app <bundleId> <choice>"),
        "the command hint advertises app choices and the installed picker: {commands}"
    );

    let id = c.req(
        "_session/computerUse",
        &format!("{{\"sessionId\":\"{sid}\"}}"),
    );
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"apps\":[")
            && frame.contains("\"bundleId\":\"com.acme.Editor\"")
            && !frame.contains("\"installedApps\":"),
        "apps are always present, but the picker is not requested by default: {frame}"
    );

    let id = c.req(
        "_session/computerUse",
        &format!("{{\"sessionId\":\"{sid}\",\"installed\":true,\"showBuiltIns\":true}}"),
    );
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"apps\":[")
            && frame.contains("\"bundleId\":\"com.acme.Editor\"")
            && frame.contains("\"choice\":\"alwaysAllow\"")
            && frame.contains("\"lockedBy\":\"builtIn\"")
            && frame.contains("\"installedApps\":[")
            && frame.contains("\"bundleId\":\"com.apple.Safari\"")
            && frame.contains("\"prefix\":true"),
        "the structured read combines effective, built-in, and installed rows: {frame}"
    );
    c.wait_input("\"showBuiltIns\": true", Duration::from_secs(10));

    let pid = c.prompt(&sid, "/cua status");
    c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    c.wait_for_all(
        &[
            "Apps:",
            "Acme Editor [com.acme.Editor]: alwaysAllow (last asked 2026-10-01T12:00:00Z)",
            "Finder [com.apple.finder]: blocked (locked by builtIn)",
            "Managed App [com.acme.Managed]: blocked (locked by file)",
        ],
        Duration::from_secs(15),
    );

    let pid = c.prompt(&sid, "/cua apps");
    c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    c.wait_for_all(
        &["Installed apps:", "Safari [com.apple.Safari]"],
        Duration::from_secs(15),
    );

    let pid = c.prompt(
        &sid,
        "/cua app com.acme.Editor blocked com.acme.Secrets alwaysAllow",
    );
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(frame.contains("\"result\":{\"messageId\":"), "{frame}");
    c.wait_input(
        "\"apps\": [{\"bundleId\": \"com.acme.Editor\", \"choice\": \"blocked\"}",
        Duration::from_secs(10),
    );
    c.wait_for_all(
        &[
            "Acme Editor [com.acme.Editor]: blocked",
            "Acme Secrets [com.acme.Secrets]: alwaysAllow",
        ],
        Duration::from_secs(15),
    );

    // Locked and duplicate rows keep the host's typed refusal.
    for (text, reason, bundle) in [
        (
            "/cua app com.apple.finder ask",
            "app_locked",
            "com.apple.finder",
        ),
        (
            "/cua app com.acme.Editor ask com.acme.Editor blocked",
            "duplicate_bundle_id",
            "com.acme.Editor",
        ),
    ] {
        let pid = c.prompt(&sid, text);
        let frame = c.wait_for_all(
            &[&format!("\"id\":{pid}"), "\"code\":-32030"],
            Duration::from_secs(15),
        );
        assert!(
            frame.contains("\"code\":-32030")
                && frame.contains("\"kind\":\"commandRejected\"")
                && frame.contains(reason)
                && frame.contains(bundle),
            "{text} keeps the typed host refusal: {frame}"
        );
    }

    for text in [
        "/cua app",
        "/cua app com.acme.Editor",
        "/cua app com.acme.Editor sometimes",
    ] {
        let pid = c.prompt(&sid, text);
        let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
        assert!(
            frame.contains("\"code\":-32602") && frame.contains("usage: /cua"),
            "{text} fails locally: {frame}"
        );
    }
    c.finish();
}

#[test]
fn cua_host_status_and_check_require_the_opt_in_and_grant() {
    const OPT_IN: &str =
        ",\"capabilities\":{\"_meta\":{\"muse\":{\"capabilities\":[\"computerUse\"]}}}";
    let frames_for = |c: &Client| -> Vec<serde_json::Value> {
        std::fs::read_to_string(format!("{}.frames", c.fake_log))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    };
    let requests = |c: &Client| -> Vec<serde_json::Value> {
        frames_for(c)
            .into_iter()
            .find(|frame| frame["method"] == "initialize")
            .and_then(|frame| {
                frame["params"]["capabilities"]["requestedCapabilities"]
                    .as_array()
                    .cloned()
            })
            .unwrap_or_default()
    };

    // No ACP opt-in: refuse before reading either grant or sending a method.
    let mut c = Client::spawn("computer_use", &[]);
    let sid = c.new_session(2, "");
    let pid = c.prompt(&sid, "/cua host");
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"code\":-32601") && frame.contains("computerUse opt-in"),
        "the host target must fail closed without opt-in: {frame}"
    );
    assert!(
        !requests(&c).iter().any(|cap| matches!(
            cap.as_str(),
            Some("computerUseSetup" | "computerUseHostSetup")
        )),
        "computer-use capabilities must not be requested without opt-in"
    );
    let calls = std::fs::read_to_string(&c.fake_log).unwrap();
    assert!(
        !calls.lines().any(|line| line.starts_with("computerUse")),
        "the refused command never reaches the host: {calls}"
    );
    c.finish();

    // The client opted in, but the host withheld the host-wide grant.
    let mut c = Client::spawn("computer_use", &[("FAKE_NO_COMPUTER_USE_HOST", "1")]);
    let sid = c.new_session(2, OPT_IN);
    let pid = c.prompt(&sid, "/cua host check");
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"code\":-32601") && frame.contains("computerUseHostSetup grant"),
        "a withheld host grant must fail closed: {frame}"
    );
    let requested = requests(&c);
    for capability in ["computerUseSetup", "computerUseHostSetup"] {
        assert!(
            requested.iter().any(|cap| cap.as_str() == Some(capability)),
            "the opt-in must request {capability}: {requested:?}"
        );
    }
    let calls = std::fs::read_to_string(&c.fake_log).unwrap();
    assert!(
        !calls.lines().any(|line| line.starts_with("computerUse")),
        "the withheld host grant never reaches the host: {calls}"
    );
    c.finish();

    // Both grants: host read and check settle with ordinary agent text.
    let mut c = Client::spawn("computer_use", &[]);
    let sid = c.new_session(2, OPT_IN);
    let available = c.wait_for("\"name\":\"cua\"", Duration::from_secs(15));
    assert!(
        available.contains("host [status|check]"),
        "the command catalog documents the host target: {available}"
    );
    for (text, want) in [
        ("/cua host", "Host computer use setup: dormant"),
        ("/cua host status", "Host computer use setup: dormant"),
        ("/cua host check", "Host computer use check: readyForTarget"),
    ] {
        let pid = c.prompt(&sid, text);
        let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
        assert_eq!(
            frame.matches("\"result\":{\"messageId\":").count(),
            1,
            "{text}: {frame}"
        );
        let shown = c.wait_for_all(&[want, "agent_message_chunk"], Duration::from_secs(15));
        if !text.ends_with("check") {
            assert!(
                shown.contains("screen recording missing")
                    && shown.contains("accessibility missing")
                    && shown.contains("input monitoring missing"),
                "host status names all three grants: {shown}"
            );
        } else {
            assert!(
                shown.contains("screen recording granted")
                    && shown.contains("accessibility granted")
                    && shown.contains("input monitoring missing"),
                "host check names all three grants: {shown}"
            );
        }
    }
    c.wait_frame_contains(
        "\"method\": \"computerUseSetup/check\"",
        Duration::from_secs(10),
    );
    c.wait_stderr(
        "computer use host setup changed: setup=readyForTarget",
        Duration::from_secs(10),
    );
    let stderr = std::fs::read_to_string(&c.stderr_log).unwrap();
    assert!(
        !stderr.contains("unhandled MSP notification: computerUseSetup/changed"),
        "the sessionless change notice is explicitly consumed: {stderr}"
    );
    let frames = frames_for(&c);
    let host_read = frames
        .iter()
        .find(|frame| frame["method"] == "computerUseSetup/read")
        .expect("host setup read frame");
    assert_eq!(
        host_read["params"],
        serde_json::json!({}),
        "host read must omit sessionId"
    );
    let host_check = frames
        .iter()
        .find(|frame| frame["method"] == "computerUseSetup/check")
        .expect("host setup check frame");
    assert_eq!(
        host_check["params"],
        serde_json::json!({}),
        "host check takes no params"
    );
    assert!(
        !frames.iter().any(|frame| frame["method"] == "turn/start"),
        "host commands settle without starting a model turn"
    );
    c.finish();

    // The grants are independent: host setup still works without the
    // per-session grant, while session setup stays dark.
    let mut c = Client::spawn("computer_use", &[("FAKE_NO_COMPUTER_USE", "1")]);
    let sid = c.new_session(2, OPT_IN);
    let pid = c.prompt(&sid, "/cua host");
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(frame.contains("\"result\":{\"messageId\":"), "{frame}");
    c.wait_for("Host computer use setup: dormant", Duration::from_secs(15));
    let pid = c.prompt(&sid, "/cua status");
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"code\":-32601") && frame.contains("computerUseSetup grant"),
        "the session target keeps its independent grant gate: {frame}"
    );
    c.finish();

    // A busy helper keeps the host's typed command rejection and data.
    let mut c = Client::spawn("computer_use", &[("FAKE_CUA_HOST_BUSY", "1")]);
    let sid = c.new_session(2, OPT_IN);
    let pid = c.prompt(&sid, "/cua host check");
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"code\":-32030")
            && frame.contains("\"kind\":\"commandRejected\"")
            && frame.contains("\"reason\":\"runtime_busy\"")
            && frame.contains("\"retryable\":false"),
        "the busy refusal must stay typed: {frame}"
    );
    c.finish();
}

#[test]
fn computer_use_unavailable_is_forwarded_as_a_typed_error() {
    const OPT_IN: &str =
        ",\"capabilities\":{\"_meta\":{\"muse\":{\"capabilities\":[\"computerUse\"]}}}";
    let mut c = Client::spawn("computer_use_unavailable", &[]);
    let sid = c.new_session(2, OPT_IN);
    let id = c.req(
        "_session/computerUse",
        &format!("{{\"sessionId\":\"{sid}\"}}"),
    );
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"code\":-32033") && frame.contains("\"kind\":\"computerUseUnavailable\""),
        "the CUA gate's refusal stays typed: {frame}"
    );
    let pid = c.prompt(&sid, "/cua on");
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"code\":-32033") && frame.contains("computerUseUnavailable"),
        "the command keeps the typed refusal: {frame}"
    );
    c.finish();
}

#[test]
fn plugin_reads_require_opt_in_and_return_the_inventory() {
    let mut c = Client::spawn("plugin_control", &[]);
    let sid = c.new_session(2, "");
    let id = c.req("_session/plugins", &format!("{{\"sessionId\":\"{sid}\"}}"));
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"code\":-32601") && frame.contains("plugins capability"),
        "un-negotiated plugin reads must fail closed: {frame}"
    );
    let calls = std::fs::read_to_string(&c.fake_log).unwrap();
    assert!(
        !calls.lines().any(|line| line == "plugin/list"),
        "the refused read never reaches the host: {calls}"
    );
    c.finish();

    let mut c = Client::spawn("plugin_control", &[]);
    let sid = c.new_session(
        2,
        ",\"capabilities\":{\"_meta\":{\"muse\":{\"capabilities\":[\"plugins\"]}}}",
    );
    c.wait_stderr("client negotiated plugin reads", Duration::from_secs(10));
    let id = c.req("_session/plugins", &format!("{{\"sessionId\":\"{sid}\"}}"));
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"id\":\"threejs\"")
            && frame.contains("\"source\":\"curated\"")
            && frame.contains("\"enabled\":false"),
        "the host inventory is returned verbatim: {frame}"
    );
    c.wait_log("plugin/list", Duration::from_secs(10));
    c.finish();
}

#[test]
fn plugin_commands_map_to_host_writes_and_keep_typed_errors() {
    let mut c = Client::spawn("plugin_control", &[]);
    let sid = c.new_session(2, "");
    // Marketplace arm: two words, the second not a scope.
    let pid = c.prompt(&sid, "/plugin install acme threejs");
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert_eq!(
        frame.matches("\"result\":{\"messageId\":").count(),
        1,
        "{frame}"
    );
    c.wait_input("\"marketplace\": \"acme\"", Duration::from_secs(10));
    let input = std::fs::read_to_string(format!("{}.input", c.fake_log)).unwrap();
    assert!(input.contains("\"name\": \"threejs\""), "{input}");

    // Local path arm with an explicit scope.
    let pid = c.prompt(&sid, "/plugin install /tmp/plugin-dir project");
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert_eq!(
        frame.matches("\"result\":{\"messageId\":").count(),
        1,
        "{frame}"
    );
    c.wait_input("\"path\": \"/tmp/plugin-dir\"", Duration::from_secs(10));
    let input = std::fs::read_to_string(format!("{}.input", c.fake_log)).unwrap();
    assert!(input.contains("\"scope\": \"project\""), "{input}");

    // The marketplace verb family.
    for (text, method, marker) in [
        (
            "/plugin marketplace add acme owner/repo",
            "plugin/marketplaceAdd",
            "\"source\": \"owner/repo\"",
        ),
        (
            "/plugin marketplace remove acme",
            "plugin/marketplaceRemove",
            "\"name\": \"acme\"",
        ),
        (
            "/plugin marketplace update acme",
            "plugin/marketplaceUpdate",
            "\"name\": \"acme\"",
        ),
    ] {
        let pid = c.prompt(&sid, text);
        let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
        assert_eq!(
            frame.matches("\"result\":{\"messageId\":").count(),
            1,
            "{text}: {frame}"
        );
        c.wait_log(method, Duration::from_secs(10));
        c.wait_input(marker, Duration::from_secs(10));
    }
    // The host's change notices are consumed as diagnostics, never errors.
    let log = std::fs::read_to_string(format!("{}.frames", c.fake_log)).unwrap();
    assert!(!log.is_empty());
    c.wait_stderr("plugin/changed session=", Duration::from_secs(10));
    c.wait_stderr(
        "plugin/marketplaceChanged session=",
        Duration::from_secs(10),
    );

    // Usage errors never reach the host.
    let before = std::fs::read_to_string(format!("{}.input", c.fake_log)).unwrap();
    for text in [
        "/plugin",
        "/plugin install",
        "/plugin install a b c",
        "/plugin marketplace",
        "/plugin marketplace add acme",
        "/plugin marketplace remove",
    ] {
        let pid = c.prompt(&sid, text);
        let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
        assert!(
            frame.contains("\"code\":-32602") && frame.contains("usage: /plugin"),
            "{text} must fail closed: {frame}"
        );
    }
    let after = std::fs::read_to_string(format!("{}.input", c.fake_log)).unwrap();
    assert_eq!(before, after, "usage errors never reach the host");

    // Typed write refusals keep the host's data.
    for (text, code, kind) in [
        (
            "/plugin marketplace remove missing",
            -32034,
            "marketplaceNotFound",
        ),
        (
            "/plugin marketplace add taken acme/repo",
            -32036,
            "marketplaceAlreadyExists",
        ),
        (
            "/plugin marketplace update locked",
            -32037,
            "pluginMutationsDisabled",
        ),
        (
            "/plugin install acme missing-plugin",
            -32035,
            "pluginNotFound",
        ),
    ] {
        let pid = c.prompt(&sid, text);
        let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
        assert!(
            frame.contains(&format!("\"code\":{code}")) && frame.contains(kind),
            "{text} keeps the typed refusal: {frame}"
        );
    }
    c.finish();
}

#[test]
fn plugin_lifecycle_lists_removes_and_refreshes_dependents() {
    let mut c = Client::spawn(
        "plugin_control",
        &[("FAKE_PLUGIN_REMOVE_WARNING", "restart required")],
    );
    let sid = c.new_session(
        2,
        ",\"capabilities\":{\"_meta\":{\"muse\":{\"capabilities\":[\"plugins\",\"hooks\"]}}}",
    );
    let initial = c.wait_for("available_commands_update", Duration::from_secs(15));
    assert!(
        initial.contains("\"name\":\"threejs\"") && initial.contains("remove <id> [--delete-data]"),
        "the plugin skill and lifecycle hint start in the catalog: {initial}"
    );
    let initial_skill_reads = host_requests(&c, "skill/list").len();

    // A plugin skill's catalog shortcut is not what `skill/setActivation`
    // resolves: a plugin-scope write names the host's canonical id.
    let pid = c.prompt(&sid, "/skill-activation threejs on plugin");
    let response = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(response.contains("messageId"), "{response}");
    let write = host_requests(&c, "skill/setActivation")
        .pop()
        .expect("skill/setActivation request");
    assert_eq!(write["selector"], "plugin:threejs:threejs", "{write}");
    assert_eq!(write["scope"], "plugin", "{write}");

    let pid = c.prompt(&sid, "/plugin list");
    let response = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(response.contains("messageId"), "{response}");
    c.wait_for_all(
        &[
            "Installed Muse plugins (2):",
            "- local-tools 0.1.0 [disabled] (nativeLocal; path /tmp/plugins/local-tools)",
            "- threejs 1.2.0 [enabled] (curated; marketplace acme)",
        ],
        Duration::from_secs(15),
    );
    let list = host_requests(&c, "plugin/list");
    let list = list.last().expect("plugin/list request");
    assert_eq!(list["sessionId"], "msp-sess-1");
    assert!(
        list.get("commandId").is_none(),
        "plugin/list takes no command id: {list}"
    );

    let pid = c.prompt(&sid, "/plugin remove threejs");
    let response = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(response.contains("messageId"), "{response}");
    c.wait_for_all(
        &["Removed plugin threejs.", "Warning: restart required"],
        Duration::from_secs(15),
    );
    let remove = host_requests(&c, "plugin/remove")
        .pop()
        .expect("plugin/remove request");
    assert_eq!(remove["sessionId"], "msp-sess-1");
    assert_eq!(remove["id"], "threejs");
    assert!(
        remove.get("deleteData").is_none(),
        "ordinary removal preserves plugin data: {remove}"
    );

    c.wait_stderr(
        "skill catalog refreshed after plugin removal",
        Duration::from_secs(15),
    );
    c.wait_log("hook/list", Duration::from_secs(15));
    assert!(
        host_requests(&c, "skill/list").len() > initial_skill_reads,
        "plugin/removed re-reads the skill catalog"
    );
    let commands = c
        .frames
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .iter()
        .rfind(|frame| frame.contains("available_commands_update"))
        .cloned()
        .expect("refreshed available commands");
    assert!(
        !commands.contains("\"name\":\"threejs\""),
        "the removed plugin's skill leaves the catalog: {commands}"
    );

    let pid = c.prompt(&sid, "/plugin list");
    c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    let inventory = c.wait_for_all(
        &[
            "Installed Muse plugins (1):",
            "- local-tools 0.1.0 [disabled]",
        ],
        Duration::from_secs(15),
    );
    assert!(
        !inventory.contains("threejs"),
        "a re-read reflects the removal: {inventory}"
    );

    let pid = c.prompt(&sid, "/plugin remove local-tools --delete-data");
    c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    c.wait_for(
        "Removed plugin local-tools (data deletion requested).",
        Duration::from_secs(15),
    );
    let remove = host_requests(&c, "plugin/remove")
        .pop()
        .expect("destructive plugin/remove request");
    assert_eq!(remove["deleteData"], true, "{remove}");

    c.finish();
}

#[test]
fn plugin_removal_refusals_keep_gate_and_typed_data() {
    let mut c = Client::spawn("plugin_control", &[("FAKE_PLUGIN_REMOVE_ERROR", "gate")]);
    let sid = c.new_session(2, "");
    let pid = c.prompt(&sid, "/plugin remove threejs");
    let response = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        response.contains("\"code\":-32601")
            && response.contains("because the pluginMutations gate is disabled")
            && response.contains("\"gate\":\"pluginMutations\"")
            && response.contains("\"kind\":\"methodNotFound\""),
        "the disabled gate stays structured and actionable: {response}"
    );
    c.finish();

    let mut c = Client::spawn("plugin_control", &[("FAKE_PLUGIN_REMOVE_ERROR", "missing")]);
    let sid = c.new_session(2, "");
    let pid = c.prompt(&sid, "/plugin remove missing");
    let response = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        response.contains("\"code\":-32035")
            && response.contains("\"kind\":\"pluginNotFound\"")
            && response.contains("\"id\":\"missing\""),
        "a missing plugin keeps the host's typed refusal: {response}"
    );
    c.finish();
}

#[test]
fn session_hook_reads_require_opt_in_and_return_the_inventory() {
    let mut c = Client::spawn("hook_run", &[]);
    let sid = c.new_session(2, "");
    let read_id = c.req("_session/hooks", &format!("{{\"sessionId\":\"{sid}\"}}"));
    let response = c.wait_for(&format!("\"id\":{read_id}"), Duration::from_secs(15));
    assert!(
        response.contains("\"code\":-32601") && response.contains("hooks capability"),
        "un-negotiated hook reads must fail closed: {response}"
    );
    c.finish();
}

#[test]
fn hook_inventory_labels_hook_run_items() {
    let mut c = Client::spawn("hook_run", &[]);
    let sid = c.new_session(
        2,
        ",\"capabilities\":{\"_meta\":{\"muse\":{\"capabilities\":[\"hooks\"]}}}",
    );
    c.wait_stderr(
        "client negotiated session hook reads",
        Duration::from_secs(10),
    );
    let read_id = c.req("_session/hooks", &format!("{{\"sessionId\":\"{sid}\"}}"));
    let response = c.wait_for(&format!("\"id\":{read_id}"), Duration::from_secs(15));
    assert!(
        response.contains("\"key\":\"fmt-on-save\"")
            && response.contains("\"handlerKind\":\"project\"")
            && response.contains("\"enabled\":false"),
        "the host inventory is returned verbatim: {response}"
    );
    c.wait_log("hook/list", Duration::from_secs(10));

    // A later hookRun item is labeled from the item and the inventory.
    let _pid = c.prompt(&sid, "run the hook");
    let card = c.wait_for("Hook Format on save", Duration::from_secs(15));
    assert!(
        card.contains("\"hookKey\":\"fmt-on-save\"")
            && card.contains("\"event\":\"postToolUse\"")
            && card.contains("\"handlerKind\":\"project\"")
            && card.contains("\"enabled\":true"),
        "the card carries the hook facts: {card}"
    );
    let done = c.wait_for("formatted 2 files", Duration::from_secs(15));
    assert!(
        done.contains("\"runStatus\":\"completed\""),
        "the terminal outcome is on the card: {done}"
    );
    c.finish();
}

#[test]
fn air_clients_get_air_subagent_updates_for_either_signal() {
    // AIR: an AIR client gets AIR's updates when it declares the standard
    // `clientCapabilities.subagents` or AIR's `nativeSubagentSessions`, never
    // the RFD's `subagent_update`, and subagent tool cards without either.
    let air_only = r#""_meta":{"jetbrains":{"air":{"version":1,"capabilities":[]}}}"#;
    for (ver, caps, native) in [
        (1, format!(r#","clientCapabilities":{{"subagents":{{}},{air_only}}}"#), true),
        (
            1,
            r#","clientCapabilities":{"subagents":{},"_meta":{"jetbrains":{"air":{"version":1,"capabilities":["nativeSubagentSessions"]}}}}"#.to_string(),
            true,
        ),
        (2, format!(r#","capabilities":{{{air_only}}}"#), false),
    ] {
        let mut c = Client::spawn("subagent_native", &[("FAKE_CAPS", "subagents")]);
        let sid = c.new_session(ver, &caps);
        let pid = c.prompt(&sid, "delegate natively");
        c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
        if native {
            c.wait_for("\"sessionUpdate\":\"subagent_state_update\"", Duration::from_secs(15));
        } else {
            c.wait_for("subagent-it-subn", Duration::from_secs(15));
        }
        let frames = c.frames.lock().unwrap_or_else(|p| p.into_inner()).join("\n");
        assert!(!frames.contains("\"subagent_update\""), "v{ver} {caps}: {frames}");
        assert_eq!(
            frames.contains("\"sessionUpdate\":\"subagent_spawned\""),
            native,
            "v{ver} {caps}: {frames}"
        );
        assert_eq!(
            frames.contains("subagent-it-subn"),
            !native,
            "v{ver} {caps}: {frames}"
        );
        c.finish();
    }
}

#[test]
fn native_subagent_sessions_spawn_state_and_replay_the_child() {
    let mut c = Client::spawn("subagent_native", &[("FAKE_CAPS", "subagents")]);
    let sid = c
        .new_session(2, ",\"capabilities\":{\"_meta\":{\"jetbrains\":{\"air\":{\"version\":1,\"capabilities\":[\"nativeSubagentSessions\"]}}}}")
        .to_string();
    c.wait_stderr(
        "client negotiated native subagent sessions",
        Duration::from_secs(10),
    );
    let _pid = c.prompt(&sid, "delegate natively");

    // Spawn announcement on the parent, exactly once, with provenance.
    let spawned = c.wait_for_all(
        &["\"sessionUpdate\":\"_subagent_update\"", "\"task\""],
        Duration::from_secs(15),
    );
    assert!(
        spawned.contains("\"subagentSessionId\":\"child-sess-native\""),
        "child session id missing: {spawned}"
    );
    assert!(
        spawned.contains("\"name\":\"researcher\""),
        "name missing: {spawned}"
    );
    assert!(
        spawned.contains("\"task\":\"survey failing tests\""),
        "objective task missing: {spawned}"
    );
    assert!(
        spawned.contains("\"subagentId\":\"sub-n1\""),
        "muse provenance missing: {spawned}"
    );

    // Child transcript replay targets the child session id.
    let child_msg = c.wait_for(
        "\"sessionId\":\"child-sess-native\"",
        Duration::from_secs(15),
    );
    assert!(
        child_msg.contains("child did the research"),
        "child message missing: {child_msg}"
    );
    let child_tool = c.wait_for("c-call-1", Duration::from_secs(15));
    assert!(
        child_tool.contains("child bytes"),
        "child tool output missing: {child_tool}"
    );

    // Terminal state lands on the parent.
    let state = c.wait_for_all(
        &["\"sessionUpdate\":\"_subagent_update\"", "\"state\""],
        Duration::from_secs(15),
    );
    assert!(
        state.contains("\"state\":\"completed\""),
        "state missing: {state}"
    );

    // Native mode must not double-render the legacy tool card.
    let frames = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    assert!(
        !frames.contains("subagent-it-subn"),
        "legacy card must not appear when native is negotiated: {frames}"
    );
    assert_eq!(
        frames
            .lines()
            .filter(|l| l.contains("\"_subagent_update\"") && l.contains("\"task\""))
            .count(),
        1,
        "spawn must be idempotent across started+completed: {frames}"
    );
    c.finish();
}

#[test]
fn a_settled_subagent_that_runs_again_is_shown_running() {
    // The subagents RFD mirrors the child's state, and a settled child can be
    // messaged again. AIR's updates stay terminal-only: the run is a new
    // generation.
    for air in [false, true] {
        let init = if air {
            ",\"capabilities\":{\"_meta\":{\"jetbrains\":{\"air\":{\"version\":1,\"capabilities\":[\"nativeSubagentSessions\"]}}}}"
        } else {
            ""
        };
        let mut c = Client::spawn(
            "subagent_result_ready",
            &[("FAKE_CAPS", "subagents"), ("FAKE_SUBAGENT_RERUN", "1")],
        );
        let sid = c.new_session(2, init);
        let pid = c.prompt(&sid, "delegate three");
        c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
        // The last child to settle; it fails.
        let failed = if air {
            "\"state\":\"failed\""
        } else {
            "\"stopReason\":\"error\""
        };
        c.wait_for_all(&["child-sess-ready-c", failed], Duration::from_secs(15));
        // Child a's second run can end after c settles: each child's frames
        // follow its own transcript, so wait for the frames counted below.
        if air {
            let generation = "\"subagentSessionId\":\"child-sess-ready-a:generation:2\"";
            c.wait_for_count(&[generation], 2, Duration::from_secs(15));
        } else {
            let child = "\"sessionId\":\"child-sess-ready-a\"";
            c.wait_for_count(&[child, "\"state\":\"idle\""], 2, Duration::from_secs(15));
        }
        let frames = c.frames.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let states: Vec<serde_json::Value> = frames
            .iter()
            .filter_map(|frame| serde_json::from_str::<serde_json::Value>(frame).ok())
            .map(|frame| frame["params"]["update"].clone())
            .filter(|update| {
                update["sessionId"] == "child-sess-ready-a"
                    || update["subagentSessionId"] == "child-sess-ready-a"
            })
            .filter_map(|update| update.get("state").cloned())
            .collect();
        if air {
            // AIR: the child's run ended; the next run is its generation 2.
            assert_eq!(states, [serde_json::json!("completed")], "AIR: {frames:#?}");
            let generation = frames
                .iter()
                .filter(|f| f.contains("\"subagentSessionId\":\"child-sess-ready-a:generation:2\""))
                .count();
            assert_eq!(generation, 2, "spawn and terminal: {frames:#?}");
        } else {
            let idle = serde_json::json!({"state": "idle", "stopReason": "end_turn"});
            let running = serde_json::json!({"state": "running"});
            assert_eq!(
                states,
                [running.clone(), idle.clone(), running, idle],
                "RFD: {frames:#?}"
            );
        }
        c.finish();
    }
}

#[test]
fn an_air_child_that_runs_again_is_a_new_generation() {
    // AIR ends a child at its first terminal state. When it runs again, the
    // run is announced as a new generation with its own session id, which
    // gets its own terminal state.
    let mut c = Client::spawn(
        "subagent_result_ready",
        &[
            ("FAKE_CAPS", "subagents"),
            ("FAKE_SUBAGENT_RERUN", "1"),
            ("FAKE_SUBAGENT_RERUN_FAILS", "1"),
        ],
    );
    let sid = c.new_session(1, r#","clientCapabilities":{"_meta":{"jetbrains":{"air":{"version":1,"capabilities":["nativeSubagentSessions"]}}}}"#);
    let pid = c.prompt(&sid, "delegate three");
    c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    c.wait_for_all(
        &["child-sess-ready-c", "\"state\":\"failed\""],
        Duration::from_secs(15),
    );
    // The second generation can fail after c settles: wait for its terminal
    // frame, which the comparison below expects.
    c.wait_for_all(
        &[
            "\"subagentSessionId\":\"child-sess-ready-a:generation:2\"",
            "\"state\":\"failed\"",
        ],
        Duration::from_secs(15),
    );
    let frames = c.frames.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let updates: Vec<serde_json::Value> = frames
        .iter()
        .filter_map(|f| serde_json::from_str::<serde_json::Value>(f).ok())
        .map(|f| f["params"]["update"].clone())
        .filter(|u| {
            u["subagentSessionId"]
                .as_str()
                .is_some_and(|id| id.starts_with("child-sess-ready-a"))
        })
        .map(|u| {
            serde_json::json!({
                "sessionUpdate": u["sessionUpdate"],
                "subagentSessionId": u["subagentSessionId"],
                "state": u["state"],
            })
        })
        .collect();
    let generation = "child-sess-ready-a:generation:2";
    assert_eq!(
        updates,
        [
            serde_json::json!({"sessionUpdate": "subagent_spawned", "subagentSessionId": "child-sess-ready-a", "state": null}),
            serde_json::json!({"sessionUpdate": "subagent_state_update", "subagentSessionId": "child-sess-ready-a", "state": "completed"}),
            serde_json::json!({"sessionUpdate": "subagent_spawned", "subagentSessionId": generation, "state": null}),
            serde_json::json!({"sessionUpdate": "subagent_state_update", "subagentSessionId": generation, "state": "failed"}),
        ],
        "{frames:#?}"
    );
    drop(frames);
    c.finish();
}

#[test]
fn a_rerun_generation_waits_for_the_ended_generation_to_settle() {
    // #500: the transcript read and the rerun fold run on different threads.
    // A large transcript keeps the reader writing after it has taken the held
    // terminal state, and the delayed rerun makes that window deterministic:
    // the new generation must still be announced only after the ended one's
    // terminal state reaches the client.
    let mut c = Client::spawn(
        "subagent_result_ready",
        &[
            ("FAKE_CAPS", "subagents"),
            ("FAKE_SUBAGENT_RERUN", "1"),
            ("FAKE_SUBAGENT_RERUN_FAILS", "1"),
            ("FAKE_SUBAGENT_RERUN_AFTER_READ", "1"),
            ("FAKE_RERUN_AFTER_READ_DELAY_MS", "5"),
            ("FAKE_SUBAGENT_READ_BULK", "1000"),
        ],
    );
    let sid = c.new_session(1, r#","clientCapabilities":{"_meta":{"jetbrains":{"air":{"version":1,"capabilities":["nativeSubagentSessions"]}}}}"#);
    let pid = c.prompt(&sid, "delegate three");
    c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(30));
    c.wait_for_all(
        &[
            "\"subagentSessionId\":\"child-sess-ready-a:generation:2\"",
            "\"state\":\"failed\"",
        ],
        Duration::from_secs(30),
    );
    let frames = c.frames.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let updates: Vec<serde_json::Value> = frames
        .iter()
        .filter_map(|f| serde_json::from_str::<serde_json::Value>(f).ok())
        .map(|f| f["params"]["update"].clone())
        .filter(|u| {
            u["subagentSessionId"]
                .as_str()
                .is_some_and(|id| id.starts_with("child-sess-ready-a"))
        })
        .map(|u| {
            serde_json::json!({
                "sessionUpdate": u["sessionUpdate"],
                "subagentSessionId": u["subagentSessionId"],
                "state": u["state"],
            })
        })
        .collect();
    let generation = "child-sess-ready-a:generation:2";
    assert_eq!(
        updates,
        [
            serde_json::json!({"sessionUpdate": "subagent_spawned", "subagentSessionId": "child-sess-ready-a", "state": null}),
            serde_json::json!({"sessionUpdate": "subagent_state_update", "subagentSessionId": "child-sess-ready-a", "state": "completed"}),
            serde_json::json!({"sessionUpdate": "subagent_spawned", "subagentSessionId": generation, "state": null}),
            serde_json::json!({"sessionUpdate": "subagent_state_update", "subagentSessionId": generation, "state": "failed"}),
        ],
        "{updates:#?}"
    );
    drop(frames);
    c.finish();
}

#[test]
fn native_subagent_result_ready_settles_the_child_once() {
    // #430: a child that reaches resultReady holds its result while its item
    // stays in progress, and nothing obliges the owner to read or close it.
    // A result with an errorKind settles failed, as the host later closes it.
    let mut c = Client::spawn("subagent_result_ready", &[("FAKE_CAPS", "subagents")]);
    let sid = c.new_session(2, ",\"capabilities\":{\"_meta\":{\"jetbrains\":{\"air\":{\"version\":1,\"capabilities\":[\"nativeSubagentSessions\"]}}}}");
    let pid = c.prompt(&sid, "delegate three");
    c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    for child in [
        "child-sess-ready-a",
        "child-sess-ready-b",
        "child-sess-ready-c",
    ] {
        // The prompt response and the final host notifications can race on
        // slower runners, so wait for the observed settlement before checking
        // that each child settled exactly once.
        c.wait_for_all(
            &[
                "\"sessionUpdate\":\"_subagent_update\"",
                "\"state\"",
                &format!("\"subagentSessionId\":\"{child}\""),
            ],
            Duration::from_secs(15),
        );
    }
    let frames = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    let states: Vec<&str> = frames
        .lines()
        .filter(|l| l.contains("\"_subagent_update\"") && l.contains("\"state\""))
        .collect();
    for (child, state) in [
        ("child-sess-ready-a", "completed"),
        ("child-sess-ready-b", "completed"),
        ("child-sess-ready-c", "failed"),
    ] {
        let settled: Vec<&&str> = states
            .iter()
            .filter(|l| l.contains(&format!("\"subagentSessionId\":\"{child}\"")))
            .collect();
        assert_eq!(settled.len(), 1, "{child} must settle once: {frames}");
        assert!(
            settled[0].contains(&format!("\"state\":\"{state}\"")),
            "{child} must settle {state}: {frames}"
        );
    }
    c.finish();
}

#[test]
fn native_subagent_controls_forward_owner_scope_and_client_command_ids() {
    let mut c = Client::spawn("subagent_control", &[("FAKE_CAPS", "subagents")]);
    let sid = c.new_session(2, ",\"capabilities\":{\"_meta\":{\"jetbrains\":{\"air\":{\"version\":1,\"capabilities\":[\"nativeSubagentSessions\"]}}}}");
    let _pid = c.prompt(&sid, "hold child");
    c.wait_for("\"_subagent_update\"", Duration::from_secs(15));

    let send = c.req(
        "_subagent/sendMessage",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"commandId\":\"cmd-send\",\"subagentId\":\"sub-control\",\"body\":\"  focus on ✓  \"}}"
        ),
    );
    let send_ack = c.wait_for(&format!("\"id\":{send}"), Duration::from_secs(15));
    assert!(
        send_ack.contains("\"status\":\"accepted\""),
        "send rejected: {send_ack}"
    );
    c.wait_input("\"body\": \"focus on", Duration::from_secs(15));

    let stop = c.req(
        "_subagent/stop",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"commandId\":\"cmd-stop\",\"subagentId\":\"sub-control\",\"reason\":\"operator asked\"}}"
        ),
    );
    let stop_ack = c.wait_for(&format!("\"id\":{stop}"), Duration::from_secs(15));
    assert!(
        stop_ack.contains("\"status\":\"accepted\""),
        "stop rejected: {stop_ack}"
    );

    // A replay retains the caller's idempotency key. The adapter does not
    // mint a second command id or turn the replay into a second message.
    let replay = c.req(
        "_subagent/stop",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"commandId\":\"cmd-stop\",\"subagentId\":\"sub-control\",\"reason\":\"operator asked\"}}"
        ),
    );
    let replay_ack = c.wait_for(&format!("\"id\":{replay}"), Duration::from_secs(15));
    assert!(
        replay_ack.contains("\"commandId\":\"cmd-stop\""),
        "replay must echo the caller command id: {replay_ack}"
    );

    let input = std::fs::read_to_string(format!("{}.input", c.fake_log)).expect("input log");
    assert!(
        input.contains("\"sessionId\": \"msp-sess-1\""),
        "owner session was not used: {input}"
    );
    assert!(
        input.contains("\"commandId\": \"cmd-send\""),
        "send command id was replaced: {input}"
    );
    assert!(
        input.contains("\"commandId\": \"cmd-stop\""),
        "stop command id was replaced: {input}"
    );
    c.finish();
}

#[test]
fn subagent_controls_are_gated_by_negotiation_and_item_terminal_status() {
    let mut legacy = Client::spawn("subagent_control", &[]);
    let legacy_sid = legacy.new_session(1, "");
    let _pid = legacy.prompt(&legacy_sid, "hold child");
    legacy.wait_for("subagent-it-sub-control", Duration::from_secs(15));
    let legacy_stop = legacy.req(
        "_subagent/stop",
        &format!(
            "{{\"sessionId\":\"{legacy_sid}\",\"commandId\":\"cmd-legacy\",\"subagentId\":\"sub-control\"}}"
        ),
    );
    let legacy_error = legacy.wait_for(&format!("\"id\":{legacy_stop}"), Duration::from_secs(15));
    assert!(
        legacy_error.contains("require native subagent session negotiation"),
        "legacy clients must remain read-only: {legacy_error}"
    );
    let legacy_input =
        std::fs::read_to_string(format!("{}.input", legacy.fake_log)).expect("input log");
    assert!(
        !legacy_input.contains("subagent/stop"),
        "legacy control reached the host: {legacy_input}"
    );
    legacy.finish();

    let mut terminal = Client::spawn(
        "subagent_control",
        &[
            ("FAKE_CAPS", "subagents"),
            ("FAKE_SUBAGENT_CONTROL_STATUS", "running"),
            ("FAKE_SUBAGENT_ITEM_STATUS", "completed"),
        ],
    );
    let terminal_sid = terminal.new_session(2, ",\"capabilities\":{\"_meta\":{\"jetbrains\":{\"air\":{\"version\":1,\"capabilities\":[\"nativeSubagentSessions\"]}}}}");
    let _pid = terminal.prompt(&terminal_sid, "finished child");
    terminal.wait_for("\"_subagent_update\"", Duration::from_secs(15));
    let terminal_stop = terminal.req(
        "_subagent/stop",
        &format!(
            "{{\"sessionId\":\"{terminal_sid}\",\"commandId\":\"cmd-terminal\",\"subagentId\":\"sub-control\"}}"
        ),
    );
    let terminal_error =
        terminal.wait_for(&format!("\"id\":{terminal_stop}"), Duration::from_secs(15));
    assert!(
        terminal_error.contains("not allowed") && terminal_error.contains("status 'completed'"),
        "generic terminal status must win over controlStatus: {terminal_error}"
    );
    let terminal_input =
        std::fs::read_to_string(format!("{}.input", terminal.fake_log)).expect("input log");
    assert!(
        !terminal_input.contains("subagent/stop"),
        "terminal control reached the host: {terminal_input}"
    );
    terminal.finish();
}

#[test]
fn child_approval_fails_closed_through_the_owner_session() {
    let mut c = Client::spawn("subagent_child_approval", &[("FAKE_CAPS", "subagents")]);
    let sid = c.new_session(2, ",\"capabilities\":{\"_meta\":{\"jetbrains\":{\"air\":{\"version\":1,\"capabilities\":[\"nativeSubagentSessions\"]}}}}");
    let _pid = c.prompt(&sid, "child needs permission");
    c.wait_log("subagent/stop", Duration::from_secs(15));
    // The method log is written before result_for records its parameters.
    // Wait for the record this assertion reads, not just request admission.
    c.wait_input("\"subagentId\"", Duration::from_secs(15));
    let input = std::fs::read_to_string(format!("{}.input", c.fake_log)).expect("input log");
    assert!(
        input.contains("\"sessionId\": \"msp-sess-1\""),
        "child stop escaped the owner session: {input}"
    );
    assert!(
        input.contains("\"subagentId\": \"sub-control\""),
        "child stop lost the scoped child id: {input}"
    );
    let frames = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    assert!(
        !frames.contains("session/request_permission"),
        "unanswerable child approval must not be surfaced: {frames}"
    );
    c.finish();
}

#[test]
fn subagent_control_lifecycle_states_and_rejections_are_single_shot() {
    let cases = [
        ("running", "inProgress", "subagent/sendMessage"),
        ("resultReady", "inProgress", "subagent/followupTask"),
        ("running", "inProgress", "subagent/interrupt"),
        ("accepted", "inProgress", "subagent/stop"),
        ("recoveryPending", "inProgress", "subagent/resume"),
        ("closed", "completed", "subagent/reopen"),
        ("running", "inProgress", "subagent/close"),
        ("resultReady", "inProgress", "subagent/readResult"),
    ];
    for (index, (control, status, method)) in cases.into_iter().enumerate() {
        let mut c = Client::spawn(
            "subagent_control",
            &[
                ("FAKE_CAPS", "subagents"),
                ("FAKE_SUBAGENT_CONTROL_STATUS", control),
                ("FAKE_SUBAGENT_ITEM_STATUS", status),
            ],
        );
        let sid = c.new_session(2, ",\"capabilities\":{\"_meta\":{\"jetbrains\":{\"air\":{\"version\":1,\"capabilities\":[\"nativeSubagentSessions\"]}}}}");
        let _pid = c.prompt(&sid, "lifecycle child");
        c.wait_for("\"_subagent_update\"", Duration::from_secs(15));
        let req = c.req(
            &format!("_{method}"),
            &format!(
                "{{\"sessionId\":\"{sid}\",\"commandId\":\"cmd-{index}\",\"subagentId\":\"sub-control\"{}}}",
                if matches!(method, "subagent/sendMessage" | "subagent/followupTask") {
                    ",\"body\":\"follow up\""
                } else {
                    ""
                }
            ),
        );
        let ack = c.wait_for(&format!("\"id\":{req}"), Duration::from_secs(15));
        assert!(
            ack.contains("\"status\":\"accepted\""),
            "{method} rejected: {ack}"
        );
        c.wait_log(method, Duration::from_secs(15));
        c.finish();
    }

    let mut rejected = Client::spawn(
        "subagent_control",
        &[
            ("FAKE_CAPS", "subagents"),
            ("FAKE_SUBAGENT_CONTROL_STATUS", "resultReady"),
            ("FAKE_ERROR_METHOD", "subagent/readResult"),
            (
                "FAKE_ERROR_MESSAGE",
                "subagent/readResult rejected: not_ready",
            ),
        ],
    );
    let sid = rejected.new_session(2, ",\"capabilities\":{\"_meta\":{\"jetbrains\":{\"air\":{\"version\":1,\"capabilities\":[\"nativeSubagentSessions\"]}}}}");
    let _pid = rejected.prompt(&sid, "rejected result");
    rejected.wait_for("\"_subagent_update\"", Duration::from_secs(15));
    let req = rejected.req(
        "_subagent/readResult",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"commandId\":\"cmd-reject\",\"subagentId\":\"sub-control\"}}"
        ),
    );
    let error = rejected.wait_for(&format!("\"id\":{req}"), Duration::from_secs(15));
    assert!(
        error.contains("not_ready"),
        "durable rejection was hidden: {error}"
    );
    let input = std::fs::read_to_string(&rejected.fake_log).expect("fake host log");
    assert_eq!(
        input.matches("subagent/readResult").count(),
        1,
        "rejection was retried: {input}"
    );
    rejected.finish();
}

#[test]
fn subagent_cards_stay_legacy_without_negotiation() {
    // ACP v1 needs `clientCapabilities.subagents`; v2 needs no capability.
    let mut c = Client::spawn("subagent", &[]);
    let sid = c.new_session(1, "");
    let _pid = c.prompt(&sid, "delegate legacy");
    let card = c.wait_for("subagent-it-sub1", Duration::from_secs(15));
    assert!(
        card.contains("researcher: survey failing tests"),
        "card missing: {card}"
    );
    let frames = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    assert!(
        !frames.contains("subagent_spawned") && !frames.contains("subagent_update"),
        "native updates must not leak without negotiation: {frames}"
    );
    c.finish();
}

/// The ACP subagents RFD: v1 clients that advertise
/// `clientCapabilities.subagents`, and every v2 client, get the SDK's typed
/// `subagent_update` instead of JetBrains AIR's updates.
#[test]
fn standard_subagent_updates_announce_and_settle_the_child() {
    for (ver, init) in [(1, ",\"clientCapabilities\":{\"subagents\":{}}"), (2, "")] {
        let mut c = Client::spawn("subagent_native", &[("FAKE_CAPS", "subagents")]);
        let sid = c.new_session(ver, init);
        c.wait_stderr(
            "client negotiated native subagent sessions",
            Duration::from_secs(10),
        );
        let _pid = c.prompt(&sid, "delegate natively");
        let announced = c.wait_for(
            "\"sessionUpdate\":\"subagent_update\"",
            Duration::from_secs(15),
        );
        let frame: serde_json::Value = serde_json::from_str(&announced).expect("JSON frame");
        let update = &frame["params"]["update"];
        assert_eq!(
            frame["params"]["sessionId"],
            sid.as_str(),
            "v{ver}: {announced}"
        );
        assert_eq!(
            update["sessionId"], "child-sess-native",
            "v{ver}: {announced}"
        );
        assert_eq!(update["title"], "researcher", "v{ver}: {announced}");
        assert_eq!(
            update["description"], "survey failing tests",
            "v{ver}: {announced}"
        );
        assert_eq!(
            update["_meta"]["muse"]["subagentId"], "sub-n1",
            "v{ver}: {announced}"
        );
        assert!(
            update.get("capabilities").is_none(),
            "v{ver}: no client mutations: {announced}"
        );

        let settled = c.wait_for("\"stopReason\":\"end_turn\"", Duration::from_secs(15));
        let frame: serde_json::Value = serde_json::from_str(&settled).expect("JSON frame");
        assert_eq!(
            frame["params"]["update"]["sessionUpdate"],
            "subagent_update"
        );
        assert_eq!(
            frame["params"]["update"]["state"],
            serde_json::json!({"state": "idle", "stopReason": "end_turn"}),
            "v{ver}: {settled}"
        );
        let frames = c
            .frames
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .join("\n");
        assert!(
            !frames.contains("subagent_spawned") && !frames.contains("subagent_state_update"),
            "v{ver}: AIR updates without AIR: {frames}"
        );
        c.finish();
    }
}

#[test]
fn async_task_updates_follow_negotiation() {
    let mut c = Client::spawn("async_task", &[]);
    let sid = c.new_session(
        2,
        ",\"capabilities\":{\"_meta\":{\"jetbrains\":{\"air\":{\"version\":1,\"capabilities\":[\"asyncTasks\"]}}}}",
    );
    c.wait_stderr(
        "client negotiated AIR async-task updates",
        Duration::from_secs(10),
    );
    let _pid = c.prompt(&sid, "run in background");

    // Backgrounded tool call: card marked, task spawned.
    let bg = c.wait_for("\"backgrounded\":true", Duration::from_secs(15));
    assert!(bg.contains("call-bg1"), "wrong tool marked: {bg}");
    let tool_task = c.wait_for("async_task_spawned", Duration::from_secs(15));
    assert!(
        tool_task.contains("\"toolCallId\":\"call-bg1\""),
        "tool task missing: {tool_task}"
    );
    assert!(
        tool_task.contains("\"canStop\":true"),
        "negotiated MSP task control must make background work stoppable: {tool_task}"
    );

    // User shell: its own task, spawned once and settled from exit facts.
    let shell_task = c.wait_for("shell-it-sh2", Duration::from_secs(15));
    assert!(
        shell_task.contains("cargo watch"),
        "shell name missing: {shell_task}"
    );
    let state = c.wait_for("\"state\":\"completed\"", Duration::from_secs(15));
    assert!(
        state.contains("shell-it-sh2"),
        "shell terminal state missing: {state}"
    );

    let frames = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    assert_eq!(
        frames.matches("async_task_spawned").count(),
        2,
        "exactly one spawn per task: {frames}"
    );
    c.finish();
}

#[test]
fn managed_bash_work_id_is_published_on_the_card_and_air_task() {
    let work_id = "work.v2.managed_bash.sha256.50caae";
    let mut c = Client::spawn("async_task", &[("FAKE_WORK_ID", work_id)]);
    let sid = c.new_session(
        2,
        ",\"capabilities\":{\"_meta\":{\"jetbrains\":{\"air\":{\"version\":1,\"capabilities\":[\"asyncTasks\"]}}}}",
    );
    let _pid = c.prompt(&sid, "run in background");
    // ACP v2 carries AIR's update under its `_`-prefixed tag; AIR's spawn
    // has a description.
    let spawned = c.wait_for(
        "\"sessionUpdate\":\"_async_task_spawned\"",
        Duration::from_secs(15),
    );
    let spawned: serde_json::Value = serde_json::from_str(&spawned).unwrap();
    let update = &spawned["params"]["update"];
    assert!(update["description"].is_string(), "{spawned}");
    assert_eq!(update["description"], update["name"], "{spawned}");
    let frames = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    assert_eq!(
        frames.matches(&format!("\"workId\":\"{work_id}\"")).count(),
        2,
        "the tool card and AIR task both carry the ManagedBash work id: {frames}"
    );
    assert!(
        frames.contains("\"asyncTaskId\":\"call-bg1\""),
        "existing AIR task identity is unchanged: {frames}"
    );
    c.finish();
}

#[test]
fn async_task_updates_stay_off_without_negotiation() {
    let mut c = Client::spawn("async_task", &[]);
    let sid = c.new_session(2, "");
    let _pid = c.prompt(&sid, "no air caps");
    c.wait_for("shell-it-sh2", Duration::from_secs(15));
    let frames = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    assert!(
        !frames.contains("async_task_spawned"),
        "async tasks must not leak without negotiation: {frames}"
    );
    assert!(
        !frames.contains("\"backgrounded\":true"),
        "background meta must not leak without negotiation: {frames}"
    );
    c.finish();
}

#[test]
fn async_tasks_reconcile_on_resume() {
    let mut c = Client::spawn("async_resume", &[]);
    let init = c.req(
        "initialize",
        &initialize_params(
            2,
            r#","capabilities":{"_meta":{"jetbrains":{"air":{"version":1,"capabilities":["asyncTasks"]}}}}"#,
        ),
    );
    c.wait_for(&format!("\"id\":{init}"), Duration::from_secs(15));
    c.notify("initialized", "{}");
    let rid = c.req(
        "session/resume",
        "{\"sessionId\":\"existing-session\",\"replayFrom\":{\"type\":\"start\"}}",
    );
    let resumed = c.wait_for(&format!("\"id\":{rid}"), Duration::from_secs(15));
    assert!(resumed.contains("\"result\""), "resume failed: {resumed}");
    c.wait_for("call-bg-resumed", Duration::from_secs(15));
    c.wait_for("shell-shell-resumed", Duration::from_secs(15));
    let frames = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    assert_eq!(
        frames.matches("async_task_spawned").count(),
        2,
        "only active durable tasks should be restored: {frames}"
    );
    assert_eq!(
        frames
            .lines()
            .filter(|line| line.contains("call-bg-resumed")
                && line.contains("\"status\":\"in_progress\""))
            .count(),
        1,
        "duplicate replayed task: {frames}"
    );
    c.finish();
}

#[test]
fn a_resumed_background_completion_settles_its_restored_task() {
    // Muse 1.4.12 history can hold a backgrounded call that still reads
    // running beside its completion. The restored task is settled from the
    // completion, with or without transcript replay, and the other active
    // task stays running.
    for replay in [r#","replayFrom":{"type":"start"}"#, ""] {
        let mut c = Client::spawn("async_resume", &[("FAKE_RESUME_BG_COMPLETION", "1")]);
        let init = c.req(
            "initialize",
            &initialize_params(
                2,
                r#","capabilities":{"_meta":{"jetbrains":{"air":{"version":1,"capabilities":["asyncTasks"]}}}}"#,
            ),
        );
        c.wait_for(&format!("\"id\":{init}"), Duration::from_secs(15));
        c.notify("initialized", "{}");
        let rid = c.req(
            "session/resume",
            &format!("{{\"sessionId\":\"existing-session\"{replay}}}"),
        );
        let resumed = c.wait_for(&format!("\"id\":{rid}"), Duration::from_secs(15));
        assert!(resumed.contains("\"result\""), "resume failed: {resumed}");
        let settled = c.wait_for(
            "\"asyncTaskId\":\"call-bg-resumed\",\"state\":\"failed\"",
            Duration::from_secs(15),
        );
        assert!(settled.contains("async_task_state_update"), "{settled}");
        let frames = c
            .frames
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .join("\n");
        assert!(
            !frames
                .lines()
                .any(|line| line.contains("async_task_state_update")
                    && line.contains("shell-shell-resumed")),
            "the other active task stays running ({replay:?}): {frames}"
        );
        c.finish();
    }
}

#[test]
fn async_task_stop_of_a_task_it_cannot_stop_answers_not_stopped() {
    // AIR answers `{"stopped": false}`, not an error, for a task the agent
    // cannot stop: without negotiation, an unknown session, an unknown task.
    let mut c = Client::spawn("quiet", &[]);
    let sid = c.new_session(2, "");
    for (session, task) in [(sid.as_str(), "task-1"), ("no-such-session", "task-1")] {
        let rid = c.req(
            "_session/async_task/stop",
            &format!("{{\"sessionId\":\"{session}\",\"asyncTaskId\":\"{task}\"}}"),
        );
        let frame = c.wait_for(&format!("\"id\":{rid}"), Duration::from_secs(15));
        assert!(
            frame.contains("\"result\":{\"stopped\":false}"),
            "{session}/{task}: {frame}"
        );
    }
    c.finish();

    let mut c = Client::spawn("quiet", &[]);
    let sid = c.new_session(
        2,
        ",\"capabilities\":{\"_meta\":{\"jetbrains\":{\"air\":{\"version\":1,\"capabilities\":[\"asyncTasks\"]}}}}",
    );
    let rid = c.req(
        "_session/async_task/stop",
        &format!("{{\"sessionId\":\"{sid}\",\"asyncTaskId\":\" no-such-task \"}}"),
    );
    let frame = c.wait_for(&format!("\"id\":{rid}"), Duration::from_secs(15));
    assert!(frame.contains("\"result\":{\"stopped\":false}"), "{frame}");
    c.finish();
}

#[test]
fn task_list_seeds_the_async_task_inventory_after_resume() {
    // The replayed history is empty: the host's task/list is the only source
    // for work still running, and the seeded ids are the ones later item
    // events and stops must keep using.
    let mut c = Client::spawn("task_list_seed", &[("FAKE_SERVER_VERSION", "1.4.6")]);
    let sid = c.new_session(
        2,
        ",\"capabilities\":{\"_meta\":{\"jetbrains\":{\"air\":{\"version\":1,\"capabilities\":[\"asyncTasks\"]}}}}",
    );
    let resume = c.req("session/resume", &format!("{{\"sessionId\":\"{sid}\"}}"));
    let resumed = c.wait_for(&format!("\"id\":{resume}"), Duration::from_secs(15));
    assert!(resumed.contains("mspSessionId"), "{resumed}");
    let item_row = c.wait_for("\"asyncTaskId\":\"it-bg-seed\"", Duration::from_secs(15));
    assert!(
        item_row.contains("async_task_spawned")
            && item_row.contains("\"name\":\"workspace-shell\"")
            && item_row.contains("\"taskType\":\"shell\"")
            && item_row.contains("\"canStop\":true"),
        "the item-backed row is announced: {item_row}"
    );
    let registry = c.wait_for("\"asyncTaskId\":\"cron-1\"", Duration::from_secs(15));
    assert!(
        registry.contains("async_task_spawned")
            && registry.contains("\"name\":\"cron.run\"")
            && registry.contains("\"taskType\":\"cron.run\""),
        "the registry-only row is announced: {registry}"
    );
    c.wait_stderr("task/list seeded 2 async task(s)", Duration::from_secs(10));
    c.wait_log("task/list", Duration::from_secs(10));
    assert!(
        !c.frames
            .lock()
            .unwrap()
            .iter()
            .any(|frame| frame.contains("it-fg-seed")),
        "a foreground task/list row is never announced as an async task"
    );

    // Stopping a seeded task sends the host's own task id.
    let rid = c.req(
        "_session/async_task/stop",
        &format!("{{\"sessionId\":\"{sid}\",\"asyncTaskId\":\"cron-1\"}}"),
    );
    let ack = c.wait_for(&format!("\"id\":{rid}"), Duration::from_secs(15));
    assert!(ack.contains("\"stopped\":true"), "stop admitted: {ack}");
    let frames_path = format!("{}.frames", c.fake_log);

    // The item's terminal settles the seeded task under its seeded id, never
    // a second callId-keyed twin.
    let _pid = c.prompt(&sid, "finish the task");
    let start = std::time::Instant::now();
    loop {
        let frames = c.frames.lock().unwrap().clone();
        if let Some(state) = frames.iter().find(|frame| {
            frame.contains("async_task_state_update")
                && frame.contains("\"asyncTaskId\":\"it-bg-seed\"")
                && frame.contains("\"state\":\"completed\"")
        }) {
            assert!(!state.contains("call-bg-seed"), "{state}");
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(15),
            "the seeded task never settled: {frames:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        !c.frames
            .lock()
            .unwrap()
            .iter()
            .any(|frame| frame.contains("\"asyncTaskId\":\"call-bg-seed\"")),
        "no twin task may be announced"
    );
    c.finish();
    let frames = std::fs::read_to_string(frames_path).expect("fake host frames");
    assert!(
        frames.contains("\"method\": \"task/stop\"") && frames.contains("\"taskId\": \"cron-1\""),
        "the seeded registry id is the stop target: {frames}"
    );
}

#[test]
fn async_task_stop_maps_to_msp_task_stop_and_folds_terminal_item_update() {
    let mut c = Client::spawn("async_task_stop", &[]);
    let sid = c.new_session(
        2,
        ",\"capabilities\":{\"_meta\":{\"jetbrains\":{\"air\":{\"version\":1,\"capabilities\":[\"asyncTasks\"]}}}}",
    );
    let _pid = c.prompt(&sid, "run in background");
    c.wait_for("\"asyncTaskId\":\"call-bg-stop\"", Duration::from_secs(15));
    let rid = c.req(
        "_session/async_task/stop",
        &format!("{{\"sessionId\":\"{sid}\",\"asyncTaskId\":\"call-bg-stop\"}}"),
    );
    let ack = c.wait_for(&format!("\"id\":{rid}"), Duration::from_secs(15));
    assert!(ack.contains("\"stopped\":true"), "stop admitted: {ack}");
    let state = c.wait_for("\"state\":\"stopped\"", Duration::from_secs(15));
    assert!(
        state.contains("call-bg-stop"),
        "terminal item update settles the owning task: {state}"
    );
    let frames_path = format!("{}.frames", c.fake_log);
    c.finish();
    let frames = std::fs::read_to_string(frames_path).expect("fake host frames");
    assert!(
        frames.contains("\"method\": \"task/stop\"")
            && frames.contains("\"taskId\": \"it-bg-stop\""),
        "MSP stop targets the durable item id: {frames}"
    );
}

#[test]
fn async_task_session_cancel_maps_to_msp_stop_all() {
    let mut c = Client::spawn("async_task_stop_all", &[]);
    let sid = c.new_session(
        2,
        ",\"capabilities\":{\"_meta\":{\"jetbrains\":{\"air\":{\"version\":1,\"capabilities\":[\"asyncTasks\"]}}}}",
    );
    let _pid = c.prompt(&sid, "run in background");
    c.wait_for("call-bg-all-1", Duration::from_secs(15));
    c.notify("session/cancel", &format!("{{\"sessionId\":\"{sid}\"}}"));
    c.wait_log("task/stopAll", Duration::from_secs(15));
    let stopped = c.wait_for("\"state\":\"stopped\"", Duration::from_secs(15));
    assert!(
        stopped.contains("call-bg-all-"),
        "stopAll terminal updates settle background cards: {stopped}"
    );
    let frames_path = format!("{}.frames", c.fake_log);
    c.finish();
    let frames = std::fs::read_to_string(frames_path).expect("fake host frames");
    assert!(
        frames.contains("\"method\": \"task/stopAll\"")
            && !frames
                .lines()
                .filter(|line| line.contains("\"method\": \"task/stopAll\""))
                .any(|line| line.contains("\"taskId\"")),
        "MSP stopAll has no targeted task id: {frames}"
    );
}

#[test]
fn async_task_stop_host_rejection_does_not_claim_stopped() {
    let mut c = Client::spawn(
        "async_task_stop",
        &[
            ("FAKE_ERROR_METHOD", "task/stop"),
            ("FAKE_ERROR_MESSAGE", "method not found"),
        ],
    );
    let sid = c.new_session(
        2,
        ",\"capabilities\":{\"_meta\":{\"jetbrains\":{\"air\":{\"version\":1,\"capabilities\":[\"asyncTasks\"]}}}}",
    );
    let _pid = c.prompt(&sid, "run in background");
    c.wait_for("call-bg-stop", Duration::from_secs(15));
    let rid = c.req(
        "_session/async_task/stop",
        &format!("{{\"sessionId\":\"{sid}\",\"asyncTaskId\":\"call-bg-stop\"}}"),
    );
    let frame = c.wait_for(&format!("\"id\":{rid}"), Duration::from_secs(15));
    assert!(frame.contains("\"error\"") && frame.contains("method not found"));
    assert!(!frame.contains("\"stopped\":true"));
    c.finish();
}

#[test]
fn recommended_model_value_follows_air_negotiation() {
    let mut c = Client::spawn("catalog_grows", &[]);
    let _sid = c.new_session(
        2,
        ",\"capabilities\":{\"_meta\":{\"jetbrains\":{\"air\":{\"version\":1,\"capabilities\":[\"recommendedValue\"]}}}}",
    );
    c.wait_stderr(
        "client negotiated AIR recommended config values",
        Duration::from_secs(10),
    );
    // The fixture catalog marks fake-model default from the first read.
    let frame = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    assert!(
        frame.contains("\"recommendedValue\":\"fake-model\""),
        "recommended value missing: {frame}"
    );
    c.finish();
}

#[test]
fn recommended_value_is_omitted_without_negotiation() {
    let mut c = Client::spawn("quiet", &[]);
    let _sid = c.new_session(2, "");
    let frame = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    assert!(
        !frame.contains("\"recommendedValue\":\""),
        "recommendation metadata must not leak without negotiation: {frame}"
    );
    c.finish();
}

#[test]
fn missing_cli_still_completes_the_handshake_and_names_the_next_action() {
    // Registry validators run the agent where Muse is not installed; the
    // handshake (with its auth methods) must still succeed.
    let mut c = Client::spawn("happy", &[("MUSE_CLI", "/nonexistent-muse")]);
    let id = c.req("initialize", "{\"protocolVersion\":1}");
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(10));
    // The login method is named for the install it now starts with.
    assert!(
        frame.contains("\"result\"")
            && frame.contains("\"muse-login\"")
            && frame.contains("\"Set up Muse Code\""),
        "{frame}"
    );
    let id = c.req(
        "session/new",
        &format!(r#"{{"cwd":{},"mcpServers":[]}}"#, temp_cwd_json()),
    );
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(10));
    // Auth-required, so clients show the install-and-login button.
    assert!(
        frame.contains("\"code\":-32000")
            && frame.contains("Muse Code is not installed")
            && frame.contains("Set up Muse Code")
            && frame.contains("Muse CLI not found: '/nonexistent-muse'")
            && frame.contains("MUSE_CLI="),
        "unactionable spawn error: {frame}"
    );
    let log = std::fs::read_to_string(&c.stderr_log).expect("adapter log");
    assert!(log.contains("host unavailable"), "{log}");
    // Closing stdin ends the session cleanly even without a host.
    c.finish();
}

#[cfg(unix)]
#[test]
fn login_subcommand_hands_the_terminal_to_muse_login() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("acp-login-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("tmpdir");
    let args_file = dir.join("args");
    let script = dir.join("muse");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nprintf '%s' \"$*\" > '{}'\nexit 3\n",
            args_file.display()
        ),
    )
    .expect("fake muse");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("chmod");

    let out = Command::new(adapter_bin())
        .env("XDG_STATE_HOME", fresh_state_dir())
        .arg("login")
        .env("MUSE_CLI", &script)
        .output()
        .expect("login");
    assert_eq!(out.status.code(), Some(3), "{out:?}");
    assert_eq!(std::fs::read_to_string(&args_file).expect("args"), "login");

    let out = Command::new(adapter_bin())
        .env("XDG_STATE_HOME", fresh_state_dir())
        .arg("login")
        .env("MUSE_CLI", "/nonexistent-muse")
        .output()
        .expect("login");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(stderr.contains("Muse CLI not found"), "{stderr}");

    let out = Command::new(adapter_bin())
        .env("XDG_STATE_HOME", fresh_state_dir())
        .args(["login", "extra"])
        .output()
        .expect("login");
    assert_eq!(out.status.code(), Some(2), "{out:?}");
}

#[cfg(unix)]
#[test]
fn logout_subcommand_hands_the_terminal_to_muse_logout() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("acp-logout-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("tmpdir");
    // One args file per script, so a leftover from an earlier run cannot make
    // the later "which argv did Muse receive" assertions pass on their own.
    let write = |name: &str, status: u8| {
        let script = dir.join(name);
        let args_file = dir.join(format!("{name}-args"));
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nprintf '%s' \"$*\" > '{}'\nexit {status}\n",
                args_file.display()
            ),
        )
        .expect("fake muse");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        (script, args_file)
    };
    let (failing, failing_args) = write("muse-fail", 3);
    let (succeeding, succeeding_args) = write("muse-ok", 0);

    let out = Command::new(adapter_bin())
        .env("XDG_STATE_HOME", fresh_state_dir())
        .arg("logout")
        .env("MUSE_CLI", &failing)
        .output()
        .expect("logout");
    assert_eq!(out.status.code(), Some(3), "{out:?}");
    assert_eq!(
        std::fs::read_to_string(&failing_args).expect("args"),
        "logout"
    );

    let out = Command::new(adapter_bin())
        .env("XDG_STATE_HOME", fresh_state_dir())
        .arg("logout")
        .env("MUSE_CLI", &succeeding)
        .output()
        .expect("logout");
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        std::fs::read_to_string(&succeeding_args).expect("args"),
        "logout"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("Muse logout complete"), "{stderr}");

    let out = Command::new(adapter_bin())
        .env("XDG_STATE_HOME", fresh_state_dir())
        .arg("logout")
        .env("MUSE_CLI", "/nonexistent-muse")
        .output()
        .expect("logout");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(stderr.contains("Muse CLI not found"), "{stderr}");

    // Without Muse anywhere, logout reports the spawn error and stops; it must
    // not offer Muse's installer the way `muse-acp login` does.
    let bare = dir.join("empty");
    std::fs::create_dir_all(&bare).expect("tmpdir");
    let out = Command::new(adapter_bin())
        .env("XDG_STATE_HOME", fresh_state_dir())
        .arg("logout")
        .env_remove("MUSE_CLI")
        .env_remove("MUSE_INSTALL_DIR")
        .env("PATH", &bare)
        .env("HOME", &bare)
        .env("LOCALAPPDATA", &bare)
        .stdin(std::process::Stdio::null())
        .output()
        .expect("logout");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(stderr.contains("Muse CLI not found"), "{stderr}");
    assert!(
        !stderr.contains("Install Muse Code now?"),
        "logout must not offer to install Muse: {stderr}"
    );

    let out = Command::new(adapter_bin())
        .env("XDG_STATE_HOME", fresh_state_dir())
        .args(["logout", "extra"])
        .output()
        .expect("logout");
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("unexpected argument: extra"), "{stderr}");
    assert!(
        stderr.contains("run `muse logout` and clear the stored Muse login"),
        "usage must list logout: {stderr}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn login_offers_to_install_missing_muse_and_declines_without_an_answer() {
    // No Muse on PATH or in the installer's default location.
    let dir = std::env::temp_dir().join(format!("acp-login-install-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("tmpdir");
    let out = Command::new(adapter_bin())
        .env("XDG_STATE_HOME", fresh_state_dir())
        .arg("login")
        .env_remove("MUSE_CLI")
        .env_remove("MUSE_INSTALL_DIR")
        .env("PATH", &dir)
        .env("HOME", &dir)
        .env("LOCALAPPDATA", &dir)
        .stdin(std::process::Stdio::null())
        .output()
        .expect("login");
    let _ = std::fs::remove_dir_all(&dir);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(
        stderr.contains("Muse Code is not installed")
            && stderr.contains("https://dev.meta.ai/install.")
            && stderr.contains("Install Muse Code now?")
            && stderr.contains("Muse Code was not installed"),
        "{stderr}"
    );
}

#[test]
fn selftest_reports_cli_readiness_without_gating() {
    let ok = std::process::Command::new(adapter_bin())
        .env("XDG_STATE_HOME", fresh_state_dir())
        .arg("--selftest")
        .env("MUSE_CLI", adapter_bin())
        .output()
        .expect("selftest");
    let text = String::from_utf8_lossy(&ok.stdout);
    assert!(
        ok.status.success(),
        "selftest must stay a diagnostic: {ok:?}"
    );
    assert!(
        text.contains(&format!("cli-ready binary={}", adapter_bin())),
        "ready probe missing: {text}"
    );
    assert!(
        text.contains("host-sandbox server=offline availability=unknown reason=none"),
        "offline sandbox row missing: {text}"
    );

    let missing = std::process::Command::new(adapter_bin())
        .env("XDG_STATE_HOME", fresh_state_dir())
        .arg("--selftest")
        .env("MUSE_CLI", "/nonexistent-muse")
        .output()
        .expect("selftest");
    let text = String::from_utf8_lossy(&missing.stdout);
    assert!(
        missing.status.success(),
        "a support bundle must be collectable without Muse: {missing:?}"
    );
    assert!(
        text.contains("cli-unready binary=/nonexistent-muse"),
        "unready probe missing: {text}"
    );
}

#[test]
fn reattach_settles_prompts_whose_turns_left_the_fold() {
    let mut c = Client::spawn("quiet", &[]);
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "orphan me");
    // Leave the prompt open, then reattach: the folded state reports neither
    // an active nor a queued turn, so the prompt must settle explicitly.
    let rid = c.req("session/resume", &format!("{{\"sessionId\":\"{sid}\"}}"));
    let resume_frame = c.wait_for(&format!("\"id\":{rid}"), Duration::from_secs(15));
    assert!(
        resume_frame.contains("\"result\""),
        "resume failed: {resume_frame}"
    );
    let settled = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        settled.contains("\"stopReason\":\"cancelled\""),
        "orphaned prompt must settle cancelled: {settled}"
    );
    c.wait_stderr(
        "absent from the folded state; prompt settled as cancelled",
        Duration::from_secs(10),
    );
    c.finish();
}

#[test]
fn host_restart_settles_orphaned_in_flight_turns() {
    let marker = std::env::temp_dir().join(format!(
        "muse-acp-restart-quiet-{}-{}.marker",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let marker_str = marker.to_str().unwrap().to_string();
    let mut c = Client::spawn(
        "host_exit_quiet",
        &[("FAKE_RESTART_MARKER", marker_str.as_str())],
    );
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "in flight when we crash");
    // The host dies with the turn unresolved; the replacement reports idle.
    c.wait_stderr(
        "host-restarted attempt=1 sessions=1 failures=0",
        Duration::from_secs(10),
    );
    let settled = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        settled.contains("\"stopReason\":\"cancelled\""),
        "restart must settle orphaned prompts: {settled}"
    );
    c.wait_stderr(
        "absent from the folded state; prompt settled as cancelled",
        Duration::from_secs(10),
    );
    c.finish();
    let _ = std::fs::remove_file(&marker);
}

#[test]
fn host_restart_settles_orphaned_turns_of_a_legacy_session_id() {
    // A session resumed under an old adapter-local `sess-*` id is stored
    // under that ACP id while its MSP id comes from `_meta.mspSessionId`.
    // Restart reconciliation must still find and settle its prompts.
    let marker = std::env::temp_dir().join(format!(
        "muse-acp-restart-legacy-{}-{}.marker",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let marker_str = marker.to_str().unwrap().to_string();
    let mut c = Client::spawn(
        "host_exit_quiet",
        &[("FAKE_RESTART_MARKER", marker_str.as_str())],
    );
    let init = c.req("initialize", "{\"protocolVersion\":1}");
    c.wait_for(&format!("\"id\":{init}"), Duration::from_secs(15));
    c.notify("initialized", "{}");
    let rid = c.req(
        "session/resume",
        "{\"sessionId\":\"sess-legacy-1\",\"_meta\":{\"mspSessionId\":\"msp-sess-1\"}}",
    );
    let resumed = c.wait_for(&format!("\"id\":{rid}"), Duration::from_secs(15));
    // A resume result names no session (the client named it); the prompt
    // below proves the legacy id stays the ACP key.
    assert!(
        resumed.contains("\"result\"") && resumed.contains("\"mspSessionId\":\"msp-sess-1\""),
        "legacy id stays the ACP key: {resumed}"
    );
    let pid = c.prompt("sess-legacy-1", "in flight when we crash");
    c.wait_stderr(
        "host-restarted attempt=1 sessions=1 failures=0",
        Duration::from_secs(10),
    );
    let settled = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        settled.contains("\"stopReason\":\"cancelled\""),
        "restart must settle the legacy session's orphaned prompt: {settled}"
    );
    c.finish();
    let _ = std::fs::remove_file(&marker);
}

#[test]
fn host_restart_settles_prompts_of_a_session_it_cannot_reattach() {
    let marker = std::env::temp_dir().join(format!(
        "muse-acp-restart-unattached-{}-{}.marker",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let marker_str = marker.to_str().unwrap().to_string();
    let mut c = Client::spawn(
        "host_exit_quiet",
        &[
            ("FAKE_RESTART_MARKER", marker_str.as_str()),
            ("FAKE_ERROR_METHOD", "session/resume"),
            ("FAKE_ERROR_MESSAGE", "session not found"),
        ],
    );
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "in flight when we crash");
    c.wait_stderr(
        "host-restarted attempt=1 sessions=1 failures=1",
        Duration::from_secs(10),
    );
    let settled = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        settled.contains("\"error\"") && settled.contains("could not reattach"),
        "a prompt whose session cannot be re-attached must settle: {settled}"
    );
    c.finish();
    let _ = std::fs::remove_file(&marker);
}

#[test]
fn deferred_launch_error_is_not_reported_as_a_failed_run() {
    for version in [1, 2] {
        let mut c = Client::spawn("deferred_launch_error", &[]);
        let sid = c.new_session(version, "");
        let pid = c.prompt(&sid, "run the queued work");
        if version == 1 {
            let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
            assert!(done.contains("launchError"), "launch kind survives: {done}");
            assert!(
                done.contains("could not start"),
                "launch diagnosis survives: {done}"
            );
            assert!(
                !done.contains("stopReason"),
                "launch failure is an error: {done}"
            );
        } else {
            let accepted = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
            assert!(
                accepted.contains("\"result\":{\"messageId\":"),
                "prompt accepted: {accepted}"
            );
            let message = c.wait_for("could not start", Duration::from_secs(15));
            assert!(
                message.contains("launchError"),
                "launch kind survives: {message}"
            );
            let idle = c.wait_for("\"idle\"", Duration::from_secs(15));
            assert!(
                idle.contains("\"stopReason\":\"cancelled\""),
                "not a failed run: {idle}"
            );
            assert!(
                !idle.contains("_failed"),
                "deferred launch is not failed: {idle}"
            );
        }
        c.finish();
    }
}

#[test]
fn host_exit_codes_are_actionable_and_clean_shutdown_is_not_a_crash() {
    for (code, remedy) in [("3", "Fix the Muse configuration"), ("5", "SDK surface")] {
        let mut c = Client::spawn(
            "host_exit_classified",
            &[
                ("FAKE_HOST_EXIT_CODE", code),
                ("FAKE_HOST_STDERR", "host diagnostic tail"),
            ],
        );
        let sid = c.new_session(1, "");
        let pid = c.prompt(&sid, "start this");
        let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
        assert!(done.contains(remedy), "exit {code} remedy missing: {done}");
        c.wait_stderr(&format!("exit-code={code}"), Duration::from_secs(15));
        c.wait_stderr("serve-exit stderr-bytes=", Duration::from_secs(15));
        let stderr = std::fs::read_to_string(&c.stderr_log).unwrap_or_default();
        assert!(
            !stderr.contains("host diagnostic tail"),
            "automatic diagnostics must not log host stderr: {stderr}"
        );
        let status = c
            .child
            .wait_timeout(Duration::from_secs(10))
            .expect("wait")
            .expect("adapter exited");
        assert!(
            !status.success(),
            "exit {code} must fail the adapter: {status}"
        );
    }

    let mut c = Client::spawn(
        "host_exit_classified",
        &[
            ("FAKE_HOST_EXIT_CODE", "0"),
            ("FAKE_HOST_STDERR", "stdin EOF drain"),
        ],
    );
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "start this");
    let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        done.contains("shut down cleanly"),
        "clean diagnosis missing: {done}"
    );
    assert!(
        !done.contains("crash"),
        "clean shutdown must not be a crash: {done}"
    );
    c.wait_stderr("exit-code=0", Duration::from_secs(15));
    let status = c
        .child
        .wait_timeout(Duration::from_secs(10))
        .expect("wait")
        .expect("adapter exited");
    assert!(
        status.success(),
        "clean host exit should preserve success status: {status}"
    );
}

#[test]
fn durable_relaunch_stops_on_a_non_retryable_host_exit() {
    let marker = std::env::temp_dir().join(format!(
        "muse-acp-restart-unavailable-{}-{}.marker",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let marker_str = marker.to_str().unwrap().to_string();
    let mut c = Client::spawn(
        "host_exit_relaunch_unavailable",
        &[
            ("FAKE_RESTART_MARKER", marker_str.as_str()),
            ("FAKE_HOST_EXIT_CODE", "1"),
            ("FAKE_RESTART_EXIT_CODE", "5"),
            ("FAKE_HOST_STDERR", "replacement gate disabled"),
        ],
    );
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "retry after the host crash");
    let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        done.contains("SDK surface") && done.contains("changing serve arguments"),
        "replacement exit remedy missing: {done}"
    );
    c.wait_stderr(
        "serve-restart-exit kind=sdkSurfaceUnavailable exit-code=5",
        Duration::from_secs(15),
    );
    c.wait_stderr("host restart attempt 1/3 failed", Duration::from_secs(15));
    let status = c
        .child
        .wait_timeout(Duration::from_secs(10))
        .expect("wait")
        .expect("adapter exited");
    assert!(
        !status.success(),
        "replacement failure must stop recovery: {status}"
    );
    let stderr = std::fs::read_to_string(&c.stderr_log).expect("adapter log");
    assert!(
        !stderr.contains("host restart attempt 2/3"),
        "non-retryable replacement exit must not loop: {stderr}"
    );
    let _ = std::fs::remove_file(marker);
}

#[test]
fn exit_before_turn_admission_still_reaches_the_prompt() {
    let mut c = Client::spawn(
        "host_exit_before_ack",
        &[
            ("FAKE_HOST_EXIT_CODE", "5"),
            ("FAKE_HOST_STDERR", "serve gate disabled before ack"),
        ],
    );
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "start this");
    let done = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        done.contains("SDK surface") && done.contains("changing serve arguments"),
        "pre-admission exit remedy missing: {done}"
    );
    c.wait_stderr("exit-code=5", Duration::from_secs(15));
    let status = c
        .child
        .wait_timeout(Duration::from_secs(10))
        .expect("wait")
        .expect("adapter exited");
    assert!(
        !status.success(),
        "non-retryable host exit must fail: {status}"
    );
}

/// Validate every adapter→host request frame against the vendored MSP schema
/// bundle: required fields must be present and property types must match.
/// This is the CI gate that catches protocol drift in what we emit, not just
/// what we receive.
#[test]
fn emitted_frames_conform_to_the_vendored_schema() {
    let schema_text = std::fs::read_to_string(format!(
        "{}/tests/protocol/stable/msp.schema.json",
        env!("CARGO_MANIFEST_DIR")
    ))
    .expect("vendored schema bundle");
    let schema: serde_json::Value = serde_json::from_str(&schema_text).expect("schema JSON");
    let defs = schema["$defs"].as_object().expect("$defs");

    // Resolve each method's params through the schema's own `methods`
    // index, so every published method is validated without a hand-kept map.
    let method_index = schema["methods"].as_object().expect("methods index");
    let def_for = |method: &str| -> Option<&serde_json::Value> {
        let reference = method_index.get(method)?["params"]["$ref"].as_str()?;
        defs.get(reference.strip_prefix("#/$defs/")?)
    };

    let type_matches = |value: &serde_json::Value, schema_type: &str| -> bool {
        match schema_type {
            "string" => value.is_string(),
            "boolean" => value.is_boolean(),
            "integer" => value.is_i64() || value.is_u64(),
            "number" => value.is_number(),
            "array" => value.is_array(),
            "object" => value.is_object(),
            "null" => value.is_null(),
            _ => true, // unknown/future schema vocabulary: tolerate
        }
    };

    // Drive one broad session touching the main command families.
    let mut c = Client::spawn(
        "approval",
        &[
            ("FAKE_SERVER_VERSION", "1.4.2"),
            ("FAKE_SESSION_ID", DELETE_SESSION_ID),
        ],
    );
    let caps = ",\"capabilities\":{\"elicitation\":{\"form\":{}},\"subagents\":{},\"_meta\":{\"muse\":{\"capabilities\":[\"computerUse\"]}}}";
    let sid = c.new_session(2, caps);
    let _pid = c.prompt(&sid, "needs approval");
    c.wait_for("session/request_permission", Duration::from_secs(15));
    // Answer the permission (approval/decide) via the fail-closed deny path.
    {
        let frames = c.frames.lock().unwrap().clone();
        let frame = frames
            .iter()
            .find(|f| f.contains("session/request_permission"))
            .expect("permission frame");
        let perm_id = extract_str(frame, "id").expect("permission request id");
        c.respond_error(&perm_id);
    }
    c.wait_for("\"idle\"", Duration::from_secs(15));

    // Reattach + fork + compact + selectors round out the method coverage.
    let rid = c.req("session/resume", &format!("{{\"sessionId\":\"{sid}\"}}"));
    c.wait_for(&format!("\"id\":{rid}"), Duration::from_secs(15));
    let fid = c.req(
        "session/fork",
        &format!("{{\"sessionId\":\"{sid}\",\"_meta\":{{\"jetbrains\":{{\"air\":{{\"fork\":{{\"version\":1,\"messageId\":\"msg-fork\"}}}}}}}}}}"),
    );
    c.wait_for(&format!("\"id\":{fid}"), Duration::from_secs(15));
    let cid = c.prompt(&sid, "/compact");
    c.wait_for(&format!("\"id\":{cid}"), Duration::from_secs(15));
    for text in ["/cua host", "/cua host check"] {
        let pid = c.prompt(&sid, text);
        let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
        assert!(
            frame.contains("\"result\":{\"messageId\":"),
            "{text}: {frame}"
        );
    }
    for text in [
        "/goal Green the suite",
        "/goal pause",
        "/rename Conformance",
    ] {
        let pid = c.prompt(&sid, text);
        c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    }
    let oid = c.req(
        "session/set_config_option",
        &format!("{{\"sessionId\":\"{sid}\",\"configId\":\"model\",\"value\":\"fake-model\"}}"),
    );
    c.wait_for(&format!("\"id\":{oid}"), Duration::from_secs(15));
    c.notify("session/cancel", &format!("{{\"sessionId\":\"{sid}\"}}"));
    let did = c.req("session/delete", &format!("{{\"sessionId\":\"{sid}\"}}"));
    c.wait_for(&format!("\"id\":{did}"), Duration::from_secs(15));
    let frames_path = format!("{}.frames", c.fake_log);
    c.finish();

    let frames_text = std::fs::read_to_string(&frames_path).expect("adapter frame log");
    let mut validated = 0usize;
    let mut methods = std::collections::BTreeSet::new();
    for line in frames_text.lines().filter(|l| !l.is_empty()) {
        let frame: serde_json::Value = serde_json::from_str(line)
            .unwrap_or_else(|e| panic!("frame log line is not JSON ({e}): {line}"));
        let method = frame["method"].as_str().expect("method");
        let params = &frame["params"];
        methods.insert(method.to_string());
        let Some(def) = def_for(method) else {
            // Unknown-to-us methods must still be valid JSON objects.
            assert!(params.is_object(), "{method} params must be an object");
            continue;
        };
        if let Some(required) = def["required"].as_array() {
            for field in required {
                let name = field.as_str().expect("required field name");
                assert!(
                    params.get(name).is_some(),
                    "{method} is missing required field {name}: {params}"
                );
            }
        }
        if let Some(props) = def["properties"].as_object() {
            for (name, prop) in props {
                if let Some(value) = params.get(name)
                    && let Some(t) = prop["type"].as_str()
                {
                    assert!(
                        type_matches(value, t),
                        "{method}.{name} must be {t}: {params}"
                    );
                }
            }
        }
        validated += 1;
    }
    // The session must have exercised a meaningful command surface.
    for expected in [
        "initialize",
        "session/start",
        "session/resume",
        "session/fork",
        "session/read",
        "session/compact",
        "computerUseSetup/read",
        "computerUseSetup/check",
        "session/setModel",
        "turn/start",
        "approval/decide",
        "approval/listPending",
        "goal/set",
        "goal/pause",
        "session/rename",
        "session/delete",
    ] {
        assert!(
            methods.contains(expected),
            "conformance flow never emitted {expected}; methods: {methods:?}"
        );
    }
    assert!(validated >= 10, "too few frames validated: {validated}");
}

#[test]
fn session_fork_resolves_fingerprint_occurrences() {
    let mut c = Client::spawn("quiet", &[]);
    let sid = c.new_session(1, "");
    let fp = "sha256:e2bab1be910abb02f77bcbfaf13466c19100b8f0db25b9a2b4f9c80164556eab";

    let first = c.req(
        "session/fork",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"_meta\":{{\"jetbrains\":{{\"air\":{{\"fork\":{{\"version\":1,\"messageId\":\"msg-unknown\",\"messageFingerprint\":\"{fp}\",\"messageOccurrence\":1}}}}}}}}}}"
        ),
    );
    let frame = c.wait_for(&format!("\"id\":{first}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"result\""),
        "occurrence 1 fork failed: {frame}"
    );
    let input = std::fs::read_to_string(format!("{}.input", c.fake_log)).expect("input log");
    let fork_line = input
        .lines()
        .rev()
        .find(|l| l.contains("msp-sess-1"))
        .expect("fork params");
    assert!(
        fork_line.contains("\"lastTurnId\": \"turn-1\""),
        "occurrence 1 must cut at turn-1: {fork_line}"
    );

    let second = c.req(
        "session/fork",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"_meta\":{{\"jetbrains\":{{\"air\":{{\"fork\":{{\"version\":1,\"messageId\":\"msg-unknown\",\"messageFingerprint\":\"{fp}\",\"messageOccurrence\":2}}}}}}}}}}"
        ),
    );
    let frame = c.wait_for(&format!("\"id\":{second}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"result\""),
        "occurrence 2 fork failed: {frame}"
    );
    let input = std::fs::read_to_string(format!("{}.input", c.fake_log)).expect("input log");
    let fork_line = input
        .lines()
        .rev()
        .find(|l| l.contains("msp-sess-1"))
        .expect("fork params");
    assert!(
        fork_line.contains("\"lastTurnId\": \"turn-2\""),
        "occurrence 2 must cut at turn-2: {fork_line}"
    );
    c.finish();
}

#[test]
fn session_fork_rejects_unmatched_and_malformed_fingerprints() {
    let mut c = Client::spawn("quiet", &[]);
    let sid = c.new_session(1, "");

    let unmatched = format!("sha256:{}", "0".repeat(64));
    let rid = c.req(
        "session/fork",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"_meta\":{{\"jetbrains\":{{\"air\":{{\"fork\":{{\"version\":1,\"messageId\":\"msg-unknown\",\"messageFingerprint\":\"{unmatched}\"}}}}}}}}}}"
        ),
    );
    let frame = c.wait_for(&format!("\"id\":{rid}"), Duration::from_secs(15));
    assert!(
        frame.contains("matched no agent message"),
        "unmatched fingerprint must fail closed: {frame}"
    );

    let bad = c.req(
        "session/fork",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"_meta\":{{\"jetbrains\":{{\"air\":{{\"fork\":{{\"version\":1,\"messageId\":\"msg-unknown\",\"messageFingerprint\":\"not-a-digest\"}}}}}}}}}}"
        ),
    );
    let frame = c.wait_for(&format!("\"id\":{bad}"), Duration::from_secs(15));
    // A malformed fingerprint is not used, so only the id is looked up.
    assert!(
        frame.contains("\"code\":-32602") && frame.contains("not found in session history"),
        "malformed fingerprint: {frame}"
    );

    let seen = std::fs::read_to_string(&c.fake_log).expect("fake log");
    assert!(
        !seen.lines().any(|l| l == "session/fork"),
        "invalid points must not reach the host: {seen}"
    );
    c.finish();
}

#[test]
fn client_disconnect_exits_promptly_with_a_turn_in_flight() {
    // The editor closing must not wait on a quiet host: stdin EOF is the
    // client's authoritative disconnect and the adapter exits immediately.
    let mut c = Client::spawn("quiet", &[]);
    let sid = c.new_session(2, "");
    let _pid = c.prompt(&sid, "never completes");
    let started = std::time::Instant::now();
    drop(c.stdin);
    let status = c
        .child
        .wait_timeout(Duration::from_secs(5))
        .expect("wait")
        .expect("adapter exits on client disconnect");
    assert!(status.success(), "disconnect exit: {status}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "adapter lingered after client EOF: {:?}",
        started.elapsed()
    );
}

#[test]
fn closed_host_stdin_does_not_strand_a_request() {
    let marker = std::env::temp_dir().join(format!(
        "muse-acp-closed-stdin-{}-{}.marker",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let marker_str = marker.to_str().unwrap().to_string();
    let mut c = Client::spawn(
        "close_stdin",
        &[("FAKE_RESTART_MARKER", marker_str.as_str())],
    );
    let started = Instant::now();
    let init = c.req("initialize", "{\"protocolVersion\":1}");
    c.wait_for(&format!("\"id\":{init}"), Duration::from_secs(15));
    c.notify("initialized", "{}");
    let request = c.req("session/new", "{\"cwd\":\"/tmp\"}");
    let frame = c.wait_for(&format!("\"id\":{request}"), Duration::from_secs(5));
    assert!(
        frame.contains("\"result\"") || frame.contains("\"error\""),
        "request must settle after host stdin closure: {frame}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "closed host stdin left the ACP request waiting"
    );
    c.finish();
    let _ = std::fs::remove_file(&marker);
}

#[cfg(unix)]
#[test]
fn closed_host_stdout_reaps_the_child_without_waiting_for_process_exit() {
    let marker = std::env::temp_dir().join(format!(
        "muse-acp-closed-stdout-{}-{}.marker",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let marker_str = marker.to_str().unwrap().to_string();
    let mut c = Client::spawn(
        "stdout_close_stays_alive",
        &[("FAKE_RESTART_MARKER", marker_str.as_str())],
    );
    let _sid = c.new_session(1, "");
    c.wait_stderr(
        "host-restarted attempt=1 sessions=1 failures=0",
        Duration::from_secs(10),
    );
    let pid_path = format!("{}.pid", c.fake_log);
    let pid = c.wait_for_pid(&pid_path, Duration::from_secs(5));
    assert!(
        !process_alive(pid),
        "host whose stdout closed was left running: pid={pid}"
    );
    c.finish();
    let _ = std::fs::remove_file(&marker);
}

#[test]
fn shutdown_and_exit_notifications_are_ignored() {
    // ACP defines no `shutdown` or `exit`, and an extension notification
    // starts with `_`; only the request forms stop the adapter.
    for (ver, method) in [(1, "exit"), (2, "exit"), (1, "shutdown"), (2, "shutdown")] {
        let mut c = Client::spawn("quiet", &[("MUSE_SHUTDOWN_TIMEOUT_MS", "500")]);
        c.new_session(ver, "");
        c.notify(method, "null");
        // Past the shutdown deadline a disconnect would have armed.
        std::thread::sleep(Duration::from_millis(1500));
        assert!(
            c.child.try_wait().expect("wait").is_none(),
            "a v{ver} {method} notification stopped the adapter"
        );
        let id = c.req("session/list", "{}");
        let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(10));
        assert!(frame.contains("\"result\""), "v{ver} {method}: {frame}");
        c.finish();
    }
}

#[test]
fn closed_editor_stdout_does_not_block_adapter_shutdown() {
    let mut cmd = Command::new(adapter_bin());
    cmd.env("XDG_STATE_HOME", fresh_state_dir());
    cmd.env("MUSE_CLI", fixture())
        .env("FAKE_SCENARIO", "quiet")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = cmd.spawn().expect("spawn adapter");
    let mut stdin = child.stdin.take().expect("adapter stdin");
    drop(child.stdout.take());
    stdin
        .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":1}}\n")
        .expect("write initialize");
    stdin.flush().expect("flush initialize");
    drop(stdin);
    let status = child
        .wait_timeout(Duration::from_secs(5))
        .expect("wait")
        .expect("adapter exits after stdout closes");
    assert!(status.success(), "closed stdout exit: {status}");
}

#[test]
fn timed_out_pipe_write_cannot_be_delivered_later() {
    let mut c = Client::spawn("pipe_stall", &[]);
    let sid = c.new_session(1, "");
    let list = c.req("session/list", "{}");
    c.wait_for(&format!("\"id\":{list}"), Duration::from_secs(5));
    c.wait_log("pipe-stall-start", Duration::from_secs(5));
    // Larger than any platform's pipe buffer, so the write must block.
    let params = serde_json::json!({"sessionId":sid,"prompt":[{"type":"text","text":"x".repeat(1024 * 1024)}]});
    let id = c.req("session/prompt", &params.to_string());
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(30));
    assert!(
        frame.contains("error") && frame.contains("host terminated"),
        "{frame}"
    );
    std::thread::sleep(Duration::from_secs(4));
    let log = std::fs::read_to_string(&c.fake_log).unwrap();
    assert!(
        !log.lines().any(|line| line == "turn/start"),
        "timed-out command reached host: {log}"
    );
    c.finish();
}

#[test]
fn host_shutdown_allows_pending_flush_after_stdin_eof() {
    let mut c = Client::spawn("shutdown_flush", &[]);
    c.new_session(1, "");
    let log = c.fake_log.clone();
    c.finish();
    assert!(
        std::fs::read_to_string(log)
            .unwrap()
            .contains("shutdown-flushed")
    );
}

#[test]
fn host_stderr_is_drained_while_the_host_is_running() {
    let mut c = Client::spawn("stderr_flood", &[]);
    let _sid = c.new_session(1, "");
    let stderr_path = c.stderr_log.clone();
    c.finish();
    let stderr = std::fs::read_to_string(stderr_path).expect("adapter stderr");
    assert!(
        stderr.contains("serve stderr captured 2100 bytes"),
        "bounded host stderr capture missing: {stderr}"
    );
}

#[test]
fn support_bundle_redacts_unknown_muse_env_values() {
    let out = std::process::Command::new(adapter_bin())
        .env("XDG_STATE_HOME", fresh_state_dir())
        .arg("--support")
        .env("MUSE_CLI", fixture())
        .env("FAKE_SCENARIO", "support_exit")
        .env("FAKE_HOST_EXIT_CODE", "5")
        .env("FAKE_HOST_STDERR", "serve gate disabled")
        .env("MUSE_SECRET_TOKEN", "super-secret-value")
        .env("MUSE_TOOL_OUTPUT_LIMIT", "1234")
        .output()
        .expect("support bundle");
    assert!(out.status.success(), "support must succeed: {out:?}");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("support adapter="), "version missing: {text}");
    assert!(
        text.contains("schema-compat"),
        "compat table missing: {text}"
    );
    assert!(
        text.contains("cli-ready binary="),
        "cli probe missing: {text}"
    );
    assert!(
        text.contains("support-serve-exit") && text.contains("exit-code=5"),
        "serve exit classification missing: {text}"
    );
    assert!(
        text.contains("stderr-bytes=") && text.contains("contents=omitted"),
        "serve stderr summary missing: {text}"
    );
    assert!(
        !text.contains("support-serve-exit stderr-tail"),
        "support bundle must not include host stderr: {text}"
    );
    assert!(
        text.contains("MUSE_TOOL_OUTPUT_LIMIT=1234"),
        "safe values must be visible: {text}"
    );
    assert!(
        text.contains("MUSE_SECRET_TOKEN=<redacted>"),
        "unknown MUSE_* values must be redacted: {text}"
    );
    assert!(
        !text.contains("super-secret-value"),
        "secret leaked into bundle: {text}"
    );
    assert!(
        text.contains("no tokens, credentials, or workspace files"),
        "redaction note missing: {text}"
    );
}

#[test]
fn debug_tracing_names_methods_without_payloads() {
    let mut c = Client::spawn("happy", &[("MUSE_LOG", "debug")]);
    let sid = c.new_session(1, "");
    c.wait_stderr(
        "trace acp<-client method=initialize",
        Duration::from_secs(10),
    );
    c.wait_stderr(
        "trace acp<-client method=session/new",
        Duration::from_secs(10),
    );
    // The prompt text must never appear in trace output.
    let _pid = c.prompt(&sid, "totally-private-prompt-text");
    c.wait_stderr(
        "trace acp<-client method=session/prompt",
        Duration::from_secs(10),
    );
    c.wait_stderr(
        "trace msp<-host method=turn/completed",
        Duration::from_secs(10),
    );
    let log = std::fs::read_to_string(&c.stderr_log).expect("adapter log");
    assert!(
        !log.contains("totally-private-prompt-text"),
        "tracing leaked payload text: {log}"
    );
    c.finish();
}

#[test]
fn cached_input_tokens_price_at_the_catalog_cached_rate() {
    // Rates: input 3.00, cached 0.30, output 15.00 per 1M.
    // Leg = 200*3 + 800*0.30 + 500*15 = 8340 per 1M => 0.00834.
    let mut c = Client::spawn("usage_cached", &[]);
    let sid = c.new_session(1, "");
    let _pid = c.prompt(&sid, "with cache");
    let update = c.wait_for("\"cost\":{\"amount\":0.00834", Duration::from_secs(15));
    assert!(
        update.contains("\"used\":1500"),
        "occupancy drifted in the priced frame: {update}"
    );
    c.finish();
}

#[test]
fn authentication_rejections_are_actionable_acp_errors() {
    for method in [
        "session/start",
        "session/resume",
        "turn/start",
        "session/list",
    ] {
        for (message, expected) in [
            (
                "Not authenticated; run muse login. secret-sentinel",
                "Muse is not authenticated",
            ),
            (
                "Access token has expired: secret-sentinel",
                "Muse session expired",
            ),
        ] {
            let mut c = Client::spawn(
                "quiet",
                &[
                    ("FAKE_ERROR_METHOD", method),
                    ("FAKE_ERROR_MESSAGE", message),
                ],
            );
            if method != "turn/start" {
                c.initialize(1, "");
            }
            let id = match method {
                "session/start" => {
                    c.req("session/new", &format!("{{\"cwd\":{}}}", temp_cwd_json()))
                }
                "session/resume" => c.req(
                    "session/load",
                    &format!("{{\"sessionId\":\"existing\",\"cwd\":{}}}", temp_cwd_json()),
                ),
                "session/list" => c.req("session/list", "{}"),
                _ => {
                    let sid = c.new_session(1, "");
                    c.prompt(&sid, "hi")
                }
            };
            let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
            assert!(frame.contains("\"code\":-32000"), "{method}: {frame}");
            assert!(frame.contains(expected), "{frame}");
            assert!(
                frame.contains("muse login") && frame.contains("restart"),
                "{frame}"
            );
            assert!(
                frame.contains(fixture_name()) && frame.contains("0.0.0-fixture"),
                "{frame}"
            );
            assert!(!frame.contains("secret-sentinel"), "{frame}");
            c.finish();
        }
    }
}

#[test]
fn expired_authentication_mid_turn_surfaces_in_both_protocols() {
    for version in [1, 2] {
        let mut c = Client::spawn(
            "failed",
            &[
                ("FAKE_TURN_ERROR_KIND", "modelError"),
                (
                    "FAKE_TURN_ERROR_MESSAGE",
                    "Session has expired: secret-sentinel",
                ),
                ("FAKE_TURN_ERROR_RETRYABLE", "true"),
            ],
        );
        let sid = c.new_session(version, "");
        let id = c.prompt(&sid, "hi");
        let frame = if version == 1 {
            c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15))
        } else {
            c.wait_for("Muse session expired", Duration::from_secs(15))
        };
        assert!(
            frame.contains("Muse session expired") && frame.contains("muse login"),
            "{frame}"
        );
        assert!(
            !frame.contains("secret-sentinel") && !frame.contains("retry the same prompt"),
            "{frame}"
        );
        if version == 1 {
            assert!(frame.contains("\"code\":-32000"), "{frame}");
        } else {
            c.wait_for("\"idle\"", Duration::from_secs(15));
        }
        c.finish();
    }
}

#[test]
fn auth_required_turn_kind_surfaces_relogin_guidance_in_both_protocols() {
    for version in [1, 2] {
        let mut c = Client::spawn(
            "failed",
            &[
                ("FAKE_TURN_ERROR_KIND", "authRequired"),
                (
                    "FAKE_TURN_ERROR_MESSAGE",
                    "provider rejected the session token: secret-sentinel",
                ),
                ("FAKE_TURN_ERROR_RETRYABLE", "false"),
            ],
        );
        let sid = c.new_session(version, "");
        let id = c.prompt(&sid, "hi");
        let frame = if version == 1 {
            c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15))
        } else {
            c.wait_for("Muse is not authenticated", Duration::from_secs(15))
        };
        assert!(
            frame.contains("Muse is not authenticated")
                && frame.contains("muse login")
                && frame.contains(fixture_name()),
            "{frame}"
        );
        assert!(
            !frame.contains("secret-sentinel") && !frame.contains("terminal 'failed'"),
            "raw auth detail or generic failure leaked: {frame}"
        );
        if version == 1 {
            assert!(frame.contains("\"code\":-32000"), "{frame}");
        } else {
            c.wait_for("\"idle\"", Duration::from_secs(15));
        }
        c.finish();
    }
}

#[test]
fn external_authentication_failure_mid_turn_keeps_service_context() {
    for version in [1, 2] {
        let mut c = Client::spawn(
            "failed",
            &[
                ("FAKE_TURN_ERROR_KIND", "environmentError"),
                (
                    "FAKE_TURN_ERROR_MESSAGE",
                    "AWS credentials have expired; refresh the workspace AWS profile",
                ),
                ("FAKE_TURN_ERROR_RETRYABLE", "false"),
            ],
        );
        let sid = c.new_session(version, "");
        let id = c.prompt(&sid, "hi");
        let frame = if version == 1 {
            c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15))
        } else {
            c.wait_for("AWS credentials", Duration::from_secs(15))
        };
        assert!(
            frame.contains("AWS credentials have expired")
                && frame.contains("environmentError")
                && frame.contains("workspace AWS profile"),
            "{frame}"
        );
        assert!(
            !frame.contains("Muse session expired") && !frame.contains("muse login"),
            "{frame}"
        );
        if version == 1 {
            assert!(frame.contains("\"code\":-32603"), "{frame}");
        } else {
            c.wait_for("\"idle\"", Duration::from_secs(15));
        }
        c.finish();
    }
}

#[test]
fn authentication_initialize_failure_has_external_login_guidance() {
    let mut c = Client::spawn(
        "quiet",
        &[
            ("FAKE_ERROR_METHOD", "initialize"),
            ("FAKE_ERROR_MESSAGE", "Not logged in: secret-sentinel"),
        ],
    );
    // Auth-required, so a terminal-auth client offers `muse-login` here.
    let frame = assert_host_unavailable(&mut c, "Muse is not authenticated");
    assert!(frame.contains("\"code\":-32000"), "{frame}");
    assert!(!frame.contains("secret-sentinel"), "{frame}");
    let stderr_log = c.stderr_log.clone();
    c.finish();
    let stderr = std::fs::read_to_string(&stderr_log).expect("adapter stderr");
    assert!(
        stderr.contains("Muse is not authenticated") && stderr.contains("muse login"),
        "{stderr}"
    );
    assert!(
        stderr.contains("unreported") && stderr.contains(fixture_name()),
        "{stderr}"
    );
    assert!(!stderr.contains("secret-sentinel"), "{stderr}");
}

#[test]
fn terminal_auth_method_runs_muse_acp_login() {
    for version in [1, 2] {
        let mut c = Client::spawn("quiet", &[]);
        let capabilities = if version == 1 {
            r#","clientCapabilities":{"auth":{"terminal":true}}"#
        } else {
            r#","capabilities":{"auth":{"terminal":{}}}"#
        };
        let id = c.req("initialize", &initialize_params(version, capabilities));
        let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
        let reply: serde_json::Value = serde_json::from_str(&frame).expect("initialize json");
        let methods = reply["result"]["authMethods"]
            .as_array()
            .unwrap_or_else(|| panic!("v{version}: {frame}"));
        assert_eq!(methods.len(), 1, "v{version}: {frame}");
        let method = &methods[0];
        let id_key = if version == 1 { "id" } else { "methodId" };
        assert_eq!(method[id_key], "muse-login", "v{version}: {frame}");
        assert!(method["name"].is_string(), "v{version}: {frame}");
        assert_eq!(method["type"], "terminal", "v{version}: {frame}");
        assert_eq!(
            method["args"],
            serde_json::json!(["login"]),
            "v{version}: {frame}"
        );
        if version == 1 {
            let legacy = &method["_meta"]["terminal-auth"];
            // Compare the files Cargo actually launched: a managed target
            // cache may expose the same executable through another path.
            let command = legacy["command"].as_str().unwrap_or_default();
            let command = std::fs::canonicalize(command)
                .unwrap_or_else(|_| std::path::PathBuf::from(command));
            let expected = std::fs::canonicalize(adapter_bin())
                .unwrap_or_else(|_| std::path::PathBuf::from(adapter_bin()));
            assert_eq!(command, expected, "{frame}");
            assert_eq!(legacy["args"], serde_json::json!(["login"]), "{frame}");
        }

        if version == 1 {
            let id = c.req("authenticate", r#"{"methodId":"muse-login"}"#);
            let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
            assert!(frame.contains("\"result\":{}"), "v{version}: {frame}");
            let id = c.req("authenticate", r#"{"methodId":"login"}"#);
            let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
            assert!(
                frame.contains("\"code\":-32602") && frame.contains("muse-login"),
                "v{version}: {frame}"
            );
            c.finish();
            continue;
        }
        // The terminal method is never an auth/login method.
        let id = c.req("auth/login", r#"{"methodId":"muse-login"}"#);
        let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
        assert!(
            frame.contains("\"code\":-32602") && frame.contains("terminal"),
            "v{version}: {frame}"
        );
        let id = c.req("auth/login", r#"{"methodId":"other"}"#);
        let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
        assert!(frame.contains("\"code\":-32602"), "v{version}: {frame}");
        c.finish();
    }
}

#[test]
fn logout_clears_the_muse_credential_and_gates_new_sessions() {
    for (version, method, capabilities) in [
        (
            1,
            "logout",
            r#","clientCapabilities":{"auth":{"terminal":true}}"#,
        ),
        (
            2,
            "auth/logout",
            r#","capabilities":{"auth":{"terminal":{}}}"#,
        ),
    ] {
        let mut c = Client::spawn("account_logout", &[]);
        let init = c.req("initialize", &initialize_params(version, capabilities));
        let frame = c.wait_for(&format!("\"id\":{init}"), Duration::from_secs(15));
        if version == 1 {
            let reply: serde_json::Value = serde_json::from_str(&frame).expect("init JSON");
            assert_eq!(
                reply["result"]["agentCapabilities"]["auth"]["logout"],
                serde_json::json!({}),
                "v1 advertises logout: {frame}"
            );
        }
        c.notify("initialized", "{}");
        let new = format!("{{\"cwd\":{}}}", temp_cwd_json());
        let id = c.req("session/new", &new);
        let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
        assert!(
            frame.contains("\"result\""),
            "v{version} logged in: {frame}"
        );
        let id = c.req(method, "{}");
        let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
        assert!(frame.contains("\"result\":{}"), "v{version}: {frame}");
        c.wait_input("accountLogout", Duration::from_secs(15));
        let id = c.req("session/new", &new);
        let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
        assert!(
            frame.contains("\"code\":-32000"),
            "v{version} auth is required again after logout: {frame}"
        );
        c.finish();
    }
}

#[test]
fn device_login_is_offered_only_to_clients_that_can_open_a_url() {
    for (version, capabilities, offered) in [
        (2, r#","capabilities":{"elicitation":{"url":{}}}"#, true),
        (2, r#","capabilities":{"elicitation":{"form":{}}}"#, false),
        (
            1,
            r#","clientCapabilities":{"elicitation":{"url":{}}}"#,
            true,
        ),
        (1, r#","clientCapabilities":{}"#, false),
    ] {
        let mut c = Client::spawn("quiet", &[]);
        let id = c.req("initialize", &initialize_params(version, capabilities));
        let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
        assert_eq!(
            frame.contains("muse-device-login"),
            offered,
            "v{version} {capabilities}: {frame}"
        );
        if offered && version == 2 {
            assert!(frame.contains("\"type\":\"agent\""), "{frame}");
        }
        c.finish();
    }
}

#[test]
fn device_login_hands_the_browser_step_to_a_url_elicitation() {
    for (outcome, granted) in [("granted", true), ("expired", false)] {
        let mut c = Client::spawn("quiet", &[("FAKE_LOGIN_OUTCOME", outcome)]);
        c.initialize(2, r#","capabilities":{"elicitation":{"url":{}}}"#);
        let login = c.req("auth/login", r#"{"methodId":"muse-device-login"}"#);
        let elicit = c.wait_for("\"mode\":\"url\"", Duration::from_secs(15));
        let elicit: serde_json::Value = serde_json::from_str(&elicit).expect("elicitation JSON");
        let params = &elicit["params"];
        assert_eq!(
            params["url"], "https://login.example.test/device",
            "{elicit}"
        );
        assert_eq!(
            params["requestId"], login,
            "request-scoped to the login: {elicit}"
        );
        assert!(
            params["message"].as_str().unwrap().contains("ABCD-EFGH"),
            "{elicit}"
        );
        let elicitation_id = params["elicitationId"].as_str().unwrap().to_string();
        // Opening the page is consent only; the login waits for Muse.
        c.raw(&format!(
            r#"{{"jsonrpc":"2.0","id":{},"result":{{"action":"accept"}}}}"#,
            elicit["id"]
        ));
        let done = c.wait_for(&format!("\"id\":{login}"), Duration::from_secs(15));
        let completed = c.wait_for("elicitation/complete", Duration::from_secs(15));
        assert!(completed.contains(&elicitation_id), "{completed}");
        if granted {
            assert!(done.contains("\"result\":{}"), "{done}");
        } else {
            assert!(
                done.contains("\"code\":-32000") && done.contains("expired"),
                "{done}"
            );
        }
        c.finish();
    }
}

#[test]
fn declining_the_login_page_cancels_the_device_login() {
    let mut c = Client::spawn("quiet", &[("FAKE_LOGIN_OUTCOME", "wait")]);
    c.initialize(2, r#","capabilities":{"elicitation":{"url":{}}}"#);
    let login = c.req("auth/login", r#"{"methodId":"muse-device-login"}"#);
    let elicit = c.wait_for("\"mode\":\"url\"", Duration::from_secs(15));
    let elicit: serde_json::Value = serde_json::from_str(&elicit).expect("elicitation JSON");
    c.raw(&format!(
        r#"{{"jsonrpc":"2.0","id":{},"result":{{"action":"decline"}}}}"#,
        elicit["id"]
    ));
    let done = c.wait_for(&format!("\"id\":{login}"), Duration::from_secs(15));
    assert!(
        done.contains("\"code\":-32000") && done.contains("cancelled"),
        "{done}"
    );
    c.wait_input("loginCancel", Duration::from_secs(15));
    c.finish();
}

#[test]
fn logout_fails_closed_when_a_credential_remains() {
    for (scenario, needle) in [
        ("account_env_key", "META_API_KEY"),
        ("account_logged_in", "run `muse-acp logout`"),
    ] {
        let mut c = Client::spawn(scenario, &[]);
        c.initialize(2, r#","capabilities":{"auth":{"terminal":{}}}"#);
        let id = c.req("auth/logout", "{}");
        let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
        let reply: serde_json::Value = serde_json::from_str(&frame).expect("reply JSON");
        assert_eq!(reply["error"]["code"], -32603, "{scenario}: {frame}");
        assert!(frame.contains(needle), "{scenario}: {frame}");
        c.finish();
    }
}

#[test]
fn terminal_auth_is_offered_only_to_clients_that_support_it() {
    // ACP v1 clients without `auth.terminal` keep the legacy description
    // (which is how older clients and the ACP Registry find the login) but
    // never the typed terminal method; v2 has no legacy convention.
    for (version, capabilities) in [
        (1, r#","clientCapabilities":{}"#),
        (1, r#","clientCapabilities":{"auth":{"terminal":false}}"#),
        (1, r#","clientCapabilities":{"auth":{"futureAuth":true}}"#),
        (2, ""),
        (2, r#","capabilities":{"auth":{"terminal":null}}"#),
        (
            2,
            r#","capabilities":{"auth":{"futureAuth":{}},"futureCapability":{}}"#,
        ),
    ] {
        let mut c = Client::spawn("quiet", &[]);
        let id = c.req("initialize", &initialize_params(version, capabilities));
        let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
        let reply: serde_json::Value = serde_json::from_str(&frame).expect("initialize json");
        // The SDK leaves out an empty `authMethods`, which ACP v2 defaults to
        // the empty list.
        let methods = match &reply["result"]["authMethods"] {
            serde_json::Value::Null if version == 2 => Vec::new(),
            methods => methods
                .as_array()
                .cloned()
                .unwrap_or_else(|| panic!("v{version} {capabilities}: {frame}")),
        };
        assert!(
            methods.iter().all(|method| method["type"] != "terminal"),
            "v{version} {capabilities}: {frame}"
        );
        if version == 1 {
            assert_eq!(methods.len(), 1, "{frame}");
            assert_eq!(methods[0]["id"], "muse-login", "{frame}");
            assert_eq!(
                methods[0]["_meta"]["terminal-auth"]["args"],
                serde_json::json!(["login"]),
                "{frame}"
            );
        } else {
            assert!(methods.is_empty(), "{capabilities}: {frame}");
        }
        c.finish();
    }
}

#[test]
fn logged_out_v2_client_without_terminal_auth_is_told_to_run_muse_login() {
    let mut c = Client::spawn("account_logged_out", &[]);
    c.initialize(2, "");
    let id = c.req("session/new", &format!("{{\"cwd\":{}}}", temp_cwd_json()));
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(frame.contains("\"code\":-32000"), "{frame}");
    assert!(
        frame.contains("muse login") && !frame.contains("Log in with Muse"),
        "no button was offered, so none is named: {frame}"
    );
    c.finish();
}

#[test]
fn logged_out_account_fails_session_creation_with_auth_required() {
    // The fixture answers account/read only behind experimentalApi, so this
    // also proves the adapter opts in during the MSP handshake.
    let mut c = Client::spawn("account_logged_out", &[]);
    c.initialize(1, "");
    for (method, params) in [
        ("session/new", format!("{{\"cwd\":{}}}", temp_cwd_json())),
        (
            "session/load",
            format!("{{\"sessionId\":\"existing\",\"cwd\":{}}}", temp_cwd_json()),
        ),
    ] {
        let id = c.req(method, &params);
        let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
        assert!(frame.contains("\"code\":-32000"), "{method}: {frame}");
        assert!(
            frame.contains("Muse is not logged in")
                && frame.contains("Log in with Muse")
                && frame.contains("muse login"),
            "{method}: {frame}"
        );
    }
    c.finish();

    for scenario in ["account_logged_in", "account_keyless"] {
        let mut c = Client::spawn(scenario, &[]);
        let sid = c.new_session(1, "");
        assert!(!sid.is_empty(), "{scenario}");
        c.finish();
    }
}

#[test]
fn queued_approval_is_displayed_after_the_first_decision() {
    let mut c = Client::spawn("approval_queue", &[]);
    let sid = c.new_session(2, "");
    let _pid = c.prompt(&sid, "do it");
    let first = c.wait_for("request_permission", Duration::from_secs(15));
    c.wait_stderr("approval approval-second queued", Duration::from_secs(15));
    let first_id = extract_str(&first, "id").unwrap();
    c.raw(&serde_json::json!({"jsonrpc":"2.0","id":first_id,"result":{"outcome":{"outcome":"selected","optionId":"c-deny"}}}).to_string());
    let deadline = Instant::now() + Duration::from_secs(15);
    let second = loop {
        let forms: Vec<String> = c
            .frames
            .lock()
            .unwrap()
            .iter()
            .filter(|f| f.contains("request_permission"))
            .cloned()
            .collect();
        if forms.len() == 2 {
            break forms[1].clone();
        }
        assert!(
            Instant::now() < deadline,
            "queued permission was never displayed: {forms:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    let second_id = extract_str(&second, "id").unwrap();
    assert_ne!(first_id, second_id);
    c.raw(&serde_json::json!({"jsonrpc":"2.0","id":second_id,"result":{"outcome":{"outcome":"selected","optionId":"c-deny"}}}).to_string());
    c.wait_input("approval-second", Duration::from_secs(15));
    c.finish();
}

#[test]
fn resumed_active_prompt_cannot_be_unqueued() {
    let mut c = Client::spawn("cancel_request", &[("FAKE_RESUME_QUEUED", "1")]);
    let sid = c.new_session(1, "");
    c.prompt(&sid, "first");
    let queued = c.prompt(&sid, "queued then launched offline");
    let resume = c.req(
        "session/resume",
        &serde_json::json!({"sessionId":sid}).to_string(),
    );
    c.wait_for(&format!("\"id\":{resume}"), Duration::from_secs(15));
    c.notify(
        "$/cancel_request",
        &serde_json::json!({"requestId":queued}).to_string(),
    );
    c.wait_stderr("targets launched turn turn-2", Duration::from_secs(15));
    let methods = std::fs::read_to_string(&c.fake_log).unwrap();
    assert!(
        !methods.lines().any(|line| line == "turn/unqueue"),
        "{methods}"
    );
    c.finish();
}

#[test]
fn session_list_stream_updates_titles_filters_rows_and_keeps_unloaded_sessions() {
    // MSP `session/closed` unloads a session from the host; it does not
    // delete it. The log stays on disk and `session/resume` reloads it, so the
    // session must stay listed. The delay separates the fake's "sent" marker
    // from the notification, so the test must wait for the adapter to apply
    // the unload.
    let mut c = Client::spawn("session_list_stream", &[("FAKE_CLOSE_DELAY_MS", "300")]);
    let sid = c.new_session(1, "");
    c.wait_frame_contains("sessionListStream", Duration::from_secs(15));

    let pushed = c.wait_for("Renamed elsewhere", Duration::from_secs(15));
    assert!(pushed.contains("session_info_update"), "{pushed}");
    assert!(
        pushed.contains("\"title\":\"Renamed elsewhere\""),
        "{pushed}"
    );

    let filtered_id = c.req("session/list", "{\"cwd\":\"/tmp/unrelated-ws\"}");
    let filtered = c.wait_for(&format!("\"id\":{filtered_id}"), Duration::from_secs(15));
    assert!(filtered.contains("\"sessions\":[]"), "{filtered}");
    assert!(
        !filtered.contains(&sid),
        "unrelated streamed row leaked: {filtered}"
    );
    // The fake's "sent" marker precedes delivery; wait until the adapter has
    // applied the unload, or the next listing races the notification.
    c.wait_stderr(
        "session unloaded by Muse: session=msp-sess-1 reason=idle",
        Duration::from_secs(15),
    );

    let listed_id = c.req("session/list", "{}");
    let listed = c.wait_for(&format!("\"id\":{listed_id}"), Duration::from_secs(15));
    assert!(
        listed.contains(&format!("\"sessionId\":\"{sid}\"")),
        "an unloaded session must stay listed: {listed}"
    );
    assert!(
        listed.contains("Renamed elsewhere"),
        "the unload must keep the streamed row: {listed}"
    );
    c.finish();
}

#[test]
fn experimental_mcp_oauth_completion_is_logged_and_ignored() {
    // The adapter negotiates `experimentalApi`, so another client's MCP OAuth
    // terminal reaches it (the fixture sends it only to an experimental
    // connection). It has an explicit arm, not the unhandled path, and
    // nothing reaches the editor.
    let mut c = Client::spawn("mcp_oauth_completed", &[]);
    c.new_session(1, "");
    c.wait_stderr(
        "MCP OAuth login completed elsewhere (ignored): server=fixture-mcp outcome=granted",
        Duration::from_secs(15),
    );
    let stderr = std::fs::read_to_string(&c.stderr_log).unwrap();
    assert!(
        !stderr.contains("unhandled MSP notification: mcpServer/oauthLoginCompleted"),
        "{stderr}"
    );
    assert!(
        !stderr.contains("fixture login detail"),
        "the free-text message must not be logged: {stderr}"
    );
    // A request round trip drains anything the notification could have sent.
    let barrier = c.req("session/list", "{}");
    c.wait_for(&format!("\"id\":{barrier}"), Duration::from_secs(15));
    let frames = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    assert!(!frames.contains("fixture-mcp"), "{frames}");
    c.finish();
}

#[test]
fn session_list_stream_notifications_are_ignored_without_a_grant() {
    let mut c = Client::spawn("session_list_stream_denied", &[]);
    let sid = c.new_session(1, "");
    c.wait_frame_contains("sessionListStream", Duration::from_secs(15));
    // Wait for the adapter to see and ignore the ungranted row, not just for
    // the fake to send it, or the listing below proves nothing.
    c.wait_stderr(
        "session/listChanged ignored: sessionListStream was not granted",
        Duration::from_secs(15),
    );

    let list_id = c.req("session/list", "{}");
    let listed = c.wait_for(&format!("\"id\":{list_id}"), Duration::from_secs(15));
    assert!(
        listed.contains(&sid),
        "fallback listing lost the live row: {listed}"
    );
    assert!(
        !listed.contains("Should be ignored"),
        "ungranted stream was consumed: {listed}"
    );
    c.finish();
}

#[test]
fn streamed_rows_preserve_metadata_priority_and_clear_omitted_fields() {
    let mut c = Client::spawn("session_list_stream", &[("FAKE_STREAM_METADATA", "1")]);
    c.new_session(1, "");
    let streamed = c.wait_for_all(
        &[
            "\"title\":\"Streamed name\"",
            "\"branch\":\"live-branch\"",
            "\"attention\":[\"inputPending\"]",
        ],
        Duration::from_secs(15),
    );
    assert!(streamed.contains("session_info_update"), "{streamed}");
    let id = c.req("session/list", "{}");
    let listed = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(
        listed.contains("Streamed name")
            && listed.contains("live-branch")
            && listed.contains("inputPending"),
        "{listed}"
    );
    assert!(
        !listed.contains("Lower priority") && !listed.contains("Initial title"),
        "{listed}"
    );
    let cleared_info = c.wait_for("\"title\":null", Duration::from_secs(15));
    assert!(
        !cleared_info.contains("live-branch") && !cleared_info.contains("inputPending"),
        "omitted streamed metadata must clear the session-info snapshot: {cleared_info}"
    );
    let id = c.req("session/list", "{}");
    let cleared = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(
        !cleared.contains("Streamed name")
            && !cleared.contains("live-branch")
            && !cleared.contains("inputPending")
            && !cleared.contains("Initial title"),
        "{cleared}"
    );
    c.finish();
}

#[test]
fn fork_sends_no_history_replay() {
    // ACP and AIR define no replay on `session/fork`: the client replays a
    // fork with a later load or resume. The fork's history still reaches the
    // adapter (#393), and seeds the fork's fold.
    let mut c = Client::spawn("fork_history_cards", &[]);
    let sid = c.new_session(1, "");
    let cwd = std::path::Path::new(&c.fake_log)
        .parent()
        .expect("fake log parent")
        .join("workspace");
    let id = c.req(
        "session/fork",
        &serde_json::json!({
            "sessionId": sid,
            "cwd": cwd.to_str().expect("UTF-8 cwd"),
        })
        .to_string(),
    );
    let result = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(result.contains("forkedFrom"), "fork failed: {result}");
    // A following request drains every queued notification.
    let barrier = c.req("session/list", "{}");
    c.wait_for(&format!("\"id\":{barrier}"), Duration::from_secs(15));
    let frames = c.frames.lock().unwrap().clone().join("\n");
    for title in [
        "Fork searched the web",
        "Hook pre-push",
        "cargo build",
        "Damaged session log range",
        "Fork future card",
        "fork here",
    ] {
        assert!(
            !frames.contains(title),
            "a fork must not replay its history ({title:?}):\n{frames}"
        );
    }
    c.finish();
}

#[test]
fn loading_a_fork_replays_the_history_it_copied() {
    // The fork sent nothing; a load replays the whole conversation, also what
    // the adapter's fold of the fork already holds.
    let mut c = Client::spawn("fork_history_inline", &[]);
    let sid = c.new_session(1, "");
    let id = c.req(
        "session/fork",
        &serde_json::json!({"sessionId": sid}).to_string(),
    );
    let result = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    let fork: serde_json::Value = serde_json::from_str(&result).unwrap();
    let fork = fork["result"]["sessionId"].as_str().unwrap().to_string();
    let load = c.req(
        "session/load",
        &serde_json::json!({"sessionId": fork}).to_string(),
    );
    c.wait_for(&format!("\"id\":{load}"), Duration::from_secs(15));
    let frames = c.frames.lock().unwrap().clone();
    let replayed = frames
        .iter()
        .filter(|f| f.contains(&fork) && f.contains("agent_message") && f.contains("fork here"))
        .count();
    assert_eq!(replayed, 1, "{frames:#?}");
    drop(frames);
    c.finish();
}

#[test]
fn fork_reads_only_the_forked_view_and_preserves_provenance() {
    // Every history shape the host returns for the fork seeds its fold, so
    // the live events that repeat that history are not sent either.
    for scenario in [
        "fork_history_inline",
        "fork_history_paged",
        "fork_history_snapshot",
    ] {
        for (ver, cut) in [
            (1, serde_json::json!({"version":1,"messageId":"msg-fork"})),
            (
                2,
                serde_json::json!({"version":1,"messageId":"msg-unknown","messageFingerprint":"sha256:e2bab1be910abb02f77bcbfaf13466c19100b8f0db25b9a2b4f9c80164556eab", "messageOccurrence":2}),
            ),
            (2, serde_json::Value::Null),
        ] {
            let mut c = Client::spawn(scenario, &[]);
            let sid = c.new_session(ver, "");
            let mut params = serde_json::json!({"sessionId":sid});
            if !cut.is_null() {
                params["_meta"] = serde_json::json!({"jetbrains":{"air":{"fork":cut}}});
            }
            let id = c.req("session/fork", &params.to_string());
            let result = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
            assert!(
                result.contains("forkedFrom") && result.contains("opaque-cut"),
                "{result}"
            );
            // A following request drains the queued live duplicate as well.
            let barrier = c.req("session/list", "{}");
            c.wait_for(&format!("\"id\":{barrier}"), Duration::from_secs(15));
            let frames = c.frames.lock().unwrap().clone();
            let messages: Vec<_> = frames
                .iter()
                .filter(|f| f.contains("msp-sess-forked") && f.contains("agent_message"))
                .collect();
            assert!(messages.is_empty(), "{scenario} v{ver}: {messages:?}");
            c.finish();
        }
    }
}

#[test]
fn side_chat_reads_require_opt_in_and_open_a_side_session() {
    // Without the client's opt-in the extension is refused before any host
    // call.
    let mut c = Client::spawn("side_chat", &[]);
    let sid = c.new_session(2, "");
    let id = c.req("_session/sideChat", &format!("{{\"sessionId\":\"{sid}\"}}"));
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"code\":-32601") && frame.contains("sideChat capability"),
        "un-negotiated side chats must fail closed: {frame}"
    );
    let calls = std::fs::read_to_string(&c.fake_log).unwrap();
    assert!(
        !calls.lines().any(|line| line == "session/sideChat"),
        "the refused call never reaches the host: {calls}"
    );
    c.finish();
}

#[test]
fn side_chat_returns_provenance_and_attaches_as_an_acp_session() {
    let mut c = Client::spawn("side_chat", &[]);
    let sid = c.new_session(
        2,
        ",\"capabilities\":{\"_meta\":{\"muse\":{\"capabilities\":[\"sideChat\"]}}}",
    );
    c.wait_stderr(
        "client negotiated side-chat creation",
        Duration::from_secs(10),
    );
    let id = c.req("_session/sideChat", &format!("{{\"sessionId\":\"{sid}\"}}"));
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"sessionId\":\"msp-sess-side\"")
            && frame.contains("\"viewCursor\":\"cur-side-1\""),
        "the extension names the new session: {frame}"
    );
    assert!(
        frame.contains("\"sideFrom\":{")
            && frame.contains("\"sessionId\":\"msp-sess-1\"")
            && frame.contains("\"cutCursor\":\"opaque-side-cut\""),
        "the extension carries the provenance: {frame}"
    );
    c.wait_input("\"sessionId\": \"msp-sess-1\"", Duration::from_secs(15));
    // The new side is announced with its parent link, and ordinary session
    // methods attach it.
    let provenance_frames = |c: &Client| -> Vec<String> {
        c.frames
            .lock()
            .unwrap()
            .iter()
            .filter(|f| {
                f.contains("session_info_update")
                    && f.contains("msp-sess-side")
                    && f.contains("\"muse\":{\"sideFrom\"")
            })
            .cloned()
            .collect()
    };
    let start = std::time::Instant::now();
    while provenance_frames(&c).is_empty() {
        assert!(
            start.elapsed() < Duration::from_secs(15),
            "the side was never announced with provenance"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let announced = provenance_frames(&c)[0].clone();
    assert!(
        announced.contains("\"sessionId\":\"msp-sess-side\"")
            && announced.contains("opaque-side-cut"),
        "the side is announced with provenance: {announced}"
    );
    let resume = c.req("session/resume", "{\"sessionId\":\"msp-sess-side\"}");
    let resumed = c.wait_for(&format!("\"id\":{resume}"), Duration::from_secs(15));
    assert!(
        resumed.contains("\"mspSessionId\":\"msp-sess-side\""),
        "the side attaches through session/resume: {resumed}"
    );
    let start = std::time::Instant::now();
    while provenance_frames(&c).len() < 2 {
        assert!(
            start.elapsed() < Duration::from_secs(15),
            "attach never published the parent link"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    c.finish();
}

#[test]
fn fork_history_failure_does_not_register_a_partial_session() {
    let mut c = Client::spawn("fork_history_failure", &[]);
    let sid = c.new_session(1, "");
    let id = c.req(
        "session/fork",
        &serde_json::json!({"sessionId":sid}).to_string(),
    );
    let result = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(result.contains("fork history failed"), "{result}");
    let pid = c.prompt("msp-sess-forked", "should fail");
    let prompt = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(prompt.contains("error"), "{prompt}");
    c.finish();
}

#[test]
fn user_shell_requires_editor_opt_in_task_controls_and_host_grant() {
    for (caps, scenario, allowed) in [
        (serde_json::json!({}), "user_shell", false),
        (
            serde_json::json!({"_meta":{"muse":{"capabilities":["userShell"]}}}),
            "user_shell",
            false,
        ),
        (
            serde_json::json!({"_meta":{"jetbrains":{"air":{"version":1,"capabilities":["asyncTasks"]}}}}),
            "user_shell",
            false,
        ),
        (
            serde_json::json!({"_meta":{"muse":{"capabilities":["userShell"]},"jetbrains":{"air":{"version":1,"capabilities":["asyncTasks"]}}}}),
            "quiet",
            false,
        ),
        (
            serde_json::json!({"_meta":{"muse":{"capabilities":["userShell"]},"jetbrains":{"air":{"version":1,"capabilities":["asyncTasks"]}}}}),
            "user_shell",
            true,
        ),
    ] {
        for ver in [1, 2] {
            let mut c = Client::spawn(scenario, &[]);
            let key = if ver == 1 {
                "clientCapabilities"
            } else {
                "capabilities"
            };
            let sid = c.new_session(ver, &format!(",\"{key}\":{caps}"));
            let command_id = "0198a5d2-7b11-7000-8000-000000000009";
            let request =
                serde_json::json!({"sessionId":sid,"commandId":command_id,"commandText":"sleep 1"});
            let id = c.req("_session/userShell", &request.to_string());
            let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
            assert_eq!(frame.contains("\"result\""), allowed, "{frame}");
            if allowed {
                // ACP v2 shows the output in the shell's terminal.
                let output = if ver == 2 {
                    base64(b"shell stopped")
                } else {
                    "shell stopped".to_string()
                };
                let done = c.wait_for(&output, Duration::from_secs(15));
                assert!(done.contains("\"exitSignal\":15"), "{done}");
                c.wait_for("async_task_state_update", Duration::from_secs(15));
                c.wait_input(command_id, Duration::from_secs(15));
            }
            let path = format!("{}.frames", c.fake_log);
            c.finish();
            let frames = std::fs::read_to_string(path).unwrap();
            let init: serde_json::Value = frames
                .lines()
                .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
                .find(|f| f["method"] == "initialize")
                .unwrap();
            let requested = init["params"]["capabilities"]["requestedCapabilities"]
                .as_array()
                .unwrap();
            assert_eq!(
                requested.contains(&serde_json::json!("userShell")),
                allowed || scenario == "quiet"
            );
            if !allowed {
                assert!(
                    !frames.contains("\"method\":\"session/userShell\""),
                    "{frames}"
                );
            }
        }
    }
}

#[test]
fn reasoning_recommendations_require_negotiation_and_host_default_facts() {
    for (scenario, source, default) in [
        ("quiet", "policy", false),
        ("reasoning_resume", "user", false),
        ("reasoning_resume", "future", false),
        ("reasoning_resume", "policy", true),
        ("reasoning_resume", "default", true),
    ] {
        for negotiated in [false, true] {
            let mut c = Client::spawn(scenario, &[("FAKE_REASONING_SOURCE", source)]);
            let caps = if negotiated {
                ",\"capabilities\":{\"_meta\":{\"jetbrains\":{\"air\":{\"version\":1,\"capabilities\":[\"recommendedValue\"]}}}}"
            } else {
                ""
            };
            let sid = c.new_session(2, caps);
            let id = c.req(
                "session/resume",
                &serde_json::json!({"sessionId":sid}).to_string(),
            );
            let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
            let result: serde_json::Value = serde_json::from_str(&frame).unwrap();
            let option = result["result"]["configOptions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|o| o["configId"] == "reasoning_effort")
                .unwrap();
            assert_eq!(
                option["_meta"]["jetbrains"]["air"]["recommendedValue"].as_str(),
                if !negotiated {
                    None
                } else if default {
                    Some("high")
                } else {
                    // No host recommendation: fall back to the current
                    // model's catalog default.
                    Some("medium")
                },
                "{frame}"
            );
            // A user selection must stay selected even while an earlier host
            // recommendation is displayed next to it.
            let id = c.req(
                "session/set_config_option",
                &serde_json::json!({"sessionId":sid,"configId":"reasoning_effort","value":"low"})
                    .to_string(),
            );
            let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
            let result: serde_json::Value = serde_json::from_str(&frame).unwrap();
            let option = result["result"]["configOptions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|o| o["configId"] == "reasoning_effort")
                .unwrap();
            assert_eq!(option["currentValue"], "low", "{frame}");
            assert_eq!(
                option["_meta"]["jetbrains"]["air"]["recommendedValue"].as_str(),
                if !negotiated {
                    None
                } else if default {
                    Some("high")
                } else {
                    Some("medium")
                },
                "{frame}"
            );
            c.finish();
        }
    }
}

#[test]
fn shutdown_deadline_settles_a_command_blocking_the_main_loop() {
    let mut c = Client::spawn(
        "shutdown_pending_command",
        &[("MUSE_SHUTDOWN_TIMEOUT_MS", "1500")],
    );
    c.new_session(1, "");
    let id = c.req("session/list", "{}");
    c.wait_log("command-stalled", Duration::from_secs(5));
    drop(c.stdin);
    let status = c
        .child
        .wait_timeout(Duration::from_secs(5))
        .unwrap()
        .expect("shutdown bounded");
    assert!(!status.success(), "deadline expiry is an explicit failure");
    let frames = c.frames.lock().unwrap().clone();
    assert!(
        frames
            .iter()
            .any(|frame| frame.contains(&format!("\"id\":{id}"))
                && frame.contains("shutdown deadline expired")),
        "{frames:?}"
    );
    assert!(
        std::fs::read_to_string(&c.stderr_log)
            .unwrap()
            .contains("shutdown deadline expired")
    );
}

#[test]
fn shutdown_deadline_bounds_unread_editor_stdout() {
    let mut cmd = Command::new(adapter_bin());
    cmd.env("XDG_STATE_HOME", fresh_state_dir());
    cmd.env("MUSE_CLI", fixture())
        .env("FAKE_SCENARIO", "quiet")
        .env("MUSE_SHUTDOWN_TIMEOUT_MS", "1500")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = cmd.spawn().unwrap();
    let mut input = child.stdin.take().unwrap();
    initialize_with_unread_stdout(&mut input);
    drop(input);
    let status = child
        .wait_timeout(Duration::from_secs(5))
        .unwrap()
        .expect("unread stdout cannot strand shutdown");
    assert!(!status.success());
}

fn initialize_with_unread_stdout(input: &mut std::process::ChildStdin) {
    // These responses fill the unread pipe on every supported OS; 99 replies
    // fit entirely in macOS and Windows pipes and never test forced shutdown.
    // The independent stdin reader can still receive EOF and arm the deadline.
    for id in 1..=16_384 {
        writeln!(input, "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"initialize\",\"params\":{{\"protocolVersion\":1}}}}").unwrap();
    }
}

#[test]
fn shutdown_kills_a_host_that_ignores_stdin_eof() {
    let mut c = Client::spawn("shutdown_stubborn", &[]);
    c.new_session(1, "");
    let started = Instant::now();
    c.finish();
    assert!(started.elapsed() < Duration::from_secs(9));
}

#[test]
fn malformed_host_frames_do_not_kill_a_healthy_connection() {
    let mut c = Client::spawn("malformed_msp", &[]);
    let sid = c.new_session(1, "");
    c.wait_stderr("serve parse error", Duration::from_secs(5));
    let id = c.prompt(&sid, "still healthy");
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(frame.contains("\"stopReason\":\"end_turn\""), "{frame}");
    c.finish();
}

#[test]
fn user_shell_restart_restores_terminal_without_relaunching_the_command() {
    let marker = std::env::temp_dir().join(format!(
        "muse-acp-shell-restart-{}-{}.marker",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let mut c = Client::spawn(
        "user_shell_restart",
        &[("FAKE_RESTART_MARKER", marker.to_str().unwrap())],
    );
    let sid = c.new_session(2, ",\"capabilities\":{\"_meta\":{\"muse\":{\"capabilities\":[\"userShell\"]},\"jetbrains\":{\"air\":{\"version\":1,\"capabilities\":[\"asyncTasks\"]}}}}");
    let id = c.req("_session/userShell", &serde_json::json!({"sessionId":sid,"commandId":"0198a5d2-7b11-7000-8000-000000000009","commandText":"sleep 1"}).to_string());
    c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    c.wait_stderr("host-restarted attempt=1", Duration::from_secs(15));
    let terminal = c.wait_for(
        &base64(b"recovered shell terminal"),
        Duration::from_secs(15),
    );
    assert!(
        terminal.contains("\"exitStatus\":{\"exitCode\":7}"),
        "{terminal}"
    );
    let done = c.wait_for("async_task_state_update", Duration::from_secs(15));
    assert!(done.contains("\"state\":\"completed\""), "{done}");
    let path = c.fake_log.clone();
    let frames = c.frames.clone();
    c.finish();
    assert_eq!(
        std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .filter(|l| *l == "session/userShell")
            .count(),
        1
    );
    let frames = frames.lock().unwrap();
    assert_eq!(
        frames
            .iter()
            .filter(|f| f.contains("async_task_spawned"))
            .count(),
        1
    );
    assert_eq!(
        frames
            .iter()
            .filter(|f| f.contains("async_task_state_update"))
            .count(),
        1
    );
    let _ = std::fs::remove_file(marker);
}

#[test]
fn disconnect_retires_shell_tasks_without_fabricating_an_exit_code() {
    let mut c = Client::spawn("async_resume", &[]);
    c.initialize(2, ",\"capabilities\":{\"_meta\":{\"jetbrains\":{\"air\":{\"version\":1,\"capabilities\":[\"asyncTasks\"]}}}}");
    let id = c.req("session/resume", "{\"sessionId\":\"existing-session\"}");
    c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    let frames = c.frames.clone();
    c.finish();
    let frames = frames.lock().unwrap();
    let shell = frames
        .iter()
        .find(|f| f.contains("shell-shell-resumed") && f.contains("terminalUnknown"))
        .expect("running shell retired");
    assert!(
        !shell.contains("exitCode") && !shell.contains("exitSignal"),
        "{shell}"
    );
}

#[test]
fn invalid_utf8_editor_frame_is_rejected_without_disconnect() {
    let mut c = Client::spawn("happy", &[]);
    let sid = c.new_session(1, "");
    c.stdin
        .write_all(b"{\"method\":\"session/prompt\",\"params\":\"\xff\"}\n")
        .unwrap();
    c.stdin.flush().unwrap();
    let error = c.wait_for("-32700", Duration::from_secs(5));
    // The SDK stopped echoing the rejected line in 5.7.0, since it can hold
    // private input, so the error frame carries only the code.
    assert!(!error.contains("invalid UTF-8"), "{error}");
    let id = c.prompt(&sid, "healthy next frame");
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(frame.contains("\"stopReason\":\"end_turn\""), "{frame}");
    c.finish();
}

fn set_session_mode(c: &mut Client, sid: &str, value: &str) -> String {
    let id = c.req(
        "session/set_config_option",
        &serde_json::json!({"sessionId": sid, "configId": "mode", "value": value}).to_string(),
    );
    c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15))
}

fn fake_methods(c: &Client) -> Vec<String> {
    std::fs::read_to_string(&c.fake_log)
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

/// Kill leftover flood children before failing, so a wedged child cannot
/// outlive the test that caught it.
fn kill_flood_children(hosts: &mut [Child]) {
    for host in hosts.iter_mut() {
        let _ = host.kill();
    }
}

/// The adapter's main and read-only hosts append to one fake log, so a line
/// one host writes must never overwrite the other's. Windows' C runtime
/// emulates append mode with a seek and then a write, which two processes
/// can interleave.
///
/// One mass start is not enough to catch that reliably: after t=0 the writers
/// drift apart and may never overlap inside the tiny seek-then-write window
/// again. The writers therefore re-synchronize every SYNC_EVERY lines, so
/// each round restarts all of them together. Every wait around the children
/// is bounded by one global deadline, so a wedged child fails the test
/// instead of sitting until the job cap.
#[test]
fn concurrent_fake_hosts_keep_every_log_line() {
    const HOSTS: usize = 8;
    const LINES: usize = 2000;
    const SYNC_EVERY: usize = 50;
    const ROUNDS: usize = LINES / SYNC_EVERY - 1;
    const _: () = assert!(
        LINES.is_multiple_of(SYNC_EVERY),
        "SYNC_EVERY must divide LINES so ROUNDS matches the fixture syncs"
    );
    // The flood itself takes seconds; a wedged child must still fail fast
    // relative to the job cap.
    const CHILD_TIMEOUT: Duration = Duration::from_secs(120);
    let deadline = Instant::now() + CHILD_TIMEOUT;
    let remaining = || deadline.saturating_duration_since(Instant::now());
    let dir = std::env::temp_dir().join(format!("acp-fake-flood-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("tmpdir");
    let log = dir.join("fake.log");
    let _ = std::fs::remove_file(&log);
    // Reader threads own each child's stdout and forward every line; the
    // main thread keeps the Child handles for bounded waits and kills.
    let (lines_tx, lines_rx) = mpsc::channel::<(usize, Option<String>)>();
    let mut hosts: Vec<Child> = Vec::with_capacity(HOSTS);
    let mut stdins: Vec<ChildStdin> = Vec::with_capacity(HOSTS);
    for n in 0..HOSTS {
        let mut host = Command::new(fixture())
            .env("FAKE_LOG", &log)
            .env("FAKE_LOG_FLOOD", LINES.to_string())
            .env("FAKE_FLOOD_TAG", format!("host{n}"))
            .env("FAKE_FLOOD_SYNC_EVERY", SYNC_EVERY.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn fake host");
        let stdout: ChildStdout = host.stdout.take().expect("fake host stdout");
        stdins.push(host.stdin.take().expect("fake host stdin"));
        let tx = lines_tx.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                if tx.send((n, line.ok())).is_err() {
                    break;
                }
            }
            let _ = tx.send((n, None));
        });
        hosts.push(host);
    }
    drop(lines_tx);
    // Collect one marker line from every writer, in whatever order they
    // arrive; a child that exits first reports itself instead of hanging us.
    // Returns a failure message instead of panicking so the caller can kill
    // the remaining children first.
    let barrier = |want: &'static str| -> Option<String> {
        for _ in 0..HOSTS {
            match lines_rx.recv_timeout(remaining()) {
                Ok((_, Some(line))) if line.trim() == want => {}
                Ok((n, other)) => {
                    return Some(format!("fake host {n} said {other:?} waiting for {want}"));
                }
                Err(_) => {
                    return Some(format!(
                        "flood writers never said {want} within the child timeout"
                    ));
                }
            }
        }
        None
    };
    let mut fail = |message: String| -> ! {
        kill_flood_children(&mut hosts);
        panic!("{message}");
    };
    // Start every flood at once, after each process is up.
    if let Some(message) = barrier("ready") {
        fail(message);
    }
    let mut release = |line: &[u8]| {
        for stdin in stdins.iter_mut() {
            if stdin.write_all(line).is_err() || stdin.flush().is_err() {
                return Some("fake host stdin closed while releasing the flood".to_string());
            }
        }
        None
    };
    if let Some(message) = release(b"go\n") {
        fail(message);
    }
    // Restart all writers together at every sync point.
    for _ in 0..ROUNDS {
        if let Some(message) = barrier("sync") {
            fail(message);
        }
        if let Some(message) = release(b"go\n") {
            fail(message);
        }
    }
    for (n, host) in hosts.iter_mut().enumerate() {
        match host.wait_timeout(remaining()) {
            Ok(Some(status)) => assert!(status.success(), "fake host {n} exit: {status}"),
            _ => {
                kill_flood_children(&mut hosts);
                panic!("fake host {n} did not exit within the child timeout");
            }
        }
    }
    let text = std::fs::read_to_string(&log).expect("fake log");
    let mut seen: Vec<&str> = text.lines().collect();
    seen.sort_unstable();
    let lost: Vec<String> = (0..HOSTS)
        .flat_map(|n| (0..LINES).map(move |i| format!("host{n}-{i}")))
        .filter(|line| seen.binary_search(&line.as_str()).is_err())
        .collect();
    assert!(
        lost.is_empty() && seen.len() == HOSTS * LINES,
        "{} of {} appended lines were lost ({} lines in the log), first: {:?}",
        lost.len(),
        HOSTS * LINES,
        seen.len(),
        lost.first()
    );
}

#[test]
fn read_only_mode_moves_the_session_to_a_read_only_host_and_back() {
    let mut c = Client::spawn("happy", &[]);
    let sid = c.new_session(1, "");
    let frame = set_session_mode(&mut c, &sid, "readOnly");
    assert!(
        frame.contains("\"id\":\"mode\",\"name\":\"Mode\"")
            && frame.contains("\"currentValue\":\"readOnly\""),
        "{frame}"
    );
    c.wait_for("\"currentModeId\":\"readOnly\"", Duration::from_secs(15));
    // The session left the main host and resumed on the read-only one.
    c.wait_log("ro:session/resume", Duration::from_secs(15));
    c.wait_stderr("moved to the read-only Muse host", Duration::from_secs(15));
    let pid = c.prompt(&sid, "look around");
    c.wait_log("ro:turn/start", Duration::from_secs(15));
    c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(
        !fake_methods(&c).iter().any(|m| m == "turn/start"),
        "a read-only turn must not reach the main host"
    );

    let frame = set_session_mode(&mut c, &sid, "default");
    assert!(frame.contains("\"currentValue\":\"default\""), "{frame}");
    c.wait_stderr("moved to the main Muse host", Duration::from_secs(15));
    let pid = c.prompt(&sid, "now change things");
    c.wait_log("turn/start", Duration::from_secs(15));
    c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    c.finish();
}

#[test]
fn the_read_only_host_trusts_the_workspace_too() {
    // Read-only and plan sessions keep the editor's file tools and MCP
    // servers, which Muse 1.4.15 withholds from an untrusted workspace.
    let (source, _original) = auto_review_config();
    let mut c = Client::spawn(
        "happy",
        &[
            ("XDG_CONFIG_HOME", source.to_str().unwrap()),
            ("FAKE_CHECK_HOST_CONFIG", "1"),
        ],
    );
    let sid = c.new_session(1, "");
    set_session_mode(&mut c, &sid, "readOnly");
    c.wait_log("ro:session/resume", Duration::from_secs(15));
    let log = std::fs::read_to_string(format!("{}.config", c.fake_log)).unwrap();
    let launches: Vec<Vec<String>> = log
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let launch: serde_json::Value = serde_json::from_str(line).unwrap();
            launch["args"]
                .as_array()
                .unwrap()
                .iter()
                .map(|arg| arg.as_str().unwrap().to_string())
                .collect()
        })
        .collect();
    // The main host also restarts to release the session; each launch trusts.
    assert!(
        launches.contains(&vec![
            "serve".to_string(),
            "--trust-workspace".to_string(),
            "--disable-write".to_string(),
            "--disable-shell".to_string(),
        ]),
        "the read-only host launched trusted: {log}"
    );
    for args in &launches {
        assert!(
            args == &["serve", "--trust-workspace"]
                || args
                    == &[
                        "serve",
                        "--trust-workspace",
                        "--disable-write",
                        "--disable-shell"
                    ],
            "every session host trusts the workspace: {log}"
        );
    }
    c.finish();
    std::fs::remove_dir_all(source).unwrap();
}

#[test]
fn bare_plan_switches_to_plan_without_a_turn() {
    let mut c = Client::spawn("happy", &[]);
    let sid = c.new_session(2, "");
    let pid = c.prompt(&sid, "/plan");
    let frame = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(!frame.contains("\"error\""), "{frame}");
    c.wait_for("Plan mode is on", Duration::from_secs(15));
    let moved = c.wait_for_all(
        &[
            "\"sessionUpdate\":\"config_option_update\"",
            "\"currentValue\":\"plan\"",
        ],
        Duration::from_secs(15),
    );
    assert!(
        moved.contains("\"configId\":\"reasoning_effort\""),
        "the mode move must resend the full selector list: {moved}"
    );
    assert!(
        !fake_methods(&c).iter().any(|m| m.ends_with("turn/start")),
        "a bare /plan starts no turn"
    );
    // The next prompt runs on the read-only host, told to plan.
    let pid = c.prompt(&sid, "what should change");
    c.wait_log("ro:turn/start", Duration::from_secs(15));
    c.wait_input("Plan mode: investigate", Duration::from_secs(15));
    c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    // The instruction follows the user's text, and the transcript keeps
    // only what the user wrote.
    let inputs = std::fs::read_to_string(format!("{}.input", c.fake_log)).unwrap();
    let turn: serde_json::Value = inputs
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find(|params| params.to_string().contains("Plan mode: investigate"))
        .unwrap();
    assert_eq!(turn["displayText"], "what should change", "{turn}");
    assert_eq!(turn["input"][0]["text"], "what should change", "{turn}");
    assert!(
        turn["input"][1]["text"]
            .as_str()
            .is_some_and(|text| text.starts_with("Plan mode: investigate")),
        "{turn}"
    );
    c.finish();
}

#[test]
fn a_mode_change_waits_for_the_running_turn() {
    let mut c = Client::spawn("approval_hang", &[]);
    let sid = c.new_session(1, "");
    c.prompt(&sid, "run it");
    c.wait_for("request_permission", Duration::from_secs(15));
    let frame = set_session_mode(&mut c, &sid, "readOnly");
    assert!(
        frame.contains("\"error\"") && frame.contains("wait for the current turn"),
        "{frame}"
    );
    assert!(
        !fake_methods(&c).iter().any(|m| m.starts_with("ro:")),
        "no read-only host while the turn runs"
    );
    c.finish();
}

#[test]
fn approval_ids_sent_to_mode_still_set_the_approval_mode() {
    let mut c = Client::spawn("happy", &[]);
    let sid = c.new_session(1, "");
    let frame = set_session_mode(&mut c, &sid, "allowAll");
    let options: serde_json::Value = serde_json::from_str(&frame).unwrap();
    let options = options["result"]["configOptions"]
        .as_array()
        .unwrap()
        .clone();
    let value = |id: &str| {
        options
            .iter()
            .find(|o| o["id"] == id)
            .map(|o| o["currentValue"].clone())
    };
    assert_eq!(value("mode"), Some("default".into()), "{frame}");
    assert_eq!(value("approval_mode"), Some("allowAll".into()), "{frame}");
    c.wait_log("session/setApprovalMode", Duration::from_secs(15));
    c.finish();
}

#[test]
fn plan_mode_is_remembered_when_the_session_is_loaded_again() {
    let state = fresh_state_dir();
    let state = state.to_str().unwrap();
    let mut c = Client::spawn("happy", &[("XDG_STATE_HOME", state)]);
    let sid = c.new_session(1, "");
    let pid = c.prompt(&sid, "/plan");
    c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    c.finish();

    let mut c = Client::spawn("happy", &[("XDG_STATE_HOME", state)]);
    c.initialize(1, "");
    let id = c.req(
        "session/load",
        &serde_json::json!({"sessionId": sid, "mcpServers": []}).to_string(),
    );
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"currentModeId\":\"plan\""),
        "the reloaded session is still in plan mode: {frame}"
    );
    c.wait_log("ro:session/resume", Duration::from_secs(15));
    c.finish();
}

#[test]
fn last_reasoning_effort_is_applied_to_new_sessions() {
    let state = fresh_state_dir();
    let state = state.to_str().unwrap();
    let mut c = Client::spawn("happy", &[("XDG_STATE_HOME", state)]);
    let sid = c.new_session(2, "");
    let set = c.req(
        "session/set_config_option",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"configId\":\"reasoning_effort\",\"value\":\"high\"}}"
        ),
    );
    let done = c.wait_for(&format!("\"id\":{set}"), Duration::from_secs(15));
    assert!(
        done.contains("\"currentValue\":\"high\""),
        "the chosen effort sticks: {done}"
    );
    c.finish();
    let store = std::path::Path::new(state).join("muse-acp/reasoning-efforts.json");
    let body = std::fs::read_to_string(&store).expect("remembered effort store");
    assert!(
        body.contains("fake-model") && body.contains("high"),
        "the last effort is remembered per model: {body}"
    );

    let mut c = Client::spawn("happy", &[("XDG_STATE_HOME", state)]);
    c.initialize(2, "");
    let dir = std::path::Path::new(&c.fake_log)
        .parent()
        .expect("fake log parent")
        .join("workspace");
    std::fs::create_dir_all(&dir).expect("tmpdir");
    let cwd = dir.to_str().unwrap().replace('\\', "\\\\");
    let id = c.req("session/new", &format!("{{\"cwd\":\"{cwd}\"}}"));
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"configId\":\"reasoning_effort\"")
            && frame.contains("\"currentValue\":\"high\""),
        "a new session starts at the last effort: {frame}"
    );
    c.wait_log("session/setReasoningEffort", Duration::from_secs(15));
    let frames = host_requests(&c, "session/setReasoningEffort");
    assert!(
        frames
            .iter()
            .any(|params| params["reasoningEffort"] == "high"),
        "the remembered tier reaches the host: {frames:?}"
    );
    c.finish();
}

#[test]
fn picking_the_muse_default_forgets_the_remembered_effort() {
    let state = fresh_state_dir();
    let state = state.to_str().unwrap();
    // Legacy host: no standing default, so `default` clears the per-turn tier.
    let mut c = Client::spawn("reasoning_legacy", &[("XDG_STATE_HOME", state)]);
    let sid = c.new_session(2, "");
    let set = c.req(
        "session/set_config_option",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"configId\":\"reasoning_effort\",\"value\":\"high\"}}"
        ),
    );
    let done = c.wait_for(&format!("\"id\":{set}"), Duration::from_secs(15));
    assert!(
        done.contains("\"currentValue\":\"high\""),
        "the chosen effort sticks: {done}"
    );
    let reset = c.req(
        "session/set_config_option",
        &format!(
            "{{\"sessionId\":\"{sid}\",\"configId\":\"reasoning_effort\",\"value\":\"default\"}}"
        ),
    );
    let back = c.wait_for(&format!("\"id\":{reset}"), Duration::from_secs(15));
    assert!(
        back.contains("\"currentValue\":\"default\""),
        "back to the Muse default: {back}"
    );
    c.finish();
    let store = std::path::Path::new(state).join("muse-acp/reasoning-efforts.json");
    if let Ok(body) = std::fs::read_to_string(&store) {
        assert!(
            !body.contains("high"),
            "the forgotten tier is gone from the store: {body}"
        );
    }

    let mut c = Client::spawn("reasoning_legacy", &[("XDG_STATE_HOME", state)]);
    c.initialize(2, "");
    let dir = std::path::Path::new(&c.fake_log)
        .parent()
        .expect("fake log parent")
        .join("workspace");
    std::fs::create_dir_all(&dir).expect("tmpdir");
    let cwd = dir.to_str().unwrap().replace('\\', "\\\\");
    let id = c.req("session/new", &format!("{{\"cwd\":\"{cwd}\"}}"));
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(
        frame.contains("\"configId\":\"reasoning_effort\"")
            && frame.contains("\"currentValue\":\"default\""),
        "a new session starts at the Muse default again: {frame}"
    );
    let frames = host_requests(&c, "session/setReasoningEffort");
    assert!(
        frames.is_empty(),
        "nothing remembered, nothing applied: {frames:?}"
    );
    c.finish();
}

// ---- Editor file tools (ACP v1 fs/* through the adapter's MCP server) ----

const FS_CAPS: &str = r#","clientCapabilities":{"fs":{"readTextFile":true,"writeTextFile":true}}"#;

/// A fresh path for the fake host's FAKE_BRIDGE_LOG.
fn bridge_log_path(label: &str) -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    std::env::temp_dir()
        .join(format!(
            "acp-bridge-{}-{label}-{}.log",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ))
        .to_str()
        .unwrap()
        .to_string()
}

fn bridge_log(path: &str) -> Vec<serde_json::Value> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).expect("bridge log line"))
        .collect()
}

/// The `editor` entry of each session/start or session/resume config.
fn bridge_configs(path: &str) -> Vec<Option<serde_json::Value>> {
    bridge_log(path)
        .into_iter()
        .filter(|entry| entry.get("config").is_some())
        .map(|entry| entry["servers"].get("editor").cloned())
        .collect()
}

fn session_workspace(c: &Client) -> std::path::PathBuf {
    std::path::Path::new(&c.fake_log)
        .parent()
        .unwrap()
        .join("workspace")
}

impl Client {
    /// The `n`th (0-based) adapter request for `method`, waiting for it.
    fn wait_request(&self, method: &str, n: usize, timeout: Duration) -> serde_json::Value {
        let needle = format!("\"method\":\"{method}\"");
        let start = Instant::now();
        loop {
            {
                let frames = self.frames.lock().unwrap_or_else(|p| p.into_inner());
                if let Some(frame) = frames.iter().filter(|f| f.contains(&needle)).nth(n) {
                    return serde_json::from_str(frame).expect("request frame");
                }
            }
            if start.elapsed() > timeout {
                panic!(
                    "no request #{n} for {method}; got:\n{}",
                    self.frames
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .join("\n")
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Answer an adapter request with `result` (JSON text).
    fn answer(&mut self, request: &serde_json::Value, result: &str) {
        self.raw(&format!(
            r#"{{"jsonrpc":"2.0","id":{},"result":{result}}}"#,
            request["id"]
        ));
    }
}

#[test]
fn editor_bridge_reads_the_editor_text_through_fs_read_text_file() {
    let log = bridge_log_path("read");
    let calls = r#"[{"name":"read_text_file","arguments":{"path":"src/a.rs","line":3,"limit":2}}]"#;
    let mut c = Client::spawn(
        "editor_bridge",
        &[("FAKE_BRIDGE_CALLS", calls), ("FAKE_BRIDGE_LOG", &log)],
    );
    let sid = c.new_session(1, FS_CAPS);
    let ws = session_workspace(&c);
    std::fs::create_dir_all(ws.join("src")).unwrap();
    std::fs::write(ws.join("src").join("a.rs"), "saved on disk\n").unwrap();
    let pid = c.prompt(&sid, "read it");
    let read = c.wait_request("fs/read_text_file", 0, Duration::from_secs(15));
    let params = &read["params"];
    assert_eq!(params["sessionId"], sid.as_str(), "{read}");
    let expected = ws.join("src").join("a.rs");
    assert_eq!(params["path"], expected.to_str().unwrap(), "{read}");
    assert_eq!(
        (params["line"].as_u64(), params["limit"].as_u64()),
        (Some(3), Some(2))
    );
    c.answer(&read, r#"{"content":"unsaved buffer text"}"#);
    let done = c.wait_for_all(
        &[
            "\"tool_call_update\"",
            "\"status\":\"completed\"",
            "mcp__editor__read_text_file",
        ],
        Duration::from_secs(15),
    );
    assert!(
        done.contains("unsaved buffer text"),
        "the model gets the editor's text: {done}"
    );
    assert!(
        done.contains("\"locations\":[{\"path\":"),
        "follow-along location: {done}"
    );
    let result = c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    assert!(result.contains("\"stopReason\":\"end_turn\""), "{result}");
    let entries = bridge_log(&log);
    let initialize = entries
        .iter()
        .find(|e| e["method"] == "initialize")
        .unwrap();
    assert_eq!(
        initialize["body"]["result"]["protocolVersion"],
        "2025-06-18"
    );
    let listed = entries
        .iter()
        .find(|e| e["method"] == "tools/list")
        .unwrap();
    let names: Vec<&str> = listed["body"]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["read_text_file", "write_text_file", "edit_text_file"]
    );
    c.finish();
}

#[test]
fn editor_bridge_writes_and_edits_through_the_client_with_diff_cards() {
    let log = bridge_log_path("write");
    // The edit carries no `_meta.callId`, as Muse before 1.4.11 sends it, so
    // its diff is matched to the card by tool and path.
    let calls = r#"[{"name":"write_text_file","arguments":{"path":"new.txt","content":"fresh\n"}},{"name":"edit_text_file","arguments":{"path":"src/a.rs","old_string":"old","new_string":"new"},"noCallId":true}]"#;
    let mut c = Client::spawn(
        "editor_bridge",
        &[("FAKE_BRIDGE_CALLS", calls), ("FAKE_BRIDGE_LOG", &log)],
    );
    let sid = c.new_session(1, FS_CAPS);
    let ws = session_workspace(&c);
    std::fs::create_dir_all(ws.join("src")).unwrap();
    c.prompt(&sid, "write and edit");
    // The write first reads the editor's current text for the diff.
    let before = c.wait_request("fs/read_text_file", 0, Duration::from_secs(15));
    c.raw(&format!(
        r#"{{"jsonrpc":"2.0","id":{},"error":{{"code":-32002,"message":"Resource not found"}}}}"#,
        before["id"]
    ));
    let write = c.wait_request("fs/write_text_file", 0, Duration::from_secs(15));
    assert_eq!(
        write["params"]["path"],
        ws.join("new.txt").to_str().unwrap()
    );
    assert_eq!(write["params"]["content"], "fresh\n");
    c.answer(&write, "null");
    let created = c.wait_for_all(
        &[
            "\"tool_call_update\"",
            "\"toolCallId\":\"call-e0\"",
            "\"status\":\"completed\"",
        ],
        Duration::from_secs(15),
    );
    assert!(
        created.contains(r#""type":"diff""#)
            && !created.contains(r#""oldText""#)
            && created.contains(r#""newText":"fresh\n""#),
        "a new file's diff: {created}"
    );
    let read = c.wait_request("fs/read_text_file", 1, Duration::from_secs(15));
    assert_eq!(
        read["params"]["path"],
        ws.join("src").join("a.rs").to_str().unwrap()
    );
    c.answer(&read, r#"{"content":"the old line\n"}"#);
    let edit = c.wait_request("fs/write_text_file", 1, Duration::from_secs(15));
    assert_eq!(edit["params"]["content"], "the new line\n");
    c.answer(&edit, "{}");
    let edited = c.wait_for_all(
        &[
            "\"tool_call_update\"",
            "\"toolCallId\":\"call-e1\"",
            "\"status\":\"completed\"",
        ],
        Duration::from_secs(15),
    );
    assert!(
        edited.contains(r#""oldText":"the old line\n""#)
            && edited.contains(r#""newText":"the new line\n""#),
        "the edit's diff, matched without a call id: {edited}"
    );
    c.finish();
}

#[test]
fn editor_bridge_refuses_paths_outside_the_session_roots() {
    let log = bridge_log_path("outside");
    let calls = r#"[{"name":"read_text_file","arguments":{"path":"../outside.txt"}}]"#;
    let mut c = Client::spawn(
        "editor_bridge",
        &[("FAKE_BRIDGE_CALLS", calls), ("FAKE_BRIDGE_LOG", &log)],
    );
    let sid = c.new_session(1, FS_CAPS);
    let pid = c.prompt(&sid, "escape");
    let failed = c.wait_for_all(
        &["\"tool_call_update\"", "\"status\":\"failed\""],
        Duration::from_secs(15),
    );
    assert!(
        failed.contains("outside the session's workspace roots"),
        "{failed}"
    );
    c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    let frames = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    assert!(
        !frames.contains("fs/read_text_file"),
        "nothing reached the editor: {frames}"
    );
    drop(frames);
    c.finish();
}

#[test]
fn editor_bridge_is_offered_only_to_acp_v1_clients_that_advertise_fs() {
    for (ver, extra, env) in [
        (1u64, "", None),
        (
            1,
            r#","clientCapabilities":{"fs":{"readTextFile":false}}"#,
            None,
        ),
        (1, FS_CAPS, Some(("MUSE_EDITOR_TOOLS", "0"))),
        (
            2,
            r#","capabilities":{"fs":{"readTextFile":true,"writeTextFile":true}}"#,
            None,
        ),
    ] {
        let log = bridge_log_path("offer");
        let mut vars = vec![("FAKE_BRIDGE_LOG", log.as_str())];
        vars.extend(env);
        let mut c = Client::spawn("editor_bridge", &vars);
        c.new_session(ver, extra);
        let configs = bridge_configs(&log);
        assert_eq!(configs.len(), 1, "v{ver} {extra}: {configs:?}");
        assert!(configs[0].is_none(), "v{ver} {extra} {env:?}: {configs:?}");
        c.finish();
    }
    // Only reads: no write or edit tool.
    let log = bridge_log_path("read-only-fs");
    let mut c = Client::spawn("editor_bridge", &[("FAKE_BRIDGE_LOG", &log)]);
    let sid = c.new_session(1, r#","clientCapabilities":{"fs":{"readTextFile":true}}"#);
    let pid = c.prompt(&sid, "list");
    c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    let entries = bridge_log(&log);
    let listed = entries
        .iter()
        .find(|e| e["method"] == "tools/list")
        .unwrap();
    let tools = listed["body"]["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 1, "{listed}");
    assert_eq!(tools[0]["name"], "read_text_file");
    c.finish();
}

#[test]
fn editor_bridge_http_needs_the_session_token_and_refuses_browsers() {
    let log = bridge_log_path("probe");
    let mut c = Client::spawn(
        "editor_bridge",
        &[("FAKE_BRIDGE_LOG", &log), ("FAKE_BRIDGE_PROBE", "1")],
    );
    let sid = c.new_session(1, FS_CAPS);
    let entry = bridge_configs(&log)[0]
        .clone()
        .expect("editor server configured");
    assert_eq!(entry["transport"], "streamableHttp");
    assert_eq!(entry["mode"], "optional");
    assert!(
        entry["url"]
            .as_str()
            .unwrap()
            .starts_with("http://127.0.0.1:"),
        "{entry}"
    );
    let auth = entry["headers"]["Authorization"].as_str().unwrap();
    assert!(
        auth.starts_with("Bearer ") && auth.len() == "Bearer ".len() + 64,
        "{entry}"
    );
    let pid = c.prompt(&sid, "probe");
    c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    let statuses: Vec<(String, u64)> = bridge_log(&log)
        .iter()
        .filter_map(|e| Some((e["probe"].as_str()?.to_string(), e["status"].as_u64()?)))
        .collect();
    assert_eq!(
        statuses,
        [
            ("no_token".to_string(), 401),
            ("wrong_token".to_string(), 401),
            ("origin".to_string(), 403),
            ("get".to_string(), 405)
        ]
    );
    let stderr = std::fs::read_to_string(&c.stderr_log).unwrap();
    assert!(
        !stderr.contains(&auth["Bearer ".len()..]),
        "the token is never logged"
    );
    c.finish();
}

#[test]
fn cancelling_the_turn_withdraws_a_waiting_editor_request() {
    let log = bridge_log_path("cancel");
    let calls = r#"[{"name":"read_text_file","arguments":{"path":"a.txt"}}]"#;
    let mut c = Client::spawn(
        "editor_bridge",
        &[("FAKE_BRIDGE_CALLS", calls), ("FAKE_BRIDGE_LOG", &log)],
    );
    let sid = c.new_session(1, FS_CAPS);
    c.prompt(&sid, "read and wait");
    let read = c.wait_request("fs/read_text_file", 0, Duration::from_secs(15));
    c.notify("session/cancel", &format!("{{\"sessionId\":\"{sid}\"}}"));
    let withdrawn = c.wait_for("$/cancel_request", Duration::from_secs(15));
    assert!(
        withdrawn.contains(&format!("\"requestId\":{}", read["id"])),
        "{withdrawn}"
    );
    let failed = c.wait_for_all(
        &["\"tool_call_update\"", "\"status\":\"failed\""],
        Duration::from_secs(15),
    );
    assert!(failed.contains("cancelled the turn"), "{failed}");
    // A late answer to the withdrawn request is ignored.
    c.answer(&read, r#"{"content":"too late"}"#);
    c.finish();
}

#[test]
fn loading_a_session_again_keeps_its_editor_token() {
    let log = bridge_log_path("reload");
    let mut c = Client::spawn("editor_bridge", &[("FAKE_BRIDGE_LOG", &log)]);
    let sid = c.new_session(1, FS_CAPS);
    let cwd = session_workspace(&c)
        .to_str()
        .unwrap()
        .replace('\\', "\\\\");
    let lid = c.req(
        "session/load",
        &format!("{{\"sessionId\":\"{sid}\",\"cwd\":\"{cwd}\",\"mcpServers\":[]}}"),
    );
    let loaded = c.wait_for(&format!("\"id\":{lid}"), Duration::from_secs(15));
    assert!(loaded.contains("\"result\""), "{loaded}");
    // The load's own resume carries the set; a later re-attach resume may
    // carry none, which keeps the loaded set.
    let configs: Vec<_> = bridge_configs(&log).into_iter().flatten().collect();
    assert_eq!(configs.len(), 2, "start and load: {configs:?}");
    assert_eq!(
        configs[0], configs[1],
        "the host sees the same MCP set again"
    );
    c.finish();
}

// ---- Editor terminals (ACP v1 terminal/* through the adapter's MCP server) ----

const TERMINAL_CAPS: &str = r#","clientCapabilities":{"terminal":true}"#;

#[test]
fn editor_terminal_runs_a_command_in_a_client_terminal_shown_on_its_card() {
    let log = bridge_log_path("terminal");
    let calls = r#"[{"name":"run_in_terminal","arguments":{"command":"make test","cwd":"sub"}}]"#;
    let mut c = Client::spawn(
        "editor_bridge",
        &[("FAKE_BRIDGE_CALLS", calls), ("FAKE_BRIDGE_LOG", &log)],
    );
    let sid = c.new_session(1, TERMINAL_CAPS);
    let ws = session_workspace(&c);
    std::fs::create_dir_all(ws.join("sub")).unwrap();
    let pid = c.prompt(&sid, "run the tests");
    let create = c.wait_request("terminal/create", 0, Duration::from_secs(15));
    let params = &create["params"];
    assert_eq!(params["sessionId"], sid.as_str());
    let shell = if cfg!(windows) {
        "powershell.exe"
    } else {
        "bash"
    };
    assert_eq!(params["command"], shell, "{create}");
    let args = params["args"].as_array().unwrap();
    assert_eq!(
        args.last().unwrap(),
        "make test",
        "the line is one argument: {create}"
    );
    assert_eq!(params["cwd"], ws.join("sub").to_str().unwrap());
    assert_eq!(params["outputByteLimit"], 262144);
    c.answer(&create, r#"{"terminalId":"term-7"}"#);
    // The running card shows the terminal at once.
    let live = c.wait_for_all(
        &[
            "\"tool_call_update\"",
            "\"toolCallId\":\"call-e0\"",
            "\"terminalId\":\"term-7\"",
        ],
        Duration::from_secs(15),
    );
    assert!(
        !live.contains("\"status\""),
        "a content-only update: {live}"
    );
    let wait = c.wait_request("terminal/wait_for_exit", 0, Duration::from_secs(15));
    assert_eq!(wait["params"]["terminalId"], "term-7");
    c.answer(&wait, r#"{"exitCode":0,"signal":null}"#);
    let output = c.wait_request("terminal/output", 0, Duration::from_secs(15));
    c.answer(&output, r#"{"output":"all passed\n","truncated":false}"#);
    let release = c.wait_request("terminal/release", 0, Duration::from_secs(15));
    c.answer(&release, "null");
    let done = c.wait_for_all(
        &[
            "\"tool_call_update\"",
            "\"toolCallId\":\"call-e0\"",
            "\"status\":\"completed\"",
        ],
        Duration::from_secs(15),
    );
    assert!(
        done.contains(r#""content":[{"type":"terminal","terminalId":"term-7"}]"#)
            && done.contains(r#""kind":"execute""#),
        "the completed card keeps the terminal instead of text: {done}"
    );
    c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
    let frames = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    assert!(
        !frames.contains("terminal/kill"),
        "a finished command is not killed"
    );
    drop(frames);
    let entries = bridge_log(&log);
    let called = entries
        .iter()
        .find(|e| e["method"] == "tools/call")
        .unwrap();
    assert_eq!(
        called["body"]["result"]["content"][0]["text"],
        "all passed\n[exit code 0]"
    );
    assert_eq!(called["body"]["result"]["isError"], false);
    c.finish();
}

#[test]
fn cancelling_the_turn_kills_and_releases_a_running_command() {
    let log = bridge_log_path("terminal-cancel");
    let calls = r#"[{"name":"run_in_terminal","arguments":{"command":"sleep 600"}}]"#;
    let mut c = Client::spawn(
        "editor_bridge",
        &[("FAKE_BRIDGE_CALLS", calls), ("FAKE_BRIDGE_LOG", &log)],
    );
    let sid = c.new_session(1, TERMINAL_CAPS);
    c.prompt(&sid, "wait forever");
    let create = c.wait_request("terminal/create", 0, Duration::from_secs(15));
    c.answer(&create, r#"{"terminalId":"term-9"}"#);
    let wait = c.wait_request("terminal/wait_for_exit", 0, Duration::from_secs(15));
    c.notify("session/cancel", &format!("{{\"sessionId\":\"{sid}\"}}"));
    let withdrawn = c.wait_for("$/cancel_request", Duration::from_secs(15));
    assert!(
        withdrawn.contains(&format!("\"requestId\":{}", wait["id"])),
        "{withdrawn}"
    );
    let kill = c.wait_request("terminal/kill", 0, Duration::from_secs(15));
    assert_eq!(kill["params"]["terminalId"], "term-9");
    c.answer(&kill, "{}");
    let output = c.wait_request("terminal/output", 0, Duration::from_secs(15));
    c.answer(
        &output,
        r#"{"output":"partial\n","truncated":false,"exitStatus":{"signal":"SIGKILL"}}"#,
    );
    let release = c.wait_request("terminal/release", 0, Duration::from_secs(15));
    c.answer(&release, "null");
    let failed = c.wait_for_all(
        &[
            "\"tool_call_update\"",
            "\"toolCallId\":\"call-e0\"",
            "\"status\":\"failed\"",
        ],
        Duration::from_secs(15),
    );
    assert!(
        failed.contains(r#""terminalId":"term-9""#),
        "the stopped command's card keeps its terminal: {failed}"
    );
    let entries = bridge_log(&log);
    let called = entries
        .iter()
        .find(|e| e["method"] == "tools/call")
        .unwrap();
    assert_eq!(
        called["body"]["result"]["content"][0]["text"],
        "partial\n[stopped: the user cancelled the turn]"
    );
    c.finish();
}

#[test]
fn editor_terminal_is_offered_only_with_the_terminal_capability() {
    for (extra, expected) in [
        (TERMINAL_CAPS, vec!["run_in_terminal"]),
        (
            r#","clientCapabilities":{"terminal":true,"fs":{"readTextFile":true}}"#,
            vec!["read_text_file", "run_in_terminal"],
        ),
        (r#","clientCapabilities":{"terminal":false}"#, vec![]),
    ] {
        let log = bridge_log_path("terminal-offer");
        let mut c = Client::spawn("editor_bridge", &[("FAKE_BRIDGE_LOG", &log)]);
        let sid = c.new_session(1, extra);
        let pid = c.prompt(&sid, "list");
        c.wait_for(&format!("\"id\":{pid}"), Duration::from_secs(15));
        let entries = bridge_log(&log);
        let names: Vec<String> = entries
            .iter()
            .find(|e| e["method"] == "tools/list")
            .map(|listed| {
                listed["body"]["result"]["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|tool| tool["name"].as_str().unwrap().to_string())
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(names, expected, "{extra}");
        c.finish();
    }
}

#[test]
fn an_editor_terminal_approval_names_the_command_it_would_run() {
    // Muse 1.4.11 opens the prompt from an approval/updated without the
    // arguments, after an approval/reviewing that had them.
    let mut c = Client::spawn(
        "editor_approval_updated",
        &[("FAKE_APPROVAL_SUBJECT", "editor-terminal")],
    );
    let sid = c.new_session(1, "");
    c.prompt(&sid, "clean");
    let permission = c.wait_for("session/request_permission", Duration::from_secs(15));
    assert!(
        permission.contains(r#""title":"mcp__editor__run_in_terminal: rm -rf build""#),
        "{permission}"
    );
    assert!(permission.contains(r#""kind":"execute""#), "{permission}");
    c.finish();

    // Muse 1.4.8 opens it first and sends the arguments after: the shown
    // prompt's card is retitled, not reopened.
    let mut c = Client::spawn(
        "editor_approval_late_args",
        &[("FAKE_APPROVAL_SUBJECT", "editor-terminal")],
    );
    let sid = c.new_session(1, "");
    c.prompt(&sid, "clean");
    let permission = c.wait_for("session/request_permission", Duration::from_secs(15));
    assert!(
        permission.contains(r#""title":"mcp__editor__run_in_terminal""#),
        "{permission}"
    );
    let card: serde_json::Value = serde_json::from_str(&permission).unwrap();
    let card_id = card["params"]["toolCall"]["toolCallId"]
        .as_str()
        .unwrap()
        .to_string();
    let retitled = c.wait_for_all(
        &[
            "\"tool_call_update\"",
            &format!("\"toolCallId\":\"{card_id}\""),
            r#""title":"mcp__editor__run_in_terminal: rm -rf build""#,
        ],
        Duration::from_secs(15),
    );
    assert!(retitled.contains("session/update"), "{retitled}");
    let frames = c
        .frames
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .join("\n");
    assert_eq!(
        frames.matches("session/request_permission").count(),
        1,
        "the prompt is not reopened: {frames}"
    );
    drop(frames);
    c.finish();
}

// Hard-won: aea2ff0: real Muse shell approvals identify the tool as bash.
#[test]
fn command_prefix_policy_precedes_review_and_preserves_ambiguous_approvals() {
    use serde_json::json;
    for case in [
        "gh",
        "unmatched",
        "compound",
        "incomplete",
        "other",
        "other_tool",
        "conflict",
        "wrapper",
        "persistent",
        "disabled",
    ] {
        let requirement = json!({"approvalId":"ap-1", "sourceIndex":0});
        // Captured from Muse 1.4.14-R7309.1 for gh --version; IDs and paths normalized.
        let mut approval = json!({"approvalId":"ap-1", "toolName":"bash",
            "currentRequirementId":requirement,
            "rawArgs":"{\"command\":\"gh --version\",\"description\":\"Print GitHub CLI version\"}",
            "availableChoices":[
                {"choiceId":"allow_once","decision":"approved","label":"Allow once","scope":"once"},
                {"choiceId":"allow_local_prefix","decision":"approvedPolicyAmendment",
                    "label":"Always allow in this workspace: gh ...","scope":"localPersistent"},
                {"choiceId":"abort","decision":"abort","label":"Reject","scope":"once","acceptsFeedback":true}],
            "subject":{"kind":"shell", "command":"gh --version", "workspaceRoot":"/workspace",
                "stages":[{"argv":["gh","--version"],"argvComplete":true,
                    "position":1,"totalStages":1,"requirementId":requirement,
                    "resolution":{"kind":"unresolved"},
                    "suggestedPrefix":{"argvPrefix":["gh"],"label":"Always allow in this workspace: gh ..."}}]}});
        match case {
            "unmatched" => approval["subject"]["stages"][0]["argv"] = json!(["git", "status"]),
            "wrapper" => {
                approval["subject"]["stages"][0]["argv"] = json!(["sh", "-c", "gh issue view"])
            }
            "compound" => {
                approval["subject"]["stages"][0]["totalStages"] = json!(2);
                let mut second = approval["subject"]["stages"][0].clone();
                second["argv"] = json!(["rm", "file"]);
                approval["subject"]["stages"]
                    .as_array_mut()
                    .unwrap()
                    .push(second);
            }
            "incomplete" => approval["subject"]["stages"][0]["argvComplete"] = json!(false),
            "other_tool" => approval["toolName"] = json!("workspace-shell"),
            "other" => approval["subject"]["kind"] = json!("tool"),
            "conflict" => {
                approval["subject"]["stages"][0]["requirementId"]["sourceIndex"] = json!(1)
            }
            "persistent" => {
                approval["availableChoices"] =
                    json!([{"choiceId":"forever","decision":"approved","scope":"localPersistent"}])
            }
            _ => {}
        }
        let raw = approval.to_string();
        let prefixes = if case == "disabled" {
            "[]"
        } else {
            r#"[["gh"]]"#
        };
        let mut c = Client::spawn(
            "approval_hang",
            &[
                ("FAKE_PREFIX_APPROVAL", &raw),
                ("MUSE_ACP_ALLOW_COMMAND_PREFIXES", prefixes),
            ],
        );
        let sid = c.new_session(1, "");
        if case == "gh" {
            let set = c.req(
                "session/set_config_option",
                &format!(
                    "{{\"sessionId\":\"{sid}\",\"configId\":\"auto_review\",\"value\":\"on\"}}"
                ),
            );
            c.wait_for(&format!("\"id\":{set}"), Duration::from_secs(15));
        }
        let _prompt = c.prompt(&sid, "run command");
        if case == "gh" {
            c.wait_input("\"choiceId\": \"allow_once\"", Duration::from_secs(15));
            let decisions = host_requests(&c, "approval/decide");
            assert_eq!(decisions.len(), 1, "{decisions:?}");
            assert_eq!(decisions[0]["requirementId"], requirement);
            assert_eq!(decisions[0]["choiceId"], "allow_once");
            assert_eq!(host_requests(&c, "turn/start").len(), 1, "no reviewer turn");
            assert!(
                !c.frames
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|f| f.contains("session/request_permission"))
            );
        } else {
            c.wait_for("request_permission", Duration::from_secs(15));
            assert!(host_requests(&c, "approval/decide").is_empty(), "{case}");
        }
        c.finish();
    }
}

/// Initialize ACP `ver` against a host reporting `version` and return the
/// initialize result frame.
fn initialize_on(c: &mut Client, ver: u64) -> String {
    let init = c.req("initialize", &initialize_params(ver, ""));
    let frame = c.wait_for(&format!("\"id\":{init}"), Duration::from_secs(15));
    assert!(frame.contains("\"result\""), "init failed: {frame}");
    c.notify("initialized", "{}");
    frame
}

/// `session/new` with the given `systemPrompt` JSON; returns the response.
fn new_session_with_system_prompt(c: &mut Client, prompt: &str) -> String {
    let id = c.req(
        "session/new",
        &format!("{{\"cwd\":{},\"systemPrompt\":{prompt}}}", temp_cwd_json()),
    );
    c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15))
}

#[test]
fn system_prompt_is_advertised_only_on_hosts_that_apply_developer_prompts() {
    for ver in [1, 2] {
        for (version, advertised) in [
            ("1.4.18-R8587.1", true),
            ("1.4.20", true),
            ("1.4.15", false),
        ] {
            let mut c = Client::spawn("quiet", &[("FAKE_SERVER_VERSION", version)]);
            let init = initialize_on(&mut c, ver);
            assert_eq!(
                init.contains("\"systemPrompt\":{}"),
                advertised,
                "v{ver} on {version}: {init}"
            );
            c.finish();
        }
    }
}

#[test]
fn an_appended_system_prompt_starts_the_session_with_a_developer_prompt() {
    for ver in [1, 2] {
        let mut c = Client::spawn("quiet", &[("FAKE_SERVER_VERSION", "1.4.20")]);
        initialize_on(&mut c, ver);
        let frame = new_session_with_system_prompt(
            &mut c,
            r#"{"mode":"append","content":[{"type":"text","text":"Answer in French."},{"type":"text","text":"Be brief."}]}"#,
        );
        assert!(frame.contains("\"result\""), "v{ver}: {frame}");
        let start = &host_requests(&c, "session/start")[0];
        assert_eq!(
            start["config"]["developerPrompt"], "Answer in French.\n\nBe brief.",
            "v{ver}: {start}"
        );
        c.finish();
    }
}

#[test]
fn a_session_without_a_system_prompt_sends_no_developer_prompt() {
    let mut c = Client::spawn("quiet", &[("FAKE_SERVER_VERSION", "1.4.20")]);
    c.new_session(1, "");
    let start = &host_requests(&c, "session/start")[0];
    assert!(start.get("config").is_none(), "{start}");
    c.finish();
}

#[test]
fn a_system_prompt_muse_cannot_apply_is_refused_before_the_session_starts() {
    for (prompt, why) in [
        (
            r#"{"mode":"override","content":[{"type":"text","text":"x"}]}"#,
            "mode `override` is not supported",
        ),
        (
            r#"{"mode":"_custom","content":[{"type":"text","text":"x"}]}"#,
            "mode `_custom` is not supported",
        ),
        (r#"{"mode":"append","content":[]}"#, "must not be empty"),
        (
            r#"{"mode":"append","content":[{"type":"text","text":"  \n "}]}"#,
            "has no text",
        ),
        (
            r#"{"mode":"append","content":[{"type":"resource_link","uri":"file:///x","name":"x"}]}"#,
            "only text blocks",
        ),
    ] {
        let mut c = Client::spawn("quiet", &[("FAKE_SERVER_VERSION", "1.4.20")]);
        initialize_on(&mut c, 1);
        let frame = new_session_with_system_prompt(&mut c, prompt);
        assert!(
            frame.contains("\"code\":-32602") && frame.contains(why),
            "{prompt}: {frame}"
        );
        assert!(host_requests(&c, "session/start").is_empty(), "{prompt}");
        c.finish();
    }
}

#[test]
fn a_system_prompt_sent_to_an_older_host_is_refused() {
    let mut c = Client::spawn("quiet", &[("FAKE_SERVER_VERSION", "1.4.15")]);
    initialize_on(&mut c, 1);
    let frame = new_session_with_system_prompt(
        &mut c,
        r#"{"mode":"append","content":[{"type":"text","text":"x"}]}"#,
    );
    assert!(
        frame.contains("\"code\":-32602") && frame.contains("needs Muse 1.4.18"),
        "{frame}"
    );
    assert!(host_requests(&c, "session/start").is_empty());
    c.finish();
}

#[test]
fn load_and_resume_carry_the_system_prompt_and_omission_keeps_the_stored_one() {
    for method in ["session/load", "session/resume"] {
        let mut c = Client::spawn("quiet", &[("FAKE_SERVER_VERSION", "1.4.20")]);
        initialize_on(&mut c, 1);
        let id = c.req(
            method,
            r#"{"sessionId":"msp-sess-old","systemPrompt":{"mode":"append","content":[{"type":"text","text":"Keep it short."}]}}"#,
        );
        let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
        assert!(frame.contains("\"result\""), "{method}: {frame}");
        let id = c.req(method, r#"{"sessionId":"msp-sess-old"}"#);
        let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
        assert!(frame.contains("\"result\""), "{method}: {frame}");
        let resumes = host_requests(&c, "session/resume");
        assert_eq!(
            resumes[0]["config"]["developerPrompt"], "Keep it short.",
            "{method}: {resumes:?}"
        );
        assert!(
            resumes[1].get("config").is_none(),
            "{method}: an omitted systemPrompt keeps Muse's stored one: {resumes:?}"
        );
        c.finish();
    }
}

#[test]
fn a_fork_with_a_system_prompt_resumes_the_fork_with_it() {
    let mut c = Client::spawn("quiet", &[("FAKE_SERVER_VERSION", "1.4.20")]);
    let sid = c.new_session(2, "");
    let id = c.req(
        "session/fork",
        &format!(
            r#"{{"sessionId":"{sid}","systemPrompt":{{"mode":"append","content":[{{"type":"text","text":"Review only."}}]}}}}"#
        ),
    );
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(frame.contains("\"result\""), "fork failed: {frame}");
    let fork = &host_requests(&c, "session/fork")[0];
    assert!(
        fork.get("config").is_none(),
        "session/fork takes no config: {fork}"
    );
    let resumes = host_requests(&c, "session/resume");
    let applied = resumes
        .iter()
        .find(|r| r["config"]["developerPrompt"] == "Review only.")
        .unwrap_or_else(|| panic!("no developer prompt resume: {resumes:?}"));
    assert_ne!(applied["sessionId"], sid.as_str(), "{applied}");
    assert_eq!(applied["history"], "snapshot", "{applied}");
    c.finish();
}

#[test]
fn v2_resume_marks_the_end_of_a_requested_replay() {
    for (cursor, marked) in [
        (None, false),
        (Some("null"), false),
        (Some(r#"{"type":"start"}"#), true),
    ] {
        let mut c = Client::spawn("quiet", &[]);
        c.initialize(2, "");
        let params = match cursor {
            Some(cursor) => format!(r#"{{"sessionId":"msp-sess-1","replayFrom":{cursor}}}"#),
            None => r#"{"sessionId":"msp-sess-1"}"#.to_string(),
        };
        let id = c.req("session/resume", &params);
        let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
        assert!(frame.contains("\"result\""), "{cursor:?}: {frame}");
        let frames = c.frames.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let response = frames
            .iter()
            .position(|f| f.contains(&format!("\"id\":{id}")))
            .unwrap();
        let markers: Vec<usize> = frames
            .iter()
            .enumerate()
            .filter(|(_, f)| f.contains("\"replay_complete\""))
            .map(|(i, _)| i)
            .collect();
        if marked {
            assert_eq!(markers.len(), 1, "exactly one marker: {frames:?}");
            let replayed = frames
                .iter()
                .rposition(|f| f.contains("old answer"))
                .expect("replayed history");
            assert!(
                replayed < markers[0] && markers[0] < response,
                "the marker follows the replay and precedes the response: {frames:?}"
            );
        } else {
            assert!(markers.is_empty(), "{cursor:?}: {frames:?}");
        }
        c.finish();
    }
}

#[test]
fn v2_resume_withholds_the_replay_marker_when_the_host_downgraded_history() {
    let mut c = Client::spawn("usage_resume", &[]);
    c.initialize(2, "");
    let id = c.req(
        "session/resume",
        r#"{"sessionId":"msp-sess-1","replayFrom":{"type":"start"}}"#,
    );
    let frame = c.wait_for(&format!("\"id\":{id}"), Duration::from_secs(15));
    assert!(frame.contains("\"result\""), "{frame}");
    let frames = c.frames.lock().unwrap_or_else(|p| p.into_inner()).clone();
    assert!(
        !frames.iter().any(|f| f.contains("\"replay_complete\"")),
        "a downgraded replay is truncated, so it is not marked complete: {frames:?}"
    );
    c.finish();
}
