//! Verlustfreies Neupacken von Streams: Deflate mit höchster Stufe, für Rasterbilder
//! zusätzlich mit PNG-Filter. Jedes Ergebnis wird mit einer anderen Bibliothek wieder
//! entpackt und mit dem Original verglichen.

use libdeflater::{CompressionLvl, Compressor};

use crate::pdf::{Raster, inflate, unfilter_png};

/// Schnellste Stufe. Sie reicht, um den besten Filter zu finden: Die höchste Stufe für
/// jeden Filter brauchte ein Vielfaches der Zeit und sparte nur 0,02 %.
const PROBE: i32 = 1;
const BEST: i32 = 12;

#[derive(Debug)]
pub struct Packed {
    pub data: Vec<u8>,
    /// Gesetzt, wenn die Daten mit PNG-Filter (`/Predictor 15`) gepackt sind.
    pub raster: Option<Raster>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Filter {
    Left,
    Up,
    Average,
    Paeth,
    /// Je Zeile der Filter mit der kleinsten Betragssumme, wie es PNG empfiehlt.
    Smallest,
}

const FILTERS: [Filter; 5] = [Filter::Left, Filter::Up, Filter::Average, Filter::Paeth, Filter::Smallest];

/// Packt `raw` so klein wie möglich. `None` heißt: Die Gegenprobe ist gescheitert, der
/// Aufrufer muss den Originalstream behalten.
pub fn pack(raw: &[u8], raster: Option<Raster>) -> Option<Packed> {
    let raster = raster.filter(|r| !raw.is_empty() && r.row_bytes() > 0 && raw.len().is_multiple_of(r.row_bytes()));
    let packed = raster.and_then(|r| pack_filtered(raw, r)).unwrap_or_else(|| Packed { data: deflate(raw, BEST), raster: None });
    unpacks_to(&packed, raw).then_some(packed)
}

/// Packt mit dem besten Filter. `None`, wenn das Bild ohne Filter kleiner wird.
fn pack_filtered(raw: &[u8], r: Raster) -> Option<Packed> {
    let mut least = deflate(raw, PROBE).len();
    let mut best = None;
    for filter in FILTERS {
        let data = filtered(raw, r, filter);
        let size = deflate(&data, PROBE).len();
        if size < least {
            (least, best) = (size, Some(data));
        }
    }
    best.map(|data| Packed { data: deflate(&data, BEST), raster: Some(r) })
}

/// Packt mit höchster Stufe, ohne Gegenprobe.
pub fn deflate_best(raw: &[u8]) -> Vec<u8> {
    deflate(raw, BEST)
}

/// Zeilen mit dem Filter „oben“, passend für Tabellen mit gleich langen Zeilen.
pub fn filter_up(raw: &[u8], columns: usize) -> Vec<u8> {
    filtered(raw, Raster { colors: 1, bits: 8, columns }, Filter::Up)
}

fn deflate(raw: &[u8], level: i32) -> Vec<u8> {
    let mut packer = Compressor::new(CompressionLvl::new(level).unwrap_or_default());
    let mut out = vec![0; packer.zlib_compress_bound(raw.len())];
    // Der Puffer ist immer groß genug. Falls doch nicht, fällt das leere Ergebnis bei
    // der Gegenprobe auf.
    let len = packer.zlib_compress(raw, &mut out).unwrap_or(0);
    out.truncate(len);
    out
}

/// Prüft, dass ein Leser aus `packed` wieder genau `raw` erhält.
fn unpacks_to(packed: &Packed, raw: &[u8]) -> bool {
    let limit = raw.len() * 2 + 64;
    let plain = inflate(&packed.data, limit).and_then(|data| match packed.raster {
        Some(r) => unfilter_png(&data, r),
        None => Ok(data),
    });
    plain.is_ok_and(|plain| plain == raw)
}

/// Stellt jeder Zeile die Nummer ihres Filters voran und ersetzt die Bytes durch Differenzen.
fn filtered(raw: &[u8], r: Raster, filter: Filter) -> Vec<u8> {
    let width = r.row_bytes();
    let pixel = r.bytes_per_pixel();
    let zero = vec![0; width];
    let mut above = &zero[..];
    let mut out = Vec::with_capacity(raw.len() + raw.len() / width);
    let mut trial = Vec::with_capacity(width + 1);
    for row in raw.chunks_exact(width) {
        let start = out.len();
        if filter == Filter::Smallest {
            let mut least = u64::MAX;
            for kind in 0..=4 {
                trial.clear();
                filter_row(kind, row, above, pixel, &mut trial);
                let cost = trial[1..].iter().map(|&b| u64::from(b.cast_signed().unsigned_abs())).sum();
                if cost < least {
                    least = cost;
                    out.truncate(start);
                    out.extend_from_slice(&trial);
                }
            }
        } else {
            filter_row(filter as u8 + 1, row, above, pixel, &mut out);
        }
        above = row;
    }
    out
}

fn filter_row(kind: u8, row: &[u8], above: &[u8], pixel: usize, out: &mut Vec<u8>) {
    out.push(kind);
    let pixel = pixel.min(row.len());
    let left = std::iter::repeat_n(&0, pixel).chain(row);
    let corner = std::iter::repeat_n(&0, pixel).chain(above);
    let around = row.iter().zip(above).zip(left.zip(corner));
    match kind {
        0 => out.extend_from_slice(row),
        1 => out.extend(around.map(|((x, _), (a, _))| x.wrapping_sub(*a))),
        2 => out.extend(around.map(|((x, b), _)| x.wrapping_sub(*b))),
        3 => out.extend(around.map(|((x, b), (a, _))| x.wrapping_sub(a.midpoint(*b)))),
        _ => out.extend(around.map(|((x, b), (a, c))| x.wrapping_sub(crate::pdf::paeth(*a, *b, *c)))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gradient(r: Raster, rows: usize) -> Vec<u8> {
        let width = r.row_bytes();
        (0..rows * width).map(|i| (i % width * 3 + i / width * 5 + (i % width) * (i / width) / 7) as u8).collect()
    }

    #[test]
    fn ein_verlauf_wird_mit_filter_kleiner_und_bleibt_gleich() {
        let r = Raster { colors: 4, bits: 8, columns: 64 };
        let raw = gradient(r, 48);
        let packed = pack(&raw, Some(r)).unwrap();
        assert_eq!(packed.raster, Some(r));
        assert!(packed.data.len() < pack(&raw, None).unwrap().data.len());
        assert!(unpacks_to(&packed, &raw));
    }

    #[test]
    fn jeder_filter_laesst_sich_umkehren() {
        let mut random = crate::testing::Random(7);
        for _ in 0..500 {
            let bits = [1, 8, 16][random.below(3)];
            let r = Raster { colors: 1 + random.below(4), bits, columns: 1 + random.below(20) };
            let rows = 1 + random.below(6);
            let raw: Vec<u8> = (0..rows * r.row_bytes()).map(|_| random.below(256) as u8).collect();
            for filter in FILTERS {
                assert_eq!(unfilter_png(&filtered(&raw, r, filter), r).unwrap(), raw, "{filter:?} {r:?}");
            }
        }
    }

    #[test]
    fn leere_und_krumme_daten_kommen_ohne_filter_aus() {
        let r = Raster { colors: 3, bits: 8, columns: 10 };
        assert_eq!(pack(b"", Some(r)).unwrap().raster, None);
        assert_eq!(pack(b"kein Vielfaches der Zeilenbreite", Some(r)).unwrap().raster, None);
    }

    #[test]
    fn die_gegenprobe_erkennt_verfaelschte_daten() {
        let packed = Packed { data: deflate_best(b"Kennung 99.000.000002"), raster: None };
        assert!(!unpacks_to(&packed, b"Kennung 99.000.000001"));
        assert!(!unpacks_to(&Packed { data: Vec::new(), raster: None }, b"x"));
    }
}
