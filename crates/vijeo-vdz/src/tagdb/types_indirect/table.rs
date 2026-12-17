//! Sequential reader for CTagTypeManager (4002) and CTagDataType (4003).
//! In both 6.3 branches the common header ends in a flag, a length-prefixed
//! UTF-16 string and a property set. Neither strings nor IDs are padding.
use super::*;
use crate::tagdb::CLS_TYPE_TABLE;

pub(crate) struct TypeTable {
    pub(crate) types: Vec<DataType>,
    keys: BTreeSet<u32>,
    pub(crate) count_at: usize,
    pub(crate) next_key_at: usize,
    pub(super) records: Vec<UdtRecord>,
    pub(super) arrays: Vec<(u32, u32)>,
}

impl TypeTable {
    pub(crate) fn check_variable_type(&self, code: u32, name: &str) -> Result<(), String> {
        check_ref(&self.keys, code, name)
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8], String> {
        let end = self.at.checked_add(n).ok_or("type record size overflow")?;
        let data = self.bytes.get(self.at..end).ok_or("truncated type record")?;
        self.at = end;
        Ok(data)
    }

    fn word(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn text(&mut self) -> Result<String, String> {
        let size = (self.word()? as usize).checked_mul(2).ok_or("type string length overflow")?;
        utf16(self.take(size)?).ok_or_else(|| "invalid UTF-16 in type record".into())
    }

    fn props(&mut self) -> Result<Vec<Prop>, String> {
        let (props, end) = parse_props(self.bytes, self.at).ok_or("invalid property set in type record")?;
        self.at = end;
        Ok(props)
    }

    fn expect(&mut self, expected: &[u8], what: &str) -> Result<(), String> {
        let offset = self.at;
        if self.take(expected.len())? != expected {
            return Err(format!("missing {what} at byte {offset}"));
        }
        Ok(())
    }
}

fn check_ref(keys: &BTreeSet<u32>, code: u32, name: &str) -> Result<(), String> {
    // CTagDataTypeStructure::Deserialize maps the historical 0x12 to 0x11.
    if !keys.contains(&code) && !(code == 18 && keys.contains(&17)) {
        return Err(format!("'{name}' refers to unavailable type {code}"));
    }
    Ok(())
}

pub(crate) fn read(b: &[u8]) -> Result<TypeTable, String> {
    let mut r = Reader { bytes: b, at: 16 };
    r.expect(&class_header(CLS_TYPE_TABLE), "4002 type table")?;
    let count_at = r.at;
    let count = r.word()?;
    let mut records = Vec::new();
    let mut types = Vec::new();
    let mut arrays = Vec::new();
    let mut keys = BTreeSet::new();
    let mut names = BTreeSet::new();
    for _ in 0..count {
        let start = r.at;
        r.expect(&class_header(CLS_TYPE), "4003 type record")?;
        let kind = r.word()?;
        let name = r.text()?;
        let metadata_at = r.at;
        let anonymous = r.take(1)?[0] != 0;
        r.text()?;
        r.props()?;
        let key_at = r.at;
        let key = if matches!(kind, 5 | 6) { r.word()? } else { kind };
        if key == 0 || !keys.insert(key) {
            return Err(format!("invalid or duplicate type key {key}"));
        }
        if !anonymous && !names.insert(name.to_ascii_lowercase()) {
            return Err(format!("duplicate named type '{name}'"));
        }
        let mut members = Vec::new();
        let mut array = None;
        match kind {
            5 => {
                let next_member_index = r.word()?;
                let n = r.word()?;
                let mut indexes = BTreeSet::new();
                let mut member_names = BTreeSet::new();
                for _ in 0..n {
                    let idx = r.word()?;
                    if idx == 0 || idx >= next_member_index || !indexes.insert(idx) {
                        return Err(format!("invalid member index {idx} or counter in '{name}'"));
                    }
                    let member = r.text()?;
                    if !member_names.insert(member.to_ascii_lowercase()) {
                        return Err(format!("duplicate member '{member}' in '{name}'"));
                    }
                    let code = r.word()?;
                    if code == key {
                        return Err(format!("recursive member in '{name}'"));
                    }
                    check_ref(&keys, code, &member)?;
                    let description = r.text()?;
                    let props = r.props()?;
                    members.push(UdtMember { idx, name: member, code, description, props });
                }
                if r.word()? != n {
                    return Err(format!("member order count mismatch in '{name}'"));
                }
                let mut order = Vec::new();
                for _ in 0..n {
                    let idx = r.word()?;
                    if !indexes.remove(&idx) {
                        return Err(format!("invalid member order index {idx} in '{name}'"));
                    }
                    order.push(idx);
                }
                r.expect(&MARK, "end of structure")?;
                records.push(UdtRecord {
                    start,
                    end: r.at,
                    is_anonymous: anonymous,
                    name: name.clone(),
                    key,
                    next_member_index,
                    members: members.clone(),
                    metadata: b[metadata_at..key_at].to_vec(),
                    order,
                });
            }
            6 => {
                let length = r.word()?;
                let element = r.word()?;
                if element == key || length == 0 {
                    return Err(format!("invalid array '{name}' (length {length}, element type {element})"));
                }
                check_ref(&keys, element, &name)?;
                r.props()?;
                r.expect(&MARK, "end of array")?;
                arrays.push((key, element));
                array = Some(crate::tagdb::ArrayType { length, element });
            }
            _ => {
                r.props()?;
                continue;
            }
        }
        types.push(DataType {
            key,
            name,
            array,
            members: members.iter().map(|m| (m.idx, m.name.clone(), m.code)).collect(),
            member_props: members.into_iter().filter(|m| !m.props.is_empty()).map(|m| (m.idx, m.props)).collect(),
            window: b[key_at..r.at.min(key_at + 400)].to_vec(),
        });
    }
    let next_key_at = r.at;
    let next_key = r.word()?;
    if keys.last().is_some_and(|k| next_key <= *k) {
        return Err(format!("invalid next type key {next_key}"));
    }
    r.expect(&MARK, "end of 4002 type table")?;
    r.expect(&class_header(4001), "4001 global tag server")?;
    Ok(TypeTable { types, keys, count_at, next_key_at, records, arrays })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn seed() -> TagDb {
        let mut db = load_db_for_test();
        let members = ["Run", "Speed"].map(|name| MemberSpec { name: name.into(), data_type: "INT".into(), string_bytes: None });
        db.add_data_type("Motor", &members).unwrap();
        db
    }

    fn load_db_for_test() -> TagDb {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/seed_project.vdz");
        let mut f = crate::swx::open_vdz(&path).unwrap();
        TagDb::parse(
            crate::swx::stream(&mut f, "/Services/TagDatabase").unwrap(),
            crate::swx::stream(&mut f, "/Services/NameServer").unwrap(),
        )
        .unwrap()
    }

    fn motor(db: &TagDb) -> UdtRecord {
        read(&db.b).unwrap().records.into_iter().find(|r| r.name == "Motor").unwrap()
    }

    #[test]
    fn keys_across_byte_boundaries_survive_reload_and_edit() {
        for key in [255, 256, 257, 512, 65536] {
            let mut db = load_db_for_test();
            put_u32(&mut db.b, db.next_type_key_at, key);
            let m = MemberSpec { name: "Speed".into(), data_type: "INT".into(), string_bytes: None };
            assert_eq!(db.add_data_type("Motor", &[m]).unwrap(), key);
            let mut reopened = TagDb::parse(db.b, db.ns).unwrap();
            assert_eq!(motor(&reopened).key, key);
            reopened.add_structure_variable("Drive", "Motor", &Settings::default(), &BTreeMap::new()).unwrap();
            let mut change = DataTypeChanges { new_name: Some("Pump".into()), ..Default::default() };
            change.add_members.push(MemberSpec { name: "Run".into(), data_type: "BOOL".into(), string_bytes: None });
            reopened.edit_data_type("Motor", &change).unwrap();
            let db = TagDb::parse(reopened.b, reopened.ns).unwrap();
            assert_eq!(db.data_type(key).unwrap().name, "Pump");
            assert_eq!(db.elements(db.find_var("Drive").unwrap()).len(), 2);
        }
    }

    #[test]
    fn type_and_member_metadata_and_display_order_survive_rename() {
        let mut db = seed();
        let mut rec = motor(&db);
        let desc = "Presión 🚦";
        rec.metadata = vec![0];
        rec.metadata.extend((desc.encode_utf16().count() as u32).to_le_bytes());
        rec.metadata.extend(utf16_bytes(desc));
        rec.metadata.extend(encode_props(&[Prop::u32_value(86, 7, 0x01000000)]));
        rec.members[0].description = "Estado".into();
        rec.order.reverse();
        let bytes = encode_udt_record("Motor", rec.key, rec.next_member_index, &rec.members, Some(&rec));
        splice(&mut db.b, rec.start, rec.end, &bytes);
        let mut db = TagDb::parse(db.b, db.ns).unwrap();
        for (old, new) in [("Motor", "MotorLargo"), ("MotorLargo", "Motor")] {
            db.edit_data_type(old, &DataTypeChanges { new_name: Some(new.into()), ..Default::default() }).unwrap();
        }
        let actual = motor(&db);
        assert_eq!(actual.order, [2, 1]);
        assert_eq!(&db.b[actual.start..actual.end], bytes);
    }

    #[test]
    fn rejects_bad_counts_ids_order_and_type_references() {
        let db = seed();
        let rec = motor(&db);
        let key_at = rec.start + 16 + rec.name.encode_utf16().count() * 2 + rec.metadata.len();
        let first = key_at + 12;
        for (off, val) in [
            (db.types_count_at, 1),
            (db.types_count_at, u32::MAX),
            (db.next_type_key_at, rec.key),
            (key_at, 101),
            (key_at + 4, 2),
            (key_at + 8, u32::MAX),
            (first, 0),
            (first + 4, u32::MAX),
            (first + 8 + 6, 500),
            (rec.end - 16, 1),
            (rec.end - 8, 1),
            (rec.end - 4, 0),
        ] {
            let mut bad = db.b.clone();
            put_u32(&mut bad, off, val);
            assert!(TagDb::parse(bad, db.ns.clone()).is_err(), "offset {off}");
        }
        for cut in rec.start..=rec.end {
            assert!(read(&db.b[..cut]).is_err());
        }
    }

    #[test]
    fn rejects_counter_overflow_or_damaged_registration_without_partial_writes() {
        for kind in 0..3 {
            let mut db = seed();
            let rec = motor(&db);
            match kind {
                0 => put_u32(&mut db.b, db.next_type_key_at, u32::MAX),
                1 => {
                    let at = Block4008::parse(&db.b).unwrap().end;
                    db.b[at - 1] ^= 1;
                }
                _ => put_u32(&mut db.b, rec.start + 16 + 10 + rec.metadata.len() + 4, u32::MAX),
            }
            let before = (db.b.clone(), db.ns.clone());
            let m = MemberSpec { name: "Feed".into(), data_type: "INT".into(), string_bytes: None };
            if kind == 2 {
                let c = DataTypeChanges { add_members: vec![m], ..Default::default() };
                assert!(db.edit_data_type("Motor", &c).is_err());
            } else {
                assert!(db.add_data_type("Extra", &[m]).is_err());
            }
            assert!((db.b, db.ns) == before);
        }
    }

    fn insert_array(db: &mut TagDb, rec: &UdtRecord, element: u32) -> usize {
        let mut bytes = class_header(CLS_TYPE).to_vec();
        bytes.extend(6u32.to_le_bytes());
        bytes.extend(4u32.to_le_bytes());
        bytes.extend(utf16_bytes("List"));
        bytes.extend([0; 9]);
        for word in [rec.key + 1, 64, element, 0] {
            bytes.extend(word.to_le_bytes());
        }
        bytes.extend(MARK);
        let count = u32_at(&db.b, db.types_count_at).unwrap();
        put_u32(&mut db.b, db.types_count_at, count + 1);
        put_u32(&mut db.b, db.next_type_key_at, rec.key + 2);
        splice(&mut db.b, rec.end, rec.end, &bytes);
        rec.end + bytes.len()
    }

    #[test]
    fn array_reference_cannot_be_mistaken_for_its_own_key_or_deleted() {
        let mut db = seed();
        let rec = motor(&db);
        let end = insert_array(&mut db, &rec, rec.key);
        let mut db = TagDb::parse(db.b, db.ns).unwrap();
        assert!(db.data_type(64).is_none());
        assert_eq!(db.data_type(rec.key + 1).unwrap().name, "List");
        assert_eq!(db.data_type(rec.key + 1).unwrap().array, Some(crate::tagdb::ArrayType { length: 64, element: rec.key }));
        assert!(db.delete_data_type("Motor", true).is_err());
        for offset in [end - 16, end - 12] {
            let mut bad = db.b.clone();
            put_u32(&mut bad, offset, 0);
            assert!(read(&bad).is_err());
        }
    }

    #[test]
    fn array_metadata_reaches_compiler_after_reload() {
        use crate::validator::{bindings, catalog::Severity::Error, expr::ExprType, rules::hmi::build_var_table};
        use crate::widgets::expr::Expr;
        let mut db = seed();
        let rec = motor(&db);
        insert_array(&mut db, &rec, 2);
        let mut db = TagDb::parse(db.b, db.ns).unwrap();
        db.add_variable("Temperatures", "REAL", &Settings::default()).unwrap();
        let var = db.find_var("Temperatures").unwrap();
        let mut props = var.props.clone();
        *props.iter_mut().find(|p| p.id == prop::TYPE).unwrap() = Prop::u32_value(prop::TYPE, 1, rec.key + 1);
        db.replace_var_props(var.id, props).unwrap();
        let db = TagDb::parse(db.b, db.ns).unwrap();
        let (vars, extras) = build_var_table(&db);
        assert_eq!(vars["Temperatures"].array_len, Some(64));
        assert_eq!(extras["Temperatures"].array_elem_type, Some(ExprType::Real));
        for (src, compiled, method, expected) in [
            (0, 0, "getFloatValue", None),
            (63, 63, "getFloatValue", None),
            (64, 64, "getFloatValue", Some(99037)),
            (0, -1, "getFloatValue", Some(99037)),
            (63, 64, "getFloatValue", Some(99037)),
            (12, 13, "getFloatValue", Some(99038)),
            (12, 12, "getIntValue", Some(99036)),
        ] {
            let mut expr = Expr::float_value("Temperatures");
            expr.raw.push_str(&format!("[{src}]"));
            expr.compiled = format!("(TagDB.Temperatures.{method}({compiled}))");
            expr.compiled2 = expr.compiled.clone();
            let mut out = Vec::new();
            bindings::check(&expr, &db, |s, c, _| { assert_eq!(s, Error); out.push(c); });
            assert_eq!(out, expected.as_slice(), "{src} -> {compiled}");
        }
    }
    #[test]
    fn instances_preserve_secondary_property_sets_on_schema_change() {
        let mut db = seed();
        db.add_structure_variable("Drive", "Motor", &Settings::default(), &BTreeMap::new()).unwrap();
        let var = db.find_var("Drive").unwrap();
        let child = db.elements(var)[0].props_end;
        let parent = var.props_end;
        let secondary = encode_props(&[Prop::u32_value(8, 3, 42)]);
        for pos in [child, parent] {
            splice(&mut db.b, pos, pos + 4, &secondary);
        }
        let mut db = TagDb::parse(db.b, db.ns).unwrap();
        let extra = MemberSpec { name: "Feed".into(), data_type: "INT".into(), string_bytes: None };
        db.edit_data_type("Motor", &DataTypeChanges { add_members: vec![extra], ..Default::default() }).unwrap();
        let db = TagDb::parse(db.b, db.ns).unwrap();
        let var = db.find_var("Drive").unwrap();
        let elements = db.elements(var);
        assert_eq!(elements.len(), 3);
        for pos in [var.props_end, elements[0].props_end] {
            assert_eq!(&db.b[pos..pos + secondary.len()], secondary);
        }
    }

    #[test]
    fn sparse_structure_can_be_read_but_is_never_silently_expanded() {
        let mut db = seed();
        db.add_structure_variable("Drive", "Motor", &Settings::default(), &BTreeMap::new()).unwrap();
        let var = db.find_var("Drive").unwrap();
        let children = db.elements(var);
        let count_at = var.props_end + 4;
        put_u32(&mut db.b, count_at, 1);
        splice(&mut db.b, children[0].at, children[0].end, &[]);
        let mut db = TagDb::parse(db.b, db.ns).unwrap();
        let elements = db.elements(db.find_var("Drive").unwrap());
        assert_eq!(elements.len(), 1);
        assert_eq!(elements[0].index, 2);
        let before = (db.b.clone(), db.ns.clone());
        let m = MemberSpec { name: "Feed".into(), data_type: "INT".into(), string_bytes: None };
        let changes = DataTypeChanges { add_members: vec![m], ..Default::default() };
        assert!(db.edit_data_type("Motor", &changes).is_err());
        assert!((db.b, db.ns) == before);
    }

    #[test]
    fn rejects_orphan_variables_and_malformed_instance_trees() {
        let mut db = seed();
        db.add_structure_variable("Drive", "Motor", &Settings::default(), &BTreeMap::new()).unwrap();
        let var = db.find_var("Drive").unwrap();
        let children = db.elements(var);
        // The TYPE property is first in the sorted property set.
        let ty = var.at + 12 + 4 + 8;
        assert_eq!(u32_at(&db.b, ty), Some(motor(&db).key));
        for (at, value) in [
            (ty, 555_555),
            (ty, 8), // Declaring a scalar cannot hide a stored structure.
            (var.props_end + 4, 1),
            (children[0].at, children[1].index),
            (children[0].at, 9999),
            (children[0].at + 4, 0),
            (children[0].props_end, u32::MAX),
            (children[0].end - 4, 0),
        ] {
            let mut b = db.b.clone();
            put_u32(&mut b, at, value);
            assert!(TagDb::parse(b, db.ns.clone()).is_err(), "offset {at}");
        }
    }

    #[test]
    fn invalid_instance_settings_do_not_leave_a_folder_or_variable() {
        let mut db = seed();
        for (ty, bytes) in [("UDINT", None), ("STRING", Some(0)), ("STRING", Some(1025))] {
            let name = format!("Test{ty}{}", bytes.unwrap_or(0));
            let field = MemberSpec { name: "Value".into(), data_type: ty.into(), string_bytes: None };
            db.add_data_type(&name, &[field]).unwrap();
            let before = (db.b.clone(), db.ns.clone());
            let member = Settings { string_bytes: bytes, ..Default::default() };
            let changes = BTreeMap::from([("Value".into(), member)]);
            assert!(db.add_structure_variable("Drives.Test", &name, &Settings::default(), &changes).is_err());
            assert!(db.b == before.0 && db.ns == before.1);
            assert!(db.find_folder("Drives").is_none());
        }
    }
}
