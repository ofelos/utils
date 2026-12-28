use super::{Dict, Object, Result, broken};

/// Tiefste Verschachtelung von Arrays und Dictionarys in einem Objekt.
const MAX_DEPTH: usize = 100;

/// Liest Werte ab einer Stelle der Datei.
pub struct Parser<'a> {
    data: &'a [u8],
    pub pos: usize,
}

pub fn is_space(b: u8) -> bool {
    matches!(b, 0 | b'\t' | b'\n' | 0x0c | b'\r' | b' ')
}

/// Zeichen, die in PDF ein Wort fortsetzen, also weder Leerraum noch Trennzeichen sind.
pub fn is_regular(b: u8) -> bool {
    !is_space(b) && !matches!(b, b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%')
}

impl<'a> Parser<'a> {
    pub fn new(data: &'a [u8], pos: usize) -> Parser<'a> {
        // Kaputte Dateien verweisen auch hinter ihr Ende. Dort gibt es nichts zu lesen.
        Parser { data, pos: pos.min(data.len()) }
    }

    fn peek(&self) -> Option<u8> {
        self.data.get(self.pos).copied()
    }

    fn starts_with(&self, text: &[u8]) -> bool {
        self.data.get(self.pos..).is_some_and(|rest| rest.starts_with(text))
    }

    /// Überspringt Leerraum und Kommentare.
    pub fn skip_space(&mut self) {
        while let Some(b) = self.peek() {
            if b == b'%' {
                while self.peek().is_some_and(|b| b != b'\n' && b != b'\r') {
                    self.pos += 1;
                }
            } else if is_space(b) {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    /// Das nächste Wort, leer vor einem Trennzeichen oder am Ende.
    pub fn word(&mut self) -> &'a [u8] {
        self.skip_space();
        let start = self.pos;
        while self.peek().is_some_and(is_regular) {
            self.pos += 1;
        }
        &self.data[start..self.pos]
    }

    /// Nimmt `word`, falls es als Nächstes kommt.
    pub fn take_word(&mut self, word: &str) -> bool {
        let before = self.pos;
        if self.word() == word.as_bytes() {
            return true;
        }
        self.pos = before;
        false
    }

    /// Eine Zahl ohne Vorzeichen, sonst bleibt die Stelle unverändert.
    pub fn unsigned<T: std::str::FromStr>(&mut self) -> Option<T> {
        let before = self.pos;
        let word = self.word();
        let number =
            if word.iter().all(u8::is_ascii_digit) { std::str::from_utf8(word).ok().and_then(|digits| digits.parse().ok()) } else { None };
        if number.is_none() {
            self.pos = before;
        }
        number
    }

    /// Kopf eines eigenen Objekts: Nummer, Generation und `obj`.
    pub fn object_header(&mut self) -> Option<(u32, u16)> {
        let num = self.unsigned()?;
        let generation = self.unsigned()?;
        self.take_word("obj").then_some((num, generation))
    }

    pub fn object(&mut self) -> Result<Object> {
        self.value(0)
    }

    fn value(&mut self, depth: usize) -> Result<Object> {
        if depth > MAX_DEPTH {
            return broken("Werte sind zu tief verschachtelt");
        }
        self.skip_space();
        let at = self.pos;
        match self.peek() {
            Some(b'/') => self.name().map(Object::Name),
            Some(b'(') => self.text().map(Object::Text),
            Some(b'<') if self.starts_with(b"<<") => self.dict(depth).map(Object::Dict),
            Some(b'<') => self.hex_text().map(Object::Text),
            Some(b'[') => self.array(depth),
            Some(b'0'..=b'9' | b'+' | b'-' | b'.') => self.number(),
            _ => match self.word() {
                b"null" => Ok(Object::Null),
                b"true" => Ok(Object::Bool(true)),
                b"false" => Ok(Object::Bool(false)),
                _ => broken(format!("unerwartetes Zeichen an Stelle {at}")),
            },
        }
    }

    fn array(&mut self, depth: usize) -> Result<Object> {
        self.pos += 1;
        let mut items = Vec::new();
        loop {
            self.skip_space();
            if self.peek() == Some(b']') {
                self.pos += 1;
                return Ok(Object::Array(items));
            }
            items.push(self.value(depth + 1)?);
        }
    }

    fn dict(&mut self, depth: usize) -> Result<Dict> {
        self.pos += 2;
        let mut entries = Vec::new();
        loop {
            self.skip_space();
            if self.starts_with(b">>") {
                self.pos += 2;
                return Ok(Dict::new(entries));
            }
            if self.peek() != Some(b'/') {
                return broken(format!("Schlüssel erwartet an Stelle {}", self.pos));
            }
            let key = self.name()?;
            entries.push((key, self.value(depth + 1)?));
        }
    }

    fn name(&mut self) -> Result<Vec<u8>> {
        self.pos += 1;
        let mut name = Vec::new();
        while let Some(b) = self.peek().filter(|&b| is_regular(b)) {
            self.pos += 1;
            let code = if b == b'#' { self.hex_pair() } else { None };
            if code.is_some() {
                self.pos += 2;
            }
            name.push(code.unwrap_or(b));
        }
        Ok(name)
    }

    fn hex_pair(&self) -> Option<u8> {
        let pair = self.data.get(self.pos..self.pos + 2)?;
        Some(hex_digit(pair[0])? * 16 + hex_digit(pair[1])?)
    }

    fn text(&mut self) -> Result<Vec<u8>> {
        let start = self.pos;
        self.pos += 1;
        let mut text = Vec::new();
        let mut open = 1;
        while let Some(b) = self.peek() {
            self.pos += 1;
            match b {
                b'(' => open += 1,
                b')' => {
                    open -= 1;
                    if open == 0 {
                        return Ok(text);
                    }
                }
                b'\\' => {
                    self.escape(&mut text);
                    continue;
                }
                // Jedes Zeilenende in einem Text zählt als \n.
                b'\r' => {
                    self.skip_newline_after_cr();
                    text.push(b'\n');
                    continue;
                }
                _ => {}
            }
            text.push(b);
        }
        broken(format!("Text ab Stelle {start} endet nicht"))
    }

    fn escape(&mut self, text: &mut Vec<u8>) {
        let Some(b) = self.peek() else { return };
        self.pos += 1;
        match b {
            b'n' => text.push(b'\n'),
            b'r' => text.push(b'\r'),
            b't' => text.push(b'\t'),
            b'b' => text.push(8),
            b'f' => text.push(12),
            b'0'..=b'7' => {
                let mut code = u32::from(b - b'0');
                for _ in 0..2 {
                    let Some(digit @ b'0'..=b'7') = self.peek() else { break };
                    code = code * 8 + u32::from(digit - b'0');
                    self.pos += 1;
                }
                text.push((code & 0xff) as u8);
            }
            // Ein Zeilenende hinter \ setzt den Text auf der nächsten Zeile fort.
            b'\n' => {}
            b'\r' => self.skip_newline_after_cr(),
            _ => text.push(b),
        }
    }

    fn skip_newline_after_cr(&mut self) {
        if self.peek() == Some(b'\n') {
            self.pos += 1;
        }
    }

    fn hex_text(&mut self) -> Result<Vec<u8>> {
        let start = self.pos + 1;
        let Some(len) = self.data[start..].iter().position(|&b| b == b'>') else {
            return broken(format!("Text ab Stelle {start} endet nicht"));
        };
        self.pos = start + len + 1;
        hex_bytes(&self.data[start..start + len])
    }

    fn number(&mut self) -> Result<Object> {
        let at = self.pos;
        let word = self.word();
        if !word.iter().all(|b| matches!(b, b'0'..=b'9' | b'+' | b'-' | b'.')) {
            return broken(format!("ungültige Zahl an Stelle {at}"));
        }
        let Some(number) = std::str::from_utf8(word).ok().and_then(|text| text.parse::<i64>().ok()) else {
            return Ok(Object::Real(word.to_vec()));
        };
        let after = self.pos;
        if word.iter().all(u8::is_ascii_digit)
            && let Ok(num) = u32::try_from(number)
            && let Some(generation) = self.unsigned()
            && self.take_word("R")
        {
            return Ok(Object::Ref { num, generation });
        }
        self.pos = after;
        Ok(Object::Integer(number))
    }
}

fn hex_digit(b: u8) -> Option<u8> {
    char::from(b).to_digit(16).map(|digit| digit as u8)
}

/// Liest Hexadezimalziffern, Leerraum zählt nicht. Eine fehlende letzte Ziffer ist 0.
pub fn hex_bytes(text: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 2 + 1);
    let mut high = None;
    for &b in text.iter().filter(|&&b| !is_space(b)) {
        let Some(digit) = hex_digit(b) else {
            return broken("ungültige Hexadezimalziffer");
        };
        match high.take() {
            Some(first) => out.push(first * 16 + digit),
            None => high = Some(digit),
        }
    }
    out.extend(high.map(|first| first * 16));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Result<Object> {
        Parser::new(text.as_bytes(), 0).object()
    }

    fn text(value: &str) -> Object {
        Object::Text(value.as_bytes().to_vec())
    }

    #[test]
    fn zahlen_und_verweise() {
        assert_eq!(read("12").unwrap(), Object::Integer(12));
        assert_eq!(read("-12").unwrap(), Object::Integer(-12));
        assert_eq!(read("12 0 R").unwrap(), Object::Ref { num: 12, generation: 0 });
        assert_eq!(read("12 0 Rest").unwrap(), Object::Integer(12));
        assert_eq!(read("-0.10").unwrap(), Object::Real(b"-0.10".to_vec()));
        // Zu groß für eine Ganzzahl, bleibt aber wortgleich erhalten.
        assert_eq!(read("99999999999999999999").unwrap(), Object::Real(b"99999999999999999999".to_vec()));
        assert!(read("1e5").is_err());
    }

    #[test]
    fn texte_mit_allen_schreibweisen() {
        assert_eq!(read(r"(a\(b\)\\ (c) \101\7)").unwrap(), text("a(b)\\ (c) A\u{7}"));
        assert_eq!(read("(a\r\nb\\\r\nc\\\nd\re)").unwrap(), text("a\nbcd\ne"));
        assert_eq!(read("<41 42 4>").unwrap(), text("AB@"));
        assert!(read("(offen").is_err() && read("<41").is_err() && read("<4G>").is_err());
    }

    #[test]
    fn dictionarys_sind_sortiert_und_eindeutig() {
        let expected = Object::Dict(Dict::new(vec![
            (b"A".to_vec(), Object::Integer(2)),
            (b"B C".to_vec(), Object::Array(vec![Object::Null, Object::Bool(true)])),
        ]));
        assert_eq!(read("<</B#20C[null true]/A 1%x\n/A 2>>").unwrap(), expected);
        for wrong in ["<</A>>", "<<1 2>>", "<</A 1", "[1 2", "]", "", "<</A 1>"] {
            assert!(read(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn tiefe_verschachtelung_ist_ein_fehler() {
        assert!(read(&"[".repeat(100_000)).is_err());
        assert!(read(&format!("{}{}", "[".repeat(50), "]".repeat(50))).is_ok());
    }
}
