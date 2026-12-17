//! NativePartStorage/NativePartStream, CNPManager::Save/Load (Vijeo 6.3).
//! On disk a widget references a component-local key, never an NPS file name.

use crate::swx::{self, Cfb};
use crate::widgets::bin::{Reader, Writer};
use crate::widgets::hmi::NativePart;
use crate::widgets::nativelist::ListNativePart;

struct Entry {
    key: String,
    references: u32,
    kind: u32,
    data: Vec<u8>,
}

#[derive(Default)]
pub(crate) struct NativeParts {
    entries: Vec<Entry>,
    padding: u8,
    dirty: bool,
}

fn read_part(r: &mut Reader) -> Result<u32, String> {
    let start = r.p;
    r.expect_u32(4, "CNativePart")?;
    r.cstring()?;
    let kind = r.u32()?;
    r.bytes(16)?;
    match kind {
        1 | 2 | 4 => {
            r.p = start;
            NativePart::parse(r)?;
        }
        0x20 => {
            r.cstring()?;
            r.cstring()?;
            r.bytes(13 * 4)?;
        }
        0x40 => {
            r.bytes(14 * 4)?;
        }
        0x80 | 0x100 => {
            r.bytes(16)?;
        }
        _ => return Err(format!("unsupported CNativePart type {kind:#x}")),
    }
    Ok(kind)
}

impl NativeParts {
    pub(crate) fn load(cfb: &mut Cfb, component: &str) -> Result<Self, String> {
        let path = format!("{component}/NativePartStorage/NativePartStream");
        if !cfb.exists(&path) {
            return Ok(Self::default());
        }
        let raw = swx::stream(cfb, &path).ok_or_else(|| format!("cannot read {path}"))?;
        Self::parse(&raw).map_err(|e| format!("{path}: {e}"))
    }

    pub(crate) fn parse(raw: &[u8]) -> Result<Self, String> {
        let mut r = Reader::new(raw);
        r.expect_u32(1, "CNPManager")?;
        let count = r.u32()?;
        let mut keys = std::collections::HashSet::new();
        let mut entries = Vec::new();
        for _ in 0..count {
            let references = r.u32()?;
            let key = r.bstr()?;
            if key.is_empty() || !keys.insert(key.to_ascii_lowercase()) {
                return Err(format!("empty or duplicate style key '{key}'"));
            }
            let start = r.p;
            let kind = read_part(&mut r)?;
            entries.push(Entry { key, references, kind, data: raw[start..r.p].to_vec() });
        }
        // Save sets the stream size to the current position plus one byte.
        let padding = r.u8()?;
        if r.left() != 0 {
            return Err(format!("unexpected {} trailing bytes", r.left()));
        }
        Ok(Self { entries, padding, dirty: false })
    }

    fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u32(1);
        w.u32(self.entries.len() as u32);
        for entry in &self.entries {
            w.u32(entry.references);
            w.bstr(&entry.key);
            w.bytes(&entry.data);
        }
        w.u8(self.padding);
        w.o
    }

    /// Count only references proven by parsed widgets. Unseen references can belong
    /// to other resources, so a higher stored counter must never be reduced.
    pub(crate) fn count_from_zero(&self) -> Result<Self, String> {
        let mut counts = Self::parse(&self.encode())?;
        for e in &mut counts.entries { e.references = 0; }
        Ok(counts)
    }

    pub(crate) fn raise_counts(&mut self, counts: &Self) -> Vec<(String, u32, u32)> {
        let mut raised = Vec::new();
        for (entry, observed) in self.entries.iter_mut().zip(&counts.entries) {
            if entry.key == observed.key && entry.kind == observed.kind && entry.references < observed.references {
                raised.push((entry.key.clone(), entry.references, observed.references));
                entry.references = observed.references;
                self.dirty = true;
            }
        }
        raised
    }

    pub(crate) fn commit(&self, cfb: &mut Cfb, component: &str) -> Result<(), String> {
        if !self.dirty {
            return Ok(());
        }
        let raw = self.encode();
        Self::parse(&raw)?;
        let dir = format!("{component}/NativePartStorage");
        cfb.create_storage_all(&dir).map_err(|e| e.to_string())?;
        swx::write_stream(cfb, &format!("{dir}/NativePartStream"), &raw).map_err(|e| e.to_string())
    }

    pub(super) fn register(&mut self, kind: u32, part: &NativePart) -> Result<String, String> {
        if part.name.is_empty() || part.part_type != kind {
            return Err(format!("invalid native style '{}', expected type {kind:#x}", part.name));
        }
        let mut w = Writer::new();
        part.write(&mut w);
        self.intern(kind, w.o)
    }

    pub(super) fn register_list(&mut self, part: &ListNativePart) -> Result<String, String> {
        let mut w = Writer::new();
        part.write(&mut w);
        self.intern(part.part_type, w.o)
    }

    // Analogue widgets carry only a key even in the builder. Use the native
    // defaults from the 6.3 analogicalarm sample when starting an empty target.
    // Never substitute those defaults for an unknown user-selected style.
    pub(super) fn gauge(&mut self, key: &str, kind: u32) -> Result<String, String> {
        if self.entries.iter().any(|e| e.key == key) {
            return self.retain(key, kind);
        }
        let mut body = Writer::new();
        let fields: &[u32] = match (kind, key) {
            (0x20, "Meter_0002") => {
                body.cstring("Meter01");
                body.cstring("DD00001");
                &[1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 1, 0, 0]
            }
            (0x40, "BarGraph_0001") => &[0, 1, 1, 3, 1, 5, 0, 2, 0, 0, 0, 1, 0, 0],
            _ => return Err(format!("native gauge style '{key}' is missing from the target")),
        };
        for &value in fields {
            body.u32(value);
        }
        let part = NativePart {
            name: "DD00001".into(),
            part_type: kind,
            label_type: 4,
            visibility: 0,
            v1c: 0,
            blink_type: 0,
            body: crate::widgets::hmi::PartBody::Raw(body.o),
        };
        let mut w = Writer::new();
        part.write(&mut w);
        self.entries.push(Entry { key: key.to_owned(), references: 1, kind, data: w.o });
        self.dirty = true;
        Ok(key.to_owned())
    }

    fn retain(&mut self, key: &str, kind: u32) -> Result<String, String> {
        self.check(key, kind)?;
        let entry = self.entries.iter_mut().find(|e| e.key == key).ok_or("missing native style")?;
        entry.references =
            entry.references.checked_add(1).filter(|n| *n <= i32::MAX as u32).ok_or("native style reference count exhausted")?;
        self.dirty = true;
        Ok(key.to_owned())
    }

    pub(crate) fn check(&self, key: &str, kind: u32) -> Result<(), String> {
        let Some(entry) = self.entries.iter().find(|e| e.key == key) else {
            return Err(format!("style '{key}' is missing from NativePartStream"));
        };
        if entry.kind != kind {
            return Err(format!("style '{key}' has type {:#x}, expected {kind:#x}", entry.kind));
        }
        Ok(())
    }

    fn intern(&mut self, kind: u32, data: Vec<u8>) -> Result<String, String> {
        let prefix = match kind {
            1 => "Switch",
            2 => "Lamp",
            4 => "Display",
            0x20 => "Meter",
            0x40 => "BarGraph",
            0x80 => "ImageList",
            0x100 => "TextList",
            _ => return Err(format!("unsupported native style {kind:#x}")),
        };
        let key = if let Some(entry) = self.entries.iter().find(|e| e.kind == kind && e.data == data) {
            return self.retain(&entry.key.clone(), kind);
        } else {
            let key = (1..=9999)
                .map(|i| format!("{prefix}_{i:04}"))
                .find(|k| !self.entries.iter().any(|e| e.key.eq_ignore_ascii_case(k)))
                .ok_or("native style keys exhausted")?;
            self.entries.push(Entry { key: key.clone(), references: 1, kind, data });
            key
        };
        self.dirty = true;
        Ok(key)
    }
}

impl NativeParts {
    /// Copy the actual style even when both projects already have a key with the same name.
    pub(crate) fn copy_node(&mut self, source: Option<&Self>, node: &mut crate::objects::Node) -> Result<(), String> {
        use crate::objects::Node;
        use crate::widgets::{bargraph, display, lamp, meter, nativelist, switch};
        if let Node::Group { children, .. } = node {
            for (_, child) in children {
                self.copy_node(source, child)?;
            }
            return Ok(());
        }
        let mut bind = |key: &mut String, kind| -> Result<(), String> {
            if let Some(src) = source {
                src.check(key, kind)?;
                let entry = src.entries.iter().find(|e| e.key == *key).ok_or("missing native style")?;
                *key = self.intern(kind, entry.data.clone())?;
            } else {
                self.retain(key, kind)?;
            }
            Ok(())
        };
        match node.kind().as_str() {
            "Switch" => {
                let mut s = switch::Switch::parse(node.class_data())?;
                if let switch::Style::Name(key) = &mut s.style {
                    bind(key, 1)?;
                    node.set_class_data(&s.to_bytes())?;
                }
            }
            "Lamp" => {
                let mut l = lamp::Lamp::parse(node.class_data())?;
                if let lamp::Style::Name(key) = &mut l.style {
                    bind(key, 2)?;
                    node.set_class_data(&l.to_bytes())?;
                }
            }
            "DataDisplay" => {
                let mut d = display::DataDisplay::parse(node.class_data())?;
                if let display::Style::Name(key) = &mut d.style {
                    bind(key, 4)?;
                    node.set_class_data(&d.to_bytes())?;
                }
            }
            "NativeList" => {
                let mut n = nativelist::NativeList::parse(node.class_data())?;
                if n.save_flags & 1 == 0 {
                    bind(&mut n.part.style_name, if n.list_kind == 1 { 0x80 } else { 0x100 })?;
                    node.set_class_data(&n.write())?;
                }
            }
            "Meter" => {
                let mut m = meter::Meter::parse(node.class_data())?;
                bind(&mut m.style_name, 0x20)?;
                node.set_class_data(&m.write())?;
            }
            "BarGraph" => {
                let mut b = bargraph::BarGraph::parse(node.class_data())?;
                bind(&mut b.style_name, 0x40)?;
                node.set_class_data(&b.write())?;
            }
            _ => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gauges_require_known_styles_and_match_native_defaults() {
        let mut styles = NativeParts::default();
        assert!(styles.gauge("Meter_9999", 0x20).is_err());
        styles.gauge("Meter_0002", 0x20).unwrap();
        styles.gauge("BarGraph_0001", 0x40).unwrap();
        let raw = styles.encode();
        assert_eq!(raw.len(), 303);
        let parsed = NativeParts::parse(&raw).unwrap();
        assert_eq!(parsed.encode(), raw);
        let file =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/vd-6.3/corpus/analogicalarm/analogicalarm.SwxCF");
        if file.exists() {
            let mut cfb = swx::open_swx(&file).unwrap();
            let reference = NativeParts::load(&mut cfb, "/Targets/Target 1/Component 1").unwrap();
            assert_eq!(reference.encode(), raw);
        }
    }

    #[test]
    fn native_registry_round_trip_checks_boundaries_and_reuse() {
        let mut styles = NativeParts::default();
        let switch = NativePart::switch("Square03", [vec![21], vec![], vec![]], true, false, false, false);
        let key = styles.register(1, &switch).unwrap();
        assert!(styles.register(2, &switch).is_err());
        assert_eq!(styles.register(1, &switch).unwrap(), key);
        assert_eq!(styles.entries[0].references, 2);
        let mut raw = styles.encode();
        *raw.last_mut().unwrap() = 0x93;
        assert_eq!(NativeParts::parse(&raw).unwrap().encode(), raw);
        for i in 0..raw.len() {
            assert!(NativeParts::parse(&raw[..i]).is_err());
        }
        raw[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(NativeParts::parse(&raw).is_err());
    }
}
