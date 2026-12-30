//! A real terminal inside a pane, running the user's own Claude Code.

use crate::live::find_claude;
use crate::Msg;
use crate::transcript::{RULE, TEAM};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use vt100::{MouseProtocolEncoding, MouseProtocolMode};

/// Answers the few questions programs ask their terminal.
#[derive(Default)]
pub struct Replies(Vec<u8>);

impl vt100::Callbacks for Replies {
    fn unhandled_csi(&mut self, screen: &mut vt100::Screen, i1: Option<u8>, _i2: Option<u8>, params: &[&[u16]], c: char) {
        let first = params.first().and_then(|p| p.first()).copied().unwrap_or(0);
        match (i1, first, c) {
            // Windows holds back all output until this one is answered.
            (None, 6, 'n') => {
                let (row, col) = screen.cursor_position();
                self.0.extend(format!("\x1b[{};{}R", row + 1, col + 1).bytes());
            }
            (None, 5, 'n') => self.0.extend(b"\x1b[0n"),
            (None, 0, 'c') => self.0.extend(b"\x1b[?62;22c"),
            _ => {}
        }
    }
}

type Parser = vt100::Parser<Replies>;

pub struct Term {
    pub session: String,
    pub folder: String,
    pub pid: Option<u32>,
    pub closed: bool,
    /// The user typed something in Claude's prompt and has not sent it.
    pub unsent: bool,
    /// Claude was told to split larger tasks between agents by itself.
    pub team: bool,
    pub parser: Arc<Mutex<Parser>>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn Child + Send + Sync>,
    size: (u16, u16),
}

const START: (u16, u16) = (24, 80);

fn cells(n: u16) -> NonZeroU16 {
    NonZeroU16::new(n.max(2)).unwrap_or(NonZeroU16::MIN)
}

impl Term {
    /// Starts Claude Code in a folder, or continues one of its conversations.
    pub fn claude(folder: &str, resume: Option<&str>, team: bool, tx: Sender<Msg>) -> Result<Term, String> {
        let bin = find_claude().ok_or("Claude Code was not found. Install it, then try again.")?;
        let session = resume.map(String::from).unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let mut cmd = if bin.extension().is_some_and(|e| e.eq_ignore_ascii_case("cmd")) {
            // Windows can only run a .cmd file through its shell.
            let mut c = CommandBuilder::new("cmd.exe");
            c.arg("/c");
            c.arg(&bin);
            c
        } else {
            CommandBuilder::new(&bin)
        };
        let rules = if team { format!("{RULE} {TEAM}") } else { RULE.into() };
        // Choosing the id ourselves ties this pane to its history file for certain.
        cmd.args([if resume.is_some() { "--resume" } else { "--session-id" }, session.as_str(), "--append-system-prompt", &rules]);
        let mut t = Self::start(cmd, folder, session, tx)?;
        t.team = team;
        Ok(t)
    }

    pub fn start(mut cmd: CommandBuilder, folder: &str, session: String, tx: Sender<Msg>) -> Result<Term, String> {
        cmd.cwd(folder);
        for k in ["CLAUDECODE", "CLAUDE_CODE_ENTRYPOINT", "CLAUDE_CODE_SESSION_ID"] {
            cmd.env_remove(k);
        }
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        let fail = |e: &dyn std::fmt::Display| format!("Could not start Claude Code: {e}");
        let (rows, cols) = START;
        let pair = native_pty_system().openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 }).map_err(|e| fail(&e))?;
        let child = pair.slave.spawn_command(cmd).map_err(|e| fail(&e))?;
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().map_err(|e| fail(&e))?;
        let writer = Arc::new(Mutex::new(pair.master.take_writer().map_err(|e| fail(&e))?));
        let parser = Arc::new(Mutex::new(Parser::new_with_callbacks(cells(rows), cells(cols), 3000, Replies::default())));
        let (p, w) = (parser.clone(), writer.clone());
        std::thread::spawn(move || {
            let mut buf = [0u8; 16 * 1024];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let reply = {
                    let mut p = p.lock().unwrap();
                    p.process(&buf[..n]);
                    std::mem::take(&mut p.callbacks_mut().0)
                };
                if !reply.is_empty() {
                    let mut w = w.lock().unwrap();
                    let _ = w.write_all(&reply).and_then(|_| w.flush());
                }
                if tx.send(Msg::Output).is_err() {
                    break;
                }
            }
        });
        Ok(Term { session, folder: folder.into(), pid: child.process_id(), closed: false, unsent: false, team: false, parser, writer, master: pair.master, child, size: START })
    }

    pub fn send(&self, bytes: &[u8]) {
        if bytes.is_empty() || self.closed {
            return;
        }
        self.parser.lock().unwrap().screen_mut().set_scrollback(0);
        let mut w = self.writer.lock().unwrap();
        let _ = w.write_all(bytes).and_then(|_| w.flush());
    }

    pub fn paste(&self, text: &str) {
        let text = text.replace("\r\n", "\r").replace('\n', "\r");
        if self.parser.lock().unwrap().screen().bracketed_paste() {
            // Text that ends the paste early could press Enter by itself.
            let safe = text.replace("\x1b[201~", "");
            self.send(format!("\x1b[200~{safe}\x1b[201~").as_bytes());
        } else {
            self.send(text.as_bytes());
        }
    }

    /// How often a text is on screen, however it is wrapped.
    pub fn count(&self, text: &str) -> usize {
        let p = self.parser.lock().unwrap();
        squeeze(&p.screen().contents()).matches(&squeeze(text)).count()
    }

    /// Scrolls back through the output, or hands the wheel to the program.
    pub fn wheel(&self, up: bool, col: u16, row: u16) {
        let mut p = self.parser.lock().unwrap();
        let s = p.screen_mut();
        if s.mouse_protocol_mode() != MouseProtocolMode::None && s.mouse_protocol_encoding() == MouseProtocolEncoding::Sgr {
            drop(p);
            self.send(format!("\x1b[<{};{};{}M", if up { 64 } else { 65 }, col + 1, row + 1).as_bytes());
        } else {
            let at = s.scrollback();
            s.set_scrollback(if up { at + 3 } else { at.saturating_sub(3) });
        }
    }

    pub fn resize(&mut self, rows: u16, cols: u16) {
        let want = (rows.max(2), cols.max(2));
        if want == self.size {
            return;
        }
        self.size = want;
        self.parser.lock().unwrap().set_size(cells(rows), cells(cols));
        let _ = self.master.resize(PtySize { rows: want.0, cols: want.1, pixel_width: 0, pixel_height: 0 });
    }

    /// Returns true when Claude has just closed.
    pub fn check(&mut self) -> bool {
        if !self.closed && matches!(self.child.try_wait(), Ok(Some(_))) {
            self.closed = true;
            return true;
        }
        false
    }
}

/// Leaves out spaces, line ends and the frame of a prompt box.
fn squeeze(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace() && *c != '│').collect()
}

impl Drop for Term {
    fn drop(&mut self) {
        if !self.closed {
            let _ = self.child.kill();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(bytes: &[u8]) -> Parser {
        let mut p = Parser::new_with_callbacks(cells(10), cells(20), 10, Replies::default());
        p.process(bytes);
        p
    }

    #[test]
    fn answers_the_question_that_windows_waits_for() {
        assert_eq!(feed(b"\x1b[6n").callbacks().0, b"\x1b[1;1R");
        assert_eq!(feed(b"ab\r\nc\x1b[6n").callbacks().0, b"\x1b[2;2R");
        assert_eq!(feed(b"\x1b[c").callbacks().0, b"\x1b[?62;22c");
        assert!(feed(b"\x1b[?6n\x1b[1mhi").callbacks().0.is_empty());
    }
}
