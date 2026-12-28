use flate2::{Decompress, FlushDecompress, Status};

use super::parser::hex_bytes;
use super::{Dict, Document, Error, MAX_BYTES, Object, Result, broken};

/// Aufbau eines Rasters, wie ihn `/DecodeParms` beschreibt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Raster {
    pub colors: usize,
    pub bits: usize,
    pub columns: usize,
}

impl Raster {
    pub fn bytes_per_pixel(self) -> usize {
        (self.colors * self.bits).div_ceil(8)
    }

    pub fn row_bytes(self) -> usize {
        (self.columns * self.colors * self.bits).div_ceil(8)
    }
}

/// Entpackt einen Stream. `None` heißt: Er nutzt ein Fachformat wie JPEG, das bleibt,
/// wie es ist.
pub fn decode(doc: &mut Document, dict: &Dict, raw: &[u8]) -> Result<Option<Vec<u8>>> {
    let filters = list(doc, dict, "Filter")?;
    if !filters.iter().all(|f| f.is_name("FlateDecode") || f.is_name("ASCIIHexDecode")) {
        return Ok(None);
    }
    let parms = list(doc, dict, "DecodeParms")?;
    let mut data = raw.to_vec();
    for (i, filter) in filters.iter().enumerate() {
        if filter.is_name("ASCIIHexDecode") {
            let end = data.iter().position(|&b| b == b'>').unwrap_or(data.len());
            data = hex_bytes(&data[..end])?;
            continue;
        }
        data = inflate(&data, MAX_BYTES)?;
        if let Some(Object::Dict(parms)) = parms.get(i) {
            match undo_predictor(doc, parms, data)? {
                Some(plain) => data = plain,
                None => return Ok(None),
            }
        }
    }
    Ok(Some(data))
}

/// Ein einzelner Wert steht in PDF auch ohne Array.
fn list(doc: &mut Document, dict: &Dict, key: &str) -> Result<Vec<Object>> {
    match doc.entry(dict, key)? {
        None => Ok(Vec::new()),
        Some(Object::Array(items)) => items.iter().map(|item| doc.resolve(item)).collect(),
        Some(single) => Ok(vec![single]),
    }
}

/// Entpackt einen vollständigen zlib-Strom mit gültiger Prüfsumme.
pub fn inflate(raw: &[u8], limit: usize) -> Result<Vec<u8>> {
    let mut zlib = Decompress::new(true);
    let mut out = Vec::with_capacity(raw.len().saturating_mul(4).clamp(256, limit.max(256)));
    loop {
        let read = zlib.total_in() as usize;
        let written = out.len();
        match zlib.decompress_vec(&raw[read..], &mut out, FlushDecompress::None) {
            Err(_) => return broken("komprimierte Daten sind ungültig"),
            Ok(Status::StreamEnd) => break,
            Ok(_) if out.len() > limit => break,
            Ok(_) if out.len() == out.capacity() => out.reserve(out.len()),
            Ok(_) if zlib.total_in() as usize == read && out.len() == written => {
                return broken("komprimierte Daten sind unvollständig");
            }
            Ok(_) => {}
        }
    }
    if out.len() > limit {
        return Err(Error::Unsupported("entpackter Inhalt ist größer als 512 MiB".into()));
    }
    // Manche Programme zählen das Zeilenende vor `endstream` mit.
    match &raw[zlib.total_in() as usize..] {
        b"" | b"\n" | b"\r" | b"\r\n" => Ok(out),
        _ => broken("nach den komprimierten Daten folgt noch etwas"),
    }
}

fn undo_predictor(doc: &mut Document, parms: &Dict, data: Vec<u8>) -> Result<Option<Vec<u8>>> {
    let mut number = |key: &str, default: usize| match doc.entry(parms, key)? {
        None => Ok(default),
        Some(Object::Integer(n)) if (1..=1 << 20).contains(&n) => Ok(n as usize),
        Some(_) => broken(format!("ungültige Angabe {key}")),
    };
    let predictor = number("Predictor", 1)?;
    let raster = Raster { colors: number("Colors", 1)?, bits: number("BitsPerComponent", 8)?, columns: number("Columns", 1)? };
    if raster.colors > 64 || !matches!(raster.bits, 1 | 2 | 4 | 8 | 16) {
        return broken("ungültiges Raster");
    }
    match predictor {
        1 => Ok(Some(data)),
        10..=15 => unfilter_png(&data, raster).map(Some),
        _ => Ok(None),
    }
}

/// Macht die PNG-Filter rückgängig. Jede Zeile beginnt mit der Nummer ihres Filters.
pub fn unfilter_png(data: &[u8], raster: Raster) -> Result<Vec<u8>> {
    let width = raster.row_bytes();
    let pixel = raster.bytes_per_pixel();
    if !data.len().is_multiple_of(width + 1) {
        return broken("Rasterdaten sind unvollständig");
    }
    let mut out = Vec::with_capacity(data.len());
    let mut above = vec![0; width];
    for line in data.chunks_exact(width + 1) {
        let start = out.len();
        let (kind, line) = (line[0], &line[1..]);
        for (x, &diff) in line.iter().enumerate() {
            let left = if x >= pixel { out[start + x - pixel] } else { 0 };
            let corner = if x >= pixel { above[x - pixel] } else { 0 };
            out.push(diff.wrapping_add(match kind {
                0 => 0,
                1 => left,
                2 => above[x],
                3 => left.midpoint(above[x]),
                4 => paeth(left, above[x], corner),
                _ => return broken("unbekannter Filter in Rasterdaten"),
            }));
        }
        above.copy_from_slice(&out[start..]);
    }
    Ok(out)
}

/// Der Nachbar, der `links + oben - Ecke` am nächsten liegt.
pub fn paeth(left: u8, up: u8, corner: u8) -> u8 {
    let (a, b, c) = (i16::from(left), i16::from(up), i16::from(corner));
    let (pa, pb, pc) = ((b - c).abs(), (a - c).abs(), (a + b - 2 * c).abs());
    if pa <= pb && pa <= pc {
        left
    } else if pb <= pc {
        up
    } else {
        corner
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zlib(data: &[u8]) -> Vec<u8> {
        let mut packer = libdeflater::Compressor::new(libdeflater::CompressionLvl::best());
        let mut out = vec![0; packer.zlib_compress_bound(data.len())];
        let len = packer.zlib_compress(data, &mut out).unwrap();
        out.truncate(len);
        out
    }

    #[test]
    fn entpackt_nur_vollstaendige_daten() {
        let plain: Vec<u8> = (0..100_000u32).map(|i| (i % 251 * (i % 97)) as u8).collect();
        let packed = zlib(&plain);
        assert_eq!(inflate(&packed, MAX_BYTES).unwrap(), plain);
        assert_eq!(inflate(&[&packed[..], b"\r\n"].concat(), MAX_BYTES).unwrap(), plain);
        assert!(inflate(&[&packed[..], b"xx"].concat(), MAX_BYTES).is_err());
        for cut in [0, 1, 2, packed.len() / 2, packed.len() - 1] {
            assert!(inflate(&packed[..cut], MAX_BYTES).is_err(), "nach {cut} Bytes abgeschnitten");
        }
        let mut wrong_sum = packed.clone();
        *wrong_sum.last_mut().unwrap() ^= 1;
        assert!(inflate(&wrong_sum, MAX_BYTES).is_err());
    }

    #[test]
    fn entpackte_groesse_ist_begrenzt() {
        let packed = zlib(&vec![0; 1_000_000]);
        assert_eq!(inflate(&packed, 1_000_000).unwrap().len(), 1_000_000);
        assert!(matches!(inflate(&packed, 999_999), Err(Error::Unsupported(_))));
    }
}
