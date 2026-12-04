//! Minimal PDF writer: one 1-bit image per page, scaled to the page.
use crate::Page;
use std::fmt::Write as _;

pub fn pages_to_pdf(pages: &[Page]) -> Vec<u8> {
    let mut out: Vec<u8> = b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n".to_vec();
    let mut offsets: Vec<usize> = Vec::new();
    let n = pages.len().max(1);
    // object numbers: 1 catalog, 2 pages, then per page: page, content, image
    let page_obj = |k: usize| 3 + 3 * k;
    let obj = |out: &mut Vec<u8>, offsets: &mut Vec<usize>, body: &[u8]| {
        offsets.push(out.len());
        let id = offsets.len();
        out.extend_from_slice(format!("{id} 0 obj\n").as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    };
    obj(&mut out, &mut offsets, b"<< /Type /Catalog /Pages 2 0 R >>");
    let mut kids = String::new();
    for k in 0..n {
        let _ = write!(kids, "{} 0 R ", page_obj(k));
    }
    obj(&mut out, &mut offsets, format!("<< /Type /Pages /Kids [{kids}] /Count {n} >>").as_bytes());
    let blank = Page { width: 2550, height: 3300, dpi: 300, bits: vec![0; 2550 / 8 * 3300] };
    for k in 0..n {
        let p = pages.get(k).unwrap_or(&blank);
        let w_pt = p.width as f64 * 72.0 / p.dpi as f64;
        let h_pt = p.height as f64 * 72.0 / p.dpi as f64;
        let page = format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w_pt:.2} {h_pt:.2}] /Resources << /XObject << /Im0 {} 0 R >> >> /Contents {} 0 R >>",
            page_obj(k) + 2,
            page_obj(k) + 1
        );
        obj(&mut out, &mut offsets, page.as_bytes());
        let content = format!("q {w_pt:.2} 0 0 {h_pt:.2} 0 0 cm /Im0 Do Q");
        obj(
            &mut out,
            &mut offsets,
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()).as_bytes(),
        );
        let data = miniz_oxide::deflate::compress_to_vec_zlib(&p.bits, 6);
        let mut img = format!(
            "<< /Type /XObject /Subtype /Image /Width {} /Height {} /ColorSpace /DeviceGray /BitsPerComponent 1 /Decode [1 0] /Interpolate false /Filter /FlateDecode /Length {} >>\nstream\n",
            p.width,
            p.height,
            data.len()
        )
        .into_bytes();
        img.extend_from_slice(&data);
        img.extend_from_slice(b"\nendstream");
        obj(&mut out, &mut offsets, &img);
    }
    let xref = out.len();
    let mut x = format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1);
    for o in &offsets {
        let _ = writeln!(x, "{o:010} 00000 n ");
    }
    let _ = write!(x, "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", offsets.len() + 1);
    out.extend_from_slice(x.as_bytes());
    out
}
