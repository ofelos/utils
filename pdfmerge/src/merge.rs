//! Fügt PDFs zusammen und legt jeden Inhalt genau einmal ab.
//!
//! Objekte werden von den Blättern her geschrieben: Erst die Kinder, dann das Objekt
//! selbst mit den neuen Nummern der Kinder. Gleicher Inhalt ergibt so immer gleiche
//! Bytes, und der Blake3-Wert dieser Bytes entscheidet, ob das Objekt schon im Ergebnis
//! steht. Bilder, Schriften und ganze Formulare aus Hunderten ähnlicher Dateien fallen
//! dadurch auf eine Kopie zusammen, ohne dass ein Inhalt neu gerendert wird.
//!
//! Der Merger rechnet nur. `drain` gibt die fertigen Bytes heraus, sodass nie mehr als
//! eine Eingabedatei und der noch nicht geschriebene Rest im Speicher liegen.

use std::collections::HashMap;
use std::fmt::Write;

use blake3::Hash;

use crate::pack::{deflate_best, filter_up, pack};
use crate::pdf::{Body, Dict, Document, Error, Object, Page, Raster, Result, broken, decode};
use crate::write::{put_name, put_ref, put_text, put_word};

const CATALOG: u32 = 1;
const PAGES: u32 = 2;
/// Seiten je Knoten des Seitenbaums.
const NODE_PAGES: usize = 64;
/// Objekte je Objektstrom. Ihre Stelle darin passt so in ein Byte.
const STREAM_OBJECTS: usize = 256;
const MAX_NESTING: usize = 400;

/// Einträge der Seite, die der Merger selbst schreibt oder die auf Weggelassenes zeigen.
#[rustfmt::skip]
const PAGE_SKIP: &[&str] = &[
    "Type", "Parent", "MediaBox", "CropBox", "Resources", "Rotate", "StructParents", "Tabs", "B",
    "Metadata", "PieceInfo", "LastModified", "Thumb", "ID", "Trans", "Dur", "PresSteps", "AA",
];
/// Einträge ohne Einfluss auf das Druckbild. Die Länge schreibt der Merger neu.
const STREAM_SKIP: &[&str] = &["Length", "Metadata", "PieceInfo", "LastModified", "StructParent", "StructParents"];
/// Wie `STREAM_SKIP`, dazu alles, was die Kompression beschreibt.
#[rustfmt::skip]
const CODING_SKIP: &[&str] = &[
    "Length", "Metadata", "PieceInfo", "LastModified", "StructParent", "StructParents", "Filter", "DecodeParms", "DL",
];
/// Objekte der Dokumentstruktur, die der Merger durch eigene ersetzt oder weglässt.
const STRUCTURE: &[&str] = &["Pages", "Page", "Catalog", "StructTreeRoot", "StructElem"];

#[derive(Debug, Clone, Copy, Default)]
pub struct Options {
    /// Klassische Querverweistabelle statt Objektströmen, für Werkzeuge, die nur PDF 1.4 lesen.
    pub classic: bool,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Stats {
    pub files: u64,
    pub pages: u64,
    pub bytes_in: u64,
    pub bytes_out: u64,
    /// Streams, auf die die Eingaben verweisen, und wie viele davon wirklich im Ergebnis stehen.
    pub streams_seen: u64,
    pub streams_kept: u64,
}

pub struct Merger {
    options: Options,
    out: Vec<u8>,
    /// Bytes, die `drain` schon herausgegeben hat.
    drained: u64,
    /// Ablageort je Objektnummer, Nummer 0 ist der freie Kopf der Tabelle.
    places: Vec<Place>,
    /// Inhalt zu Objektnummer.
    known: HashMap<Hash, u32>,
    nodes: Vec<Node>,
    pending: Pending,
    digest: blake3::Hasher,
    /// Ein Inhalt braucht mehr als PDF 1.4.
    modern: bool,
    warnings: Vec<String>,
    stats: Stats,
}

#[derive(Clone, Copy)]
enum Place {
    Unset,
    At(u64),
    Packed { stream: u32, index: u8 },
}

/// Knoten des Seitenbaums.
struct Node {
    num: u32,
    kids: Vec<u32>,
}

/// Kleine Objekte, die auf den nächsten Objektstrom warten.
#[derive(Default)]
struct Pending {
    nums: Vec<u32>,
    index: String,
    body: Vec<u8>,
}

/// Eine Eingabedatei und was aus ihren Objekten geworden ist.
struct Source<'a> {
    doc: Document<'a>,
    slots: HashMap<u32, Slot>,
}

#[derive(Clone, Copy)]
enum Slot {
    /// In Arbeit. Eine Nummer hat das Objekt erst, wenn ein Kreis darauf zurückverweist.
    Open(Option<u32>),
    /// Fertig. Ohne Nummer gehört es nicht ins Ergebnis.
    Done(Option<u32>),
}

impl Source<'_> {
    /// Nummer eines Objekts in Arbeit, auf das schon verwiesen wurde.
    fn early_number(&self, num: u32) -> Option<u32> {
        match self.slots.get(&num) {
            Some(Slot::Open(early)) => *early,
            _ => None,
        }
    }
}

impl Merger {
    pub fn new(options: Options) -> Merger {
        let version = if options.classic { "1.4" } else { "1.7" };
        Merger {
            options,
            out: [format!("%PDF-{version}\n").as_bytes(), b"%\xe2\xe3\xcf\xd3\n"].concat(),
            drained: 0,
            places: vec![Place::Unset; 3],
            known: HashMap::new(),
            nodes: Vec::new(),
            pending: Pending::default(),
            digest: blake3::Hasher::new(),
            modern: false,
            warnings: Vec::new(),
            stats: Stats::default(),
        }
    }

    pub fn stats(&self) -> Stats {
        self.stats
    }

    /// Hinweise seit dem letzten Aufruf.
    pub fn take_warnings(&mut self) -> Vec<String> {
        std::mem::take(&mut self.warnings)
    }

    /// Gibt die bisher fertigen Bytes heraus und leert den Puffer.
    pub fn drain(&mut self) -> Vec<u8> {
        self.digest.update(&self.out);
        self.drained += self.out.len() as u64;
        std::mem::take(&mut self.out)
    }

    /// Hängt alle Seiten von `data` an.
    pub fn add(&mut self, data: &[u8]) -> Result<()> {
        let mut src = Source { doc: Document::open(data)?, slots: HashMap::new() };
        self.check_catalog(&mut src.doc)?;
        let pages = src.doc.pages()?;
        if pages.is_empty() {
            return broken("Datei ohne Seiten");
        }
        // Alle Seiten bekommen ihre Nummer vorab, damit Verweise zwischen ihnen stimmen.
        let nums: Vec<u32> = pages.iter().map(|_| self.reserve()).collect();
        src.slots.extend(pages.iter().zip(&nums).map(|(page, &num)| (page.num, Slot::Done(Some(num)))));
        for (page, &num) in pages.iter().zip(&nums) {
            let parent = self.node_for(num);
            let body = self.page(&mut src, page, parent)?;
            self.write_object(num, &body);
        }
        self.stats.files += 1;
        self.stats.pages += pages.len() as u64;
        self.stats.bytes_in += data.len() as u64;
        Ok(())
    }

    /// Schreibt Seitenbaum, Katalog und Querverweise. Danach nur noch `drain` aufrufen.
    pub fn finish(&mut self) -> Result<()> {
        let mut root = format!("<</Type/Pages/Count {}/Kids[", self.stats.pages).into_bytes();
        for node in std::mem::take(&mut self.nodes) {
            let mut body = format!("<</Type/Pages/Parent {PAGES} 0 R/Count {}/Kids[", node.kids.len()).into_bytes();
            for kid in node.kids {
                put_ref(&mut body, kid);
            }
            body.extend_from_slice(b"]>>");
            self.write_object(node.num, &body);
            put_ref(&mut root, node.num);
        }
        root.extend_from_slice(b"]>>");
        self.write_object(PAGES, &root);
        let version = if self.options.classic && self.modern { "/Version/1.7" } else { "" };
        self.write_object(CATALOG, format!("<</Type/Catalog{version}/Pages {PAGES} 0 R>>").as_bytes());
        let info = self.reserve();
        self.write_object(info, concat!("<</Producer(pdfmerge ", env!("CARGO_PKG_VERSION"), ")>>").as_bytes());
        self.flush_pending();

        // Die Kennung folgt aus dem Inhalt: Gleiche Eingaben ergeben dieselbe Datei.
        let id = self.digest.clone().update(&self.out).finalize().to_hex();
        let id = &id[..32];
        let trailer = format!("/Root {CATALOG} 0 R/Info {info} 0 R/ID[<{id}><{id}>]");
        if self.options.classic {
            self.write_table(&trailer)?;
        } else {
            self.write_xref_stream(&trailer);
        }
        self.stats.bytes_out = self.position();
        Ok(())
    }

    /// Weist Dateien ab, deren Aussehen von Angaben im Katalog abhängt, die beim
    /// Zusammenfügen verloren gingen.
    fn check_catalog(&mut self, doc: &mut Document) -> Result<()> {
        let catalog = doc.catalog()?;
        if let Some(Object::Dict(layers)) = doc.entry(&catalog, "OCProperties")?
            && let Some(Object::Dict(config)) = doc.entry(&layers, "D")?
        {
            let mut hides = doc.entry(&config, "BaseState")?.is_some_and(|state| !state.is_name("ON"));
            for key in ["OFF", "AS"] {
                hides |= matches!(doc.entry(&config, key)?, Some(Object::Array(items)) if !items.is_empty());
            }
            if hides {
                return Err(Error::Unsupported("ausgeblendete Ebenen (/OCProperties)".into()));
            }
        }
        if let Some(Object::Dict(form)) = doc.entry(&catalog, "AcroForm")?
            && doc.entry(&form, "NeedAppearances")? == Some(Object::Bool(true))
        {
            self.warnings.push("Formularfelder ohne festes Aussehen, ihr Inhalt kann im Ergebnis fehlen".into());
        }
        Ok(())
    }

    fn page(&mut self, src: &mut Source, page: &Page, parent: u32) -> Result<Vec<u8>> {
        let Some(media_box) = &page.media_box else {
            return broken(format!("Seite in Objekt {} hat keine Größe (/MediaBox)", page.num));
        };
        let mut out = format!("<</Type/Page/Parent {parent} 0 R/MediaBox").into_bytes();
        self.put_value(src, media_box, &mut out, 0)?;
        if let Some(crop_box) = &page.crop_box {
            out.extend_from_slice(b"/CropBox");
            self.put_value(src, crop_box, &mut out, 0)?;
        }
        if page.rotate != 0 {
            out.extend_from_slice(format!("/Rotate {}", page.rotate).as_bytes());
        }
        out.extend_from_slice(b"/Resources");
        match &page.resources {
            Some(resources) => self.put_value(src, resources, &mut out, 0)?,
            None => out.extend_from_slice(b"<<>>"),
        }
        let body = src.doc.object(page.num)?;
        if let Body::Value(Object::Dict(dict)) = &*body {
            self.put_entries(src, dict, PAGE_SKIP, &mut out, 0)?;
        }
        out.extend_from_slice(b">>");
        Ok(out)
    }

    /// Schreibt die Einträge von `dict` ohne die Klammern.
    fn put_entries(&mut self, src: &mut Source, dict: &Dict, skip: &[&str], out: &mut Vec<u8>, depth: usize) -> Result<()> {
        for (key, value) in dict.iter().filter(|(key, _)| !skip.iter().any(|name| name.as_bytes() == *key)) {
            let before = out.len();
            put_name(out, key);
            let value_at = out.len();
            self.put_value(src, value, out, depth + 1)?;
            // Ein Eintrag mit dem Wert null ist dasselbe wie keiner.
            if out[value_at..].trim_ascii() == b"null" {
                out.truncate(before);
            }
        }
        Ok(())
    }

    fn put_value(&mut self, src: &mut Source, value: &Object, out: &mut Vec<u8>, depth: usize) -> Result<()> {
        if depth > MAX_NESTING {
            return broken("Objekte sind zu tief verschachtelt");
        }
        match value {
            Object::Null => put_word(out, b"null"),
            Object::Bool(true) => put_word(out, b"true"),
            Object::Bool(false) => put_word(out, b"false"),
            Object::Integer(number) => put_word(out, number.to_string().as_bytes()),
            Object::Real(digits) => put_word(out, digits),
            Object::Name(name) => put_name(out, name),
            Object::Text(text) => put_text(out, text),
            Object::Array(items) => {
                out.push(b'[');
                for item in items {
                    self.put_value(src, item, out, depth + 1)?;
                }
                out.push(b']');
            }
            Object::Dict(dict) => {
                out.extend_from_slice(b"<<");
                self.put_entries(src, dict, &[], out, depth)?;
                out.extend_from_slice(b">>");
            }
            Object::Ref { num, generation } => {
                let (num, body) = src.doc.follow(*num, *generation)?;
                match &*body {
                    // Einfache Werte stehen direkt im Objekt, das spart ein eigenes.
                    Body::Value(value) if !matches!(value, Object::Text(_) | Object::Array(_) | Object::Dict(_)) => {
                        self.put_value(src, value, out, depth + 1)?;
                    }
                    body => match self.intern(src, num, body, depth + 1)? {
                        Some(n) => put_ref(out, n),
                        None => put_word(out, b"null"),
                    },
                }
            }
        }
        Ok(())
    }

    /// Liefert die Nummer im Ergebnis für das Quellobjekt `num`, keine für weggelassene Objekte.
    fn intern(&mut self, src: &mut Source, num: u32, body: &Body, depth: usize) -> Result<Option<u32>> {
        match src.slots.get(&num) {
            Some(Slot::Done(n)) => return Ok(*n),
            Some(Slot::Open(Some(early))) => return Ok(Some(*early)),
            Some(Slot::Open(None)) => {
                // Kreis: Das Objekt bekommt seine Nummer, bevor der Inhalt feststeht.
                let early = self.reserve();
                src.slots.insert(num, Slot::Open(Some(early)));
                return Ok(Some(early));
            }
            None => {}
        }
        if is_structure(src, body)? {
            src.slots.insert(num, Slot::Done(None));
            return Ok(None);
        }
        src.slots.insert(num, Slot::Open(None));
        let done = match body {
            Body::Stream { dict, data } => self.intern_stream(src, num, dict, &src.doc.data()[data.clone()], depth)?,
            Body::Value(value) => {
                let mut bytes = Vec::new();
                self.put_value(src, value, &mut bytes, depth)?;
                self.intern_bytes(src.early_number(num), &bytes)
            }
        };
        src.slots.insert(num, Slot::Done(Some(done)));
        Ok(Some(done))
    }

    fn intern_bytes(&mut self, early: Option<u32>, bytes: &[u8]) -> u32 {
        let key = blake3::hash(bytes);
        if early.is_none()
            && let Some(&n) = self.known.get(&key)
        {
            return n;
        }
        let n = early.unwrap_or_else(|| self.reserve());
        self.known.entry(key).or_insert(n);
        self.write_object(n, bytes);
        n
    }

    fn intern_stream(&mut self, src: &mut Source, num: u32, dict: &Dict, raw: &[u8], depth: usize) -> Result<u32> {
        self.stats.streams_seen += 1;

        // Erste Stufe: dieselben gepackten Bytes. Das trifft fast immer und spart das Entpacken.
        let mut as_is = Vec::new();
        self.put_entries(src, dict, STREAM_SKIP, &mut as_is, depth)?;
        let raw_key = stream_key(b'S', &as_is, raw);
        if src.early_number(num).is_none()
            && let Some(&n) = self.known.get(&raw_key)
        {
            return Ok(n);
        }
        self.note_features(&as_is);

        let plain = match decode(&mut src.doc, dict, raw) {
            Ok(Some(plain)) => plain,
            // JPEG und andere Fachformate bleiben Byte für Byte, wie sie sind.
            Ok(None) => return Ok(self.keep_stream(src, num, raw_key, &as_is, raw)),
            Err(error) => {
                self.warnings.push(format!("Objekt {num}: {error}, Stream unverändert übernommen"));
                return Ok(self.keep_stream(src, num, raw_key, &as_is, raw));
            }
        };

        // Zweite Stufe: derselbe Inhalt, nur anders gepackt.
        let mut head = Vec::new();
        self.put_entries(src, dict, CODING_SKIP, &mut head, depth)?;
        let plain_key = stream_key(b'D', &head, &plain);
        if src.early_number(num).is_none()
            && let Some(&n) = self.known.get(&plain_key)
        {
            self.known.insert(raw_key, n);
            return Ok(n);
        }

        let n = match pack(&plain, raster_of(&mut src.doc, dict, plain.len())?) {
            Some(packed) if packed.data.len() < raw.len() => {
                if let Some(Raster { colors, bits, columns }) = packed.raster {
                    let parms = format!("/DecodeParms<</Predictor 15/Colors {colors}/BitsPerComponent {bits}/Columns {columns}>>");
                    head.extend_from_slice(parms.as_bytes());
                }
                head.extend_from_slice(b"/Filter/FlateDecode");
                self.keep_stream(src, num, raw_key, &head, &packed.data)
            }
            Some(_) => self.keep_stream(src, num, raw_key, &as_is, raw),
            None => {
                self.warnings.push(format!("Objekt {num}: Gegenprobe gescheitert, Stream unverändert übernommen"));
                self.keep_stream(src, num, raw_key, &as_is, raw)
            }
        };
        self.known.entry(plain_key).or_insert(n);
        Ok(n)
    }

    fn keep_stream(&mut self, src: &Source, num: u32, key: Hash, head: &[u8], body: &[u8]) -> u32 {
        let n = src.early_number(num).unwrap_or_else(|| self.reserve());
        self.known.entry(key).or_insert(n);
        self.stats.streams_kept += 1;
        self.write_stream(n, head, body);
        n
    }

    /// Merkt sich Inhalte, die ein reiner 1.4-Leser nicht kennt.
    fn note_features(&mut self, head: &[u8]) {
        let uses = |word: &str| head.windows(word.len()).any(|part| part == word.as_bytes());
        self.modern |= uses("/JPXDecode") || uses("/BitsPerComponent 16") || uses("/OC ");
    }

    fn reserve(&mut self) -> u32 {
        self.places.push(Place::Unset);
        u32::try_from(self.places.len() - 1).expect("weniger als vier Milliarden Objekte")
    }

    fn node_for(&mut self, page: u32) -> u32 {
        if self.nodes.last().is_none_or(|node| node.kids.len() >= NODE_PAGES) {
            let num = self.reserve();
            self.nodes.push(Node { num, kids: Vec::new() });
        }
        let node = self.nodes.last_mut().expect("eben angelegt");
        node.kids.push(page);
        node.num
    }

    fn position(&self) -> u64 {
        self.drained + self.out.len() as u64
    }

    fn mark(&mut self, num: u32) {
        self.places[num as usize] = Place::At(self.position());
    }

    /// Schreibt ein Objekt ohne Datenteil, je nach Aufbau sofort oder in den nächsten Objektstrom.
    fn write_object(&mut self, num: u32, body: &[u8]) {
        if self.options.classic {
            self.mark(num);
            self.out.extend_from_slice(format!("{num} 0 obj\n").as_bytes());
            self.out.extend_from_slice(body);
            self.out.extend_from_slice(b"\nendobj\n");
            return;
        }
        let pending = &mut self.pending;
        write!(pending.index, "{num} {} ", pending.body.len()).expect("Schreiben in den Speicher");
        pending.body.extend_from_slice(body);
        pending.body.push(b'\n');
        pending.nums.push(num);
        if pending.nums.len() >= STREAM_OBJECTS {
            self.flush_pending();
        }
    }

    fn write_stream(&mut self, num: u32, head: &[u8], body: &[u8]) {
        self.mark(num);
        self.out.extend_from_slice(format!("{num} 0 obj\n<<").as_bytes());
        self.out.extend_from_slice(head);
        self.out.extend_from_slice(format!("/Length {}>>stream\n", body.len()).as_bytes());
        self.out.extend_from_slice(body);
        self.out.extend_from_slice(b"\nendstream\nendobj\n");
    }

    fn flush_pending(&mut self) {
        if self.pending.nums.is_empty() {
            return;
        }
        let stream = self.reserve();
        let Pending { nums, index, body } = std::mem::take(&mut self.pending);
        for (i, &num) in (0..=u8::MAX).zip(&nums) {
            self.places[num as usize] = Place::Packed { stream, index: i };
        }
        let head = format!("/Type/ObjStm/N {}/First {}/Filter/FlateDecode", nums.len(), index.len());
        self.write_stream(stream, head.as_bytes(), &deflate_best(&[index.as_bytes(), &body].concat()));
    }

    fn write_table(&mut self, trailer: &str) -> Result<()> {
        let at = self.position();
        let size = self.places.len();
        let mut table = format!("xref\n0 {size}\n0000000000 65535 f \n");
        for place in &self.places[1..] {
            let Place::At(offset @ 0..=9_999_999_999) = place else {
                return Err(Error::Unsupported("Ergebnis über 10 GB ohne Objektströme".into()));
            };
            writeln!(table, "{offset:010} 00000 n ").expect("Schreiben in den Speicher");
        }
        write!(table, "trailer\n<</Size {size}{trailer}>>\nstartxref\n{at}\n%%EOF\n").expect("Schreiben in den Speicher");
        self.out.extend_from_slice(table.as_bytes());
        Ok(())
    }

    fn write_xref_stream(&mut self, trailer: &str) {
        let num = self.reserve();
        let at = self.position();
        self.mark(num);
        // Breite der zweiten Spalte: genug für den größten Versatz und die größte Objektnummer.
        let largest = at.max(self.places.len() as u64);
        let wide = (8 - largest.leading_zeros() as usize / 8).max(1);
        let mut table = Vec::new();
        for place in &self.places {
            let (kind, second, third) = match *place {
                Place::Unset => (0, 0, 0),
                Place::At(offset) => (1, offset, 0),
                Place::Packed { stream, index } => (2, u64::from(stream), index),
            };
            table.push(kind);
            table.extend_from_slice(&second.to_be_bytes()[8 - wide..]);
            table.push(third);
        }
        let columns = wide + 2;
        let head = format!(
            "/Type/XRef/Size {}/W[1 {wide} 1]{trailer}/Filter/FlateDecode/DecodeParms<</Predictor 12/Columns {columns}>>",
            self.places.len(),
        );
        self.write_stream(num, head.as_bytes(), &deflate_best(&filter_up(&table, columns)));
        self.out.extend_from_slice(format!("startxref\n{at}\n%%EOF\n").as_bytes());
    }
}

fn is_structure(src: &mut Source, body: &Body) -> Result<bool> {
    let Body::Value(Object::Dict(dict)) = body else { return Ok(false) };
    let kind = src.doc.entry(dict, "Type")?;
    Ok(kind.is_some_and(|kind| STRUCTURE.iter().any(|name| kind.is_name(name))))
}

/// `kind` trennt gepackte von entpackten Inhalten, die Länge trennt Kopf und Daten.
fn stream_key(kind: u8, head: &[u8], body: &[u8]) -> Hash {
    let mut hasher = blake3::Hasher::new();
    hasher.update(&[kind]).update(&(head.len() as u64).to_le_bytes());
    hasher.update(head).update(body).finalize()
}

/// Raster eines Bilds, falls Maße und Datenmenge zusammenpassen.
fn raster_of(doc: &mut Document, dict: &Dict, size: usize) -> Result<Option<Raster>> {
    if !doc.entry(dict, "Subtype")?.is_some_and(|kind| kind.is_name("Image")) {
        return Ok(None);
    }
    let mut number = |key: &str| {
        let value = doc.entry(dict, key)?;
        Ok(match value {
            Some(Object::Integer(n @ 1..=100_000)) => Some(n as usize),
            _ => None,
        })
    };
    let (Some(columns), Some(rows)) = (number("Width")?, number("Height")?) else { return Ok(None) };
    let bits = number("BitsPerComponent")?.unwrap_or(1);
    let fits = |r: &Raster| (bits == 8 || bits == 1) && r.row_bytes() * rows == size;
    Ok((1..=4).map(|colors| Raster { colors, bits, columns }).find(fits))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Random, one_page, pdf, stream};

    const IMAGE: &str = "0123456789abcdef";

    fn merge(files: &[Vec<u8>], classic: bool) -> Result<(Vec<u8>, Stats)> {
        let mut merger = Merger::new(Options { classic });
        let mut out = Vec::new();
        for file in files {
            merger.add(file)?;
            out.extend(merger.drain());
        }
        merger.finish()?;
        out.extend(merger.drain());
        Ok((out, merger.stats()))
    }

    /// Fügt im klassischen Aufbau zusammen, dort stehen alle Objekte lesbar in der Datei.
    fn merged(files: &[Vec<u8>]) -> String {
        String::from_utf8_lossy(&merge(files, true).unwrap().0).into_owned()
    }

    fn count(text: &str, word: &str) -> usize {
        text.matches(word).count()
    }

    #[test]
    fn ein_bild_aus_mehreren_dateien_steht_einmal_im_ergebnis() {
        let text = merged(&[one_page("(Anna) Tj", "", IMAGE), one_page("(Bernd) Tj", "", IMAGE)]);
        assert_eq!(count(&text, IMAGE), 1);
        assert!(text.contains("(Anna) Tj") && text.contains("(Bernd) Tj") && text.contains("/Count 2"));
    }

    #[test]
    fn derselbe_inhalt_in_anderer_kodierung_steht_einmal_im_ergebnis() {
        let hex = one_page("(B) Tj", "/Filter/ASCIIHexDecode", "30313233343536373839616263646566>");
        assert_eq!(count(&merged(&[one_page("(A) Tj", "", IMAGE), hex]), "/Subtype/Image"), 1);
    }

    #[test]
    fn verschiedene_bilder_bleiben_getrennt() {
        let first = one_page("(A) Tj", "", IMAGE);
        assert_eq!(count(&merged(&[first.clone(), one_page("(B) Tj", "", "0123456789abcdeF")]), "/Subtype/Image"), 2);
        // Gleiche Daten, aber andere Farben.
        assert_eq!(count(&merged(&[first, one_page("(B) Tj", "/Decode[1 0]", IMAGE)]), "/Subtype/Image"), 2);
    }

    #[test]
    fn fachformate_und_unlesbare_streams_bleiben_unveraendert() {
        let mut merger = Merger::new(Options { classic: true });
        merger.add(&one_page("(A) Tj", "/Filter/DCTDecode", "kein echtes JPEG")).unwrap();
        assert!(merger.take_warnings().is_empty());
        merger.add(&one_page("(B) Tj", "/Filter/FlateDecode", "kein echtes zlib")).unwrap();
        assert_eq!(merger.take_warnings().len(), 1);
        let text = String::from_utf8_lossy(&merger.drain()).into_owned();
        assert!(text.contains("/Filter/DCTDecode") && text.contains("kein echtes JPEG"));
        assert!(text.contains("/Filter/FlateDecode") && text.contains("kein echtes zlib"));
    }

    #[test]
    fn geerbte_angaben_kreise_und_links_bleiben_erhalten() {
        let text = merged(&[pdf(&[
            "<</Type/Catalog/Pages 2 0 R>>",
            "<</Type/Pages/Kids[3 0 R 6 0 R]/Count 2/MediaBox[0 0 100 200]/Rotate 90>>",
            "<</Type/Page/Parent 2 0 R/Annots[4 0 R]>>",
            "<</Type/Annot/Subtype/Link/Rect[0 0 1 1]/P 3 0 R/Popup 5 0 R/Dest[6 0 R/Fit]>>",
            "<</Type/Annot/Subtype/Popup/Rect[0 0 1 1]/Parent 4 0 R>>",
            "<</Type/Page/Parent 2 0 R/Rotate 0>>",
        ])]);
        assert_eq!(count(&text, "/MediaBox[0 0 100 200]"), 2);
        assert_eq!(count(&text, "/Rotate 90"), 1);
        assert_eq!((count(&text, "/Subtype/Link"), count(&text, "/Subtype/Popup")), (1, 1));
        // Der Link zeigt auf die zweite Seite im Ergebnis.
        assert!(text.contains("/Dest[4 0 R/Fit]"));
    }

    #[test]
    fn werte_ueberstehen_das_schreiben() {
        let text = merged(&[pdf(&[
            "<</Type/Catalog/Pages 2 0 R>>",
            "<</Type/Pages/Kids[3 0 R]/Count 1>>",
            r"<</Type/Page/Parent 2 0 R/MediaBox[0 0 595.2760 -.5]/Tel#20Nr(a\(b\)\\c\rd)/Hex<28>/Leer null/Fort 9 0 R/Zahl 4 0 R/ 5>>",
            "0.30",
        ])]);
        for part in ["/MediaBox[0 0 595.2760 -.5]", r"/Tel#20Nr(a\(b\)\\c\rd)", r"/Hex(\()", "/Zahl 0.30", "/ 5"] {
            assert!(text.contains(part), "{part} fehlt in {text}");
        }
        assert!(!text.contains("/Leer") && !text.contains("/Fort"));
    }

    #[test]
    fn beide_aufbauten_lassen_sich_wieder_einlesen() {
        let files: Vec<_> = (0..300).map(|i| one_page(&format!("(Seite {i}) Tj"), "", IMAGE)).collect();
        for classic in [true, false] {
            let (out, stats) = merge(&files, classic).unwrap();
            assert_eq!((stats.pages, stats.bytes_out), (300, out.len() as u64));
            let (_, again) = merge(&[out], true).unwrap();
            assert_eq!((again.pages, again.streams_seen, again.streams_kept), (300, 301, 301));
        }
    }

    #[test]
    fn das_ergebnis_haengt_nur_von_den_eingaben_ab() {
        let files = [one_page("(A) Tj", "", IMAGE), one_page("(B) Tj", "", IMAGE)];
        assert_eq!(merged(&files), merged(&files));
    }

    #[test]
    fn dateien_ohne_brauchbare_seiten_werden_abgewiesen() {
        let catalog = "<</Type/Catalog/Pages 2 0 R>>";
        let page = "<</Type/Page/Parent 2 0 R/MediaBox[0 0 1 1]>>";
        for (what, file) in [
            ("kein PDF", b"kein PDF".to_vec()),
            ("keine Seiten", pdf(&[catalog, "<</Type/Pages/Kids[]/Count 0>>"])),
            ("Seite ohne Größe", pdf(&[catalog, "<</Type/Pages/Kids[3 0 R]/Count 1>>", "<</Type/Page/Parent 2 0 R>>"])),
            ("falsche Seitenzahl", pdf(&[catalog, "<</Type/Pages/Kids[3 0 R]/Count 2>>", page])),
            ("Kreis im Seitenbaum", pdf(&[catalog, "<</Type/Pages/Kids[2 0 R]/Count 1>>"])),
        ] {
            assert!(matches!(merge(&[file], true), Err(Error::Broken(_))), "{what}");
        }
    }

    #[test]
    fn was_verloren_ginge_wird_abgewiesen() {
        let hidden = pdf(&[
            "<</Type/Catalog/Pages 2 0 R/OCProperties<</OCGs[4 0 R]/D<</OFF[4 0 R]>>>>>>",
            "<</Type/Pages/Kids[3 0 R]/Count 1>>",
            "<</Type/Page/Parent 2 0 R/MediaBox[0 0 1 1]>>",
            "<</Type/OCG/Name(Entwurf)>>",
        ]);
        assert!(matches!(merge(&[hidden], true), Err(Error::Unsupported(_))));
        let encrypted = String::from_utf8(one_page("(A) Tj", "", IMAGE)).unwrap().replace("/Root", "/Encrypt<<>>/Root");
        assert!(matches!(merge(&[encrypted.into_bytes()], true), Err(Error::Unsupported(_))));
    }

    #[test]
    fn eine_falsche_streamlaenge_wird_nicht_erraten() {
        let text = String::from_utf8(one_page("(A) Tj", "", IMAGE)).unwrap();
        for length in ["15", "18", "9999", "-1"] {
            let wrong = text.replace("/Length 16", &format!("/Length {length}"));
            assert!(merge(&[wrong.into_bytes()], true).is_err(), "/Length {length}");
        }
    }

    #[test]
    fn lange_ketten_enden_mit_einem_fehler_statt_mit_einem_absturz() {
        let mut objects = vec![
            "<</Type/Catalog/Pages 2 0 R>>".to_string(),
            "<</Type/Pages/Kids[3 0 R]/Count 1>>".to_string(),
            "<</Type/Page/Parent 2 0 R/MediaBox[0 0 1 1]/Kette 4 0 R>>".to_string(),
        ];
        objects.extend((5..20_000).map(|next| format!("[{next} 0 R]")));
        objects.push("[1]".into());
        let objects: Vec<&str> = objects.iter().map(String::as_str).collect();
        assert!(merge(&[pdf(&objects)], true).is_err());
    }

    /// Kaputte Dateien dürfen abgewiesen werden, aber nie abstürzen oder hängen bleiben.
    #[test]
    fn zufaellig_beschaedigte_dateien_fuehren_nie_zum_absturz() {
        let files = [one_page("(A) Tj", "/Filter/ASCIIHexDecode", "30313233343536373839616263646566>"), one_page("(B) Tj", "", IMAGE)];
        let (modern, _) = merge(&files, false).unwrap();
        let (classic, _) = merge(&files, true).unwrap();
        let mut random = Random(42);
        let mut accepted = 0;
        for round in 0..20_000 {
            let mut data = if round % 2 == 0 { modern.clone() } else { classic.clone() };
            for _ in 0..=random.below(4) {
                let at = random.below(data.len());
                match random.below(4) {
                    0 => data[at] = random.below(256) as u8,
                    1 => data[at] = b"0123456789<>[]()/ R"[random.below(19)],
                    2 => drop(data.drain(at..(at + 1 + random.below(20)).min(data.len()))),
                    _ => data.truncate(at.max(100)),
                }
            }
            accepted += usize::from(merge(&[data], round % 3 == 0).is_ok());
        }
        // Nur so prüft der Test auch die Wege hinter den ersten Kontrollen.
        assert!(accepted > 500, "nur {accepted} Dateien angenommen");
    }

    #[test]
    fn gemeinsame_inhalte_mit_verweis_auf_sich_selbst_bleiben_heil() {
        let form = stream("/Type/XObject/Subtype/Form/BBox[0 0 1 1]/Resources<</XObject<</Fm0 4 0 R>>>>", "/Fm0 Do");
        let file = pdf(&[
            "<</Type/Catalog/Pages 2 0 R>>",
            "<</Type/Pages/Kids[3 0 R]/Count 1>>",
            "<</Type/Page/Parent 2 0 R/MediaBox[0 0 1 1]/Resources<</XObject<</Fm0 4 0 R>>>>>>",
            &form,
        ]);
        let (out, stats) = merge(&[file.clone(), file], true).unwrap();
        assert_eq!(stats.pages, 2);
        assert_eq!(merge(&[out], false).unwrap().1.pages, 2);
    }
}
