/// Ein PDF-Wert. Namen und Texte sind entschlüsselt.
#[derive(Debug, Clone, PartialEq)]
pub enum Object {
    Null,
    Bool(bool),
    Integer(i64),
    /// Kommazahl, Zeichen für Zeichen wie in der Datei. So geht beim Schreiben keine
    /// Stelle verloren.
    Real(Vec<u8>),
    Name(Vec<u8>),
    Text(Vec<u8>),
    Array(Vec<Object>),
    Dict(Dict),
    Ref {
        num: u32,
        generation: u16,
    },
}

impl Object {
    pub fn is_name(&self, name: &str) -> bool {
        matches!(self, Object::Name(n) if n == name.as_bytes())
    }
}

/// Einträge nach Schlüssel sortiert, jeder Schlüssel einmal. Gleiche Dictionarys sind
/// dadurch gleich, egal in welcher Reihenfolge sie in der Datei stehen.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Dict(Vec<(Vec<u8>, Object)>);

impl Dict {
    /// Bei doppelten Schlüsseln gilt der letzte.
    pub fn new(mut entries: Vec<(Vec<u8>, Object)>) -> Dict {
        entries.reverse();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        entries.dedup_by(|a, b| a.0 == b.0);
        Dict(entries)
    }

    pub fn get(&self, key: &str) -> Option<&Object> {
        let at = self.0.binary_search_by(|(k, _)| k.as_slice().cmp(key.as_bytes()));
        at.ok().map(|i| &self.0[i].1)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&[u8], &Object)> {
        self.0.iter().map(|(key, value)| (key.as_slice(), value))
    }
}
