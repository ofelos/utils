use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;

use super::parser::Parser;
use super::{Dict, Error, MAX_BYTES, Object, Result, broken, decode};

/// Höchste Objektnummer, die auch andere Programme lesen.
const MAX_OBJECT: u32 = 8_388_607;
/// Längste Kette von Verweisen auf Verweise und tiefster Seitenbaum.
const MAX_HOPS: usize = 64;

/// Eine geöffnete Datei. Objekte werden erst gelesen, wenn sie gebraucht werden.
pub struct Document<'a> {
    data: &'a [u8],
    /// Stelle, ab der die Datei ihre Positionen zählt.
    base: usize,
    places: HashMap<u32, Place>,
    trailer: Dict,
    objects: HashMap<u32, Rc<Body>>,
    containers: HashMap<u32, Rc<Container>>,
    /// Objekte, die gerade gelesen werden. Ein zweiter Versuch ist ein Kreis.
    loading: HashSet<u32>,
}

/// Inhalt eines eigenen Objekts.
#[derive(Debug, PartialEq)]
pub enum Body {
    Value(Object),
    Stream { dict: Dict, data: Range<usize> },
}

/// Eine Seite mit den Angaben, die sie von höheren Knoten erbt.
pub struct Page {
    pub num: u32,
    pub media_box: Option<Rc<Object>>,
    pub crop_box: Option<Rc<Object>>,
    pub resources: Option<Rc<Object>>,
    pub rotate: i64,
}

#[derive(Clone, Copy)]
enum Place {
    Free,
    At { offset: usize, generation: u16 },
    Packed { container: u32, index: usize },
}

/// Entpackter Objektstrom.
struct Container {
    data: Vec<u8>,
    /// Nummer und Beginn jedes Objekts.
    objects: Vec<(u32, usize)>,
}

#[derive(Clone, Default)]
struct Inherited {
    media_box: Option<Rc<Object>>,
    crop_box: Option<Rc<Object>>,
    resources: Option<Rc<Object>>,
    rotate: i64,
}

impl<'a> Document<'a> {
    pub fn open(data: &'a [u8]) -> Result<Document<'a>> {
        if data.len() > MAX_BYTES {
            return Err(Error::Unsupported("Datei ist größer als 512 MiB".into()));
        }
        let head = &data[..data.len().min(1024)];
        let Some(start) = find(head, b"%PDF-") else {
            return broken("Kopfzeile %PDF fehlt");
        };
        // Vor dem Kopf darf Fremdes stehen. Manche Programme zählen ab dem Kopf, manche
        // ab dem Dateianfang.
        match Document::open_at(data, start) {
            Err(error @ Error::Broken(_)) if start > 0 => Document::open_at(data, 0).map_err(|_| error),
            result => result,
        }
    }

    fn open_at(data: &'a [u8], base: usize) -> Result<Document<'a>> {
        let mut doc = Document {
            data,
            base,
            places: HashMap::new(),
            trailer: Dict::default(),
            objects: HashMap::new(),
            containers: HashMap::new(),
            loading: HashSet::new(),
        };
        doc.read_places()?;
        doc.catalog()?;
        Ok(doc)
    }

    pub fn data(&self) -> &'a [u8] {
        self.data
    }

    /// Das Objekt `num`. Fehlende Objekte sind laut PDF-Norm `null`.
    pub fn object(&mut self, num: u32) -> Result<Rc<Body>> {
        if let Some(body) = self.objects.get(&num) {
            return Ok(body.clone());
        }
        if self.loading.len() > MAX_HOPS || !self.loading.insert(num) {
            return broken(format!("Objekt {num} braucht zum Lesen sich selbst oder zu viele andere"));
        }
        let body = match self.places.get(&num).copied() {
            None | Some(Place::Free) => Ok(Body::Value(Object::Null)),
            Some(Place::At { offset, generation }) => self.read_object(num, generation, offset),
            Some(Place::Packed { container, index }) => self.unpack_object(num, container, index),
        };
        self.loading.remove(&num);
        let body = Rc::new(body?);
        self.objects.insert(num, body.clone());
        Ok(body)
    }

    /// Folgt einem Verweis bis zum Inhalt und liefert auch dessen Nummer.
    pub fn follow(&mut self, mut num: u32, mut generation: u16) -> Result<(u32, Rc<Body>)> {
        for _ in 0..MAX_HOPS {
            // Ein Verweis auf eine frühere Fassung eines Objekts läuft ins Leere.
            let current = match self.places.get(&num) {
                Some(Place::At { generation, .. }) => *generation,
                _ => 0,
            };
            if current != generation {
                return Ok((num, Rc::new(Body::Value(Object::Null))));
            }
            let body = self.object(num)?;
            let Body::Value(Object::Ref { num: next, generation: next_generation }) = *body else {
                return Ok((num, body));
            };
            (num, generation) = (next, next_generation);
        }
        broken(format!("Verweise ab Objekt {num} nehmen kein Ende"))
    }

    /// Wert hinter einem Verweis. Ein Stream ist kein Wert und zählt als `null`.
    pub fn resolve(&mut self, value: &Object) -> Result<Object> {
        let Object::Ref { num, generation } = *value else {
            return Ok(value.clone());
        };
        match &*self.follow(num, generation)?.1 {
            Body::Value(value) => Ok(value.clone()),
            Body::Stream { .. } => Ok(Object::Null),
        }
    }

    /// Aufgelöster Eintrag, `null` zählt als fehlend.
    pub fn entry(&mut self, dict: &Dict, key: &str) -> Result<Option<Object>> {
        let Some(value) = dict.get(key) else { return Ok(None) };
        let value = self.resolve(value)?;
        Ok((value != Object::Null).then_some(value))
    }

    pub fn catalog(&mut self) -> Result<Dict> {
        let trailer = std::mem::take(&mut self.trailer);
        let root = self.entry(&trailer, "Root");
        self.trailer = trailer;
        match root? {
            Some(Object::Dict(root)) if root.get("Type").is_some_and(|kind| kind.is_name("Catalog")) => Ok(root),
            _ => broken("Katalog fehlt"),
        }
    }

    pub fn pages(&mut self) -> Result<Vec<Page>> {
        let Some(Object::Ref { num, generation }) = self.catalog()?.get("Pages").cloned() else {
            return broken("Seitenbaum fehlt");
        };
        let mut pages = Vec::new();
        self.walk(num, generation, Inherited::default(), &mut HashSet::new(), &mut pages, 0)?;
        Ok(pages)
    }

    fn walk(
        &mut self,
        num: u32,
        generation: u16,
        mut inherited: Inherited,
        seen: &mut HashSet<u32>,
        pages: &mut Vec<Page>,
        depth: usize,
    ) -> Result<()> {
        let (num, body) = self.follow(num, generation)?;
        if depth > MAX_HOPS || !seen.insert(num) {
            return broken("Seitenbaum enthält einen Kreis oder ist zu tief");
        }
        let Body::Value(Object::Dict(node)) = &*body else {
            return broken(format!("Knoten {num} des Seitenbaums fehlt"));
        };
        for (key, slot) in
            [("MediaBox", &mut inherited.media_box), ("CropBox", &mut inherited.crop_box), ("Resources", &mut inherited.resources)]
        {
            if self.entry(node, key)?.is_some() {
                *slot = node.get(key).cloned().map(Rc::new);
            }
        }
        match self.entry(node, "Rotate")? {
            None => {}
            Some(Object::Integer(angle)) => inherited.rotate = angle,
            Some(_) => return broken(format!("ungültige Drehung in Objekt {num}")),
        }

        let kind = self.entry(node, "Type")?.unwrap_or(Object::Null);
        if kind.is_name("Page") && depth > 0 {
            let Inherited { media_box, crop_box, resources, rotate } = inherited;
            pages.push(Page { num, media_box, crop_box, resources, rotate });
            return Ok(());
        }
        let Some(Object::Array(kids)) = self.entry(node, "Kids")?.filter(|_| kind.is_name("Pages")) else {
            return broken(format!("ungültiger Knoten {num} im Seitenbaum"));
        };
        let before = pages.len();
        for kid in &kids {
            let Object::Ref { num, generation } = *kid else {
                return broken(format!("ungültiger Knoten {num} im Seitenbaum"));
            };
            self.walk(num, generation, inherited.clone(), seen, pages, depth + 1)?;
        }
        // Eine abweichende Zahl heißt, dass Seiten fehlen oder der Baum falsch gelesen ist.
        let found = pages.len() - before;
        match self.entry(node, "Count")? {
            Some(Object::Integer(count)) if usize::try_from(count) == Ok(found) => Ok(()),
            _ => broken(format!("Seitenzahl in Objekt {num} stimmt nicht, gefunden {found}")),
        }
    }

    fn read_object(&mut self, num: u32, generation: u16, offset: usize) -> Result<Body> {
        let mut parser = Parser::new(self.data, offset);
        if parser.object_header() != Some((num, generation)) {
            return broken(format!("Objekt {num} steht nicht an Stelle {offset}"));
        }
        let value = parser.object()?;
        let body = match value {
            Object::Dict(dict) if parser.take_word("stream") => {
                let start = self.stream_start(parser.pos);
                let data = start..self.stream_end(num, &dict, start)?;
                parser.pos = data.end;
                if !parser.take_word("endstream") {
                    return broken(format!("Länge von Objekt {num} stimmt nicht"));
                }
                Body::Stream { dict, data }
            }
            value => Body::Value(value),
        };
        if !parser.take_word("endobj") {
            return broken(format!("Objekt {num} endet nicht richtig"));
        }
        Ok(body)
    }

    /// Nach dem Wort `stream` folgt genau ein Zeilenende.
    fn stream_start(&self, pos: usize) -> usize {
        let rest = self.data.get(pos..).unwrap_or_default();
        if rest.starts_with(b"\r\n") {
            pos + 2
        } else if rest.starts_with(b"\n") || rest.starts_with(b"\r") {
            pos + 1
        } else {
            pos
        }
    }

    fn stream_end(&mut self, num: u32, dict: &Dict, start: usize) -> Result<usize> {
        let length = match self.entry(dict, "Length")? {
            Some(Object::Integer(length)) => usize::try_from(length).ok(),
            _ => None,
        };
        match length.and_then(|length| start.checked_add(length)) {
            Some(end) if end <= self.data.len() => Ok(end),
            _ => broken(format!("Länge von Objekt {num} stimmt nicht")),
        }
    }

    fn unpack_object(&mut self, num: u32, container: u32, index: usize) -> Result<Body> {
        let container = self.container(container)?;
        match container.objects.get(index) {
            Some(&(found, start)) if found == num => Parser::new(&container.data, start).object().map(Body::Value),
            _ => broken(format!("Objekt {num} fehlt in seinem Objektstrom")),
        }
    }

    fn container(&mut self, num: u32) -> Result<Rc<Container>> {
        if let Some(container) = self.containers.get(&num) {
            return Ok(container.clone());
        }
        if !matches!(self.places.get(&num), Some(Place::At { .. })) {
            return broken(format!("Objektstrom {num} fehlt"));
        }
        let body = self.object(num)?;
        let Body::Stream { dict, data } = &*body else {
            return broken(format!("Objektstrom {num} fehlt"));
        };
        let (Some(Object::Integer(count)), Some(Object::Integer(first))) = (self.entry(dict, "N")?, self.entry(dict, "First")?) else {
            return broken(format!("Objektstrom {num} ist unvollständig"));
        };
        let data = self.contents(num, dict, data.clone())?;
        let mut parser = Parser::new(&data, 0);
        let mut objects = Vec::new();
        for _ in 0..count {
            let (Some(object), Some(at)) = (parser.unsigned::<u32>(), parser.unsigned::<usize>()) else {
                return broken(format!("Objektstrom {num} ist unvollständig"));
            };
            let start = usize::try_from(first).ok().and_then(|first| first.checked_add(at));
            objects.push((
                object,
                start.filter(|&s| s < data.len()).ok_or_else(|| Error::Broken(format!("Objektstrom {num} ist unvollständig")))?,
            ));
        }
        let container = Rc::new(Container { data, objects });
        self.containers.insert(num, container.clone());
        Ok(container)
    }

    /// Entpackter Inhalt eines Streams, der zum Aufbau der Datei gehört.
    fn contents(&mut self, num: u32, dict: &Dict, data: Range<usize>) -> Result<Vec<u8>> {
        let raw = &self.data[data];
        match decode(self, dict, raw)? {
            Some(contents) => Ok(contents),
            None => Err(Error::Unsupported(format!("Kompression von Objekt {num}"))),
        }
    }

    /// Liest alle Querverweise, den neuesten Stand zuerst.
    fn read_places(&mut self) -> Result<()> {
        let tail = self.data.len().saturating_sub(2048);
        let Some(at) = rfind(&self.data[tail..], b"startxref") else {
            return broken("Querverweise fehlen (startxref)");
        };
        let mut next = Parser::new(self.data, tail + at + b"startxref".len()).unsigned::<usize>();
        if next.is_none() {
            return broken("Querverweise fehlen (startxref)");
        }
        let mut seen = HashSet::new();
        while let Some(offset) = next {
            if !seen.insert(offset) {
                return broken("Querverweise bilden einen Kreis");
            }
            let trailer = self.read_section(offset)?;
            if trailer.get("Encrypt").is_some_and(|e| *e != Object::Null) {
                return Err(Error::Unsupported("verschlüsselte Datei".into()));
            }
            next = match trailer.get("Prev") {
                None | Some(Object::Null) => None,
                Some(Object::Integer(offset)) if *offset >= 0 => usize::try_from(*offset).ok(),
                Some(_) => return broken("ungültiger Verweis auf ältere Querverweise"),
            };
            if self.trailer.get("Root").is_none() {
                self.trailer = trailer;
            }
        }
        Ok(())
    }

    fn read_section(&mut self, offset: usize) -> Result<Dict> {
        let at = offset.saturating_add(self.base);
        let mut parser = Parser::new(self.data, at);
        if !parser.take_word("xref") {
            return self.read_place_stream(at);
        }
        let mut free = Vec::new();
        while !parser.take_word("trailer") {
            let (Some(first), Some(count)) = (parser.unsigned::<u32>(), parser.unsigned::<u32>()) else {
                return broken("ungültige Querverweistabelle");
            };
            for i in 0..count {
                let num = first.saturating_add(i);
                let (Some(offset), Some(generation)) = (parser.unsigned::<usize>(), parser.unsigned::<u16>()) else {
                    return broken("ungültige Querverweistabelle");
                };
                match parser.word() {
                    b"n" if offset > 0 => self.add_place(num, Place::At { offset: offset.saturating_add(self.base), generation })?,
                    b"n" | b"f" => free.push(num),
                    _ => return broken("ungültige Querverweistabelle"),
                }
            }
        }
        let Object::Dict(trailer) = parser.object()? else {
            return broken("Dateiende ohne Angaben (trailer)");
        };
        // Bei gemischten Dateien steht, was die Tabelle als frei ausgibt, im Stream.
        if let Some(Object::Integer(offset)) = trailer.get("XRefStm") {
            let Ok(offset) = usize::try_from(*offset) else {
                return broken("ungültige Querverweistabelle");
            };
            self.read_place_stream(offset.saturating_add(self.base))?;
        }
        for num in free {
            self.add_place(num, Place::Free)?;
        }
        Ok(trailer)
    }

    /// Querverweise als Stream, seit PDF 1.5.
    fn read_place_stream(&mut self, at: usize) -> Result<Dict> {
        let Some((num, generation)) = Parser::new(self.data, at).object_header() else {
            return broken(format!("keine Querverweise an Stelle {at}"));
        };
        let Body::Stream { dict, data } = self.read_object(num, generation, at)? else {
            return broken(format!("keine Querverweise an Stelle {at}"));
        };
        if !dict.get("Type").is_some_and(|kind| kind.is_name("XRef")) {
            return broken(format!("keine Querverweise an Stelle {at}"));
        }
        let widths = numbers(dict.get("W"));
        let [kind_width, second_width, third_width] = widths[..] else {
            return broken("ungültige Querverweise (W)");
        };
        let width = widths.iter().try_fold(0usize, |sum, &w| (w <= 8).then_some(sum + w));
        let Some(width) = width.filter(|&w| w > 0) else {
            return broken("ungültige Querverweise (W)");
        };
        let ranges = match dict.get("Index") {
            None => [vec![0], numbers(dict.get("Size").map(|size| Object::Array(vec![size.clone()])).as_ref())].concat(),
            index => numbers(index),
        };
        let table = self.contents(num, &dict, data)?;
        let mut rows = table.chunks_exact(width);
        for range in ranges.chunks(2) {
            let &[first, count] = range else {
                return broken("ungültige Querverweise (Index)");
            };
            for i in 0..count {
                let Some(row) = rows.next() else {
                    return broken("Querverweise sind unvollständig");
                };
                let (kind, rest) = row.split_at(kind_width);
                let (second, third) = rest.split_at(second_width);
                debug_assert_eq!(third.len(), third_width);
                let Ok(num) = u32::try_from(first.saturating_add(i)) else {
                    return broken("Objektnummer ist zu groß");
                };
                let place = match if kind.is_empty() { 1 } else { big_endian(kind) } {
                    0 => Place::Free,
                    1 => match (usize::try_from(big_endian(second)), u16::try_from(big_endian(third))) {
                        (Ok(offset), Ok(generation)) => Place::At { offset: offset.saturating_add(self.base), generation },
                        _ => return broken("ungültige Querverweise"),
                    },
                    2 => match (u32::try_from(big_endian(second)), usize::try_from(big_endian(third))) {
                        (Ok(container), Ok(index)) => Place::Packed { container, index },
                        _ => return broken("ungültige Querverweise"),
                    },
                    // Unbekannte Arten gelten laut PDF-Norm als fehlendes Objekt.
                    _ => Place::Free,
                };
                self.add_place(num, place)?;
            }
        }
        Ok(dict)
    }

    /// Der zuerst gelesene Eintrag ist der neueste und bleibt.
    fn add_place(&mut self, num: u32, place: Place) -> Result<()> {
        if num > MAX_OBJECT {
            return broken("Objektnummer ist zu groß");
        }
        self.places.entry(num).or_insert(place);
        Ok(())
    }
}

/// Nicht negative Ganzzahlen eines Arrays, leer bei allem anderen.
fn numbers(value: Option<&Object>) -> Vec<usize> {
    let Some(Object::Array(items)) = value else { return Vec::new() };
    let numbers = items.iter().map(|item| match item {
        Object::Integer(number) => usize::try_from(*number).ok(),
        _ => None,
    });
    numbers.collect::<Option<_>>().unwrap_or_default()
}

fn big_endian(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0, |sum, &b| (sum << 8) | u64::from(b))
}

fn find(data: &[u8], word: &[u8]) -> Option<usize> {
    data.windows(word.len()).position(|part| part == word)
}

fn rfind(data: &[u8], word: &[u8]) -> Option<usize> {
    data.windows(word.len()).rposition(|part| part == word)
}
