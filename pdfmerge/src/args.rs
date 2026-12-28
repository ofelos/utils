use std::ffi::OsString;
use std::path::PathBuf;

pub const USAGE: &str = "\
Fügt PDF-Dateien verlustfrei zu einer möglichst kleinen Datei zusammen.

Aufruf: pdfmerge -o AUSGABE.pdf [Optionen] EINGABE.pdf...

  -o, --output DATEI  Zieldatei, wird erst nach vollständigem Erfolg ersetzt
      --pdf14         Aufbau nach PDF 1.4 ohne Objektströme, etwas größer
  -q, --quiet         keine Zusammenfassung, nur Warnungen und Fehler
  -h, --help          diese Hilfe
      --version       Versionsnummer

Als EINGABE steht - für die Standardeingabe: je Datei eine Zeile mit der Länge in
Bytes, dann der Inhalt, zum Schluss eine Zeile 0.

Exitcodes: 0 fertig, 1 Eingabe oder Ausgabe fehlerhaft, 2 falscher Aufruf
";

#[derive(Debug, PartialEq)]
pub enum Command {
    Help,
    Version,
    Merge { output: PathBuf, inputs: Vec<Input>, classic: bool, quiet: bool },
}

#[derive(Debug, PartialEq)]
pub enum Input {
    File(PathBuf),
    Stdin,
}

pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Command, String> {
    let mut args = args.into_iter();
    let mut output = None;
    let mut inputs = Vec::new();
    let (mut classic, mut quiet, mut only_files) = (false, false, false);
    while let Some(arg) = args.next() {
        if only_files || !arg.as_encoded_bytes().starts_with(b"-") {
            inputs.push(Input::File(arg.into()));
            continue;
        }
        match arg.to_str() {
            Some("-") => inputs.push(Input::Stdin),
            Some("--") => only_files = true,
            Some("-h" | "--help") => return Ok(Command::Help),
            Some("--version") => return Ok(Command::Version),
            Some("-q" | "--quiet") => quiet = true,
            Some("--pdf14") => classic = true,
            Some(option @ ("-o" | "--output")) => {
                let target = args.next().ok_or_else(|| format!("{option} braucht einen Dateinamen"))?;
                if output.replace(PathBuf::from(target)).is_some() {
                    return Err("Zieldatei mehrfach angegeben".into());
                }
            }
            _ => return Err(format!("unbekannte Option {}", arg.display())),
        }
    }
    let output = output.ok_or("Zieldatei fehlt (-o AUSGABE.pdf)")?;
    if inputs.is_empty() {
        return Err("keine Eingabedateien angegeben".into());
    }
    Ok(Command::Merge { output, inputs, classic, quiet })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(args: &[&str]) -> Result<Command, String> {
        parse(args.iter().map(OsString::from))
    }

    #[test]
    fn aufruf_mit_allen_angaben() {
        let expected = Command::Merge {
            output: "ziel.pdf".into(),
            inputs: vec![Input::File("a.pdf".into()), Input::Stdin, Input::File("-b.pdf".into()), Input::File("-".into())],
            classic: true,
            quiet: true,
        };
        assert_eq!(read(&["-q", "a.pdf", "-o", "ziel.pdf", "-", "--pdf14", "--", "-b.pdf", "-"]), Ok(expected));
    }

    #[test]
    fn unvollstaendige_und_unbekannte_angaben_werden_abgewiesen() {
        let wrong: [&[&str]; 6] =
            [&[], &["a.pdf"], &["-o", "z.pdf"], &["a.pdf", "-o"], &["-o", "z", "-o", "y", "a"], &["-dBATCH", "-o", "z", "a"]];
        for args in wrong {
            assert!(read(args).is_err(), "{args:?}");
        }
    }

    #[test]
    fn hilfe_und_version_brauchen_keine_dateien() {
        assert_eq!(read(&["--help"]), Ok(Command::Help));
        assert_eq!(read(&["--version"]), Ok(Command::Version));
    }
}
