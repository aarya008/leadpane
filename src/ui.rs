//! Draws the screen. Colour always means state, and every state has its own mark.

use crate::app::{App, CHOICES, COLORS, Dialog, Focus, PaneKey, Row, Sel, chosen, inner, matching};
use crate::live::LiveProblem;
use crate::store::{AgentView, MAIN, State, describe_step, now, project_of};
use crate::term::Term;
use crate::transcript::{Event, Kind, StepState};
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph, Widget};
use std::sync::Arc;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

const DIM: Style = Style::new().add_modifier(Modifier::DIM);
const BOLD: Style = Style::new().add_modifier(Modifier::BOLD);
/// Black in every colour theme, for text on a coloured ground.
const INK: Color = Color::Indexed(16);
/// For text in the edge of a frame, which would take the colour of the frame.
const EDGE: Style = Style::new().fg(Color::Reset);

/// Beats while something works. Only marks that the Windows console font has are used in this file.
fn pulse() -> &'static str {
    if now() / 1000 % 2 == 0 { "●" } else { "•" }
}

fn mark(s: State) -> (&'static str, Color) {
    match s {
        State::Needs => ("▲", Color::Yellow),
        State::Working => (pulse(), Color::Cyan),
        State::Waiting => ("○", Color::Cyan),
        State::Ready => ("○", Color::Green),
        State::Done => ("●", Color::Green),
        State::Failed => ("■", Color::LightRed),
        State::Stopped | State::Closed => ("○", Color::DarkGray),
    }
}

fn took(ms: i64) -> String {
    let s = (ms / 1000).max(0);
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m", s / 60),
        _ => format!("{}h {}m", s / 3600, s % 3600 / 60),
    }
}

fn ago(t: i64) -> String {
    if t == 0 {
        return String::new();
    }
    let m = (now() - t).max(0) / 60_000;
    match m {
        0 => "just now".into(),
        1..60 => format!("{m} min ago"),
        60..1440 => format!("{} h ago", m / 60),
        1440..2880 => "yesterday".into(),
        _ => format!("{} days ago", m / 1440),
    }
}

/// Cuts text to a width, never in the middle of a letter.
pub fn fit(s: &str, width: usize) -> String {
    if s.width() <= width {
        return s.to_string();
    }
    let mut out = String::new();
    let mut w = 0;
    for g in s.graphemes(true) {
        if w + g.width() + 1 > width {
            break;
        }
        w += g.width();
        out.push_str(g);
    }
    if width > 0 {
        out.push('…');
    }
    out
}

/// Cuts a path at the front, because its end says the most.
fn fit_end(s: &str, width: usize) -> String {
    if s.width() <= width {
        return s.to_string();
    }
    let mut at = s.len();
    for (i, _) in s.grapheme_indices(true).rev() {
        if s[i..].width() + 1 > width {
            break;
        }
        at = i;
    }
    format!("…{}", &s[at..])
}

/// Text from agents may hold control characters that would disturb the screen.
fn clean(s: &str) -> String {
    s.replace('\t', "    ").chars().filter(|c| !c.is_control()).collect()
}

pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut out = vec![];
    for line in text.lines() {
        let line = clean(line);
        let mut cur = String::new();
        let mut w = 0;
        for word in line.split_word_bounds() {
            let ww = word.width();
            if w + ww > width && w > 0 {
                // A full stop stays with its word.
                let last = if word.starts_with(['.', ',', ';', ':', '!', '?', ')']) { cur.rfind(' ') } else { None };
                let next = last.map_or(String::new(), |at| cur.split_off(at + 1));
                out.push(cur.trim_end().to_string());
                cur = next;
                w = cur.width();
                if word.trim().is_empty() {
                    continue;
                }
            }
            if ww <= width {
                cur.push_str(word);
                w += ww;
                continue;
            }
            for g in word.graphemes(true) {
                if w + g.width() > width {
                    out.push(std::mem::take(&mut cur));
                    w = 0;
                }
                cur.push_str(g);
                w += g.width();
            }
        }
        out.push(cur.trim_end().to_string());
    }
    out
}

/// Removes the Markdown marks that only add noise in a terminal.
fn plain(s: &str) -> String {
    s.lines()
        .filter(|l| !(l.trim_start().starts_with("```") || l.contains("---") && l.chars().all(|c| "|-: ".contains(c))))
        .map(|l| l.trim_start_matches('#').replace("**", "").replace('`', ""))
        .collect::<Vec<_>>()
        .join("\n")
}

fn event_lines(e: &Event, width: usize, big: bool, active: bool) -> Vec<Line<'static>> {
    let block = |text: &str, style: Style, max: usize| -> Vec<Line<'static>> {
        let all = wrap(text, width);
        let more = all.len() > max;
        let mut v: Vec<Line> = all.into_iter().take(max).map(|l| Line::styled(l, style)).collect();
        if more && let Some(l) = v.last_mut() {
            l.push_span(" …");
        }
        v
    };
    match &e.kind {
        Kind::Prompt(t) => {
            let mut v = vec![Line::default()];
            v.extend(block(&format!("› {t}"), BOLD, if big { 40 } else { 3 }));
            v
        }
        Kind::Say(t) => block(&plain(t), Style::new(), usize::MAX),
        Kind::Error(t) => block(&format!("Error: {t}"), Color::LightRed.into(), usize::MAX),
        Kind::Note(t) => block(t, DIM, 2),
        Kind::Step(s) => {
            let (dot, color) = match s.state {
                StepState::Running if active => (pulse(), Color::Cyan),
                StepState::Ok => ("√", Color::Green),
                StepState::Failed => ("■", Color::LightRed),
                _ => ("○", Color::DarkGray),
            };
            let mut right = match s.state {
                StepState::Failed => "failed".to_string(),
                StepState::Stopped => "stopped".into(),
                StepState::Running if active => took(now() - e.t),
                StepState::Running => "stopped".into(),
                StepState::Ok if s.end - e.t >= 5000 => took(s.end - e.t),
                StepState::Ok => String::new(),
            };
            let diff = if s.add + s.del > 0 { changes(s.add, s.del) } else { vec![] };
            if !diff.is_empty() && !right.is_empty() {
                right.insert(0, ' ');
            }
            let taken = right.width() + diff.iter().map(Span::width).sum::<usize>();
            let mut what = clean(&describe_step(s, active));
            if !s.ask.is_empty() {
                what = format!("{what}: {}", clean(&s.ask));
            }
            let room = width.saturating_sub(2 + if taken == 0 { 0 } else { taken + 1 });
            let what = fit(&what, room);
            let gap = " ".repeat(room - what.width() + usize::from(taken > 0));
            let end = if s.state == StepState::Failed { Color::LightRed.into() } else { DIM };
            // The verb is quiet, so that the files and commands can be read down the pane.
            let cut = if what.starts_with(s.verb) { s.verb.len() } else { what.find(' ').unwrap_or(0) };
            let (verb, target) = what.split_at(cut);
            let mut line = vec![Span::styled(dot, color), " ".into(), Span::styled(verb.to_string(), DIM), target.to_string().into(), gap.into()];
            line.extend(diff);
            line.push(Span::styled(right, end));
            let mut v = vec![Line::from(line)];
            let mut under = |text: &str, sign: &str, style: Style, max: usize| {
                let all: Vec<String> = wrap(text, width.saturating_sub(4)).into_iter().filter(|l| !l.is_empty()).collect();
                let left = all.len().saturating_sub(max);
                v.extend(all.into_iter().take(max).map(|l| Line::styled(format!("  {sign}{l}"), style)));
                if left > 0 {
                    v.push(Line::styled(format!("  {left} more line{}", if left == 1 { "" } else { "s" }), DIM));
                }
            };
            if big {
                if s.target.lines().count() > 1 {
                    under(&s.target, "", DIM, 12);
                }
                under(&s.before, "- ", Color::LightRed.into(), 10);
                under(&s.after, "+ ", Color::Green.into(), 14);
                if s.file.is_none() || s.state == StepState::Failed {
                    under(&s.output, "", DIM, 14);
                }
            } else if s.state == StepState::Failed {
                under(&s.output, "", DIM, 2);
            }
            v
        }
    }
}

/// The last lines of an agent's work that fit, moved up by `scroll`.
/// Returns the lines and the furthest useful scroll position.
fn tail_lines(events: &[Arc<Event>], width: usize, height: usize, scroll: usize, big: bool, active: bool) -> (Vec<Line<'static>>, usize) {
    let mut rev: Vec<Line> = vec![];
    // A prompt brings its own empty line.
    let group = |k: &Kind| match k {
        Kind::Prompt(_) => 0,
        Kind::Step(_) => 1,
        _ => 2,
    };
    let mut below = None;
    let mut all = true;
    for e in events.iter().rev() {
        if rev.len() >= height + scroll {
            all = false;
            break;
        }
        // Steps form groups, with a gap where the agent speaks.
        if height > 12 && below.is_some_and(|b| b != group(&e.kind) && b != 0) {
            rev.push(Line::default());
        }
        below = Some(group(&e.kind));
        rev.extend(event_lines(e, width, big, active).into_iter().rev());
    }
    let limit = rev.len().saturating_sub(height);
    let at = if all { scroll.min(limit) } else { scroll };
    let mut v: Vec<Line> = rev.into_iter().skip(at).take(height).collect();
    v.reverse();
    (v, at)
}

fn draw_term(t: &Term, area: Rect, buf: &mut Buffer) -> Option<Position> {
    let p = t.parser.lock().unwrap();
    let s = p.screen();
    let color = |c: vt100::Color| match c {
        vt100::Color::Default => Color::Reset,
        vt100::Color::Idx(i) => Color::Indexed(i),
        vt100::Color::Rgb(r, g, b) => Color::Rgb(r, g, b),
    };
    for row in 0..area.height {
        for col in 0..area.width {
            let Some(c) = s.cell(row, col) else { continue };
            if c.is_wide_continuation() {
                continue;
            }
            let mut st = Style::new().fg(color(c.fgcolor())).bg(color(c.bgcolor()));
            for (on, m) in [
                (c.bold(), Modifier::BOLD),
                (c.dim(), Modifier::DIM),
                (c.italic(), Modifier::ITALIC),
                (c.underline(), Modifier::UNDERLINED),
                (c.inverse(), Modifier::REVERSED),
            ] {
                if on {
                    st = st.add_modifier(m);
                }
            }
            if let Some(cell) = buf.cell_mut((area.x + col, area.y + row)) {
                // A wide letter in the last column would spill over the border.
                let fits = !c.is_wide() || col + 1 < area.width;
                cell.set_symbol(if c.has_contents() && fits { c.contents() } else { " " }).set_style(st);
            }
        }
    }
    let (r, c) = s.cursor_position();
    (!s.hide_cursor() && s.scrollback() == 0 && r < area.height && c < area.width).then(|| Position::new(area.x + c, area.y + r))
}

/// The frame around a pane. A bright one has the keyboard, a thick one wants to be seen.
fn frame(color: Option<Color>, focused: bool) -> Block<'static> {
    let style = match color {
        Some(c) => c.into(),
        None if focused => Style::new(),
        None => Color::DarkGray.into(),
    };
    Block::bordered().border_type(if color.is_some() { BorderType::Thick } else { BorderType::Rounded }).border_style(style)
}

/// Key names stand out, what they do is quiet. Leaves out what does not fit.
fn hints(keys: &[(&'static str, &'static str)], width: usize) -> Vec<Span<'static>> {
    let mut v = vec![];
    let mut used = 0;
    for (key, what) in keys {
        used += key.width() + what.width() + 4;
        if used > width + 3 {
            break;
        }
        v.extend([Span::styled(*key, BOLD), Span::styled(format!(" {what}   "), DIM)]);
    }
    v
}

fn changes(add: usize, del: usize) -> Vec<Span<'static>> {
    let mut v = vec![Span::styled(format!("+{add}"), Color::Green)];
    if del > 0 {
        v.push(Span::styled(format!(" -{del}"), Color::LightRed));
    }
    v
}

fn draw_pane(f: &mut Frame, app: &mut App, k: &PaneKey, area: Rect, n: usize) {
    let Some(a) = app.agent(k).cloned() else { return };
    let focused = app.focus == Focus::Pane(k.clone()) && app.dialog.is_none();
    let (dot, color) = mark(a.status.state);
    let everything = app.sel == Sel::All;
    let name = match (k.agent == MAIN, app.session(&k.session)) {
        (true, Some(s)) if everything => format!("{}: {}", s.project, s.title),
        (true, Some(s)) => s.title.clone(),
        (false, Some(s)) if everything => format!("{}: {}", s.project, a.name),
        _ => a.name.clone(),
    };
    let time = if a.started > 0 && k.agent != MAIN {
        format!(" {}", took(if a.status.state.active() { now() } else { a.last } - a.started))
    } else {
        String::new()
    };
    let hue = app.colors.get(k).map(|c| Color::Indexed(COLORS[*c]));
    // An agent that asks, or that finished since the last prompt, stands out from the others.
    let since = app.session(&k.session).map_or(0, |s| s.last_prompt);
    let alert = match a.status.state {
        State::Needs if hue.is_some() => Some(color),
        State::Done if hue.is_some() && a.last >= since => Some(color),
        _ => None,
    };
    let state = format!(" {dot} {}{time} ", a.status.label);
    let number = if n < 9 && !app.zoom && app.panes.len() > 1 { format!(" {} ", n + 1) } else { String::new() };
    let used = 7 + number.width() + state.width();
    let name = fit(&clean(&name), (area.width as usize).saturating_sub(used));
    let task = clean(&a.task);
    let told = name == task;
    let mut title = vec![Span::styled(number, EDGE.add_modifier(if focused { Modifier::REVERSED } else { Modifier::DIM }))];
    match hue {
        // Half blocks give the pill its ends in every font.
        Some(c) => title.extend([Span::styled("▐", c), Span::styled(name, Style::new().fg(INK).bg(c)), Span::styled("▌", c)]),
        None => title.push(Span::styled(format!(" {name} "), if focused { EDGE.bold() } else { EDGE })),
    }
    let state = match a.status.state {
        _ if alert.is_some() => Span::styled(state, Style::new().fg(INK).bg(color)),
        State::Closed | State::Stopped => Span::styled(state, EDGE.dim()),
        _ => Span::styled(state, color),
    };
    let mut foot = vec![];
    if k.agent == MAIN && app.term(&k.session).is_some_and(|t| t.team) {
        foot.push(Span::styled(" Team mode ", EDGE.bold()));
    }
    if let Some(s) = app.session(&k.session).filter(|s| k.agent == MAIN && !s.branch.is_empty()) {
        foot.push(Span::styled(format!(" {} ", fit(&clean(&s.branch), 24)), EDGE.dim()));
    }
    if a.files > 0 && area.width >= 60 {
        foot.push(" ".into());
        foot.extend(changes(a.add, a.del));
        foot.push(" ".into());
    }
    let mut block = frame(alert, focused).title(Line::from(title)).title(Line::from(state).right_aligned()).title_bottom(Line::from(foot));
    let runs_on = format!("{} {}", model_name(&a.model), a.effort).trim().to_string();
    if k.agent != MAIN && !runs_on.is_empty() {
        block = block.title_bottom(Line::styled(format!(" {runs_on} "), EDGE.dim()).right_aligned());
    }
    f.render_widget(block, area);
    let inner = inner(area);
    if inner.width < 4 || inner.height == 0 {
        return;
    }
    if k.agent == MAIN
        && let Some(t) = app.term(&k.session)
    {
        let cursor = draw_term(t, inner, f.buffer_mut());
        if t.closed {
            let msg = Rect { y: inner.bottom() - 1, height: 1, ..inner };
            f.render_widget(Clear, msg);
            f.render_widget(Line::styled(fit("Claude closed. Enter continues it, Alt+W removes this pane.", inner.width as usize), BOLD), msg);
        } else if focused && let Some(p) = cursor {
            f.set_cursor_position(p);
        }
        return;
    }
    let mut body = inner;
    if app.can_message(k) && inner.height > 3 {
        body.height -= 1;
        draw_prompt(f, app, k, &a.name, Rect { y: body.bottom(), height: 1, ..inner }, focused);
        if body.height > 3 {
            // A line from edge to edge makes the lowest part of the frame the prompt box.
            body.height -= 1;
            let thick = alert.is_some();
            let y = body.bottom();
            f.render_widget(Span::styled("─".repeat(area.width as usize - 2), Color::DarkGray), Rect { x: area.x + 1, y, width: area.width - 2, height: 1 });
            for (x, s) in [(area.x, if thick { "┠" } else { "├" }), (area.right() - 1, if thick { "┨" } else { "┤" })] {
                f.buffer_mut()[(x, y)].set_symbol(s);
            }
        }
    }
    let big = app.zoom;
    if k.agent != MAIN && !told && body.height > 3 {
        f.render_widget(Line::styled(fit(&task, body.width as usize), DIM), Rect { height: 1, ..body });
        body = Rect { y: body.y + 1, height: body.height - 1, ..body };
    }
    let events = app.store.lock().unwrap().events(&k.session, &k.agent, 1500);
    let skip_task = usize::from(k.agent != MAIN && !app.zoom && matches!(events.first().map(|e| &e.kind), Some(Kind::Prompt(_))));
    let scroll = app.scroll.get(k).copied().unwrap_or(0);
    let (lines, at) = tail_lines(&events[skip_task..], body.width as usize, body.height as usize, scroll, big, a.status.state.active());
    if scroll != at {
        app.scroll.insert(k.clone(), at);
    }
    if lines.is_empty() {
        f.render_widget(Line::styled(fit(if a.status.state.active() { "Starting" } else { "Nothing here yet" }, body.width as usize), DIM), Rect { height: 1, ..body });
    }
    f.render_widget(Paragraph::new(lines), body);
    if at > 0 {
        let s = format!(" ↓ {at} lines below ");
        let w = (s.width() as u16).min(inner.width);
        f.render_widget(Line::styled(s, Modifier::REVERSED), Rect { x: inner.x, y: area.bottom() - 1, width: w, height: 1 });
    }
}

/// "claude-opus-5-6" as "Opus 5.6".
fn model_name(id: &str) -> String {
    let id = id.rsplit_once("claude-").map_or(id, |x| x.1);
    let parts = id.split(['-', '[', ']', '@']);
    let (number, word): (Vec<&str>, Vec<&str>) = parts.filter(|p| !p.is_empty()).partition(|p| p.chars().all(|c| c.is_ascii_digit()));
    // A long number is a date.
    let version: Vec<&str> = number.into_iter().filter(|n| n.len() < 3).collect();
    let word = word.first().copied().unwrap_or_default();
    let name: String = word.chars().take(1).flat_map(char::to_uppercase).chain(word.chars().skip(1)).collect();
    clean(format!("{name} {}", version.join(".")).trim())
}

/// The line at the bottom of an agent's pane where the user writes to it.
fn draw_prompt(f: &mut Frame, app: &App, k: &PaneKey, name: &str, area: Rect, focused: bool) {
    let hue = app.colors.get(k).map_or(Color::Reset, |c| Color::Indexed(COLORS[*c]));
    let room = (area.width as usize).saturating_sub(3);
    let draft = app.drafts.get(k).map(|s| clean(s)).unwrap_or_default();
    // The end of a long message stays in view.
    let shown = fit_end(&draft, room);
    let text = if draft.is_empty() { Span::styled(fit(&format!("Message {}", clean(name)), room), DIM) } else { shown.clone().into() };
    f.render_widget(Line::from(vec![Span::styled("› ", BOLD.fg(hue)), text]), area);
    if focused {
        f.set_cursor_position(Position::new(area.x + 2 + shown.width() as u16, area.y));
    }
}

fn draw_side(f: &mut Frame, app: &App) {
    let focused = app.focus == Focus::Side && app.dialog.is_none();
    f.render_widget(frame(None, focused).title(Span::styled(" Sessions ", if focused { EDGE.bold() } else { EDGE })), app.side);
    let inner = inner(app.side);
    let w = inner.width as usize;
    for (i, r) in app.rows().iter().skip(app.side_top).take(inner.height as usize).enumerate() {
        let line = match r {
            Row::Gap => Line::default(),
            Row::All => {
                let n: usize = app.sessions.iter().filter(|s| s.open).map(|s| s.working() + usize::from(s.main.status.state == State::Working)).sum();
                Line::from(fit(&format!("Everything open ({n} working)"), w))
            }
            Row::Project(p) => Line::styled(fit(&clean(p), w), BOLD),
            Row::Session(id) => {
                let Some(s) = app.session(id) else { continue };
                let (dot, color) = mark(s.status.state);
                let new = app.unread.contains(id);
                let right = match (s.open, s.helpers.len()) {
                    _ if new => "new".into(),
                    (false, _) => ago(s.last),
                    (true, 0) => String::new(),
                    (true, n) => format!("{}/{n}", s.working()),
                };
                let room = w.saturating_sub(3 + right.width());
                let title = fit(&clean(&s.title), room);
                let gap = " ".repeat(room - title.width() + 1);
                Line::from(vec![Span::styled(dot, color), " ".into(), title.into(), gap.into(), Span::styled(right, if new { BOLD } else { DIM })])
            }
        };
        let row = Rect { y: inner.y + i as u16, height: 1, ..inner };
        f.render_widget(line, row);
        if app.is_selected(r) {
            f.buffer_mut().set_style(row, if focused { Modifier::REVERSED } else { Modifier::BOLD });
            f.render_widget(Span::from("▌"), Rect { x: inner.x - 1, width: 1, ..row });
        }
    }
}

fn draw_bar(f: &mut Frame, app: &App, area: Rect) {
    let asks = app.asks();
    let on_agent = matches!(&app.focus, Focus::Pane(k) if app.can_message(k));
    let mut keys = vec![("Alt+N", "new"), ("Alt+S", "sessions"), ("Alt+Z", "zoom"), ("Alt+H", "keys"), ("Alt+Q", "quit")];
    if on_agent {
        keys.insert(0, ("Alt+M", "effort and model"));
    }
    let working: usize = app.sessions.iter().filter(|s| s.open).map(|s| s.working()).sum();
    let count = if working == 0 { String::new() } else { format!("{} {working} agent{} working ", pulse(), if working == 1 { "" } else { "s" }) };
    let mut spans = vec![];
    if asks > 0 {
        spans.push(Span::styled(if asks == 1 { " ▲ 1 session needs you: Alt+U ".into() } else { format!(" ▲ {asks} sessions need you: Alt+U ") }, Style::new().fg(INK).bg(Color::Yellow)));
        spans.push(" ".into());
    } else if !app.unread.is_empty() {
        spans.push(Span::styled(format!(" {} new: Alt+U ", app.unread.len()), Modifier::REVERSED));
        spans.push(" ".into());
    }
    let problem = app.store.lock().unwrap().problem().map(|p| match p {
        LiveProblem::Missing => "Claude Code was not found, so status is a guess.",
        LiveProblem::NoAnswer => "Claude Code did not report its status. Update it if this stays.",
    });
    match (&app.flash, problem) {
        (Some((t, _)), _) => spans.push(Span::styled(format!(" {t}"), BOLD)),
        _ if app.panes.is_empty() && app.sel == Sel::Home => {}
        (_, Some(p)) => spans.push(Span::styled(format!(" {p}"), Color::Yellow)),
        _ => {
            if app.hidden > 0 {
                spans.push(if app.hidden == 1 { " 1 more agent does not fit. ".into() } else { format!(" {} more agents do not fit. ", app.hidden).into() });
            }
            spans.push(" ".into());
            let left = (area.width as usize).saturating_sub(Line::from(spans.clone()).width());
            let roomy = left > 70 + count.width();
            spans.extend(hints(&keys, if roomy { left - count.width() } else { left }));
            if roomy {
                let w = count.width() as u16;
                f.render_widget(Span::styled(count, Color::Cyan), Rect { x: area.right() - w, width: w, ..area });
            }
        }
    }
    f.render_widget(Line::from(spans), area);
}

fn draw_dialog(f: &mut Frame, d: &Dialog, area: Rect) {
    let mut cursor = None;
    let title_text;
    let (title, lines): (&str, Vec<Line>) = match d {
        Dialog::Quit => ("Quit", vec!["The Claude sessions opened here will close.".into(), "Their conversations are kept, so you can continue them later.".into(), Line::default(), hints(&[("Enter", "quit"), ("Esc", "back")], 60).into()]),
        Dialog::Close { .. } => ("Close session", vec!["Claude and its agents in this session will stop.".into(), "The conversation is kept, so you can continue it later.".into(), Line::default(), hints(&[("Enter", "close"), ("Esc", "back")], 60).into()]),
        Dialog::Help => (
            "Keys",
            [
                ("Alt+arrows", "Move between panes and the list"),
                ("Alt+1 to 9", "Go to a pane by its number"),
                ("Alt+U", "Go to the session that needs you or just finished"),
                ("Alt+Z", "Make one pane fill the screen, and back"),
                ("Alt+M on an agent", "Change its effort or model"),
                ("Alt+N", "Start Claude in a project"),
                ("Tab after Alt+N", "Switch team mode on or off"),
                ("Alt+W", "Close a session opened here"),
                ("Alt+A", "Show everything that is open"),
                ("Alt+E", "Show or hide agents from before your last prompt"),
                ("Alt+S", "Show or hide the session list"),
                ("Alt+Q", "Quit"),
                ("Enter in the list", "Continue a closed session here"),
                ("Up, Down, wheel", "Scroll an agent's work"),
                ("Enter on an agent", "Send your message, or zoom if there is none"),
                ("Shift+drag", "Select text to copy, in most terminals"),
            ]
            .iter()
            .map(|(k, v)| Line::from(vec![Span::styled(format!("{k:<19}"), BOLD), (*v).into()]))
            .collect(),
        ),
        Dialog::Tune { name, pick, row, .. } => {
            let mut v: Vec<Line> = vec![];
            for (r, what) in ["Effort", "Model"].iter().enumerate() {
                let mut line = vec![Span::styled(format!("{} {what:<8}", if *row == r { "›" } else { " " }), if *row == r { BOLD } else { DIM })];
                line.extend(CHOICES[r].iter().enumerate().map(|(i, c)| Span::styled(format!(" {c} "), if pick[r] == Some(i) { Modifier::REVERSED.into() } else { Style::new() })));
                v.push(line.into());
            }
            v.push(Line::default());
            v.push("Claude Code cannot change an agent that has started.".into());
            v.push("A new one takes over its task. Changed files stay.".into());
            v.push(Line::default());
            v.push(hints(&[("Enter", "apply"), ("Arrows", "choose"), ("Esc", "back")], 60).into());
            title_text = clean(name);
            (&title_text, v)
        }
        Dialog::New { input, pick, folders, error, team } => {
            let w = 66;
            let found = matching(input, folders);
            let at = chosen(input, *pick, &found);
            let shown: String = {
                let g: Vec<&str> = input.graphemes(true).collect();
                g[g.len().saturating_sub(w - 4)..].concat()
            };
            cursor = Some(shown.width() as u16 + 2);
            let entry = if shown.is_empty() { Span::styled("Search, or paste a folder", DIM) } else { shown.into() };
            let mut v = vec![Line::from(vec![Span::styled("› ", BOLD), entry]), Line::default()];
            let top = at.unwrap_or(0).saturating_sub(7);
            let names = found.iter().map(|p| project_of(p, p)).skip(top).take(8);
            for (i, (path, name)) in names.enumerate() {
                let on = at == Some(top + i);
                let name = fit(&clean(&name), 24);
                let line = Line::from(vec![format!(" {name}{}", " ".repeat(26 - name.width())).into(), Span::styled(format!("{:<39}", fit_end(&clean(&path), 38)), if on { Style::new() } else { DIM })]);
                v.push(if on { line.style(Modifier::REVERSED) } else { line });
            }
            if found.len() > 8 {
                v.push(Line::styled(format!(" {} projects, type to search", found.len()), DIM));
            }
            if at.is_none() && error.is_empty() {
                let folder = std::path::Path::new(input.trim()).is_dir();
                v.push(Line::styled(if folder { " Enter opens this folder" } else { " No project matches. Paste the full path of a folder." }, DIM));
            }
            v.extend(wrap(error, w).into_iter().map(|l| Line::styled(l, Color::LightRed)));
            v.push(Line::default());
            let choice = |on: bool, text: &'static str| Span::styled(text, if on { Modifier::REVERSED.into() } else { DIM });
            v.push(Line::from(vec![Span::styled(" Team mode  ", BOLD), choice(!team, " off "), choice(*team, " on ")]));
            v.push(Line::styled(" On: Claude starts agents for larger jobs by itself.", DIM));
            v.push(Line::styled(" This uses more of your Claude plan.", DIM));
            v.push(Line::default());
            v.push(hints(&[("Enter", "start"), ("Up, Down", "choose"), ("Tab", "team mode"), ("Esc", "back")], w).into());
            ("New session: choose a project", v)
        }
    };
    let w = (lines.iter().map(Line::width).max().unwrap_or(0) as u16 + 4).min(area.width);
    let h = (lines.len() as u16 + 2).min(area.height);
    let at = Rect::new(area.x + (area.width - w) / 2, area.y + (area.height - h) / 2, w, h);
    f.render_widget(Clear, at);
    let block = Block::bordered().border_type(BorderType::Rounded).title(Span::styled(format!(" {title} "), BOLD)).padding(ratatui::widgets::Padding::horizontal(1));
    let inner = block.inner(at);
    f.render_widget(block, at);
    if let Some(c) = cursor {
        f.set_cursor_position(Position::new((inner.x + c).min(inner.right().saturating_sub(1)), inner.y));
    }
    f.render_widget(Paragraph::new(lines), inner);
}

/// The logo: an L for the main agent, holding the panes of four others.
fn logo() -> Vec<Line<'static>> {
    let row = |main: &'static str, pane: &'static str, first: usize| {
        let pane = |i: usize| Span::styled(pane, Color::Indexed(COLORS[i]));
        Line::from(vec![main.into(), " ".into(), pane(first), " ".into(), pane(first + 1)])
    };
    vec![
        row("▄███", "████", 0),
        row("████", "████", 0),
        row("████", "▄▄▄▄", 2),
        row("████", "████", 2),
        row("████", "▀▀▀▀", 2),
        "██████████████".into(),
        "▀████████████▀".into(),
        Line::default(),
    ]
}

/// What a new user sees first.
fn draw_home(f: &mut Frame, app: &App, area: Rect) {
    let key = |k: &'static str, what: &'static str| Line::from(vec![Span::styled(format!("{k:<9}"), BOLD), what.into()]);
    let mut lines = vec![
        Line::from(vec![Span::styled("Leadpane", BOLD), Span::styled(concat!("  ", env!("CARGO_PKG_VERSION")), DIM)]),
        Line::styled("Teams of Claude Code agents, side by side", DIM),
        Line::default(),
        key("Alt+N", "New session in a project"),
        key("Alt+S", "Show your sessions"),
        key("Alt+H", "All keys"),
        key("Alt+Q", "Quit"),
    ];
    let (missing, signed_out) = {
        let s = app.store.lock().unwrap();
        (s.problem() == Some(LiveProblem::Missing), s.signed_out)
    };
    if missing {
        lines.push(Line::default());
        lines.push(Line::styled("Claude Code was not found. Install it first.", Color::Yellow));
    } else if signed_out {
        lines.push(Line::default());
        lines.push(Line::styled("Claude Code is not signed in.", Color::Yellow));
        lines.push("Start a session to sign in, or type /login there.".into());
        lines.push("You need a paid Claude plan or an API account.".into());
    }
    // The text matters more than the logo where there is no room for both.
    let logo = logo();
    if area.height as usize >= logo.len() + lines.len() + 2 {
        lines.splice(0..0, logo);
    }
    let w = (lines.iter().map(Line::width).max().unwrap_or(0) as u16).min(area.width);
    let h = (lines.len() as u16).min(area.height);
    let at = Rect::new(area.x + (area.width - w) / 2, area.y + (area.height - h) / 2, w, h);
    f.render_widget(Paragraph::new(lines), at);
}

pub fn draw(f: &mut Frame, app: &mut App) {
    let area = f.area();
    if area.width < 40 || area.height < 10 {
        f.render_widget(Paragraph::new("Make this window larger"), area);
        return;
    }
    app.arrange(area);
    if app.list {
        draw_side(f, app);
    }
    for (n, (k, r)) in app.panes.clone().into_iter().enumerate() {
        draw_pane(f, app, &k, r, n);
    }
    let main = Rect { x: app.side.right(), width: area.width - app.side.width, ..app.side };
    if app.sel == Sel::Home {
        draw_home(f, app, main);
    } else if app.panes.is_empty() {
        let text = match (app.ready, app.sessions.is_empty()) {
            (false, _) => "Reading your Claude Code history",
            (_, true) => "No Claude Code sessions yet. Press Alt+N to start one.",
            _ => "No session is open. Press Alt+N to start one, or pick one on the left and press Enter.",
        };
        let lines: Vec<Line> = wrap(text, main.width.saturating_sub(4).min(60) as usize).into_iter().map(|l| Line::styled(l, DIM).centered()).collect();
        let h = lines.len() as u16;
        Paragraph::new(lines).render(Rect { y: main.y + main.height / 2, height: h.min(main.height / 2), ..main }, f.buffer_mut());
    }
    draw_bar(f, app, Rect { y: area.bottom() - 1, height: 1, ..area });
    if let Some(d) = app.dialog.take() {
        draw_dialog(f, &d, area);
        app.dialog = Some(d);
    }
}

/// Used by `leadpane list`.
pub fn list_line(a: &AgentView, extra: &str) -> String {
    let (dot, _) = mark(a.status.state);
    let now = if a.now.is_empty() { &a.task } else { &a.now };
    format!("{}{dot} {:<22} {:<24} {}{extra}", "  ".repeat(a.depth + 1), fit(&clean(&a.name), 22), a.status.label, fit(&clean(now), 70))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_and_cuts() {
        assert_eq!(wrap("one two three", 7), ["one two", "three"]);
        assert_eq!(wrap("abcdefghij", 4), ["abcd", "efgh", "ij"]);
        assert_eq!(wrap("go on now.", 9), ["go on", "now."]);
        assert_eq!(wrap("a\n\nb", 9), ["a", "", "b"]);
        assert_eq!(fit("abcdef", 4), "abc…");
        assert_eq!(model_name("claude-opus-5-6"), "Opus 5.6");
        assert_eq!(model_name("us.anthropic.claude-haiku-4-5-20251001-v1:0"), "Haiku 4.5");
        assert_eq!(model_name(""), "");
        assert_eq!(fit_end("abcdef", 4), "…def");
        assert_eq!(fit_end("你好世界", 6), "…世界");
        assert_eq!(clean("a\x1b[31mb\tc"), "a[31mb    c");
        for w in 1..12 {
            assert!(wrap("नमस्ते दुनिया 你好世界 hello", w.max(2)).iter().all(|l| l.width() <= w.max(2)));
        }
    }
}
