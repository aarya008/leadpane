//! Asks Claude Code which sessions are running. `claude agents --json` is the
//! documented way for other programs to read this.

use serde_json::Value;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LiveSession {
    pub session: String,
    pub name: String,
    pub cwd: String,
    pub pid: Option<u32>,
    pub started: i64,
    pub status: String,
    pub state: String,
    pub waiting_for: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveProblem {
    Missing,
    NoAnswer,
}

pub type Live = Result<Vec<LiveSession>, LiveProblem>;

pub fn home() -> PathBuf {
    std::env::home_dir().unwrap_or_default()
}

pub fn find_claude() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("LEADPANE_CLAUDE") {
        return Some(p.into());
    }
    let names: &[&str] = if cfg!(windows) { &["claude.exe", "claude.cmd"] } else { &["claude"] };
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut dirs: Vec<PathBuf> = std::env::split_paths(&path).filter(|d| d.is_absolute()).collect();
    dirs.push(home().join(".local").join("bin"));
    if let Some(a) = std::env::var_os("APPDATA") {
        dirs.push(PathBuf::from(a).join("npm"));
    }
    // A real program starts more reliably than a script, wherever it is.
    names.iter().find_map(|n| dirs.iter().map(|d| d.join(n)).find(|p| p.is_file()))
}

pub fn read() -> Live {
    let bin = find_claude().ok_or(LiveProblem::Missing)?;
    let mut cmd = Command::new(bin);
    cmd.args(["agents", "--json", "--all"])
        .current_dir(home())
        .env_remove("CLAUDECODE")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // no console window
    }
    let mut child = cmd.spawn().map_err(|_| LiveProblem::NoAnswer)?;
    let mut out = child.stdout.take().ok_or(LiveProblem::NoAnswer)?;
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        out.read_to_string(&mut s).map(|_| s).unwrap_or_default()
    });
    let begun = Instant::now();
    while child.try_wait().ok().flatten().is_none() {
        if begun.elapsed() > Duration::from_secs(15) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(LiveProblem::NoAnswer);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    parse(&reader.join().unwrap_or_default()).ok_or(LiveProblem::NoAnswer)
}

pub fn parse(json: &str) -> Option<Vec<LiveSession>> {
    let all: Value = serde_json::from_str(json).ok()?;
    let s = |v: &Value, k: &str| v[k].as_str().unwrap_or_default().to_string();
    Some(
        all.as_array()?
            .iter()
            .map(|v| LiveSession {
                session: s(v, "sessionId"),
                name: s(v, "name"),
                cwd: s(v, "cwd"),
                pid: v["pid"].as_u64().map(|p| p as u32),
                started: v["startedAt"].as_i64().unwrap_or(0),
                status: s(v, "status"),
                state: s(v, "state"),
                waiting_for: s(v, "waitingFor"),
            })
            .collect(),
    )
}
