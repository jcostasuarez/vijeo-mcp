//! Pure-Rust SVG-to-PNG rasterization for HMI panel visual previews.
//!
//! Uses `resvg` (with cached system fonts via `fontdb`) and `tiny-skia` to turn
//! rendered panel SVGs into PNG bytes or base64-encoded PNG strings.

use std::sync::{Arc, OnceLock};

use base64::Engine as _;
use resvg::tiny_skia::{Pixmap, Transform};
use resvg::usvg::{fontdb, Options, Tree};

/// Cached system font database so system fonts are scanned only once per process.
fn system_fonts() -> Arc<fontdb::Database> {
    static FONTDB: OnceLock<Arc<fontdb::Database>> = OnceLock::new();
    Arc::clone(FONTDB.get_or_init(|| {
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        Arc::new(db)
    }))
}

/// Rasterize an SVG document into PNG bytes.
///
/// The output PNG has the integer pixel dimensions of the SVG's root size.
pub fn svg_to_png(svg: &str) -> Result<Vec<u8>, String> {
    let options = Options {
        fontdb: system_fonts(),
        ..Options::default()
    };

    let tree = Tree::from_str(svg, &options).map_err(|e| format!("SVG parse failed: {e}"))?;

    let size = tree.size().to_int_size();
    let width = size.width();
    let height = size.height();
    if width == 0 || height == 0 {
        return Err(format!("invalid SVG dimensions: {width}x{height}"));
    }

    let mut pixmap = Pixmap::new(width, height)
        .ok_or_else(|| format!("failed to allocate {width}x{height} pixmap"))?;

    resvg::render(&tree, Transform::default(), &mut pixmap.as_mut());

    pixmap
        .encode_png()
        .map_err(|e| format!("PNG encode failed: {e}"))
}

/// Encode PNG bytes into a standard base64 string.
pub fn encode_png_base64(png: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(png)
}

/// Rasterize an SVG document into a standard base64-encoded PNG string.
pub fn svg_to_png_base64(svg: &str) -> Result<String, String> {
    let png = svg_to_png(svg)?;
    Ok(encode_png_base64(&png))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG_MAGIC: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

    const SAMPLE_HMI_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="320" height="240" viewBox="0 0 320 240">
  <rect x="0" y="0" width="320" height="240" fill="#1e293b"/>
  <rect x="20" y="20" width="120" height="50" rx="4" fill="#22c55e" stroke="#ffffff" stroke-width="2"/>
  <text x="80" y="50" font-family="Arial, sans-serif" font-size="16" fill="#ffffff" text-anchor="middle">START</text>
  <rect x="180" y="20" width="120" height="50" rx="4" fill="#ef4444" stroke="#ffffff" stroke-width="2"/>
  <text x="240" y="50" font-family="Arial, sans-serif" font-size="16" fill="#ffffff" text-anchor="middle">STOP</text>
</svg>"##;

    /// Read PNG width and height from the IHDR chunk (bytes 16..24).
    fn png_dimensions(png: &[u8]) -> (u32, u32) {
        assert!(png.len() >= 24, "PNG too short for IHDR");
        assert_eq!(&png[12..16], b"IHDR", "missing IHDR chunk");
        let w = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
        let h = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
        (w, h)
    }

    #[test]
    fn renders_valid_png_with_expected_dimensions_and_pixels() {
        let png = svg_to_png(SAMPLE_HMI_SVG).expect("sample HMI SVG should render");

        assert!(png.starts_with(PNG_MAGIC), "missing PNG magic header");
        assert_eq!(png_dimensions(&png), (320, 240));

        // Decode back via tiny_skia::Pixmap::decode_png to verify non-blank output.
        let decoded = Pixmap::decode_png(&png).expect("encoded PNG should decode cleanly");
        assert_eq!((decoded.width(), decoded.height()), (320, 240));

        // Verify pixels are not blank/transparent and contain multiple distinct colors.
        let pixels = decoded.pixels();
        assert!(
            pixels.iter().any(|p| p.alpha() > 0),
            "rendered PNG should not be completely transparent"
        );
        let first = pixels[0];
        assert!(
            pixels.iter().any(|&p| p != first),
            "rendered PNG should contain more than a single flat color"
        );
    }

    #[test]
    fn base64_roundtrips_to_identical_png() {
        let b64 = svg_to_png_base64(SAMPLE_HMI_SVG).expect("base64 render should succeed");
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(&b64)
            .expect("output should be valid standard base64");
        assert!(decoded.starts_with(PNG_MAGIC));
        assert_eq!(png_dimensions(&decoded), (320, 240));
    }

    #[test]
    fn invalid_svg_returns_clean_error() {
        let err = svg_to_png("<not valid xml").expect_err("invalid SVG should fail");
        assert!(
            err.contains("SVG parse failed"),
            "unexpected error message: {err}"
        );

        let err_empty = svg_to_png("").expect_err("empty string should fail");
        assert!(
            err_empty.contains("SVG parse failed"),
            "unexpected error message: {err_empty}"
        );
    }
}
