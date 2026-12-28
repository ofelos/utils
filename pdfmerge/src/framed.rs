//! Dateien über die Standardeingabe, damit sie nicht erst auf der Platte liegen müssen.
//!
//! Je Datei kommt eine Zeile mit der Länge in Bytes und danach der Inhalt. Eine Zeile `0`
//! schließt ab. Fehlt sie, ist die Übertragung abgerissen: Ohne sie sähe ein Abbruch
//! zwischen zwei Dateien wie ein ordentliches Ende aus, und Dateien fehlten unbemerkt.
//! Aus demselben Grund darf nach ihr nichts mehr kommen: Eine leere Datei mitten in der
//! Übertragung sieht genauso aus wie der Abschluss.

use std::io::{BufRead, Read};

use crate::pdf::MAX_BYTES;

/// Höchstens so viele Ziffern hat eine Länge, dazu kommt das Zeilenende.
const MAX_DIGITS: u64 = 9;

/// Liest die nächste Datei nach `into`. `false` heißt: Der Absender hat abgeschlossen.
pub fn read_next(from: &mut impl BufRead, into: &mut Vec<u8>) -> Result<bool, String> {
    let size = read_length(from)?;
    into.clear();
    if size == 0 {
        let rest = from.fill_buf().map_err(|e| e.to_string())?;
        return if rest.is_empty() {
            Ok(false)
        } else {
            Err("Nach der Abschlusszeile 0 folgen weitere Daten, vermutlich war eine Datei leer".into())
        };
    }
    let read = from.take(size as u64).read_to_end(into).map_err(|e| e.to_string())?;
    if read < size { Err(incomplete()) } else { Ok(true) }
}

fn read_length(from: &mut impl BufRead) -> Result<usize, String> {
    let mut line = Vec::new();
    from.take(MAX_DIGITS + 1).read_until(b'\n', &mut line).map_err(|e| e.to_string())?;
    let ended = line.pop_if(|b| *b == b'\n').is_some();
    if !line.iter().all(u8::is_ascii_digit) || (line.is_empty() && ended) || line.len() as u64 > MAX_DIGITS {
        return Err("Längenangabe in der Standardeingabe ist ungültig".into());
    }
    if !ended {
        return Err(incomplete());
    }
    let size = line.iter().fold(0, |sum, b| sum * 10 + usize::from(b - b'0'));
    if size > MAX_BYTES { Err("Datei in der Standardeingabe ist größer als 512 MiB".into()) } else { Ok(size) }
}

fn incomplete() -> String {
    "Standardeingabe endet ohne Abschlusszeile 0, die Übertragung ist unvollständig".into()
}

#[cfg(test)]
mod tests {
    use std::io::BufReader;

    use super::*;

    /// Liefert höchstens drei Bytes am Stück.
    fn read_all(text: &str) -> Result<Vec<String>, String> {
        let mut from = BufReader::with_capacity(3, text.as_bytes());
        let (mut files, mut data) = (Vec::new(), Vec::new());
        while read_next(&mut from, &mut data)? {
            files.push(String::from_utf8(data.clone()).unwrap());
        }
        Ok(files)
    }

    #[test]
    fn dateien_kommen_einzeln_und_in_ihrer_reihenfolge_an() {
        assert_eq!(read_all("5\nerste12\nzweite Datei1\n30\n").unwrap(), ["erste", "zweite Datei", "3"]);
    }

    #[test]
    fn eine_abgerissene_uebertragung_ist_ein_fehler() {
        for text in ["", "5\nerst", "5\nerste", "5\nerste1", "5\nerste0"] {
            assert_eq!(read_all(text), Err(incomplete()), "{text:?}");
        }
    }

    #[test]
    fn ungueltige_laengen_werden_abgewiesen() {
        for text in ["\n", "x\n", "-1\n", " 5\nerste0\n", "9999999999\n", "600000000\n"] {
            assert!(read_all(text).is_err(), "{text:?}");
        }
    }

    #[test]
    fn eine_leere_datei_zwischen_zwei_anderen_beendet_die_uebertragung_nicht_unbemerkt() {
        for text in ["5\nerste0\n6\ndritte0\n", "5\nerste0\n0\n", "0\nx"] {
            assert!(read_all(text).is_err(), "{text:?}");
        }
    }
}
