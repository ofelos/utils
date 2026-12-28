//! Schreibt PDF-Werte in ihrer kürzesten Form.

use crate::pdf::is_regular;

/// Hängt ein Wort an und trennt es, wo es sonst mit dem vorigen verschmelzen würde.
pub fn put_word(out: &mut Vec<u8>, word: &[u8]) {
    if out.last().is_some_and(|&b| is_regular(b)) {
        out.push(b' ');
    }
    out.extend_from_slice(word);
}

pub fn put_ref(out: &mut Vec<u8>, num: u32) {
    put_word(out, format!("{num} 0 R").as_bytes());
}

pub fn put_name(out: &mut Vec<u8>, name: &[u8]) {
    out.push(b'/');
    for &b in name {
        if (b'!'..=b'~').contains(&b) && b != b'#' && is_regular(b) {
            out.push(b);
        } else {
            out.extend_from_slice(format!("#{b:02X}").as_bytes());
        }
    }
    // Ein Wort direkt hinter dem leeren Namen würde sonst zu seinem Teil.
    if name.is_empty() {
        out.push(b' ');
    }
}

pub fn put_text(out: &mut Vec<u8>, text: &[u8]) {
    out.push(b'(');
    for &b in text {
        match b {
            // Ein rohes \r läse sich als \n.
            b'\r' => out.extend_from_slice(b"\\r"),
            b'(' | b')' | b'\\' => out.extend_from_slice(&[b'\\', b]),
            _ => out.push(b),
        }
    }
    out.push(b')');
}
