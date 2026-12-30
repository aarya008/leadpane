//! Follows Claude Code's history files and joins them into projects, sessions
//! and agents. Only reads: nothing here writes to disk.

use crate::live::{Live, LiveProblem, LiveSession};
use crate::transcript::{Event, Kind, Step, StepState, Transcript};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

const DAYS: i64 = 7;
const MAX_SESSIONS: usize = 60;
const MAX_FIRST_READ: u64 = 6 * 1024 * 1024;

pub const MAIN: &str = "main";
pub const AGENT_ASKS: &str = "An agent wants permission";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Needs,
    Working,
    Waiting,
    Ready,
    Done,
    Failed,
    Stopped,
    Closed,
}

impl State {
    pub fn active(self) -> bool {
        matches!(self, State::Needs | State::Working | State::Waiting)
    }
}

#[derive(Clone, Debug)]
pub struct Status {
    pub state: State,
    pub label: &'static str,
}

const fn status(state: State, label: &'static str) -> Status {
    Status { state, label }
}

/// One agent, ready to draw.
#[derive(Clone, Debug)]
pub struct AgentView {
    pub id: String,
    pub name: String,
    pub task: String,
    pub status: Status,
    pub started: i64,
    pub last: i64,
    pub depth: usize,
    pub files: usize,
    pub add: usize,
    pub del: usize,
    pub now: String,
    pub model: String,
    pub effort: String,
}

#[derive(Clone, Debug)]
pub struct SessionView {
    pub id: String,
    pub project: String,
    pub folder: String,
    pub title: String,
    pub status: Status,
    pub open: bool,
    pub last: i64,
    pub last_prompt: i64,
    pub branch: String,
    pub main: AgentView,
    pub helpers: Vec<AgentView>,
    pub replaced: Vec<String>,
}

impl SessionView {
    pub fn working(&self) -> usize {
        self.helpers.iter().filter(|h| h.status.state == State::Working).count()
    }
}

#[derive(Default)]
struct Tail {
    offset: u64,
    rest: Vec<u8>,
    skip_first: bool,
    data: Transcript,
}

impl Tail {
    fn read(&mut self, path: &Path, size: u64) -> std::io::Result<bool> {
        if size < self.offset {
            *self = Tail::default(); // the file was replaced
        }
        if size == self.offset {
            return Ok(false);
        }
        let mut f = File::open(path)?;
        if self.offset == 0 && size > MAX_FIRST_READ {
            // Very long history: take the opening prompt, then the recent part.
            let mut head = Vec::new();
            (&mut f).take(256 * 1024).read_to_end(&mut head)?;
            let mut probe = Transcript::default();
            for l in head.split(|b| *b == b'\n') {
                probe.line(&String::from_utf8_lossy(l));
            }
            self.data.first_prompt = probe.first_prompt;
            self.data.cwd = probe.cwd;
            self.data.started = probe.started;
            self.offset = size - MAX_FIRST_READ;
            self.skip_first = true;
        }
        f.seek(SeekFrom::Start(self.offset))?;
        let mut fresh = Vec::new();
        f.take(size - self.offset).read_to_end(&mut fresh)?;
        self.offset += fresh.len() as u64;
        self.rest.append(&mut fresh);
        let Some(end) = self.rest.iter().rposition(|b| *b == b'\n') else { return Ok(false) };
        let left = self.rest.split_off(end + 1);
        let done = std::mem::replace(&mut self.rest, left);
        let mut changed = false;
        for l in done.split(|b| *b == b'\n') {
            if std::mem::take(&mut self.skip_first) {
                continue;
            }
            changed |= self.data.line(&String::from_utf8_lossy(l));
        }
        Ok(changed)
    }
}

#[derive(Default)]
struct Helper {
    tail: Tail,
    kind: String,
    name: String,
    task: String,
    tool_use: String,
    finished: bool,
    file_time: i64,
    meta_time: i64,
}

#[derive(Default)]
struct Session {
    folder: String,
    main: Tail,
    helpers: BTreeMap<String, Helper>,
}

pub struct Store {
    pub root: PathBuf,
    sessions: HashMap<String, Session>,
    live: Live,
    /// Claude Code says that nobody is signed in.
    pub signed_out: bool,
    pub ready: bool,
    /// Goes up whenever there is something new to draw.
    pub version: u64,
}

pub fn now() -> i64 {
    ms(SystemTime::now())
}

fn ms(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn modified(p: &Path) -> Option<(i64, u64)> {
    let m = fs::metadata(p).ok()?;
    Some((ms(m.modified().ok()?), m.len()))
}

pub fn default_root() -> PathBuf {
    let base = std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from).unwrap_or_else(|| crate::live::home().join(".claude"));
    base.join("projects")
}

/// Project folder and name. Work in a Claude worktree belongs to its project.
pub fn project_of(cwd: &str, fallback: &str) -> (String, String) {
    let cut = ["\\.claude\\worktrees\\", "/.claude/worktrees/"].iter().find_map(|m| cwd.find(m)).unwrap_or(cwd.len());
    let root = &cwd[..cut];
    match root.rsplit(['/', '\\']).find(|s| !s.is_empty()) {
        Some(name) => (root.to_string(), name.to_string()),
        None => (fallback.to_string(), fallback.to_string()),
    }
}

/// Folders of every project Claude Code has worked in, the latest first.
pub fn projects(root: &Path) -> Vec<String> {
    let mut found = vec![];
    for dir in fs::read_dir(root).into_iter().flatten().flatten() {
        let files = fs::read_dir(dir.path()).into_iter().flatten().flatten().map(|f| f.path());
        let newest = files.filter(|p| p.extension().is_some_and(|e| e == "jsonl")).filter_map(|p| Some((modified(&p)?.0, p))).max();
        let Some((time, path)) = newest else { continue };
        let Ok(file) = File::open(path) else { continue };
        let mut head = vec![];
        let _ = file.take(256 * 1024).read_to_end(&mut head);
        let cwd = head.split(|b| *b == b'\n').find_map(|l| serde_json::from_slice::<Value>(l).ok()?["cwd"].as_str().map(String::from));
        if let Some(cwd) = cwd {
            found.push((time, project_of(&cwd, "").0));
        }
    }
    found.sort_by_key(|f| std::cmp::Reverse(f.0));
    let mut seen = std::collections::HashSet::new();
    found.into_iter().map(|f| f.1).filter(|f| seen.insert(f.to_lowercase()) && Path::new(f).is_dir()).collect()
}

/// Several agents of the general kind would all have the same name, so their task tells them apart.
fn title(name: &str, kind: &str, task: &str) -> String {
    match (name, kind) {
        ("", "" | "claude" | "general-purpose") if !task.is_empty() => task.into(),
        ("", _) => role_name(kind),
        _ => role_name(name),
    }
}

pub fn role_name(raw: &str) -> String {
    let base = raw.rsplit(':').next().unwrap_or(raw);
    let words: Vec<String> = base
        .split(['-', '_', ' '])
        .filter(|w| !w.is_empty())
        .enumerate()
        .map(|(i, w)| match w.to_lowercase().as_str() {
            "qa" | "ui" | "ux" | "api" | "seo" | "db" | "ai" | "ml" => w.to_uppercase(),
            "devops" => "DevOps".into(),
            _ if i == 0 => w.chars().take(1).flat_map(char::to_uppercase).chain(w.chars().skip(1)).collect(),
            _ => w.to_string(),
        })
        .collect();
    if words.is_empty() { "Agent".into() } else { words.join(" ") }
}

/// Shows the last two parts of a full path, and the first line of anything else.
pub fn short(target: &str) -> String {
    let line = target.lines().next().unwrap_or_default();
    let b = line.as_bytes();
    let full = line.starts_with('/') || (b.len() > 2 && b[1] == b':' && matches!(b[2], b'\\' | b'/'));
    if !full || line.contains(" -") {
        return line.to_string();
    }
    let parts: Vec<&str> = line.split(['/', '\\']).filter(|p| !p.is_empty()).collect();
    parts[parts.len().saturating_sub(2)..].join("/")
}

pub fn describe_step(s: &Step, active: bool) -> String {
    let verb = match (s.verb, s.state == StepState::Running && active) {
        ("Ran", true) => "Running",
        ("Edited", true) => "Editing",
        ("Wrote", true) => "Writing",
        ("Read", true) => "Reading",
        ("Opened", true) => "Opening",
        (v, _) => v,
    };
    format!("{verb} {}", short(&s.target))
}

impl Store {
    pub fn new(root: PathBuf) -> Self {
        Store { root, sessions: HashMap::new(), live: Ok(vec![]), signed_out: false, ready: false, version: 0 }
    }

    pub fn set_live(&mut self, live: Live) {
        if self.live != live {
            self.live = live;
            self.version += 1;
        }
    }

    pub fn set_signed_out(&mut self, out: bool) {
        self.version += u64::from(self.signed_out != out);
        self.signed_out = out;
    }

    /// Marks a session as closed now, without waiting for the next report.
    pub fn closed(&mut self, session: &str) {
        if let Ok(all) = &mut self.live {
            all.retain(|l| l.session != session);
        }
        self.version += 1;
    }

    pub fn problem(&self) -> Option<LiveProblem> {
        self.live.as_ref().err().copied()
    }

    /// Looks for new files and new lines. Holds the lock only while reading
    /// one file, so drawing never waits for a whole scan.
    pub fn scan(store: &Mutex<Store>) {
        let (root, known): (PathBuf, Vec<String>) = {
            let s = store.lock().unwrap();
            (s.root.clone(), s.sessions.keys().cloned().collect())
        };
        let since = now() - DAYS * 86_400_000;
        let mut found = Vec::new();
        for dir in fs::read_dir(&root).into_iter().flatten().flatten() {
            for f in fs::read_dir(dir.path()).into_iter().flatten().flatten() {
                let path = f.path();
                if path.extension().is_none_or(|e| e != "jsonl") {
                    continue;
                }
                let (Some(id), Some((time, size))) = (path.file_stem().map(|s| s.to_string_lossy().into_owned()), modified(&path)) else { continue };
                if time > since || known.contains(&id) {
                    found.push((time, size, id, path, dir.file_name().to_string_lossy().into_owned()));
                }
            }
        }
        found.sort_by_key(|f| std::cmp::Reverse(f.0));
        found.truncate(MAX_SESSIONS);
        {
            let mut s = store.lock().unwrap();
            let before = s.sessions.len();
            s.sessions.retain(|id, _| found.iter().any(|f| f.2 == *id));
            if s.sessions.len() != before {
                s.version += 1;
            }
        }
        for (_, size, id, path, folder) in found {
            {
                let mut s = store.lock().unwrap();
                let new = !s.sessions.contains_key(&id);
                let session = s.sessions.entry(id.clone()).or_default();
                session.folder = folder;
                if session.main.read(&path, size).unwrap_or(false) || new {
                    s.version += 1;
                }
            }
            Self::scan_helpers(store, &id, &path.with_extension("").join("subagents"), 0);
        }
        let mut s = store.lock().unwrap();
        if !s.ready {
            s.ready = true;
            s.version += 1;
        }
    }

    fn scan_helpers(store: &Mutex<Store>, session: &str, dir: &Path, level: u8) {
        for f in fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = f.path();
            if path.is_dir() {
                if level < 4 {
                    Self::scan_helpers(store, session, &path, level + 1);
                }
                continue;
            }
            let name = f.file_name().to_string_lossy().into_owned();
            let Some(id) = name.strip_prefix("agent-").and_then(|n| n.strip_suffix(".jsonl")) else { continue };
            let Some((time, size)) = modified(&path) else { continue };
            let meta_path = path.with_extension("meta.json");
            let meta_time = modified(&meta_path).map_or(0, |m| m.0);
            let mut guard = store.lock().unwrap();
            let s = &mut *guard;
            let Some(sess) = s.sessions.get_mut(session) else { return };
            let new = !sess.helpers.contains_key(id);
            let h = sess.helpers.entry(id.to_string()).or_default();
            let mut changed = h.tail.read(&path, size).unwrap_or(false) || new;
            h.file_time = time;
            if meta_time != h.meta_time {
                // A half-written file fails to parse and is read again next time.
                if let Some(m) = fs::read(&meta_path).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) {
                    let t = |k: &str| m[k].as_str().unwrap_or_default().to_string();
                    h.kind = t("agentType");
                    h.name = t("name");
                    h.task = t("description");
                    h.tool_use = t("toolUseId");
                    h.finished = m["finished"] == true;
                    h.meta_time = meta_time;
                    changed = true;
                }
            }
            if changed {
                s.version += 1;
            }
        }
    }

    fn live_for(&self, id: &str) -> Option<&LiveSession> {
        // One conversation can be listed twice; the entry with a process wins.
        let all = self.live.as_ref().ok()?;
        all.iter().filter(|l| l.session == id).max_by_key(|l| l.pid.is_some())
    }

    /// The conversation a process has open now, which `/clear` can change.
    pub fn session_of_pid(&self, pid: u32) -> Option<String> {
        self.live.as_ref().ok()?.iter().find(|l| l.pid == Some(pid) && !l.session.is_empty()).map(|l| l.session.clone())
    }

    /// `since` is when the process that has the session open now started.
    /// Agents from before that ended with the earlier process.
    fn helper_status(h: &Helper, open: bool, since: i64) -> Status {
        let d = &h.tail.data;
        let resumed = h.file_time > h.meta_time + 5000;
        if d.failed {
            status(State::Failed, "Hit an error")
        } else if d.interrupted {
            status(State::Stopped, "Stopped")
        } else if d.finished || (h.finished && !resumed) {
            status(State::Done, "Finished")
        } else if !open || h.file_time < since {
            status(State::Stopped, "Stopped")
        } else {
            status(State::Working, "Working")
        }
    }

    fn session_status(&self, d: &Transcript, live: Option<&LiveSession>, working: bool, recent: bool) -> Status {
        let Some(l) = live else {
            return if recent { status(State::Working, "Active") } else { status(State::Closed, "Closed") };
        };
        let quiet = l.status.is_empty();
        // The history shows a question before the status does. One from before this process started is dead.
        if l.pid.is_some() && d.last > l.started && d.pending().is_some_and(|s| s.tool == "AskUserQuestion") {
            return status(State::Needs, "Has a question");
        }
        if l.status == "waiting" || (quiet && l.state == "blocked") {
            // Claude Code says that the session waits, not which agent asked.
            let label = match l.waiting_for.as_str() {
                "permission prompt" if working && d.pending().is_none() => AGENT_ASKS,
                "permission prompt" => "Wants permission",
                "input needed" | "dialog open" => "Has a question",
                "worker request" => "An agent needs you",
                _ => "Needs you",
            };
            return status(State::Needs, label);
        }
        if l.status == "busy" || (quiet && l.state == "working") {
            return status(State::Working, "Working");
        }
        if l.pid.is_some() {
            return if working { status(State::Waiting, "Waiting for its agents") } else { status(State::Ready, "Ready") };
        }
        match l.state.as_str() {
            "failed" => status(State::Failed, "Failed"),
            "done" => status(State::Done, "Finished"),
            _ => status(State::Closed, "Closed"),
        }
    }

    fn agent_view(id: &str, name: String, task: String, st: Status, d: &Transcript, depth: usize) -> AgentView {
        let active = st.state.active();
        let now = match d.pending().filter(|_| active) {
            Some(s) => describe_step(s, true),
            None => d
                .events
                .iter()
                .rev()
                .find_map(|e| match &e.kind {
                    Kind::Say(t) | Kind::Error(t) => Some(t.lines().next().unwrap_or_default().to_string()),
                    Kind::Step(s) => Some(describe_step(s, active)),
                    _ => None,
                })
                .unwrap_or_default(),
        };
        AgentView {
            id: id.into(),
            name,
            task,
            status: st,
            started: d.started,
            last: d.last,
            depth,
            files: d.files.len(),
            add: d.files.values().map(|f| f.0).sum(),
            del: d.files.values().map(|f| f.1).sum(),
            now,
            model: d.model.clone(),
            effort: d.effort.clone(),
        }
    }

    pub fn view(&self, id: &str) -> Option<SessionView> {
        let s = self.sessions.get(id)?;
        let live = self.live_for(id);
        let d = &s.main.data;
        let last = s.helpers.values().map(|h| h.tail.data.last).chain([d.last]).max().unwrap_or(0);
        let recent = self.live.is_err() && now() - last < 60_000;
        let open = live.is_some_and(|l| l.pid.is_some()) || recent;
        let owner = |tool_use: &str| s.helpers.iter().find(|(_, h)| h.tail.data.has_step(tool_use)).map(|(id, _)| id);
        let depth = |h: &Helper| {
            let (mut n, mut at) = (1, owner(&h.tool_use));
            while let (Some(p), true) = (at, n < 6) {
                n += 1;
                at = owner(&s.helpers[p].tool_use);
            }
            n
        };
        let mut helpers: Vec<AgentView> = s
            .helpers
            .iter()
            .map(|(hid, h)| {
                let t = &h.tail.data;
                let task: String = if h.task.is_empty() { t.first_prompt.lines().next().unwrap_or_default().into() } else { h.task.clone() };
                let name = title(&h.name, &h.kind, &task);
                let since = live.map_or(0, |l| l.started);
                let mut st = Self::helper_status(h, open, since);
                // Your next prompt ends an old question, answered or not.
                if st.state == State::Done && open && h.file_time >= since && t.asks_user() && t.last >= d.last_prompt {
                    st = status(State::Needs, "Asks you");
                }
                Self::agent_view(hid, name, task, st, t, depth(h))
            })
            .collect();
        helpers.sort_by_key(|h| h.started);
        let working = helpers.iter().any(|h| h.status.state == State::Working);
        let st = self.session_status(d, live, working, recent);
        let cwd = if d.cwd.is_empty() { live.map_or("", |l| &l.cwd) } else { &d.cwd };
        let (folder, project) = project_of(cwd, &s.folder);
        let first = d.first_prompt.lines().next().unwrap_or_default();
        // Claude names unnamed sessions like "shop-6e"; the prompt says more.
        let auto = |n: &str| n.rsplit_once('-').is_some_and(|(_, h)| h.len() == 2 && h.chars().all(|c| c.is_ascii_hexdigit()));
        let named = live.map(|l| l.name.as_str()).filter(|n| !n.is_empty() && !auto(n)).unwrap_or("");
        let (own, rank) = d.title();
        let title = [if rank == 3 { own } else { "" }, named, own, first].into_iter().find(|t| !t.is_empty()).unwrap_or("New session");
        Some(SessionView {
            id: id.into(),
            project,
            folder,
            title: title.into(),
            main: Self::agent_view(MAIN, "Main agent".into(), first.into(), st.clone(), d, 0),
            status: st,
            open,
            last,
            last_prompt: d.last_prompt,
            branch: d.branch.clone(),
            helpers,
            replaced: d.replaced.clone(),
        })
    }

    /// Files that an agent changed, in order of name.
    pub fn files(&self, session: &str, agent: &str) -> Vec<String> {
        let mut all: Vec<String> = self.sessions.get(session).and_then(|s| s.helpers.get(agent)).map(|h| h.tail.data.files.keys().cloned().collect()).unwrap_or_default();
        all.sort();
        all
    }

    pub fn views(&self) -> Vec<SessionView> {
        let mut all: Vec<SessionView> = self
            .sessions
            .iter()
            .filter(|(id, s)| !s.main.data.first_prompt.is_empty() || !s.helpers.is_empty() || self.live_for(id).is_some())
            .filter_map(|(id, _)| self.view(id))
            .collect();
        all.sort_by_key(|s| std::cmp::Reverse(s.last));
        all
    }

    /// The newest events of one agent, oldest first.
    pub fn events(&self, session: &str, agent: &str, max: usize) -> Vec<Arc<Event>> {
        let Some(s) = self.sessions.get(session) else { return vec![] };
        let d = if agent == MAIN { Some(&s.main.data) } else { s.helpers.get(agent).map(|h| &h.tail.data) };
        d.map(|d| d.events.iter().skip(d.events.len().saturating_sub(max)).cloned().collect()).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::tests::rec;
    use serde_json::json;
    use std::io::Write;

    const TEAM: &str = "6350f9fa-9ac8-456c-a311-b140001be9ed";

    fn temp() -> PathBuf {
        let d = std::env::temp_dir().join(format!("am-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(d.join("p")).unwrap();
        d
    }

    fn load(root: PathBuf, live: Live) -> Mutex<Store> {
        let mut s = Store::new(root);
        s.set_live(live);
        let s = Mutex::new(s);
        Store::scan(&s);
        s
    }

    /// The recorded team, copied so that its files look recent.
    fn team(live: Live) -> Mutex<Store> {
        fn copy(a: &Path, b: &Path) {
            fs::create_dir_all(b).unwrap();
            for e in fs::read_dir(a).unwrap().flatten() {
                let to = b.join(e.file_name());
                if e.path().is_dir() { copy(&e.path(), &to) } else { fs::write(to, fs::read(e.path()).unwrap()).unwrap() }
            }
        }
        let d = temp();
        copy(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixture"), &d);
        load(d, live)
    }

    #[test]
    fn a_question_shows_before_the_status_does() {
        let d = temp();
        let ask = |id: &str| rec("assistant", json!([{"type": "tool_use", "id": id, "name": "AskUserQuestion", "input": {}}]), json!({}));
        let hand = rec("assistant", json!([{"type": "tool_use", "id": "h", "name": "SubagentHandback", "input": {"message": "NEEDS USER: Red or blue?"}}]), json!({}));
        fs::write(d.join("p/s4.jsonl"), rec("user", json!("Go"), json!({})) + "\n" + &ask("q") + "\n").unwrap();
        fs::create_dir_all(d.join("p/s4/subagents")).unwrap();
        fs::write(d.join("p/s4/subagents/agent-a.jsonl"), hand + "\n").unwrap();
        let at = |started| Ok(vec![LiveSession { session: "s4".into(), pid: Some(1), status: "busy".into(), started, ..Default::default() }]);
        let s = load(d.clone(), at(1));
        let v = s.lock().unwrap().view("s4").unwrap();
        assert_eq!((v.status.state, v.helpers[0].status.state), (State::Needs, State::Needs));
        // Claude was started again since: nobody waits for that answer any more.
        s.lock().unwrap().set_live(at(now() + 60_000));
        let v = s.lock().unwrap().view("s4").unwrap();
        assert_eq!((v.status.state, v.helpers[0].status.state), (State::Working, State::Done));
        fs::remove_dir_all(d).unwrap();
    }

    fn live(pid: Option<u32>, st: &str, state: &str, waiting: &str) -> Live {
        Ok(vec![LiveSession { session: TEAM.into(), pid, status: st.into(), state: state.into(), waiting_for: waiting.into(), ..Default::default() }])
    }

    #[test]
    fn finds_a_real_team() {
        let s = team(Ok(vec![]));
        let s = s.lock().unwrap();
        let v = s.view(TEAM).unwrap();
        let mut names: Vec<_> = v.helpers.iter().map(|h| h.name.as_str()).collect();
        names.sort();
        assert_eq!(names, ["Engineer", "Reviewer", "Tester"]);
        let e = v.helpers.iter().find(|h| h.name == "Engineer").unwrap();
        assert_eq!((e.task.as_str(), e.depth, e.status.state), ("engineer task", 1, State::Done));
        let ev = s.events(TEAM, &e.id, 100);
        assert!(matches!(&ev[1].kind, Kind::Step(s) if s.output == "engineer working"));
        assert_eq!(v.project, "proj");
    }

    #[test]
    fn status_follows_claude_code() {
        let of = |l: Live| team(l).lock().unwrap().view(TEAM).unwrap().status.state;
        assert_eq!(of(live(Some(1), "waiting", "", "permission prompt")), State::Needs);
        assert_eq!(of(live(Some(1), "busy", "", "")), State::Working);
        assert_eq!(of(live(Some(1), "idle", "", "")), State::Ready);
        assert_eq!(of(live(None, "", "blocked", "")), State::Needs);
        assert_eq!(of(live(None, "", "failed", "")), State::Failed);
        assert_eq!(of(Ok(vec![])), State::Closed);
    }

    #[test]
    fn agents_from_an_earlier_run_are_not_working() {
        let d = temp();
        fs::create_dir_all(d.join("p/s3/subagents")).unwrap();
        fs::write(d.join("p/s3.jsonl"), rec("user", json!("Go"), json!({})) + "\n").unwrap();
        fs::write(d.join("p/s3/subagents/agent-a.jsonl"), rec("user", json!("Work"), json!({"isSidechain": true, "agentId": "a"})) + "\n").unwrap();
        let of = |started: i64| {
            let l = LiveSession { session: "s3".into(), pid: Some(1), started, status: "idle".into(), ..Default::default() };
            load(d.clone(), Ok(vec![l])).lock().unwrap().view("s3").unwrap().helpers[0].status.state
        };
        assert_eq!(of(now() - 60_000), State::Working);
        assert_eq!(of(now() + 60_000), State::Stopped);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn follows_a_growing_file() {
        let d = temp();
        let f = d.join("p").join("s1.jsonl");
        let line = rec("user", json!("नमस्ते दुनिया"), json!({})) + "\n";
        let cut = line.find("दुनिया").unwrap() + 1; // inside a letter
        fs::write(&f, &line.as_bytes()[..cut]).unwrap();
        let s = load(d.clone(), Ok(vec![]));
        assert!(s.lock().unwrap().events("s1", MAIN, 9).is_empty());
        let mut h = fs::OpenOptions::new().append(true).open(&f).unwrap();
        h.write_all(&line.as_bytes()[cut..]).unwrap();
        Store::scan(&s);
        assert!(matches!(&s.lock().unwrap().events("s1", MAIN, 9)[0].kind, Kind::Prompt(p) if p == "नमस्ते दुनिया"));
        assert_eq!(s.lock().unwrap().view("s1").unwrap().project, "shop");
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn long_history_keeps_first_prompt_and_recent_part() {
        let d = temp();
        let big = rec("assistant", json!([{"type":"text","text":"x".repeat(5000)}]), json!({})) + "\n";
        let text = rec("user", json!("The first prompt"), json!({})) + "\n" + &big.repeat(2000) + &rec("assistant", json!([{"type":"text","text":"last"}]), json!({})) + "\n";
        fs::write(d.join("p").join("s2.jsonl"), text).unwrap();
        let s = load(d.clone(), Ok(vec![]));
        let s = s.lock().unwrap();
        assert_eq!(s.view("s2").unwrap().title, "The first prompt");
        assert!(matches!(&s.events("s2", MAIN, 1)[0].kind, Kind::Say(t) if t == "last"));
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn names() {
        assert_eq!(project_of("D:\\My Work\\shop\\.claude\\worktrees\\fix-1", "f"), ("D:\\My Work\\shop".into(), "shop".into()));
        assert_eq!(project_of("/home/me/shop", "f").1, "shop");
        assert_eq!(project_of("", "f").1, "f");
        assert_eq!(role_name("code-reviewer"), "Code reviewer");
        assert_eq!(role_name("plugin:qa_tester"), "QA tester");
        assert_eq!(role_name(""), "Agent");
        assert_eq!(title("", "general-purpose", "Build front-end page"), "Build front-end page");
        assert_eq!(title("", "general-purpose", ""), "General purpose");
        assert_eq!(title("", "code-reviewer", "Check it"), "Code reviewer");
        assert_eq!(title("tester", "general-purpose", "Check it"), "Tester");
        assert_eq!(short("D:\\a\\b\\src\\cart.js"), "src/cart.js");
        assert_eq!(short("npm test\nmore"), "npm test");
    }
}
