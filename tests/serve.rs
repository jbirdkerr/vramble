//! `vramble serve` end to end: ephemeral port, real HTTP, mock backend.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Server {
    child: Child,
    addr: String,
}

impl Server {
    fn start(extra: &[&str]) -> Self {
        let mut child = Command::new(assert_cmd::cargo::cargo_bin("vramble"))
            .args([
                "--backend",
                "mock",
                "serve",
                "--listen",
                "127.0.0.1:0",
                "--interval",
                "100ms",
            ])
            .args(extra)
            .env_remove("VRAMBLE_CONFIG")
            .env("XDG_CONFIG_HOME", "/nonexistent")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        // "vramble serving http://127.0.0.1:PORT/metrics every 100ms"
        let addr = line
            .split("http://")
            .nth(1)
            .and_then(|s| s.split('/').next())
            .unwrap_or_else(|| panic!("unexpected banner: {line:?}"))
            .to_owned();
        Server { child, addr }
    }

    fn get(&self, path: &str) -> (u16, String, String) {
        let mut s = TcpStream::connect(&self.addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        write!(
            s,
            "GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut resp = String::new();
        s.read_to_string(&mut resp).unwrap();
        let (head, body) = resp.split_once("\r\n\r\n").unwrap();
        let status = head.split(' ').nth(1).unwrap().parse().unwrap();
        (status, head.to_owned(), body.to_owned())
    }

    /// Poll until the first sample has landed.
    fn wait_healthy(&self) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.get("/healthz").0 != 200 {
            assert!(Instant::now() < deadline, "never became healthy");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn terminate(mut self) -> std::process::ExitStatus {
        let pid = self.child.id().to_string();
        Command::new("kill").args(["-TERM", &pid]).status().unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            assert!(Instant::now() < deadline, "did not exit after SIGTERM");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn serves_metrics_and_health_then_exits_cleanly_on_sigterm() {
    let server = Server::start(&[]);
    server.wait_healthy();

    let (status, head, body) = server.get("/metrics");
    assert_eq!(status, 200);
    assert!(
        head.to_ascii_lowercase()
            .contains("content-type: text/plain; version=0.0.4; charset=utf-8"),
        "{head}"
    );
    for metric in [
        "vramble_gpu_utilization_ratio{gpu=\"0\",uuid=\"GPU-00000000-1111-2222-3333-444444444444\",name=\"NVIDIA GeForce RTX 3090\"}",
        "vramble_memory_used_bytes{gpu=\"1\"",
        "vramble_clock_hertz{",
        "vramble_throttle_active{",
        "vramble_info{",
        "vramble_scrape_errors_total 0",
    ] {
        assert!(body.contains(metric), "missing {metric}");
    }

    let (status, _, body) = server.get("/healthz");
    assert_eq!((status, body.as_str()), (200, "ok\n"));
    assert_eq!(server.get("/nope").0, 404);

    let status = server.terminate();
    assert!(status.success(), "exit status {status:?}");
}

#[test]
fn metrics_pass_promtool_when_available() {
    if Command::new("promtool").arg("--version").output().is_err() {
        eprintln!("promtool not found; skipping");
        return;
    }
    let server = Server::start(&[]);
    server.wait_healthy();
    let (_, _, body) = server.get("/metrics");
    let mut child = Command::new("promtool")
        .args(["check", "metrics"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(body.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success() && out.stdout.is_empty() && out.stderr.is_empty(),
        "promtool: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn port_in_use_is_a_clear_error() {
    let blocker = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = blocker.local_addr().unwrap().to_string();
    let out = Command::new(assert_cmd::cargo::cargo_bin("vramble"))
        .args(["--backend", "mock", "serve", "--listen", &addr])
        .env("XDG_CONFIG_HOME", "/nonexistent")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(&format!("cannot listen on {addr}")),
        "{stderr}"
    );
}
