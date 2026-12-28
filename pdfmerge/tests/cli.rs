//! Prüft das fertige Programm: Aufruf, Ausgaben, Exitcodes und den Umgang mit der Zieldatei.

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

const PAGE: &[u8] = b"%PDF-1.4
1 0 obj
<</Type/Catalog/Pages 2 0 R>>
endobj
2 0 obj
<</Type/Pages/Kids[3 0 R]/Count 1>>
endobj
3 0 obj
<</Type/Page/Parent 2 0 R/MediaBox[0 0 100 200]>>
endobj
xref
0 4
0000000000 65535 f 
0000000009 00000 n 
0000000054 00000 n 
0000000105 00000 n 
trailer
<</Size 4/Root 1 0 R>>
startxref
170
%%EOF
";

/// Eigenes Verzeichnis je Test, am Ende wird es gelöscht.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        let path = std::env::temp_dir().join(format!("pdfmerge-{name}-{}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("a.pdf"), PAGE).unwrap();
        Folder(path)
    }

    fn run(&self, args: &[&str], stdin: &[u8]) -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_pdfmerge"))
            .args(args)
            .current_dir(&self.0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // Bei einem Fehler liest das Programm nicht zu Ende, dann bricht das Schreiben ab.
        let _ = child.stdin.take().unwrap().write_all(stdin);
        child.wait_with_output().unwrap()
    }

    fn names(&self) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(&self.0).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn framed(files: &[&[u8]], end: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for file in files {
        out.extend_from_slice(format!("{}\n", file.len()).as_bytes());
        out.extend_from_slice(file);
    }
    out.extend_from_slice(end.as_bytes());
    out
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

#[test]
fn dateien_und_standardeingabe_ergeben_dasselbe() {
    let folder = Folder::new("gleich");
    let files = folder.run(&["-o", "dateien.pdf", "a.pdf", "a.pdf"], b"");
    assert_eq!(files.status.code(), Some(0));
    assert!(text(&files.stderr).starts_with("2 Dateien, 2 Seiten: "), "{}", text(&files.stderr));
    let stdin = folder.run(&["-q", "-o", "strom.pdf", "-"], &framed(&[PAGE, PAGE], "0\n"));
    assert_eq!((stdin.status.code(), text(&stdin.stderr)), (Some(0), String::new()));
    assert_eq!(fs::read(folder.0.join("dateien.pdf")).unwrap(), fs::read(folder.0.join("strom.pdf")).unwrap());
    assert_eq!(folder.names(), ["a.pdf", "dateien.pdf", "strom.pdf"]);
}

#[test]
fn bei_fehlern_bleibt_die_alte_zieldatei_und_kein_rest() {
    let folder = Folder::new("fehler");
    fs::write(folder.0.join("ziel.pdf"), "alt").unwrap();
    fs::write(folder.0.join("kaputt.pdf"), "%PDF-1.4\n").unwrap();
    let cases: [(&[&str], Vec<u8>, &str); 5] = [
        (&["-o", "ziel.pdf", "a.pdf", "kaputt.pdf"], Vec::new(), "kaputt.pdf: beschädigte Datei"),
        (&["-o", "ziel.pdf", "a.pdf", "fehlt.pdf"], Vec::new(), "fehlt.pdf: "),
        (&["-o", "ziel.pdf", "-"], framed(&[PAGE], ""), "ohne Abschlusszeile"),
        (&["-o", "ziel.pdf", "-"], framed(&[PAGE, b"kein PDF"], "0\n"), "Datei 2 der Standardeingabe: "),
        (&["-o", "ziel.pdf", "-"], framed(&[], "0\n"), "keine Dateien"),
    ];
    for (args, stdin, message) in cases {
        let run = folder.run(args, &stdin);
        assert_eq!(run.status.code(), Some(1), "{message}");
        assert!(text(&run.stderr).contains(message), "{message} fehlt in {}", text(&run.stderr));
        assert_eq!(fs::read(folder.0.join("ziel.pdf")).unwrap(), b"alt");
        assert_eq!(folder.names(), ["a.pdf", "kaputt.pdf", "ziel.pdf"]);
    }
}

#[test]
fn aufrufe_ohne_merge() {
    let folder = Folder::new("aufruf");
    let version = folder.run(&["--version"], b"");
    assert_eq!(text(&version.stdout), concat!("pdfmerge ", env!("CARGO_PKG_VERSION"), "\n"));
    let help = folder.run(&["--help"], b"");
    assert!(help.status.success() && text(&help.stdout).contains("Aufruf: pdfmerge"));
    let wrong = folder.run(&["--unbekannt"], b"");
    assert_eq!(wrong.status.code(), Some(2));
    assert!(text(&wrong.stderr).contains("unbekannte Option --unbekannt"));
}
