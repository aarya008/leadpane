//! What is on screen, which pane has the keyboard, and what each key does.

use crate::keys::encode;
use crate::store::{AGENT_ASKS, AgentView, MAIN, SessionView, State, Status, Store, project_of, projects};
use crate::term::Term;
use crate::transcript::{RELAY, REPLACE};
use crate::Msg;
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};
use std::collections::HashMap;
use std::path::Path;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const MIN_W: u16 = 34;
pub const MIN_H: u16 = 7;
const SIDE: u16 = 32;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sel {
    /// The start screen, with no session on it.
    Home,
    /// Every agent that is working, in all projects.
    All,
    Session(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PaneKey {
    pub session: String,
    pub agent: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Focus {
    Side,
    Pane(PaneKey),
}

pub enum Row {
    All,
    Project(String),
    Session(String),
    Gap,
}

pub enum Dialog {
    /// `pick` counts within the folders that match the input.
    New { input: String, pick: Option<usize>, folders: Vec<String>, error: String, team: bool },
    /// Effort and model for one agent, as places in `CHOICES`. None is something not listed there.
    Tune { to: PaneKey, name: String, was: [Option<usize>; 2], pick: [Option<usize>; 2], row: usize },
    Close { session: String },
    Quit,
    Help,
}

/// The effort levels and models that Claude Code accepts for an agent.
pub const CHOICES: [&[&str]; 2] = [&["low", "medium", "high", "xhigh", "max"], &["haiku", "sonnet", "opus", "fable"]];

/// Colours for agent names, all readable under black text. Yellow, green and red are left out: they mean a state.
pub const COLORS: [u8; 10] = [183, 111, 80, 216, 175, 180, 146, 218, 109, 251];

/// A message on its way to an agent. It is in Claude's prompt but not sent yet.
struct Outgoing {
    to: PaneKey,
    /// The end of the message, and how often it was on screen before.
    tail: String,
    before: usize,
    folded: usize,
    since: Instant,
    done: &'static str,
}

/// Claude Code shows this in its prompt in place of a long text.
const FOLDED: &str = "[Pasted text";

pub struct App {
    pub store: Arc<Mutex<Store>>,
    pub tx: Sender<Msg>,
    pub sessions: Vec<SessionView>,
    pub terms: Vec<Term>,
    pub sel: Sel,
    pub focus: Focus,
    pub zoom: bool,
    /// The session list is on screen.
    pub list: bool,
    pub earlier: bool,
    pub scroll: HashMap<PaneKey, usize>,
    /// What is typed in each agent's prompt box.
    pub drafts: HashMap<PaneKey, String>,
    /// The colour of each agent's name, as a place in `COLORS`.
    pub colors: HashMap<PaneKey, usize>,
    outgoing: Option<Outgoing>,
    pub dialog: Option<Dialog>,
    pub flash: Option<(String, Instant)>,
    pub ready: bool,
    pub quit: bool,
    pub bell: bool,
    /// Sessions that asked or finished while nobody looked, newest last.
    pub unread: Vec<String>,
    /// The user is in another window.
    away: bool,
    /// The last status came without an answer from Claude Code.
    guess: bool,
    pub side: Rect,
    pub panes: Vec<(PaneKey, Rect)>,
    pub hidden: usize,
    pub side_top: usize,
    version: u64,
}

/// Splits an area into the grid whose cells have the most useful shape.
pub fn grid(area: Rect, n: usize) -> Vec<Rect> {
    if n == 0 || area.width == 0 || area.height == 0 {
        return vec![];
    }
    let max_cols = (area.width / MIN_W).max(1) as usize;
    let max_rows = (area.height / MIN_H).max(1) as usize;
    let n = n.min(max_cols * max_rows);
    let cols = (1..=max_cols.min(n))
        .filter(|c| n.div_ceil(*c) <= max_rows)
        .min_by_key(|c| {
            let (w, h) = (area.width as i32 / *c as i32, area.height as i32 / n.div_ceil(*c) as i32);
            (w - 4 * h).abs()
        })
        .unwrap_or(1);
    let rows = n.div_ceil(cols);
    let cut = |total: u16, parts: usize, i: usize| (total as usize * i / parts) as u16;
    (0..n)
        .map(|i| {
            let (r, c) = (i / cols, i % cols);
            let in_row = if r == rows - 1 { n - r * cols } else { cols };
            let (x0, x1) = (cut(area.width, in_row, c), cut(area.width, in_row, c + 1));
            let (y0, y1) = (cut(area.height, rows, r), cut(area.height, rows, r + 1));
            Rect::new(area.x + x0, area.y + y0, x1 - x0, y1 - y0)
        })
        .collect()
}

impl App {
    pub fn new(store: Arc<Mutex<Store>>, tx: Sender<Msg>) -> Self {
        App {
            store,
            tx,
            sessions: vec![],
            terms: vec![],
            sel: Sel::Home,
            focus: Focus::Side,
            zoom: false,
            list: false,
            earlier: false,
            scroll: HashMap::new(),
            drafts: HashMap::new(),
            colors: HashMap::new(),
            outgoing: None,
            dialog: None,
            flash: None,
            ready: false,
            quit: false,
            bell: false,
            unread: vec![],
            away: false,
            guess: false,
            side: Rect::default(),
            panes: vec![],
            hidden: 0,
            side_top: 0,
            version: u64::MAX,
        }
    }

    pub fn say(&mut self, text: impl Into<String>) {
        self.flash = Some((text.into(), Instant::now()));
    }

    // ---- Data

    /// Takes in what changed. Returns true when the screen should be redrawn.
    pub fn refresh(&mut self) -> bool {
        let mut dirty = false;
        if let (Focus::Pane(k), false) = (&self.focus, self.away) {
            self.unread.retain(|id| *id != k.session);
        }
        dirty |= self.finish_message();
        for i in 0..self.terms.len() {
            if self.terms[i].check() {
                self.store.lock().unwrap().closed(&self.terms[i].session);
                self.say("Claude closed. Press Enter in its pane to continue the conversation.");
                dirty = true;
            }
        }
        if self.flash.as_ref().is_some_and(|f| f.1.elapsed() > Duration::from_secs(6)) {
            self.flash = None;
            dirty = true;
        }
        let store = self.store.clone();
        let store = store.lock().unwrap();
        if store.version == self.version && !dirty {
            return false;
        }
        self.version = store.version;
        self.ready = store.ready;
        for t in &mut self.terms {
            if let Some(now) = t.pid.and_then(|p| store.session_of_pid(p))
                && now != t.session
            {
                let was = std::mem::replace(&mut t.session, now.clone());
                if self.sel == Sel::Session(was.clone()) {
                    self.sel = Sel::Session(now.clone());
                }
                if let Focus::Pane(k) = &mut self.focus
                    && k.session == was
                {
                    k.session = now;
                }
            }
        }
        let mut views = store.views();
        for t in &self.terms {
            match views.iter_mut().find(|v| v.id == t.session) {
                Some(v) => {
                    v.open = !t.closed;
                    if v.status.state == State::Closed && !t.closed {
                        v.status = Status { state: State::Ready, label: "Ready" };
                        v.main.status = v.status.clone();
                    }
                }
                None => views.insert(0, fresh(t)),
            }
        }
        let was = |id: &str| self.sessions.iter().find(|s| s.id == id).map(|s| s.status.state);
        let guess = store.problem().is_some();
        for v in &views {
            let (before, state) = (was(&v.id), v.status.state);
            if before == Some(state) {
                continue;
            }
            let asks = state == State::Needs && !self.typing_in(&v.id);
            // A question is heard even by someone who looks at its pane.
            self.bell |= state == State::Needs && self.follows(&v.id);
            let ended = matches!(before, Some(State::Working | State::Waiting)) && matches!(state, State::Ready | State::Done | State::Failed);
            self.unread.retain(|id| *id != v.id);
            // A guessed status ends when Claude Code answers again, not when the work does.
            if self.follows(&v.id) && (asks || (ended && !guess && !self.guess && !self.watching(&v.id))) {
                self.unread.push(v.id.clone());
                self.bell = true;
            }
        }
        for v in &mut views {
            self.mark_asker(v);
            for h in &v.helpers {
                self.give_color(PaneKey { session: v.id.clone(), agent: h.id.clone() });
            }
        }
        self.guess = guess;
        self.unread.retain(|id| views.iter().any(|v| v.id == *id));
        self.sessions = views;
        if let Sel::Session(id) = &self.sel
            && !self.sessions.iter().any(|s| s.id == *id)
        {
            self.home();
        }
        true
    }

    /// Claude Code does not report which agent wants permission, but its question shows the step.
    fn mark_asker(&self, v: &mut SessionView) {
        let Some(t) = self.term(&v.id).filter(|_| v.status.label == AGENT_ASKS) else { return };
        let shown = |h: &AgentView| {
            let step = h.now.split_once(' ').map_or("", |s| s.1);
            !step.is_empty() && (t.count(step) > 0 || t.count(&step.replace('/', "\\")) > 0)
        };
        if let Some(h) = v.helpers.iter_mut().find(|h| h.status.state == State::Working && shown(h)) {
            h.status = Status { state: State::Needs, label: "Asks you" };
        }
    }

    /// Picks a colour at random that no other agent of the session has, while there are enough.
    fn give_color(&mut self, k: PaneKey) {
        if self.colors.contains_key(&k) {
            return;
        }
        let mut uses = [0; COLORS.len()];
        self.colors.iter().filter(|c| c.0.session == k.session).for_each(|c| uses[*c.1] += 1);
        let least = uses.iter().min().copied().unwrap_or(0);
        let free: Vec<usize> = (0..COLORS.len()).filter(|i| uses[*i] == least).collect();
        self.colors.insert(k, free[uuid::Uuid::new_v4().as_u128() as usize % free.len()]);
    }

    /// Whether news of a session belongs on this screen. Work in other terminals
    /// stays out of the way until the user asks to see it.
    fn follows(&self, session: &str) -> bool {
        self.list || self.sel == Sel::All || self.sel == Sel::Session(session.into()) || self.term(session).is_some()
    }

    /// How many sessions need the user.
    pub fn asks(&self) -> usize {
        self.sessions.iter().filter(|s| s.status.state == State::Needs && self.follows(&s.id)).count()
    }

    fn watching(&self, session: &str) -> bool {
        !self.away && matches!(&self.focus, Focus::Pane(k) if k.session == session)
    }

    fn typing_in(&self, session: &str) -> bool {
        self.watching(session) && self.focused_term().is_some()
    }

    pub fn session(&self, id: &str) -> Option<&SessionView> {
        self.sessions.iter().find(|s| s.id == id)
    }

    pub fn term(&self, session: &str) -> Option<&Term> {
        self.terms.iter().find(|t| t.session == session)
    }

    pub fn agent(&self, k: &PaneKey) -> Option<&AgentView> {
        let s = self.session(&k.session)?;
        if k.agent == MAIN { Some(&s.main) } else { s.helpers.iter().find(|h| h.id == k.agent) }
    }

    /// The terminal that takes the keyboard now.
    fn focused_term(&self) -> Option<&Term> {
        match &self.focus {
            Focus::Pane(k) if k.agent == MAIN => self.term(&k.session),
            _ => None,
        }
    }

    // ---- Layout

    pub fn rows(&self) -> Vec<Row> {
        let mut projects: Vec<(&str, &str, Vec<&SessionView>)> = vec![];
        for s in &self.sessions {
            match projects.iter_mut().find(|p| p.0 == s.folder) {
                Some(p) => p.2.push(s),
                None => projects.push((&s.folder, &s.project, vec![s])),
            }
        }
        projects.sort_by_key(|p| !p.2.iter().any(|s| s.open));
        let mut rows = vec![Row::All];
        for (_, name, mut list) in projects {
            list.sort_by_key(|s| !s.open);
            rows.push(Row::Gap);
            rows.push(Row::Project(name.to_string()));
            rows.extend(list.into_iter().map(|s| Row::Session(s.id.clone())));
        }
        rows
    }

    fn helper_panes(&self, s: &SessionView) -> Vec<(PaneKey, bool, i64)> {
        s.helpers
            .iter()
            .filter(|h| self.earlier || h.status.state.active() || (h.last >= s.last_prompt && !s.replaced.contains(&h.id)))
            // One that asks is shown before any other.
            .map(|h| (PaneKey { session: s.id.clone(), agent: h.id.clone() }, h.status.state.active(), if h.status.state == State::Needs { i64::MAX } else { h.last }))
            .collect()
    }

    /// Places every pane and tells the terminals their size.
    pub fn arrange(&mut self, area: Rect) {
        let body = Rect { height: area.height.saturating_sub(1), ..area };
        let side_w = if !self.list { 0 } else if area.width < 80 { SIDE.min(area.width / 3) } else { SIDE };
        self.side = Rect { width: side_w, ..body };
        let main = Rect { x: body.x + side_w, width: body.width - side_w, ..body };
        let head = |s: &SessionView| PaneKey { session: s.id.clone(), agent: MAIN.into() };
        let mut placed = vec![];
        self.hidden = 0;
        match &self.sel {
            Sel::Home => {}
            Sel::Session(id) => {
                if let Some(s) = self.session(id) {
                    let helpers = self.helper_panes(s);
                    let (big, rest) = match (helpers.is_empty(), main.width >= 2 * MIN_W + 20) {
                        (true, _) => (main, Rect::default()),
                        // The conversation keeps the left half, its agents tile the rest.
                        (_, true) => {
                            let w = main.width / 2;
                            (Rect { width: w, ..main }, Rect { x: main.x + w, width: main.width - w, ..main })
                        }
                        _ => {
                            // A question from Claude with a few choices fits.
                            let h = main.height * 3 / 5;
                            (Rect { height: h, ..main }, Rect { y: main.y + h, height: main.height - h, ..main })
                        }
                    };
                    placed.push((head(s), big));
                    let cells = grid(rest, helpers.len());
                    self.hidden = helpers.len() - cells.len();
                    placed.extend(choose(helpers, cells.len()).into_iter().zip(cells));
                }
            }
            Sel::All => {
                let mut all = vec![];
                for s in self.sessions.iter().filter(|s| s.open) {
                    all.push((head(s), true, i64::MAX));
                    all.extend(self.helper_panes(s).into_iter().filter(|h| h.1));
                }
                let cells = grid(main, all.len());
                self.hidden = all.len() - cells.len();
                placed.extend(choose(all, cells.len()).into_iter().zip(cells));
            }
        }
        if let Focus::Pane(k) = &self.focus {
            match placed.iter().position(|p| p.0 == *k) {
                Some(i) if self.zoom => {
                    placed = vec![(placed[i].0.clone(), main)];
                    self.hidden = 0;
                }
                Some(_) => {}
                None => {
                    self.zoom = false;
                    self.focus = placed.first().map_or(Focus::Side, |p| Focus::Pane(p.0.clone()));
                }
            }
        } else if let (false, Some(p)) = (self.list, placed.first()) {
            self.focus = Focus::Pane(p.0.clone());
        }
        for (k, r) in &placed {
            if k.agent == MAIN
                && let Some(t) = self.terms.iter_mut().find(|t| t.session == k.session)
            {
                let r = inner(*r);
                t.resize(r.height, r.width);
            }
        }
        self.panes = placed;
        let rows = self.rows();
        let at = rows.iter().position(|r| self.is_selected(r)).unwrap_or(0);
        let room = inner(self.side).height as usize;
        self.side_top = self.side_top.min(at.saturating_sub(1)).max((at + 1).saturating_sub(room)).min(rows.len().saturating_sub(1));
    }

    pub fn is_selected(&self, r: &Row) -> bool {
        match (r, &self.sel) {
            (Row::All, Sel::All) => true,
            (Row::Session(a), Sel::Session(b)) => a == b,
            _ => false,
        }
    }

    // ---- Actions

    fn select(&mut self, r: &Row) {
        match r {
            Row::All => self.sel = Sel::All,
            Row::Session(id) => self.sel = Sel::Session(id.clone()),
            _ => return,
        }
        self.zoom = false;
        self.scroll.clear();
    }

    fn step_side(&mut self, down: bool) {
        let rows = self.rows();
        let at = rows.iter().position(|r| self.is_selected(r)).unwrap_or(0);
        let usable = |r: &&Row| matches!(r, Row::All | Row::Session(_));
        let next = if down { rows[at + 1..].iter().find(usable) } else { rows[..at].iter().rev().find(usable) };
        if let Some(r) = next {
            self.select(r);
        }
    }

    /// Moves to the nearest pane in a direction, as the eye sees it.
    fn go(&mut self, code: KeyCode) {
        if self.zoom {
            self.zoom = false;
            return;
        }
        let from = match &self.focus {
            Focus::Side => self.side,
            Focus::Pane(k) => self.panes.iter().find(|p| p.0 == *k).map_or(self.side, |p| p.1),
        };
        if self.focus == Focus::Side && matches!(code, KeyCode::Up | KeyCode::Down) {
            return self.step_side(code == KeyCode::Down);
        }
        let (cx, cy) = (from.x as i32 * 2 + from.width as i32, from.y as i32 * 2 + from.height as i32);
        let places = self.panes.iter().map(|p| (Focus::Pane(p.0.clone()), p.1)).chain(self.list.then_some((Focus::Side, self.side)));
        let best = places
            .filter(|(f, r)| {
                *f != self.focus
                    && match code {
                        KeyCode::Left => r.right() <= from.x,
                        KeyCode::Right => r.x >= from.right(),
                        KeyCode::Up => r.bottom() <= from.y && r.x < from.right() && r.right() > from.x,
                        _ => r.y >= from.bottom() && r.x < from.right() && r.right() > from.x,
                    }
            })
            .min_by_key(|(f, r)| {
                let (dx, dy) = ((r.x as i32 * 2 + r.width as i32 - cx).abs(), (r.y as i32 * 2 + r.height as i32 - cy).abs());
                let sideways = matches!(code, KeyCode::Left | KeyCode::Right);
                // From the list, go to the top left pane, not the middle one.
                if self.focus == Focus::Side { (r.x as i32, r.y as i32, 0) } else if *f == Focus::Side { (i32::MAX, 0, 0) } else if sideways { (dx, dy * 2, 0) } else { (dy, dx, 0) }
            });
        if let Some((f, _)) = best {
            self.focus = f;
        }
    }

    /// Goes to the session that wants attention most: one that asks, then the latest news.
    fn go_unread(&mut self) {
        let asks = |id: &&String| self.session(id).is_some_and(|s| s.status.state == State::Needs);
        let seen_but_asking = || self.sessions.iter().find(|s| s.status.state == State::Needs && self.follows(&s.id) && !self.watching(&s.id)).map(|s| &s.id);
        let Some(id) = self.unread.iter().rev().find(asks).or_else(seen_but_asking).or(self.unread.last()).cloned() else {
            return self.say("Nothing new. No other session needs you.");
        };
        self.select(&Row::Session(id.clone()));
        self.focus = Focus::Pane(PaneKey { session: id, agent: MAIN.into() });
    }

    pub fn open(&mut self, folder: &str, resume: Option<&str>, team: bool) -> Result<(), String> {
        if !Path::new(folder).is_dir() {
            return Err(format!("There is no folder at {folder}"));
        }
        let t = Term::claude(folder, resume, team, self.tx.clone())?;
        self.terms.retain(|x| x.session != t.session);
        self.sel = Sel::Session(t.session.clone());
        self.focus = Focus::Pane(PaneKey { session: t.session.clone(), agent: MAIN.into() });
        self.zoom = false;
        self.terms.push(t);
        self.version = u64::MAX;
        self.refresh();
        Ok(())
    }

    /// Continues a closed conversation in a pane here.
    fn resume(&mut self, id: &str) {
        let Some(s) = self.session(id) else { return };
        if s.open {
            return self.say("This session is open in its own terminal. Type to it there, or close it there first.");
        }
        let (folder, id) = (s.folder.clone(), s.id.clone());
        let team = self.term(&id).is_some_and(|t| t.team);
        if let Err(e) = self.open(&folder, Some(&id), team) {
            self.say(e);
        }
    }

    /// Whether an agent's pane has a prompt box: its session must run here.
    pub fn can_message(&self, k: &PaneKey) -> bool {
        k.agent != MAIN && self.term(&k.session).is_some_and(|t| !t.closed)
    }

    fn draft(&self, k: &PaneKey) -> String {
        self.drafts.get(k).map(|s| s.trim().to_string()).unwrap_or_default()
    }

    fn message(&mut self, k: &PaneKey) {
        let Some(a) = self.agent(k) else { return };
        // The closing quote also keeps a last backslash from turning Enter into a new line.
        let line = format!("{RELAY}{} ({}) with SendMessage, word for word: \"{}\"", a.id, a.name, self.draft(k));
        self.ask_main(k, line, "Sent. The main agent passes it on.");
    }

    fn tune_dialog(&mut self, k: &PaneKey) {
        let Some(a) = self.agent(k).filter(|_| self.can_message(k)).cloned() else {
            return self.say("This session does not run here, so its agents cannot be changed here.");
        };
        if a.status.state != State::Working && self.draft(k).is_empty() {
            return self.say("This agent is not working. Type what it should do next, then press Alt+M.");
        }
        let was = [CHOICES[0].iter().position(|e| *e == a.effort), CHOICES[1].iter().position(|m| a.model.contains(m))];
        self.dialog = Some(Dialog::Tune { to: k.clone(), name: a.name, was, pick: was, row: 0 });
    }

    /// Claude Code sets effort and model only when an agent starts, so the main
    /// agent starts a new one that takes over.
    fn replace(&mut self, k: &PaneKey, pick: [Option<usize>; 2]) {
        let Some(a) = self.agent(k) else { return };
        let chosen: Vec<String> = ["effort", "model"].iter().zip(CHOICES).zip(pick).filter_map(|((what, all), i)| Some(format!("{what} \"{}\"", all[i?]))).collect();
        let files = self.store.lock().unwrap().files(&k.session, &k.agent);
        let (stop, task) = if a.status.state == State::Working {
            ("Stop it with TaskStop, then start", "the same task, and tell it to check what is already done and do the rest")
        } else {
            ("It is not working now. Start", "what the old one did as background")
        };
        let mut line = format!("{REPLACE}{} ({}). {stop} one new background agent with the Agent tool: the same subagent_type and description, {}. Give it {task}.", a.id, a.name, chosen.join(", "));
        if !files.is_empty() {
            line += &format!(" Files the old one changed: {}.", files.join(", "));
        }
        let draft = self.draft(k);
        if !draft.is_empty() {
            line += &format!(" Also give it this instruction, word for word: \"{draft}\"");
        }
        self.ask_main(k, line, "Sent. A new agent takes over with these settings.");
    }

    /// Puts a request about an agent in the main agent's prompt. Claude Code has no
    /// other way in from outside, so the main agent carries it out.
    fn ask_main(&mut self, k: &PaneKey, line: String, done: &'static str) {
        let Some(t) = self.term(&k.session) else { return };
        if self.outgoing.is_some() {
            return self.say("The last message is still on its way.");
        }
        if self.session(&k.session).is_some_and(|s| s.status.state == State::Needs) {
            return self.say("Claude is waiting for your answer in the main pane. Answer it first.");
        }
        if t.unsent {
            return self.say("The main pane has text you did not send. Send it, or clear it with Ctrl+U there.");
        }
        let tail: String = line.chars().rev().take(24).collect::<Vec<_>>().into_iter().rev().collect();
        let sent = Outgoing { to: k.clone(), before: t.count(&tail), folded: t.count(FOLDED), tail, since: Instant::now(), done };
        t.paste(&line);
        self.outgoing = Some(sent);
    }

    /// Presses Enter once the message is really in the prompt. If a question from
    /// Claude is on screen instead, Enter would answer it, so nothing is pressed.
    fn finish_message(&mut self) -> bool {
        let Some(o) = &self.outgoing else { return false };
        let Some(t) = self.term(&o.to.session).filter(|t| !t.closed) else {
            self.outgoing = None;
            return true;
        };
        let asks = self.session(&o.to.session).is_some_and(|s| s.status.state == State::Needs);
        if !asks && (t.count(&o.tail) > o.before || t.count(FOLDED) > o.folded) {
            t.send(b"\r");
            let (to, done) = (o.to.clone(), o.done);
            self.drafts.remove(&to);
            self.say(done);
        } else if asks || o.since.elapsed() > Duration::from_secs(3) {
            self.say("Not sent: Claude's prompt was not free. Look at the main pane, then try again.");
        } else {
            return false;
        }
        self.outgoing = None;
        true
    }

    fn new_dialog(&mut self) {
        let root = self.store.lock().unwrap().root.clone();
        let mut folders = projects(&root);
        if folders.is_empty() {
            folders.extend(std::env::current_dir().map(|p| p.display().to_string()));
        }
        self.dialog = Some(Dialog::New { input: String::new(), pick: None, folders, error: String::new(), team: false });
    }

    /// Shows another session that runs here, or the start screen.
    fn home(&mut self) {
        self.focus = Focus::Side;
        self.zoom = false;
        self.sel = self.terms.last().map_or(Sel::Home, |t| Sel::Session(t.session.clone()));
    }

    fn close(&mut self) {
        let id = match (&self.focus, &self.sel) {
            (Focus::Pane(k), _) => k.session.clone(),
            (_, Sel::Session(id)) => id.clone(),
            _ => return,
        };
        match self.terms.iter().position(|t| t.session == id) {
            Some(i) if self.terms[i].closed => {
                self.terms.remove(i);
                self.version = u64::MAX;
                self.home();
            }
            Some(_) => self.dialog = Some(Dialog::Close { session: id }),
            None => self.say("Only sessions started or continued here can be closed here."),
        }
    }

    // ---- Input

    /// Handles everything that arrived together, so pasted text stays one piece.
    pub fn input(&mut self, events: Vec<Event>) {
        // Windows delivers a paste as very fast typing. Enter inside it must not send the prompt.
        let text: String = events.iter().filter_map(typed).collect();
        let only_text = events.iter().all(|e| typed(e).is_some() || matches!(e, Event::Key(k) if k.kind == KeyEventKind::Release));
        if only_text && text.chars().count() > 5 && text.trim_end().contains('\n') && self.dialog.is_none() {
            return self.event(Event::Paste(text));
        }
        for e in events {
            self.event(e);
        }
    }

    fn event(&mut self, e: Event) {
        match e {
            Event::Key(k) if k.kind != KeyEventKind::Release => self.key(k),
            Event::Mouse(m) => self.mouse(m),
            Event::FocusLost => self.away = true,
            Event::FocusGained => self.away = false,
            Event::Paste(s) => match (&mut self.dialog, &self.focus) {
                (Some(Dialog::New { input, pick, .. }), _) => {
                    *input = s.lines().next().unwrap_or_default().trim().trim_matches('"').to_string();
                    *pick = None;
                }
                (None, Focus::Pane(k)) => {
                    let k = k.clone();
                    if self.can_message(&k) {
                        self.drafts.entry(k).or_default().push_str(&s.split_whitespace().collect::<Vec<_>>().join(" "));
                    } else if let Some(t) = self.focused_term() {
                        t.paste(&s);
                        self.typed_in_main(&k.session, true);
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }

    /// Remembers whether Claude's prompt holds text, except while Claude asks a question.
    fn typed_in_main(&mut self, session: &str, unsent: bool) {
        let asks = self.session(session).is_some_and(|s| s.status.state == State::Needs);
        if let Some(t) = self.terms.iter_mut().find(|t| t.session == session) {
            t.unsent = unsent && !asks;
        }
    }

    fn key(&mut self, k: KeyEvent) {
        if self.dialog.is_some() {
            return self.dialog_key(k);
        }
        if k.modifiers.contains(KeyModifiers::ALT) && !k.modifiers.contains(KeyModifiers::CONTROL) {
            match k.code {
                KeyCode::Left | KeyCode::Right | KeyCode::Up | KeyCode::Down => return self.go(k.code),
                KeyCode::Char(c) => match c.to_ascii_lowercase() {
                    'n' => return self.new_dialog(),
                    'w' => return self.close(),
                    'u' => return self.go_unread(),
                    // In the main pane Alt+M is Claude Code's own key.
                    'm' if matches!(&self.focus, Focus::Pane(p) if p.agent != MAIN) => {
                        if let Focus::Pane(p) = self.focus.clone() {
                            self.tune_dialog(&p);
                        }
                        return;
                    }
                    'z' => {
                        self.zoom = !self.zoom && self.focus != Focus::Side;
                        return;
                    }
                    'a' => {
                        self.select(&Row::All);
                        return;
                    }
                    'e' => {
                        self.earlier = !self.earlier;
                        return;
                    }
                    's' => {
                        // Without a pane to go to, the keyboard stays with the start screen.
                        self.list = !self.list;
                        self.focus = Focus::Side;
                        self.zoom = false;
                        return;
                    }
                    'h' => {
                        self.dialog = Some(Dialog::Help);
                        return;
                    }
                    'q' => return self.ask_quit(),
                    c @ '1'..='9' => {
                        if let Some(p) = self.panes.get(c as usize - '1' as usize) {
                            self.focus = Focus::Pane(p.0.clone());
                        }
                        return;
                    }
                    _ => {}
                },
                _ => {}
            }
        }
        match self.focus.clone() {
            Focus::Side => match k.code {
                KeyCode::Enter if !self.list => self.new_dialog(),
                KeyCode::Up | KeyCode::Down | KeyCode::Right if !self.list => {}
                KeyCode::Up | KeyCode::Down => self.step_side(k.code == KeyCode::Down),
                KeyCode::Right => self.go(KeyCode::Right),
                KeyCode::Enter => match self.sel.clone() {
                    Sel::Session(id) if self.term(&id).is_none() && self.session(&id).is_some_and(|s| !s.open) => self.resume(&id),
                    _ => self.go(KeyCode::Right),
                },
                KeyCode::Char('q') | KeyCode::Char('c') if k.code == KeyCode::Char('q') || k.modifiers.contains(KeyModifiers::CONTROL) => self.ask_quit(),
                KeyCode::Char('n') => self.new_dialog(),
                KeyCode::Char('?') => self.dialog = Some(Dialog::Help),
                _ => {}
            },
            Focus::Pane(p) => {
                if let Some(t) = self.focused_term() {
                    if !t.closed {
                        let app = t.parser.lock().unwrap().screen().application_cursor();
                        t.send(&encode(&k, app));
                        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
                        match k.code {
                            KeyCode::Char('u' | 'c') if ctrl => self.typed_in_main(&p.session, false),
                            KeyCode::Enter if k.modifiers.is_empty() => self.typed_in_main(&p.session, false),
                            KeyCode::Char(_) if !ctrl => self.typed_in_main(&p.session, true),
                            _ => {}
                        }
                        return;
                    }
                    if k.code == KeyCode::Enter {
                        let (folder, id, team) = (t.folder.clone(), t.session.clone(), t.team);
                        // A session that never got a prompt has nothing to continue.
                        let used = self.session(&id).is_some_and(|s| s.last > 0);
                        if let Err(e) = self.open(&folder, used.then_some(id.as_str()), team) {
                            self.say(e);
                        }
                        return;
                    }
                }
                if self.can_message(&p) {
                    let ctrl = k.modifiers.contains(KeyModifiers::CONTROL) && !k.modifiers.contains(KeyModifiers::ALT);
                    let draft = self.drafts.entry(p.clone()).or_default();
                    match k.code {
                        KeyCode::Char('u') if ctrl => return draft.clear(),
                        KeyCode::Char(c) if !ctrl && (k.modifiers - KeyModifiers::SHIFT) != KeyModifiers::ALT => return draft.push(c),
                        KeyCode::Backspace => {
                            draft.pop();
                            return;
                        }
                        KeyCode::Enter if !draft.trim().is_empty() => return self.message(&p),
                        _ => {}
                    }
                }
                let page = self.panes.iter().find(|x| x.0 == p).map_or(5, |x| x.1.height.saturating_sub(2) as usize);
                let at = self.scroll.entry(p.clone()).or_default();
                match k.code {
                    KeyCode::Up => *at += 1,
                    KeyCode::Down => *at = at.saturating_sub(1),
                    KeyCode::PageUp => *at += page,
                    KeyCode::PageDown => *at = at.saturating_sub(page),
                    KeyCode::End => *at = 0,
                    KeyCode::Enter if p.agent == MAIN && self.session(&p.session).is_some_and(|s| !s.open) => self.resume(&p.session),
                    KeyCode::Enter => self.zoom = !self.zoom,
                    KeyCode::Esc if self.zoom => self.zoom = false,
                    KeyCode::Esc => self.focus = Focus::Side,
                    KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => self.ask_quit(),
                    KeyCode::Char('q') => self.ask_quit(),
                    KeyCode::Char(_) => {
                        self.say("This session does not run here. Type to it in its own terminal, or continue it here if it is closed.");
                    }
                    _ => {}
                }
            }
        }
    }

    fn ask_quit(&mut self) {
        if self.terms.iter().any(|t| !t.closed) {
            self.dialog = Some(Dialog::Quit);
        } else {
            self.quit = true;
        }
    }

    fn dialog_key(&mut self, k: KeyEvent) {
        let Some(d) = self.dialog.take() else { return };
        let yes = matches!(k.code, KeyCode::Enter | KeyCode::Char('y' | 'Y'));
        match d {
            Dialog::Help => {}
            Dialog::Quit => self.quit = yes,
            Dialog::Close { session } => {
                if yes {
                    self.terms.retain(|t| t.session != session);
                    self.store.lock().unwrap().closed(&session);
                    self.home();
                }
            }
            Dialog::Tune { to, name, was, mut pick, mut row } => {
                let last = CHOICES[row].len() - 1;
                match k.code {
                    KeyCode::Esc => return,
                    KeyCode::Enter if pick == was => return self.say("Nothing changed."),
                    KeyCode::Enter => return self.replace(&to, pick),
                    KeyCode::Up | KeyCode::Down | KeyCode::Tab => row = 1 - row,
                    KeyCode::Left => pick[row] = Some(pick[row].map_or(0, |i| i.saturating_sub(1))),
                    KeyCode::Right => pick[row] = Some(pick[row].map_or(0, |i| (i + 1).min(last))),
                    _ => {}
                }
                self.dialog = Some(Dialog::Tune { to, name, was, pick, row });
            }
            Dialog::New { mut input, mut pick, folders, mut error, mut team } => {
                match k.code {
                    KeyCode::Esc => return,
                    KeyCode::Enter => {
                        let found = matching(&input, &folders);
                        let chosen = match chosen(&input, pick, &found) {
                            Some(i) => found[i].clone(),
                            None => input.trim().to_string(),
                        };
                        match self.open(&chosen, None, team) {
                            Ok(()) => return,
                            Err(e) => error = e,
                        }
                    }
                    KeyCode::Up | KeyCode::Down => {
                        let found = matching(&input, &folders);
                        let n = found.len();
                        pick = match (chosen(&input, pick, &found), k.code) {
                            _ if n == 0 => None,
                            (None, KeyCode::Down) => Some(0),
                            (None, _) => Some(n - 1),
                            (Some(i), KeyCode::Down) => Some((i + 1) % n),
                            (Some(i), _) => Some((i + n - 1) % n),
                        };
                    }
                    KeyCode::Tab => team = !team,
                    KeyCode::Backspace => {
                        input.pop();
                        pick = None;
                        error.clear();
                    }
                    KeyCode::Char('u') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                        input.clear();
                        pick = None;
                    }
                    KeyCode::Char(c) => {
                        input.push(c);
                        pick = None;
                        error.clear();
                    }
                    _ => {}
                }
                self.dialog = Some(Dialog::New { input, pick, folders, error, team });
            }
        }
    }

    fn mouse(&mut self, m: MouseEvent) {
        if self.dialog.is_some() {
            return;
        }
        let at = Position::new(m.column, m.row);
        let pane = self.panes.iter().find(|p| p.1.contains(at)).cloned();
        match m.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                if let Some((k, _)) = pane {
                    self.focus = Focus::Pane(k);
                } else if self.side.contains(at) {
                    self.focus = Focus::Side;
                    let row = m.row.checked_sub(self.side.y + 1).filter(|r| *r < inner(self.side).height);
                    if let Some(r) = row.and_then(|r| self.rows().into_iter().nth(self.side_top + r as usize)) {
                        self.select(&r);
                    }
                }
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let up = m.kind == MouseEventKind::ScrollUp;
                let Some((k, r)) = pane else {
                    if self.side.contains(at) {
                        self.step_side(!up);
                    }
                    return;
                };
                if k.agent == MAIN
                    && let Some(t) = self.term(&k.session)
                {
                    return t.wheel(up, m.column.saturating_sub(r.x + 2), m.row.saturating_sub(r.y + 1));
                }
                let s = self.scroll.entry(k).or_default();
                *s = if up { *s + 3 } else { s.saturating_sub(3) };
            }
            _ => {}
        }
    }
}

/// The part of a pane inside its frame, with a space at both sides.
pub fn inner(r: Rect) -> Rect {
    Rect { x: r.x + 2, y: r.y + 1, width: r.width.saturating_sub(4), height: r.height.saturating_sub(2) }
}

/// The project folders that contain what was typed.
pub fn matching<'a>(input: &str, folders: &'a [String]) -> Vec<&'a String> {
    let want = input.trim().to_lowercase();
    folders.iter().filter(|f| f.to_lowercase().contains(&want)).collect()
}

/// Which of the matching folders Enter opens. None when the input is itself a folder, or nothing matches.
pub fn chosen(input: &str, pick: Option<usize>, found: &[&String]) -> Option<usize> {
    let typed_folder = Path::new(input.trim()).is_absolute() && Path::new(input.trim()).is_dir();
    pick.or((!typed_folder && !found.is_empty()).then_some(0))
}

/// The letter that a key press adds to a text, if it adds one.
pub fn typed(e: &Event) -> Option<char> {
    match e {
        Event::Key(k) if k.kind != KeyEventKind::Release => match (k.code, k.modifiers - KeyModifiers::SHIFT) {
            (KeyCode::Char(c), KeyModifiers::NONE) => Some(c),
            (KeyCode::Enter, KeyModifiers::NONE) => Some('\n'),
            (KeyCode::Tab, KeyModifiers::NONE) => Some('\t'),
            _ => None,
        },
        _ => None,
    }
}

/// Picks which panes fit: working ones first, then the most recent, in stable order.
fn choose(all: Vec<(PaneKey, bool, i64)>, room: usize) -> Vec<PaneKey> {
    let mut rank: Vec<usize> = (0..all.len()).collect();
    rank.sort_by_key(|i| (!all[*i].1, std::cmp::Reverse(all[*i].2)));
    rank.truncate(room);
    rank.sort();
    rank.into_iter().map(|i| all[i].0.clone()).collect()
}

/// A session that has started here but not yet written any history.
fn fresh(t: &Term) -> SessionView {
    let (folder, project) = project_of(&t.folder, &t.folder);
    let status = if t.closed { Status { state: State::Closed, label: "Closed" } } else { Status { state: State::Ready, label: "Ready" } };
    let main = AgentView {
        id: MAIN.into(),
        name: "Main agent".into(),
        task: String::new(),
        status: status.clone(),
        started: 0,
        last: 0,
        depth: 0,
        files: 0,
        add: 0,
        del: 0,
        now: String::new(),
        model: String::new(),
        effort: String::new(),
    };
    SessionView { id: t.session.clone(), project, folder, title: "New session".into(), status, replaced: vec![], open: !t.closed, last: 0, last_prompt: 0, branch: String::new(), main, helpers: vec![] }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn key(code: KeyCode, m: KeyModifiers) -> Event {
        Event::Key(KeyEvent::new(code, m))
    }

    #[test]
    fn grid_fills_the_area_without_overlap() {
        for (w, h) in [(60, 20), (120, 40), (34, 7), (200, 60), (10, 3)] {
            for n in 1..14 {
                let cells = grid(Rect::new(3, 2, w, h), n);
                assert!(!cells.is_empty() && cells.len() <= n);
                let area: u32 = cells.iter().map(|c| c.area()).sum();
                assert_eq!(area, w as u32 * h as u32, "{w}x{h} with {n}");
                for (i, a) in cells.iter().enumerate() {
                    assert!(cells[i + 1..].iter().all(|b| !a.intersects(*b)));
                }
            }
        }
    }

    #[test]
    fn news_is_marked_until_seen() {
        const TEAM: &str = "6350f9fa-9ac8-456c-a311-b140001be9ed";
        let store = Arc::new(Mutex::new(Store::new(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixture"))));
        Store::scan(&store);
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut app = App::new(store.clone(), tx);
        app.list = true;
        // Reports a status and returns whether the bell rang and whether the session is marked.
        let report = |app: &mut App, status: Option<&str>| {
            store.lock().unwrap().set_live(status.ok_or(crate::live::LiveProblem::NoAnswer).map(|s| {
                vec![crate::live::LiveSession { session: TEAM.into(), pid: Some(1), status: s.into(), ..Default::default() }]
            }));
            app.refresh();
            (std::mem::take(&mut app.bell), app.unread == [TEAM])
        };
        assert_eq!(report(&mut app, Some("busy")), (false, false));
        assert_eq!(report(&mut app, Some("idle")), (true, true));
        assert_eq!(report(&mut app, Some("busy")), (false, false));
        assert_eq!(report(&mut app, None), (false, false));
        assert_eq!(report(&mut app, Some("idle")), (false, false));
        assert_eq!(report(&mut app, Some("waiting")), (true, true));

        app.input(vec![key(KeyCode::Char('u'), KeyModifiers::ALT)]);
        app.refresh();
        assert!(app.unread.is_empty() && app.watching(TEAM));

        // Finishing in the pane you look at is no news, unless you are in another window.
        report(&mut app, Some("busy"));
        assert_eq!(report(&mut app, Some("idle")), (false, false));
        app.input(vec![Event::FocusLost]);
        report(&mut app, Some("busy"));
        assert_eq!(report(&mut app, Some("idle")), (true, true));
        app.input(vec![Event::FocusGained]);
        app.refresh();
        assert!(app.unread.is_empty());
    }

    #[test]
    fn starts_empty_and_offers_known_projects() {
        let d = std::env::temp_dir().join(format!("am-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(d.join("projects/p")).unwrap();
        std::fs::create_dir_all(d.join("Shop")).unwrap();
        let line = crate::transcript::tests::rec("user", "Hi".into(), serde_json::json!({"cwd": d.join("Shop")}));
        std::fs::write(d.join("projects/p/s1.jsonl"), line + "\n").unwrap();
        let store = Arc::new(Mutex::new(Store::new(d.join("projects"))));
        Store::scan(&store);
        // This session waits in another terminal. A new window must not show it or ring for it.
        let waits = crate::live::LiveSession { session: "s1".into(), pid: Some(1), status: "waiting".into(), ..Default::default() };
        store.lock().unwrap().set_live(Ok(vec![waits]));
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut app = App::new(store, tx);
        app.refresh();
        app.arrange(Rect::new(0, 0, 120, 40));
        assert!(app.panes.is_empty() && app.side.width == 0 && !app.bell && app.asks() == 0);

        app.input(vec![key(KeyCode::Char('n'), KeyModifiers::ALT)]);
        let Some(Dialog::New { folders, .. }) = &app.dialog else { panic!("no dialog") };
        let shop = d.join("Shop").display().to_string();
        assert_eq!(folders, std::slice::from_ref(&shop));
        assert_eq!(chosen("sho", None, &matching("sho", folders)), Some(0));
        assert_eq!(chosen("zzz", None, &matching("zzz", folders)), None);
        assert_eq!(chosen(&shop, None, &matching(&shop, folders)), None);
        // Team mode costs more, so it is off until the user asks for it.
        let team = |app: &App| matches!(app.dialog, Some(Dialog::New { team: true, .. }));
        assert!(!team(&app));
        app.input(vec![key(KeyCode::Tab, KeyModifiers::NONE)]);
        assert!(team(&app));
        app.input(vec![key(KeyCode::Char('s'), KeyModifiers::NONE)]);
        assert!(team(&app));
        app.input(vec![key(KeyCode::Tab, KeyModifiers::NONE)]);
        assert!(!team(&app));
        std::fs::remove_dir_all(d).unwrap();
    }

    /// Enter could approve something when Claude shows a question, so it is
    /// pressed only after the message is seen in the prompt.
    #[cfg(windows)]
    #[test]
    fn a_message_is_sent_only_from_a_free_prompt() {
        const TEAM: &str = "6350f9fa-9ac8-456c-a311-b140001be9ed";
        // Presses keys on an agent's pane while the main pane runs a program. Returns the app and what the pane shows.
        let press = |args: [&str; 2], status: &str, keys: &[(KeyCode, KeyModifiers)]| {
            let store = Arc::new(Mutex::new(Store::new(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixture"))));
            Store::scan(&store);
            let live = crate::live::LiveSession { session: TEAM.into(), pid: Some(1), status: status.into(), ..Default::default() };
            store.lock().unwrap().set_live(Ok(vec![live]));
            let (tx, _rx) = std::sync::mpsc::channel();
            let mut app = App::new(store, tx.clone());
            let mut cmd = portable_pty::CommandBuilder::new("cmd.exe");
            cmd.args(args);
            app.terms.push(Term::start(cmd, "C:\\", TEAM.into(), tx).unwrap());
            app.refresh();
            std::thread::sleep(Duration::from_millis(1500));
            let to = PaneKey { session: TEAM.into(), agent: app.session(TEAM).unwrap().helpers[0].id.clone() };
            app.sel = Sel::Session(TEAM.into());
            app.focus = Focus::Pane(to.clone());
            for (c, m) in keys {
                app.input(vec![key(*c, *m)]);
            }
            while app.outgoing.is_some() {
                app.refresh();
                std::thread::sleep(Duration::from_millis(50));
            }
            std::thread::sleep(Duration::from_millis(700));
            let screen = app.terms[0].parser.lock().unwrap().screen().contents();
            (app.drafts.get(&to).cloned(), screen)
        };
        let plain = |c| (c, KeyModifiers::NONE);
        let hi = [plain(KeyCode::Char('h')), plain(KeyCode::Char('i')), plain(KeyCode::Enter)];
        let tune = [hi[0], hi[1], (KeyCode::Char('m'), KeyModifiers::ALT), plain(KeyCode::Right), plain(KeyCode::Enter)];
        let send = |args, status| press(args, status, &hi);
        let (free, asking, deaf, tuned) = std::thread::scope(|s| {
            // Reads a line as plain text, since Windows has a program named replace.
            let tuned = s.spawn(|| press(["/c", "set /p x=&pause"], "idle", &tune));
            let free = s.spawn(|| send(["/k", "prompt $g"], "idle"));
            let asking = s.spawn(|| send(["/k", "prompt $g"], "waiting"));
            let deaf = s.spawn(|| send(["/c", "ping -n 30 127.0.0.1 >nul"], "idle"));
            (free.join().unwrap(), asking.join().unwrap(), deaf.join().unwrap(), tuned.join().unwrap())
        });
        assert_eq!(free.0, None);
        assert!(free.1.contains("word for word: \"hi\"") && free.1.contains("not recognized"), "{}", free.1);
        assert_eq!(asking.0.as_deref(), Some("hi"));
        assert!(!asking.1.contains("SendMessage"), "{}", asking.1);
        assert_eq!(deaf.0.as_deref(), Some("hi"));
        assert_eq!(tuned.0, None);
        let asked = tuned.1.replace('\n', "");
        assert!(asked.contains(REPLACE) && asked.contains("effort \"high\"") && asked.contains("word for word: \"hi\""), "{asked}");
    }

    #[cfg(windows)]
    #[test]
    fn agents_that_ask_or_finish_stand_out() {
        use ratatui::style::Color;
        let d = std::env::temp_dir().join(format!("am-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(d.join("p/s1/subagents")).unwrap();
        let rec = |kind, content| crate::transcript::tests::rec(kind, content, serde_json::json!({})) + "\n";
        let run = |c: &str| rec("assistant", serde_json::json!([{"type": "tool_use", "id": c, "name": "Bash", "input": {"command": c}}]));
        let hand = |m: &str| rec("assistant", serde_json::json!([{"type": "tool_use", "id": m, "name": "SubagentHandback", "input": {"message": m}}]));
        std::fs::write(d.join("p/s1.jsonl"), rec("user", "Go".into())).unwrap();
        for (id, text) in [("a", run("npm install left")), ("b", run("npm install right")), ("c", hand("NEEDS USER: Red or blue?")), ("d", hand("All done"))] {
            std::fs::write(d.join(format!("p/s1/subagents/agent-{id}.jsonl")), text).unwrap();
        }
        let store = Arc::new(Mutex::new(Store::new(d.clone())));
        Store::scan(&store);
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut app = App::new(store.clone(), tx.clone());
        // Stands in for Claude, which shows the step that it wants permission for.
        let mut cmd = portable_pty::CommandBuilder::new("cmd.exe");
        cmd.args(["/c", "echo npm install right & pause"]);
        app.terms.push(Term::start(cmd, "C:\\", "s1".into(), tx).unwrap());
        app.sel = Sel::Session("s1".into());
        app.focus = Focus::Pane(PaneKey { session: "s1".into(), agent: MAIN.into() });
        std::thread::sleep(Duration::from_millis(1200));
        let live = crate::live::LiveSession { session: "s1".into(), pid: Some(1), status: "waiting".into(), waiting_for: "permission prompt".into(), ..Default::default() };
        store.lock().unwrap().set_live(Ok(vec![live]));
        app.refresh();
        // It rings even though the main pane has the keyboard.
        assert!(app.bell);

        let mut t = Terminal::new(TestBackend::new(150, 42)).unwrap();
        t.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
        let mut frames = HashMap::new();
        for (k, r) in &app.panes[1..] {
            let (side, corner) = (&t.backend().buffer()[(r.x, r.y + 2)], &t.backend().buffer()[(r.right() - 1, r.bottom() - 1)]);
            frames.insert(k.agent.as_str(), (side.symbol() == "┃" && corner.symbol() == "┛").then_some(side.fg));
        }
        assert_eq!(frames, HashMap::from([("a", None), ("b", Some(Color::Yellow)), ("c", Some(Color::Yellow)), ("d", Some(Color::Green))]));
        let mut colors: Vec<usize> = app.colors.values().copied().collect();
        colors.sort();
        colors.dedup();
        assert_eq!(colors.len(), 4);
        // Where only some agents fit, the ones that ask are among them.
        app.arrange(Rect::new(0, 0, 80, 18));
        let shown: Vec<&str> = app.panes[1..].iter().map(|p| p.0.agent.as_str()).collect();
        assert_eq!(shown, ["b", "c"]);
        app.terms.clear();
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn draws_at_every_size_and_survives_every_key() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixture");
        let store = Arc::new(Mutex::new(Store::new(root)));
        Store::scan(&store);
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut app = App::new(store, tx);
        app.refresh();
        for (w, h) in [(1, 1), (40, 10), (80, 24), (150, 42), (300, 90)] {
            let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
            for code in [KeyCode::Down, KeyCode::Up, KeyCode::Right, KeyCode::PageUp, KeyCode::Left, KeyCode::Esc, KeyCode::Tab] {
                for m in [KeyModifiers::NONE, KeyModifiers::ALT] {
                    app.input(vec![key(code, m)]);
                    t.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
                }
            }
            for c in "zaehnsum1950".chars() {
                app.input(vec![key(KeyCode::Char(c), KeyModifiers::ALT)]);
                t.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
                app.input(vec![key(KeyCode::Esc, KeyModifiers::NONE)]);
            }
            let to = PaneKey { session: "s".into(), agent: "a".into() };
            app.dialog = Some(Dialog::Tune { to, name: "Tester".into(), was: [None, Some(3)], pick: [None, Some(3)], row: 0 });
            for code in [KeyCode::Left, KeyCode::Down, KeyCode::Right, KeyCode::Esc] {
                t.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
                app.input(vec![key(code, KeyModifiers::NONE)]);
            }
            assert!(app.dialog.is_none());
        }
        app.input(vec![key(KeyCode::Char('q'), KeyModifiers::ALT)]);
        assert!(app.quit);
    }
}
