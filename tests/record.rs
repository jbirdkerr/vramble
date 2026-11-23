//! `vramble record`, `vramble query` and alert actions end to end, on the mock backend.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn bin() -> Command {
    let mut c = Command::new(assert_cmd::cargo::cargo_bin("vramble"));
    c.env("XDG_CONFIG_HOME", "/nonexistent")
        .env_remove("VRAMBLE_CONFIG")
        .env_remove("VRAMBLE_RECORD_DB");
    c
}

/// Start a long-running command and wait for its one-line banner on stdout.
fn start(cmd: &mut Command) -> Child {
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert!(line.starts_with("vramble "), "unexpected banner: {line:?}");
    child
}

fn terminate(mut child: Child) -> (std::process::ExitStatus, String) {
    Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            let mut err = String::new();
            child
                .stderr
                .take()
                .unwrap()
                .read_to_string(&mut err)
                .unwrap();
            return (status, err);
        }
        assert!(Instant::now() < deadline, "did not exit after SIGTERM");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn wait_for(what: &str, mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !cond() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn query_json(db: &Path, extra: &[&str]) -> serde_json::Value {
    let out = bin()
        .args(["query", "--json", "--since", "1h", "--db"])
        .arg(db)
        .args(extra)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn gpu_samples(v: &serde_json::Value) -> u64 {
    v["gpus"].as_array().map_or(0, |g| {
        g.iter().map(|g| g["samples"].as_u64().unwrap_or(0)).sum()
    })
}

#[test]
fn record_then_query() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("nested/v.db");
    let child = start(
        bin()
            .args(["--backend", "mock", "record", "--interval", "100ms", "--db"])
            .arg(&db),
    );
    wait_for("8 samples", || {
        db.exists() && gpu_samples(&query_json(&db, &[])) >= 8
    });
    let (status, stderr) = terminate(child);
    assert!(status.success(), "{status:?} {stderr}");

    let v = query_json(&db, &[]);
    assert_eq!(v["gpus"].as_array().unwrap().len(), 2);
    assert_eq!(v["gpus"][1]["name"], "NVIDIA A2");
    assert!(v["gpus"][0]["util_pct"]["max"].as_f64().unwrap() >= 71.0);
    let top: Vec<u64> = v["top_processes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["pid"].as_u64().unwrap())
        .collect();
    assert_eq!(top[0], 41233, "largest process first");

    let v = query_json(&db, &["--gpu", "1"]);
    assert_eq!(v["gpus"].as_array().unwrap().len(), 1);

    let out = bin().args(["query", "--db"]).arg(&db).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("GPU 1  NVIDIA A2"), "{text}");
    assert!(text.contains("Top 5 processes by peak memory"), "{text}");
}

#[test]
fn query_missing_database_is_usage_error() {
    let out = bin()
        .args(["query", "--db", "/nonexistent/v.db"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("vramble record"));
}

/// The scripted fixture takes GPU 1 to 81, 84, 86 then 63 °C in a loop, so a
/// `> 85` rule with no `for` fires on the third frame and resolves on the fourth.
#[test]
fn command_alert_fires_and_resolves() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("alerts.log");
    let config = dir.path().join("config.toml");
    std::fs::write(
        &config,
        format!(
            r#"
[[alerts]]
name = "hot"
metric = "temperature_c"
op = ">"
threshold = 85
gpu = 1
action = {{ command = "echo \"{{state}} {{rule}} {{gpu}} {{value}} $VRAMBLE_ALERT_METRIC\" >> '{}'" }}
"#,
            log.display()
        ),
    )
    .unwrap();
    let child = start(
        bin()
            .args(["--backend", "mock", "--config"])
            .arg(&config)
            .args(["record", "--interval", "100ms", "--db"])
            .arg(dir.path().join("v.db")),
    );
    let read = || std::fs::read_to_string(&log).unwrap_or_default();
    wait_for("a firing and a resolved line", || {
        let s = read();
        s.contains("firing") && s.contains("resolved")
    });
    let (status, _) = terminate(child);
    assert!(status.success());
    let lines: Vec<String> = read().lines().map(str::to_owned).collect();
    assert_eq!(lines[0], "firing hot 1 86 temperature_c");
    assert_eq!(lines[1], "resolved hot 1 63 temperature_c");
    // Strictly alternating: never fires twice in a row.
    for pair in lines.windows(2) {
        assert_ne!(pair[0], pair[1]);
    }
}

#[test]
fn webhook_alert_posts_json() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/hook", listener.local_addr().unwrap());
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(
        &config,
        format!(
            "[[alerts]]\nname = \"throttling\"\nmetric = \"throttled\"\nop = \">\"\nthreshold = 0\naction = {{ webhook = \"{url}\" }}\n"
        ),
    )
    .unwrap();

    // `serve` runs alerts too; use it here.
    let child = start(
        bin()
            .args(["--backend", "mock", "--config"])
            .arg(&config)
            .args(["serve", "--listen", "127.0.0.1:0", "--interval", "100ms"]),
    );

    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut head = String::new();
        let mut len = 0;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                len = v.trim().parse().unwrap();
            }
            if line == "\r\n" {
                break;
            }
            head.push_str(&line);
        }
        let mut body = vec![0; len];
        reader.read_exact(&mut body).unwrap();
        stream
            .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
            .unwrap();
        tx.send((head, String::from_utf8(body).unwrap())).unwrap();
    });

    let (head, body) = rx
        .recv_timeout(Duration::from_secs(10))
        .expect("no webhook");
    let (status, _) = terminate(child);
    assert!(status.success());
    assert!(head.starts_with("POST /hook "), "{head}");
    assert!(
        head.to_ascii_lowercase()
            .contains("content-type: application/json")
    );
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["rule"], "throttling");
    assert_eq!(v["state"], "firing");
    assert_eq!(v["gpu"], 1, "GPU 1 is the throttling one in the fixture");
    assert_eq!(v["gpu_name"], "NVIDIA A2");
}

#[test]
fn bad_alert_rule_is_usage_error() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(
        &config,
        "[[alerts]]\nmetric = \"temperature\"\nop = \">\"\nthreshold = 80\n",
    )
    .unwrap();
    let out = bin()
        .args(["--backend", "mock", "--config"])
        .arg(&config)
        .args(["record", "--db"])
        .arg(dir.path().join("v.db"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("alert #1: unknown metric \"temperature\""),
        "{err}"
    );
}
