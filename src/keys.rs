//! Turns key presses into the bytes that a terminal program expects.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

pub fn encode(k: &KeyEvent, app_cursor: bool) -> Vec<u8> {
    let shift = k.modifiers.contains(KeyModifiers::SHIFT);
    let mut alt = k.modifiers.contains(KeyModifiers::ALT);
    let mut ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
    if let (KeyCode::Char(c), true, true) = (k.code, alt, ctrl)
        && !c.is_ascii_alphanumeric()
    {
        // AltGr on many keyboards arrives as Ctrl+Alt, for characters like @ and {.
        (alt, ctrl) = (false, false);
    }
    let m = 1 + shift as u8 + 2 * alt as u8 + 4 * ctrl as u8;
    let cursor = |c: char| match (m, app_cursor) {
        (1, true) => format!("\x1bO{c}").into_bytes(),
        (1, false) => format!("\x1b[{c}").into_bytes(),
        _ => format!("\x1b[1;{m}{c}").into_bytes(),
    };
    let tilde = |n: u8| if m == 1 { format!("\x1b[{n}~").into_bytes() } else { format!("\x1b[{n};{m}~").into_bytes() };
    let plain = |b: &[u8]| if alt { [b"\x1b", b].concat() } else { b.to_vec() };
    match k.code {
        KeyCode::Char(c) if ctrl => match c.to_ascii_lowercase() {
            c @ 'a'..='z' => plain(&[c as u8 & 0x1f]),
            ' ' | '2' | '@' => plain(&[0]),
            '[' | '3' => plain(&[0x1b]),
            '\\' | '4' => plain(&[0x1c]),
            ']' | '5' => plain(&[0x1d]),
            '6' | '^' => plain(&[0x1e]),
            '7' | '/' | '_' | '-' => plain(&[0x1f]),
            _ => vec![],
        },
        KeyCode::Char(c) => plain(c.encode_utf8(&mut [0; 4]).as_bytes()),
        // Claude Code reads Escape then Enter as a new line in the prompt.
        KeyCode::Enter if shift || alt || ctrl => b"\x1b\r".to_vec(),
        KeyCode::Enter => b"\r".to_vec(),
        KeyCode::Tab if shift => b"\x1b[Z".to_vec(),
        KeyCode::BackTab => b"\x1b[Z".to_vec(),
        KeyCode::Tab => plain(b"\t"),
        KeyCode::Backspace if ctrl => vec![0x17],
        KeyCode::Backspace => plain(&[0x7f]),
        KeyCode::Esc => vec![0x1b],
        KeyCode::Up => cursor('A'),
        KeyCode::Down => cursor('B'),
        KeyCode::Right => cursor('C'),
        KeyCode::Left => cursor('D'),
        KeyCode::Home => cursor('H'),
        KeyCode::End => cursor('F'),
        KeyCode::Insert => tilde(2),
        KeyCode::Delete => tilde(3),
        KeyCode::PageUp => tilde(5),
        KeyCode::PageDown => tilde(6),
        KeyCode::F(n @ 1..=4) => format!("\x1bO{}", (b'P' + n - 1) as char).into_bytes(),
        KeyCode::F(n @ 5..=12) => tilde([15, 17, 18, 19, 20, 21, 23, 24][n as usize - 5]),
        _ => vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(code: KeyCode, m: KeyModifiers) -> Vec<u8> {
        encode(&KeyEvent::new(code, m), false)
    }

    #[test]
    fn encodes_keys() {
        use KeyModifiers as M;
        assert_eq!(e(KeyCode::Char('ह'), M::NONE), "ह".as_bytes());
        assert_eq!(e(KeyCode::Char('c'), M::CONTROL), [3]);
        assert_eq!(e(KeyCode::Char('p'), M::ALT), b"\x1bp");
        assert_eq!(e(KeyCode::Char('@'), M::ALT | M::CONTROL), b"@");
        assert_eq!(e(KeyCode::Enter, M::NONE), b"\r");
        assert_eq!(e(KeyCode::Enter, M::SHIFT), b"\x1b\r");
        assert_eq!(e(KeyCode::BackTab, M::SHIFT), b"\x1b[Z");
        assert_eq!(e(KeyCode::Up, M::NONE), b"\x1b[A");
        assert_eq!(e(KeyCode::Left, M::CONTROL), b"\x1b[1;5D");
        assert_eq!(encode(&KeyEvent::new(KeyCode::Up, M::NONE), true), b"\x1bOA");
    }
}
