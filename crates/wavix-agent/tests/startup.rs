//! The built binary from start to stop: what it prints as it starts, its
//! `health` probe, the exit codes of a bad start, and SIGTERM.

#![cfg(unix)]

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(20);

/// A running binary with its stderr read line by line; killed on drop.
struct Agent {
    child: Child,
    stderr: Receiver<String>,
}

impl Drop for Agent {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Agent {
    /// Runs the binary with an empty environment, so no `WAVIX_AGENT_*` of the
    /// machine leaks in.
    fn spawn(args: &[&str]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_wavix-agent"))
            .args(args)
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn wavix-agent");
        let pipe = child.stderr.take().expect("stderr");
        let (send, stderr) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(pipe).lines().map_while(Result::ok) {
                if send.send(line).is_err() {
                    break;
                }
            }
        });
        Self { child, stderr }
    }

    fn line(&mut self, deadline: Instant) -> Option<String> {
        let left = deadline.saturating_duration_since(Instant::now());
        match self.stderr.recv_timeout(left) {
            Ok(line) => Some(line),
            Err(RecvTimeoutError::Disconnected) => None,
            Err(RecvTimeoutError::Timeout) => panic!("no more stderr within {TIMEOUT:?}"),
        }
    }

    /// The lines up to the first that starts with `prefix`, that one included.
    fn lines_until(&mut self, prefix: &str) -> Vec<String> {
        let deadline = Instant::now() + TIMEOUT;
        let mut lines = Vec::new();
        loop {
            let line = self
                .line(deadline)
                .unwrap_or_else(|| panic!("ended without `{prefix}`: {lines:#?}"));
            let found = line.starts_with(prefix);
            lines.push(line);
            if found {
                return lines;
            }
        }
    }

    fn terminate(&self) {
        let killed = Command::new("/bin/kill")
            .args(["-TERM", &self.child.id().to_string()])
            .status()
            .expect("run kill");
        assert!(killed.success());
    }

    fn exit(&mut self) -> ExitStatus {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(status) = self.child.try_wait().expect("wait") {
                return status;
            }
            assert!(Instant::now() < deadline, "still running after {TIMEOUT:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The exit code and everything left on stderr.
    fn finish(mut self) -> (Option<i32>, String) {
        let status = self.exit();
        let deadline = Instant::now() + TIMEOUT;
        let mut rest = Vec::new();
        while let Some(line) = self.line(deadline) {
            rest.push(line);
        }
        (status.code(), rest.join("\n"))
    }
}

fn secret_file(dir: &Path, name: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, "not-a-real-secret-0123456789\n").expect("write secret");
    path
}

fn path(p: &Path) -> &str {
    p.to_str().expect("utf-8 path")
}

#[test]
fn it_starts_says_what_it_uses_answers_health_and_stops_on_sigterm() {
    let dir = tempfile::tempdir().unwrap();
    let secret = secret_file(dir.path(), "control");
    let brain = format!("main={}", path(&secret_file(dir.path(), "brain")));
    let sink = format!("captions={}", path(&secret_file(dir.path(), "sink")));
    let mut agent = Agent::spawn(&[
        "--secret-file",
        path(&secret),
        "--allow-relay",
        "relay.test",
        "--listen",
        "127.0.0.1:0",
        "--brain",
        "main=http://app.test:8080/brain",
        "--brain-secret",
        &brain,
        "--brain-plaintext-host",
        "app.test",
        "--brain",
        "other=https://other.test/turn",
        "--sink",
        "captions=http://app.test:8081/segments",
        "--sink-secret",
        &sink,
        "--sink-plaintext-host",
        "app.test",
        "--insecure-tls",
    ]);

    let mut lines = agent.lines_until("wavix-agent: control on http://");
    let control = lines.pop().unwrap();
    assert_eq!(
        lines,
        [
            "wavix-agent: no --models-dir, using the loudness gate (development only)",
            "wavix-agent: no --models-dir, no speech to text (development only)",
            "wavix-agent: no --models-dir, replies are text only (development only)",
            "wavix-agent: brain main at http://app.test:8080",
            "wavix-agent: brain main gets its bearer over plain http to app.test (private network)",
            "wavix-agent: brain other at https://other.test",
            "wavix-agent: sink captions at http://app.test:8081",
            "wavix-agent: sink captions gets its bearer over plain http to app.test (private network)",
            "wavix-agent: certificate verification is OFF (--insecure-tls)",
        ]
    );
    let address = control
        .strip_prefix("wavix-agent: control on http://")
        .and_then(|rest| rest.strip_suffix(" (max 4 sessions)"))
        .unwrap_or_else(|| panic!("unexpected line: {control}"));

    let (code, errors) = Agent::spawn(&["health", "--listen", address]).finish();
    assert_eq!((code, errors.as_str()), (Some(0), ""));

    agent.terminate();
    let (code, rest) = agent.finish();
    assert_eq!((code, rest.as_str()), (Some(0), ""));
}

/// The secret file is a FIFO: opening it for writing returns only once the
/// agent has opened it to read, so the signal arrives in the middle of the
/// start-up, before anything is announced or listening.
#[test]
fn a_sigterm_during_start_up_still_drains_and_exits_0() {
    let dir = tempfile::tempdir().unwrap();
    let secret = dir.path().join("control");
    let made = Command::new("mkfifo")
        .arg(&secret)
        .status()
        .expect("run mkfifo");
    assert!(made.success());
    let agent = Agent::spawn(&[
        "--secret-file",
        path(&secret),
        "--allow-relay",
        "relay.test",
        "--listen",
        "127.0.0.1:0",
    ]);

    let (send, opened) = channel();
    let fifo = secret.clone();
    std::thread::spawn(move || {
        let _ = send.send(std::fs::OpenOptions::new().write(true).open(fifo));
    });
    let mut writer = opened
        .recv_timeout(TIMEOUT)
        .expect("the agent never opened the secret file")
        .expect("open the fifo");
    agent.terminate();
    // A killed agent has no reader left: the exit status below says so.
    let _ = writer.write_all(b"not-a-real-secret-0123456789\n");
    drop(writer);

    let (code, errors) = agent.finish();
    assert_eq!(code, Some(0), "{errors}");
}

#[test]
fn health_exits_1_when_nobody_answers_and_2_on_a_bad_argument() {
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = closed.local_addr().unwrap().to_string();
    drop(closed);
    let (code, errors) = Agent::spawn(&["health", "--listen", &address]).finish();
    assert_eq!(code, Some(1));
    assert!(errors.starts_with("unhealthy: "), "{errors}");

    let (code, errors) = Agent::spawn(&["health", "--bogus"]).finish();
    assert_eq!(code, Some(2));
    assert!(errors.contains("usage: wavix-agent health"), "{errors}");
}

#[test]
fn a_bad_start_exits_non_zero_and_says_why() {
    let (code, errors) = Agent::spawn(&["--bogus"]).finish();
    assert_eq!(code, Some(1));
    assert!(errors.contains("unknown argument --bogus"), "{errors}");

    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("absent");
    let base = ["--allow-relay", "relay.test", "--listen", "127.0.0.1:0"];
    let mut args = base.to_vec();
    args.extend(["--secret-file", path(&missing)]);
    let (code, errors) = Agent::spawn(&args).finish();
    assert_eq!(code, Some(1));
    assert!(errors.contains("reading the secret file"), "{errors}");

    // An empty models folder fails at start, before it serves.
    let secret = secret_file(dir.path(), "control");
    let mut args = base.to_vec();
    args.extend([
        "--secret-file",
        path(&secret),
        "--models-dir",
        path(dir.path()),
    ]);
    let (code, errors) = Agent::spawn(&args).finish();
    assert_eq!(code, Some(1));
    assert!(!errors.contains("control on"), "{errors}");
}
