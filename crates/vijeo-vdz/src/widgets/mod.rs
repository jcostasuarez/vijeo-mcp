//! Screen objects generated from scratch: per-class serialization (following the common header from
//! [`crate::objects`]) in Vijeo 6.3 clipboard format (save flags 9).
//!
//! Reverse-engineered with Ghidra and verified against objects copied from sample projects: each module
//! reads and writes back byte-for-byte every object of its class in the corpus (inventory §13.3).
//!
//! - [`bin`]: primitive types (direct `IStream::Write`, BSTR, MFC CString).
//! - [`expr`]: `CExpression` (PFUtility), variable references and expressions.
//! - [`action`]: `CNativeAction` (HMIManagers), switch actions.
//! - [`hmi`]: shared HMIManagers blocks: colors, labels and fonts, images, and native style.
//! - [`switch`]: switch widget (`Switch`, version 6).

pub mod action;
pub mod alarm_summary;
pub mod anim;
pub mod arc;
pub mod bargraph;
pub mod bin;
pub mod build;
pub mod display;
pub mod expr;
pub mod hmi;
pub mod image;
pub mod inspect;
pub mod lamp;
pub mod meter;
pub mod nativelist;
pub mod shapes;
pub mod smartobj;
pub mod switch;
pub mod trend;

#[cfg(test)]
mod corpus {
    //! Roundtrip with real objects copied from Vijeo: `VIJEO_MCP_CORPUS` = folder with clipboard dumps
    //! (`*.bin`, compound files with `/ObjectData/ObjectData`). Without the env var, the test is a no-op.
    use crate::objects::{Clip, Node};

    fn class_roundtrip(kind: &str, data: &[u8]) -> Option<Result<Vec<u8>, String>> {
        Some(match kind {
            "Switch" => super::switch::Switch::parse(data).map(|s| s.to_bytes()),
            "Lamp" => super::lamp::Lamp::parse(data).map(|s| s.to_bytes()),
            "DataDisplay" => super::display::DataDisplay::parse(data).map(|s| s.to_bytes()),
            "Text" => super::shapes::Text::parse(data).map(|s| s.write()),
            "Rectangle" => super::shapes::Rectangle::parse(data).map(|s| s.write()),
            "Line" => super::shapes::Line::parse(data).map(|s| s.write()),
            "Circle" => super::shapes::Ellipse::parse(data).map(|s| s.write()),
            "Polyline" => super::shapes::Polyline::parse(data).map(|s| s.write()),
            "Polygon" => super::shapes::Polygon::parse(data).map(|s| s.write()),
            "Image" => super::image::Image::parse(data).map(|s| s.write()),
            "NativeList" => super::nativelist::NativeList::parse(data).map(|s| s.write()),
            "TrendGraph" => super::trend::TrendGraph::parse(data).map(|s| s.write()),
            "BarGraph" => super::bargraph::BarGraph::parse(data).map(|s| s.write()),
            "Meter" => super::meter::Meter::parse(data).map(|s| s.write()),
            "Arc" => super::arc::Arc::parse(data).map(|s| s.write()),
            _ => return None,
        })
    }

    fn tail_of(n: &Node) -> Option<&[u8]> {
        match n {
            Node::Group { tail, .. } => Some(tail),
            Node::Leaf(_) => None,
        }
    }

    fn visit(n: &Node, file: &str, stats: &mut std::collections::BTreeMap<String, (usize, usize)>, bad: &mut Vec<String>) {
        for (_, c) in n.children() {
            visit(c, file, stats, bad);
        }
        if let Some(r) = super::smartobj::read(n) {
            if let Ok(t) = &r {
                // Each configured variable is reconstructed with `tag_expr` (excluding ids, `$`, markers, and the
                // upper nibble of flags, which are not reproduced).
                for p in &t.props {
                    let (Some(v), super::smartobj::PropValue::Tag { expr, .. }) = (p.variable(), &p.value) else { continue };
                    let e = stats.entry("SmartObject (reconstructed variables)".into()).or_default();
                    e.0 += 1;
                    let mut want = super::smartobj::tag_expr(&v);
                    want.raw = expr.raw.clone();
                    want.placeholders = expr.placeholders.clone();
                    want.flags = (expr.flags & 0xF0) | 6;
                    if want == *expr {
                        e.1 += 1;
                    } else {
                        bad.push(format!("{file} {}.{}: {expr:?} ≠ {want:?}", n.name(), p.id));
                    }
                }
            }
            let e = stats.entry("SmartObject (tail)".into()).or_default();
            e.0 += 1;
            match r {
                Ok(t) if Some(&t.write()[..]) == tail_of(n) => e.1 += 1,
                Ok(_) => bad.push(format!("{file} {}: tail mismatch", n.name())),
                Err(err) => bad.push(format!("{file} {}: tail: {err}", n.name())),
            }
            let e = stats.entry("SmartObject (typed animation)".into()).or_default();
            e.0 += 1;
            if super::smartobj::item_id(n).is_some() {
                e.1 += 1;
            } else {
                bad.push(format!("{file} {}: untyped SmartObject animation", n.name()));
            }
        }
        if n.is_group() && n.kind() != "SmartObject" {
            return;
        }
        if let Some(ext) = n.extension() {
            let e = stats.entry("(animations)".into()).or_default();
            e.0 += 1;
            match super::anim::parse_ext(ext).and_then(|a| super::anim::write_ext(&a)) {
                Ok(b) if b == ext => e.1 += 1,
                Ok(_) => bad.push(format!("{file} {}: extension mismatch", n.name())),
                Err(err) => bad.push(format!("{file} {}: extension: {err}", n.name())),
            }
        }
        let kind = n.kind();
        let data = n.class_data();
        if let Some(r) = class_roundtrip(&kind, data) {
            let e = stats.entry(kind.clone()).or_default();
            e.0 += 1;
            match r {
                Ok(b) if b == data => e.1 += 1,
                Ok(_) => bad.push(format!("{file} {} ({kind}): mismatch", n.name())),
                Err(err) => bad.push(format!("{file} {} ({kind}): {err}", n.name())),
            }
        }
    }

    #[test]
    fn corpus_roundtrip() {
        let Ok(dir) = std::env::var("VIJEO_MCP_CORPUS") else { return };
        let mut stats = std::collections::BTreeMap::new();
        let mut bad = Vec::new();
        for f in std::fs::read_dir(&dir).unwrap() {
            let p = f.unwrap().path();
            if p.extension().and_then(|e| e.to_str()) != Some("bin") {
                continue;
            }
            let file = p.file_name().unwrap().to_string_lossy().to_string();
            let clip = Clip::from_bytes(&std::fs::read(&p).unwrap()).unwrap();
            for n in &clip.objects {
                visit(n, &file, &mut stats, &mut bad);
            }
        }
        for (k, (n, ok)) in &stats {
            eprintln!("{k}: {ok}/{n}");
        }
        assert!(bad.is_empty(), "{}", bad.join("\n"));
    }
}
