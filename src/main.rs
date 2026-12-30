//! Leadpane: run and watch teams of Claude Code agents in tiled panes.

mod app;
mod keys;
mod live;
mod store;
mod term;
mod transcript;
mod ui;

use app::App;
use crossterm::event::{DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste, EnableFocusChange, EnableMouseCapture, Event};
use crossterm::execute;
use crossterm::terminal::SetTitle;
use std::io::{Write, stdout};
use std::path::Path;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use store::{State, Store};

pub enum Msg {
    Input(Event),
    Output,
}

const HELP: &str = "\
Run and watch teams of Claude Code agents in tiled panes.

Usage:
  leadpane               Open the start screen
  leadpane new [folder]  Open them and start Claude in a folder
  leadpane list          Print open sessions and their agents
  leadpane --version

Press Alt+H inside for the keys.";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let store = Arc::new(Mutex::new(Store::new(store::default_root())));
    let start = match args[..] {
        [] => None,
        ["new"] => Some(".".to_string()),
        ["new", f] => Some(f.to_string()),
        ["list"] => return list(&store),
        ["--version" | "-V"] => return println!("leadpane {}", env!("CARGO_PKG_VERSION")),
        ["--help" | "-h" | "help"] => return println!("{HELP}"),
        _ => {
            eprintln!("{HELP}");
            std::process::exit(2);
        }
    };
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |p| {
        restore();
        hook(p);
    }));
    if let Err(e) = run(store, start) {
        restore();
        eprintln!("Leadpane stopped: {e}");
        std::process::exit(1);
    }
}

/// Gives the terminal back the way it was.
fn restore() {
    let _ = execute!(stdout(), DisableMouseCapture, DisableBracketedPaste, DisableFocusChange);
    taskbar(NOTHING);
    ratatui::restore();
}

const NOTHING: &str = "0;0";

/// Colours the taskbar button of Windows Terminal. Other systems can read this code as a message to show.
fn taskbar(state: &str) {
    if cfg!(windows) {
        let _ = write!(stdout(), "\x1b]9;4;{state}\x07").and_then(|_| stdout().flush());
    }
}

fn list(store: &Mutex<Store>) {
    store.lock().unwrap().set_live(live::read());
    Store::scan(store);
    let s = store.lock().unwrap();
    let open: Vec<_> = s.views().into_iter().filter(|v| v.open || v.status.state == State::Needs).collect();
    if open.is_empty() {
        println!("No Claude Code session is open.");
    }
    for v in open {
        println!("{}: {}", v.project, ui::fit(&v.title, 90));
        println!("{}", ui::list_line(&v.main, ""));
        for h in v.helpers.iter().filter(|h| h.status.state.active() || h.last >= v.last_prompt) {
            println!("{}", ui::list_line(h, ""));
        }
    }
}

fn run(store: Arc<Mutex<Store>>, start: Option<String>) -> std::io::Result<()> {
    let (tx, rx) = channel();
    let s = store.clone();
    std::thread::spawn(move || {
        loop {
            Store::scan(&s);
            std::thread::sleep(Duration::from_millis(700));
        }
    });
    let s = store.clone();
    std::thread::spawn(move || {
        let config = s.lock().unwrap().root.parent().map(Path::to_path_buf).unwrap_or_default();
        // Asked again only until someone has signed in.
        let mut out = true;
        loop {
            let live = live::read();
            s.lock().unwrap().set_live(live);
            if out {
                out = live::signed_out(&config);
                s.lock().unwrap().set_signed_out(out);
            }
            std::thread::sleep(Duration::from_millis(2500));
        }
    });
    let mut app = App::new(store, tx.clone());
    if let Some(f) = start {
        let full = std::path::absolute(&f)?;
        if let Err(e) = app.open(&full.display().to_string(), None, false) {
            eprintln!("{e}");
            std::process::exit(1);
        }
    }
    let mut terminal = ratatui::try_init()?;
    // Older Windows consoles lack one or both of these, and work without them.
    let _ = execute!(stdout(), EnableMouseCapture);
    let _ = execute!(stdout(), EnableBracketedPaste);
    let _ = execute!(stdout(), EnableFocusChange);
    std::thread::spawn(move || {
        while let Ok(e) = crossterm::event::read() {
            if tx.send(Msg::Input(e)).is_err() {
                break;
            }
        }
    });
    let done = events(&mut app, &mut terminal, &rx);
    app.terms.clear();
    let _ = execute!(stdout(), SetTitle(""));
    restore();
    done
}

fn events(app: &mut App, terminal: &mut ratatui::DefaultTerminal, rx: &Receiver<Msg>) -> std::io::Result<()> {
    let frame = Duration::from_millis(25);
    let mut drawn = Instant::now() - Duration::from_secs(5);
    let mut dirty = true;
    let mut title = String::new();
    let mut bar = NOTHING;
    while !app.quit {
        let wait = if dirty { frame.saturating_sub(drawn.elapsed()) } else { Duration::from_millis(150) };
        let mut input = vec![];
        match rx.recv_timeout(wait) {
            Ok(m) => {
                for m in std::iter::once(m).chain(rx.try_iter()) {
                    if let Msg::Input(e) = m {
                        input.push(e);
                    }
                }
                dirty = true;
                // Two letters at once is faster than typing: wait for the rest of the paste.
                let begun = Instant::now();
                while input.iter().filter(|e| app::typed(e).is_some()).count() > 1 && begun.elapsed() < Duration::from_secs(3) {
                    let mut quiet = true;
                    while let Ok(m) = rx.recv_timeout(Duration::from_millis(12)) {
                        if let Msg::Input(e) = m {
                            input.push(e);
                            quiet = false;
                            break;
                        }
                    }
                    if quiet {
                        break;
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if !input.is_empty() {
            app.input(input);
        }
        dirty |= app.refresh();
        // Running times on screen count up once a second.
        dirty |= drawn.elapsed() > Duration::from_secs(1) && app.sessions.iter().any(|s| s.open);
        if dirty && drawn.elapsed() >= frame {
            terminal.draw(|f| ui::draw(f, app))?;
            drawn = Instant::now();
            dirty = false;
            let asks = app.asks();
            let want = if asks > 0 { format!("({asks}) Leadpane") } else { "Leadpane".into() };
            if want != title {
                let _ = execute!(stdout(), SetTitle(&want));
                title = want;
            }
            let want = match (asks, app.unread.len()) {
                (0, 0) => NOTHING,
                (0, _) => "1;100", // full: something finished
                _ => "4;100",      // yellow: something needs you
            };
            if want != bar {
                taskbar(want);
                bar = want;
            }
            if std::mem::take(&mut app.bell) {
                stdout().write_all(b"\x07")?;
                stdout().flush()?;
            }
        }
    }
    Ok(())
}
