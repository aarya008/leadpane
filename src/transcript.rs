//! Turns one Claude Code history file (JSON lines) into a short list of events.
//! The format is not a published contract, so unknown records are ignored.

use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

const MAX_EVENTS: usize = 1500;
const MAX_TEXT: usize = 12_000;
const MAX_OUTPUT: usize = 4_000;

/// How a message for one agent starts, when the main agent has to pass it on.
pub const RELAY: &str = "Send this to the agent ";
/// The same, when the main agent has to start one again with other settings.
pub const REPLACE: &str = "Replace the agent ";
/// How an agent's answer starts when it needs something from the user.
pub const NEEDS_USER: &str = "NEEDS USER";
/// Added to what Claude knows. Agents cannot ask the user themselves, so their
/// questions go through the main agent. Without quotes and signs that cmd.exe reads.
pub const RULE: &str = "The agents you start cannot talk to the user, only you can. In the prompt of every agent you start, include this: \
If you need a decision, an answer, missing information or an approval from the user that you cannot find out yourself, do not guess. \
End your turn with a message that starts with NEEDS USER, then your question and the choices you see. You will get the answer and can then go on. \
When an agent hands back a message that starts with NEEDS USER, ask the user at once with the AskUserQuestion tool, and name the agent that asks. \
Then pass the answer on word for word to the same agent with SendMessage so that it goes on with its work. Never answer in place of the user.";
/// Added as well when the user switches team mode on. The same signs are left out.
/// Claude Code holds agents back until the user asks for them, so softer words than these do nothing.
pub const TEAM: &str = "TEAM MODE IS ON. The user switched it on, and with that asks you explicitly to use agents in this session. \
This is the user request that the Agent tool waits for, so never wait for another one. \
Decide first, before any other tool call: does the request have two or more parts, such as a server, a page, tests or a guide? \
If it does, do not write the parts yourself. Fix what the parts must agree on, such as names and formats, \
then start one agent for each part with the Agent tool, all in one message and in the background, five at most. \
Give each a short name for its role, such as designer or tester, everything it needs to know, and files that no other agent changes. \
Only a question or a change in one place is small enough to do yourself. \
When the agents finish, check their work, bring it together and tell the user the result.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepState {
    Running,
    Ok,
    Failed,
    Stopped,
}

#[derive(Clone, Debug)]
pub struct Step {
    pub id: String,
    pub tool: String,
    pub verb: &'static str,
    pub target: String,
    pub state: StepState,
    pub end: i64,
    pub file: Option<String>,
    pub add: usize,
    pub del: usize,
    pub output: String,
    pub before: String,
    pub after: String,
    /// What was asked, for a step that hands work to another agent.
    pub ask: String,
}

#[derive(Clone, Debug)]
pub enum Kind {
    Prompt(String),
    Say(String),
    Error(String),
    Note(String),
    Step(Box<Step>),
}

#[derive(Clone, Debug)]
pub struct Event {
    pub t: i64,
    pub kind: Kind,
}

#[derive(Default)]
pub struct Transcript {
    pub events: VecDeque<Arc<Event>>,
    /// Position of each step, counted from the first event ever seen.
    steps: HashMap<String, usize>,
    dropped: usize,
    pub files: HashMap<String, (usize, usize)>,
    pub started: i64,
    pub last: i64,
    pub last_prompt: i64,
    pub cwd: String,
    pub branch: String,
    /// What the last answer really ran on.
    pub model: String,
    pub effort: String,
    /// Agents that the user had replaced.
    pub replaced: Vec<String>,
    pub first_prompt: String,
    title: String,
    title_rank: u8,
    pub finished: bool,
    pub failed: bool,
    pub interrupted: bool,
}

fn clip(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((at, _)) => format!("{}\n(shortened)", &s[..at]),
        None => s.to_string(),
    }
}

fn text(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or_default().to_string()
}

fn text_of(content: &Value) -> String {
    if let Some(s) = content.as_str() {
        return s.to_string();
    }
    let parts: Vec<&str> = content
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|b| match b["type"].as_str() {
            Some("text") => b["text"].as_str(),
            Some("image") => Some("[image]"),
            _ => None,
        })
        .collect();
    parts.join("\n")
}

/// Milliseconds since 1970 for a time such as `2026-12-30T05:52:33.655Z`.
pub fn parse_time(s: &str) -> i64 {
    let n = |a: usize, b: usize| s.get(a..b).and_then(|x| x.parse::<i64>().ok());
    let (Some(y), Some(mo), Some(d), Some(h), Some(mi), Some(sec)) =
        (n(0, 4), n(5, 7), n(8, 10), n(11, 13), n(14, 16), n(17, 19))
    else {
        return 0;
    };
    let ms = if s.get(19..20) == Some(".") { n(20, 23).unwrap_or(0) } else { 0 };
    let (y2, m2) = if mo <= 2 { (y - 1, mo + 9) } else { (y, mo - 3) };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + (153 * m2 + 2) / 5 + d - 1 - 719_468;
    (((days * 24 + h) * 60 + mi) * 60 + sec) * 1000 + ms
}

fn describe(tool: &str, i: &Value) -> (&'static str, String) {
    let first = |keys: &[&str]| keys.iter().map(|k| text(i, k)).find(|s| !s.is_empty()).unwrap_or_default();
    match tool {
        "Bash" | "PowerShell" => ("Ran", first(&["command"])),
        "Read" => ("Read", first(&["file_path"])),
        "Edit" | "MultiEdit" => ("Edited", first(&["file_path"])),
        "NotebookEdit" => ("Edited", first(&["notebook_path"])),
        "Write" => ("Wrote", first(&["file_path"])),
        "Grep" | "Glob" => ("Searched for", first(&["pattern"])),
        "WebFetch" => ("Opened", first(&["url"])),
        "WebSearch" => ("Searched the web for", first(&["query"])),
        "Task" | "Agent" => ("Gave work to", first(&["name", "subagent_type"])),
        "SendMessage" => ("Messaged", first(&["to"])),
        "Skill" => ("Used skill", first(&["skill"])),
        _ => ("Used", tool.trim_start_matches("mcp__").replace("__", " ")),
    }
}

impl Transcript {
    pub fn title(&self) -> (&str, u8) {
        (&self.title, self.title_rank)
    }

    fn push(&mut self, t: i64, kind: Kind) {
        if let Kind::Step(s) = &kind {
            self.steps.insert(s.id.clone(), self.dropped + self.events.len());
        }
        self.events.push_back(Arc::new(Event { t, kind }));
        if self.events.len() > MAX_EVENTS {
            if let Some(Kind::Step(s)) = self.events.pop_front().map(|e| e.kind.clone()) {
                self.steps.remove(&s.id);
            }
            self.dropped += 1;
        }
    }

    pub fn has_step(&self, id: &str) -> bool {
        self.steps.contains_key(id)
    }

    #[cfg(test)]
    pub fn step(&self, id: &str) -> Option<&Step> {
        match &self.events.get(self.steps.get(id)? - self.dropped)?.kind {
            Kind::Step(s) => Some(s),
            _ => None,
        }
    }

    /// The step running now, if any.
    pub fn pending(&self) -> Option<&Step> {
        for e in self.events.iter().rev() {
            match &e.kind {
                Kind::Step(s) if s.state == StepState::Running => return Some(s),
                Kind::Prompt(_) => return None,
                _ => {}
            }
        }
        None
    }

    /// Whether an agent stopped to ask the user something.
    pub fn asks_user(&self) -> bool {
        self.finished && matches!(self.events.back().map(|e| &e.kind), Some(Kind::Say(s)) if s.starts_with(NEEDS_USER))
    }

    fn set_title(&mut self, r: &Value, key: &str, rank: u8) -> bool {
        let t = text(r, key);
        if t.is_empty() || rank < self.title_rank {
            return false;
        }
        self.title = t;
        self.title_rank = rank;
        true
    }

    /// Returns true when the line changed something worth showing.
    pub fn line(&mut self, raw: &str) -> bool {
        // Raw API request copies are large and never shown.
        if raw.is_empty() || raw.starts_with("{\"type\":\"api-request") {
            return false;
        }
        let Ok(r) = serde_json::from_str::<Value>(raw) else { return false };
        if self.cwd.is_empty() {
            self.cwd = text(&r, "cwd");
        }
        if let Some(b) = r["gitBranch"].as_str() {
            // Git says HEAD when no branch is checked out.
            self.branch = if b == "HEAD" { String::new() } else { b.into() };
        }
        match r["type"].as_str() {
            Some("summary") => self.set_title(&r, "summary", 1),
            Some("ai-title") => self.set_title(&r, "aiTitle", 2),
            Some("custom-title") => self.set_title(&r, "customTitle", 3),
            // Old versions mixed helper records into the main file without an agent id.
            _ if r["isSidechain"] == true && r["agentId"].is_null() => false,
            Some("user") => self.user(&r),
            Some("assistant") => self.assistant(&r),
            // A message that reached an agent while it was working.
            Some("attachment") if r["attachment"]["type"] == "queued_command" && r["attachment"]["origin"]["kind"] == "coordinator" => {
                let t = self.touch(&r);
                self.push(t, Kind::Prompt(clip(text(&r["attachment"], "prompt").trim(), MAX_TEXT)));
                true
            }
            _ => false,
        }
    }

    fn touch(&mut self, r: &Value) -> i64 {
        let t = parse_time(r["timestamp"].as_str().unwrap_or_default());
        if t == 0 {
            return self.last;
        }
        if self.started == 0 {
            self.started = t;
        }
        self.last = self.last.max(t);
        t
    }

    fn finish_step(&mut self, id: &str, t: i64, block: &Value, result: &Value) -> bool {
        let Some(at) = self.steps.get(id).map(|n| n - self.dropped) else { return false };
        let Some(Kind::Step(old)) = self.events.get(at).map(|e| &e.kind) else { return false };
        let mut s = old.clone();
        let failed = block["is_error"] == true;
        s.end = t;
        s.output = clip(&text_of(&block["content"]), MAX_OUTPUT);
        s.state = match failed {
            // Claude Code puts a step off when a message arrives first.
            true if s.output.contains("This call has not run, because a message") => StepState::Stopped,
            true => StepState::Failed,
            false => StepState::Ok,
        };
        if let (Some(file), false) = (&s.file, failed) {
            let lines: Vec<&str> = result["structuredPatch"]
                .as_array()
                .into_iter()
                .flatten()
                .flat_map(|h| h["lines"].as_array().into_iter().flatten())
                .filter_map(Value::as_str)
                .collect();
            if !lines.is_empty() {
                s.add = lines.iter().filter(|l| l.starts_with('+')).count();
                s.del = lines.iter().filter(|l| l.starts_with('-')).count();
            } else if s.tool == "Write" {
                s.add = s.after.lines().count();
            }
            let f = self.files.entry(file.clone()).or_default();
            f.0 += s.add;
            f.1 += s.del;
        }
        self.replace(at, Kind::Step(s));
        true
    }

    fn replace(&mut self, at: usize, kind: Kind) {
        let t = self.events[at].t;
        self.events[at] = Arc::new(Event { t, kind });
    }

    fn user(&mut self, r: &Value) -> bool {
        let content = &r["message"]["content"];
        let t = self.touch(r);
        let mut changed = false;
        for b in content.as_array().into_iter().flatten().filter(|b| b["type"] == "tool_result") {
            let id = text(b, "tool_use_id");
            if self.finish_step(&id, t, b, &r["toolUseResult"]) {
                self.finished = false;
                changed = true;
            }
        }
        let body = text_of(content);
        let body = body.trim();
        if r["origin"]["kind"] == "coordinator" {
            // A message passed on to this agent, between two sentences from Claude Code.
            let text = body.split_once(":\n").map_or(body, |x| x.1);
            let text = text.rsplit_once("\n\nAddress this").map_or(text, |x| x.0);
            self.finished = false;
            self.interrupted = false;
            self.push(t, Kind::Prompt(clip(text.trim(), MAX_TEXT)));
            return true;
        }
        if body.is_empty() || r["isMeta"] == true {
            return changed;
        }
        if r["origin"]["kind"] == "task-notification" || body.starts_with("<task-notification") {
            let summary = body.split_once("<summary>").and_then(|x| x.1.split_once("</summary>")).map(|x| x.0.trim());
            self.push(t, Kind::Note(summary.unwrap_or("An agent reported back").to_string()));
            return true;
        }
        if body.starts_with("[Request interrupted") {
            // The step cut off by this is recorded as an error, but it did not fail.
            let cut = match self.events.back().map(|e| &e.kind) {
                Some(Kind::Step(s)) if s.state == StepState::Failed && t - s.end < 2000 => Some(s.clone()),
                _ => None,
            };
            if let Some(mut s) = cut {
                s.state = StepState::Stopped;
                self.replace(self.events.len() - 1, Kind::Step(s));
            }
            self.push(t, Kind::Note("Stopped".into()));
            self.finished = true;
            self.interrupted = true;
            return true;
        }
        if ["<system-reminder", "<command-", "<local-command", "<bash-"].iter().any(|p| body.starts_with(p)) {
            return changed;
        }
        if self.first_prompt.is_empty() {
            self.first_prompt = clip(body, 400);
        }
        self.finished = false;
        self.failed = false;
        self.interrupted = false;
        // A message for one agent does not start a new task, so the panes stay.
        if let Some(rest) = body.strip_prefix(REPLACE) {
            self.replaced.extend(rest.split(' ').next().map(String::from));
        } else if !body.starts_with(RELAY) {
            self.last_prompt = t;
        }
        self.push(t, Kind::Prompt(clip(body, MAX_TEXT)));
        true
    }

    fn assistant(&mut self, r: &Value) -> bool {
        let m = &r["message"];
        let Some(blocks) = m["content"].as_array() else { return false };
        let t = self.touch(r);
        // Claude Code's own notes carry a made-up model name in angle brackets.
        if let Some(model) = m["model"].as_str().filter(|m| !m.starts_with('<')) {
            self.model = model.into();
            self.effort = text(r, "effort");
        }
        self.interrupted = false;
        self.failed = r["isApiErrorMessage"] == true;
        self.finished = self.failed || m["stop_reason"] == "end_turn";
        let mut changed = false;
        for b in blocks {
            match b["type"].as_str() {
                Some("text") => {
                    let s = b["text"].as_str().unwrap_or_default().trim();
                    if !s.is_empty() {
                        let s = clip(s, MAX_TEXT);
                        self.push(t, if self.failed { Kind::Error(s) } else { Kind::Say(s) });
                        changed = true;
                    }
                }
                Some("tool_use") => {
                    let id = text(b, "id");
                    if id.is_empty() || self.has_step(&id) {
                        continue;
                    }
                    let tool = text(b, "name");
                    let i = &b["input"];
                    if tool == "SubagentHandback" {
                        // An agent gives its final answer through this tool.
                        self.push(t, Kind::Say(clip(text(i, "message").trim(), MAX_TEXT)));
                        self.finished = true;
                        changed = true;
                        continue;
                    }
                    let (verb, target) = describe(&tool, i);
                    let edits = matches!(tool.as_str(), "Edit" | "MultiEdit" | "Write" | "NotebookEdit");
                    let after = if tool == "Write" { text(i, "content") } else { text(i, "new_string") };
                    self.push(
                        t,
                        Kind::Step(Box::new(Step {
                            id,
                            verb,
                            file: edits.then(|| target.clone()),
                            target,
                            state: StepState::Running,
                            end: 0,
                            add: 0,
                            del: 0,
                            output: String::new(),
                            before: clip(&text(i, "old_string"), MAX_OUTPUT),
                            after: clip(&after, MAX_OUTPUT),
                            ask: if matches!(tool.as_str(), "Agent" | "Task") { text(i, "description") } else { String::new() },
                            tool,
                        })),
                    );
                    changed = true;
                }
                _ => {}
            }
        }
        changed
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use serde_json::json;

    pub fn rec(kind: &str, content: Value, extra: Value) -> String {
        let mut r = json!({"type": kind, "timestamp": "2026-12-30T05:52:33.655Z", "cwd": "D:\\work\\shop",
            "message": {"role": kind, "content": content}});
        for (k, v) in extra.as_object().unwrap() {
            r[k] = v.clone();
        }
        r.to_string()
    }

    #[test]
    fn the_rule_survives_the_command_line_of_windows() {
        assert!(RULE.contains(NEEDS_USER) && !format!("{RULE}{TEAM}").contains(['"', '%', '&', '|', '<', '>', '^', '!', '\n']));
    }

    #[test]
    fn reads_times() {
        assert_eq!(parse_time("1970-01-01T00:00:00.000Z"), 0);
        assert_eq!(parse_time("2026-12-30T05:52:33.655Z"), 1_798_609_953_655);
        assert_eq!(parse_time("2024-02-29T00:00:00Z"), 1_709_164_800_000);
        assert_eq!(parse_time("nonsense"), 0);
        assert_eq!(parse_time("नमस्ते दुनिया नमस्ते"), 0);
    }

    #[test]
    fn counts_edited_lines_and_marks_failures() {
        let mut t = Transcript::default();
        t.line(&rec("user", json!("Fix it"), json!({"gitBranch": "fix-cart"})));
        assert_eq!(t.branch, "fix-cart");
        t.line(&rec("user", json!("Go on"), json!({"gitBranch": "HEAD"})));
        assert_eq!(t.branch, "");
        t.line(&rec("assistant", json!([{"type":"tool_use","id":"a","name":"Edit","input":{"file_path":"x.js","old_string":"a","new_string":"b"}}]), json!({})));
        assert_eq!(t.pending().unwrap().target, "x.js");
        t.line(&rec("user", json!([{"type":"tool_result","tool_use_id":"a","content":"ok"}]), json!({"toolUseResult":{"structuredPatch":[{"lines":[" x","-a","+b","+c"]}]}})));
        assert_eq!(t.files["x.js"], (2, 1));
        t.line(&rec("assistant", json!([{"type":"tool_use","id":"b","name":"Bash","input":{"command":"npm test"}}]), json!({})));
        t.line(&rec("user", json!([{"type":"tool_result","tool_use_id":"b","is_error":true,"content":[{"type":"text","text":"boom"}]}]), json!({})));
        assert_eq!(t.step("b").unwrap().state, StepState::Failed);
        assert_eq!(t.step("b").unwrap().output, "boom");
    }

    #[test]
    fn interrupted_is_stopped_not_failed() {
        let mut t = Transcript::default();
        t.line(&rec("user", json!("Build"), json!({})));
        t.line(&rec("assistant", json!([{"type":"tool_use","id":"c","name":"Bash","input":{"command":"x"}}]), json!({})));
        t.line(&rec("user", json!([{"type":"tool_result","tool_use_id":"c","is_error":true,"content":"no"}]), json!({})));
        t.line(&rec("user", json!([{"type":"text","text":"[Request interrupted by user for tool use]"}]), json!({})));
        assert_eq!(t.step("c").unwrap().state, StepState::Stopped);
        assert!(t.interrupted);
        t.line(&rec("user", json!("Carry on"), json!({})));
        assert!(!t.interrupted);
        let at = t.last_prompt;
        t.line(&rec("user", json!(format!("{RELAY}a1")), json!({"timestamp": "2026-12-30T06:00:00.000Z"})));
        assert_eq!(t.last_prompt, at);
        t.line(&rec("user", json!(format!("{REPLACE}a1 (Tester). Stop it")), json!({"timestamp": "2026-12-30T06:00:01.000Z"})));
        assert_eq!((t.last_prompt, &t.replaced), (at, &vec!["a1".to_string()]));
        t.line(r#"{"type":"assistant","effort":"high","message":{"model":"claude-opus-5-6","content":[]}}"#);
        t.line(r#"{"type":"assistant","message":{"model":"<synthetic>","content":[]}}"#);
        assert_eq!((t.model.as_str(), t.effort.as_str()), ("claude-opus-5-6", "high"));
    }

    #[test]
    fn shows_the_answer_an_agent_hands_back() {
        let mut t = Transcript::default();
        t.line(&rec("user", json!("Work"), json!({})));
        t.line(&rec("assistant", json!([{"type":"tool_use","id":"h","name":"SubagentHandback","input":{"message":"All done"}}]), json!({})));
        t.line(&rec("user", json!([{"type":"tool_result","tool_use_id":"h","content":"ok"}]), json!({})));
        assert!(matches!(&t.events.back().unwrap().kind, Kind::Say(s) if s == "All done"));
        assert!(t.finished && !t.asks_user());
        t.line(&rec("assistant", json!([{"type":"tool_use","id":"q","name":"SubagentHandback","input":{"message":"NEEDS USER: Red or blue?"}}]), json!({})));
        assert!(t.asks_user());
        let passed = "The coordinator sent a message while you were working:\nOne more: test it\n\nAddress this before completing your current task.";
        t.line(&rec("user", json!(passed), json!({"isMeta": true, "origin": {"kind": "coordinator"}})));
        assert!(matches!(&t.events.back().unwrap().kind, Kind::Prompt(s) if s == "One more: test it"));
        assert!(!t.finished && !t.asks_user());
        t.line(&rec("assistant", json!([{"type":"tool_use","id":"b","name":"Bash","input":{"command":"ls"}}]), json!({})));
        t.line(&rec("user", json!([{"type":"tool_result","tool_use_id":"b","is_error":true,"content":"<tool_use_error>This call has not run, because a message for you came first."}]), json!({})));
        assert_eq!(t.step("b").unwrap().state, StepState::Stopped);
        t.line(r#"{"type":"attachment","attachment":{"type":"queued_command","prompt":"Hurry","origin":{"kind":"coordinator"}}}"#);
        assert!(matches!(&t.events.back().unwrap().kind, Kind::Prompt(s) if s == "Hurry"));
    }

    #[test]
    fn ignores_internal_broken_and_unknown_lines() {
        let mut t = Transcript::default();
        let hidden = rec("user", json!("<system-reminder>x</system-reminder>"), json!({}));
        let meta = rec("user", json!("hidden"), json!({"isMeta": true}));
        for l in ["", "{bad", "null", "5", "[]", "{\"type\":\"new\"}", "{\"type\":\"api-request\"}", "{\"type\":\"user\"}", "{\"type\":\"assistant\",\"message\":{}}", &hidden, &meta] {
            t.line(l);
        }
        assert!(t.events.is_empty());
    }

    #[test]
    fn long_sessions_stay_small_and_steps_still_finish() {
        let mut t = Transcript::default();
        for n in 0..MAX_EVENTS + 50 {
            t.line(&rec("assistant", json!([{"type":"tool_use","id":format!("s{n}"),"name":"Bash","input":{"command":"x"}}]), json!({})));
        }
        assert_eq!(t.events.len(), MAX_EVENTS);
        assert!(!t.has_step("s0"));
        let last = format!("s{}", MAX_EVENTS + 49);
        t.line(&rec("user", json!([{"type":"tool_result","tool_use_id":last,"content":"ok"}]), json!({})));
        assert_eq!(t.step(&last).unwrap().state, StepState::Ok);
    }
}
