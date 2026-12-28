//! Hilfen für die Tests.

/// Kleiner Zufallsgenerator (xorshift) mit festem Startwert, damit Tests sich wiederholen lassen.
pub struct Random(pub u64);

impl Random {
    pub fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % limit as u64) as usize
    }
}

/// Baut ein PDF aus fertigen Objekten, Objekt 1 ist der Katalog.
pub fn pdf(objects: &[&str]) -> Vec<u8> {
    let mut out = String::from("%PDF-1.4\n");
    let mut table = String::new();
    for (i, object) in objects.iter().enumerate() {
        table += &format!("{:010} 00000 n \n", out.len());
        out += &format!("{} 0 obj\n{object}\nendobj\n", i + 1);
    }
    let (at, size) = (out.len(), objects.len() + 1);
    out += &format!("xref\n0 {size}\n0000000000 65535 f \n{table}");
    out += &format!("trailer\n<</Size {size}/Root 1 0 R>>\nstartxref\n{at}\n%%EOF\n");
    out.into_bytes()
}

pub fn stream(head: &str, body: &str) -> String {
    format!("<<{head}/Length {}>>stream\n{body}\nendstream", body.len())
}

/// Eine Seite mit Bild in Objekt 5 und eigenem Text in Objekt 4.
pub fn one_page(text: &str, image_head: &str, image: &str) -> Vec<u8> {
    let image_head = format!("/Type/XObject/Subtype/Image/Width 4/Height 4/ColorSpace/DeviceGray/BitsPerComponent 8{image_head}");
    pdf(&[
        "<</Type/Catalog/Pages 2 0 R>>",
        "<</Type/Pages/Kids[3 0 R]/Count 1/MediaBox[0 0 100 200]>>",
        "<</Type/Page/Parent 2 0 R/Contents 4 0 R/Resources<</XObject<</Im0 5 0 R>>>>>>",
        &stream("", text),
        &stream(&image_head, image),
    ])
}
