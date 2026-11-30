//! Structured data types (`4003`), structure instances (`4005`), and indirect variables (`0x5F`/`0x60`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::edit::{Settings, CREATABLE_TYPES};
use super::props::{encode_props, get, initial, set, set_text, Prop};
use super::{class_header, prop, put_u32, splice, u32_at, utf16_bytes, DataType, TagDb, Var, CLS_TYPE, CLS_VAR, MARK};

/// Member specification when creating a structured data type (`4003`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberSpec {
    pub name: String,
    pub data_type: String,
    /// Byte length of a `STRING` member (default 20).
    #[serde(default)]
    pub string_bytes: Option<u32>,
}

impl TagDb {
    /// Creates a structured data type (`4003`, class 5, verified against `TEWdgtVal`/`TEWdgtConf` in 6.3).
    /// Returns the assigned type key (`key`).
    pub fn add_data_type(&mut self, name: &str, members: &[MemberSpec]) -> Result<u32, String> {
        let name = name.trim();
        if name.is_empty() || name.len() >= 64 || name.contains('.') {
            return Err(format!("invalid data type name: '{name}'"));
        }
        if members.is_empty() || members.len() >= 1024 {
            return Err("a structured data type requires between 1 and 1023 members".into());
        }
        if self.types.iter().any(|t| t.name.eq_ignore_ascii_case(name)) {
            return Err(format!("data type '{name}' already exists"));
        }
        if self.types_count_at == 0 || self.types_end == 0 || self.next_type_key_at == 0 {
            return Err("type table (4002/4003) not found in TagDatabase".into());
        }
        let mut seen = std::collections::BTreeSet::new();
        let mut encoded_members = Vec::new();
        let mut parsed_members = Vec::with_capacity(members.len());
        let mut parsed_member_props = BTreeMap::new();
        for (idx0, m) in members.iter().enumerate() {
            let mname = m.name.trim();
            if mname.is_empty() || mname.contains('.') {
                return Err(format!("invalid member name: '{mname}'"));
            }
            if !seen.insert(mname.to_ascii_lowercase()) {
                return Err(format!("duplicate member '{mname}' in type '{name}'"));
            }
            // In 4003 records, BOOL is 1 (in 4005 variables, BOOL omits prop::TYPE).
            let code = match m.data_type.trim().to_ascii_uppercase().as_str() {
                "BOOL" => 1u32,
                "REAL" => 2,
                "STRING" => 3,
                "INTEGER" => 7,
                "INT" => 8,
                "UINT" => 9,
                "DINT" => 10,
                "UDINT" => 11,
                other => return Err(format!("unsupported UDT member type '{other}' (BOOL/INT/UINT/DINT/UDINT/Integer/REAL/STRING)")),
            };
            let idx = (idx0 as u32) + 1;
            let mut mprops = Vec::new();
            if code == 3 {
                let bytes = m.string_bytes.unwrap_or(20);
                if !(1..=1024).contains(&bytes) {
                    return Err(format!("string_bytes for '{mname}' out of range (1..=1024)"));
                }
                mprops.push(Prop::u32_value(prop::BYTES, 3, bytes));
            } else if m.string_bytes.is_some() {
                return Err(format!("string_bytes on '{mname}' is only valid for STRING"));
            }
            encoded_members.extend(idx.to_le_bytes());
            encoded_members.extend((mname.encode_utf16().count() as u32).to_le_bytes());
            encoded_members.extend(utf16_bytes(mname));
            encoded_members.extend(code.to_le_bytes());
            encoded_members.extend(0u32.to_le_bytes());
            encoded_members.extend(encode_props(&mprops));
            parsed_members.push((idx, mname.to_owned(), code));
            if !mprops.is_empty() {
                parsed_member_props.insert(idx, mprops);
            }
        }
        let key = u32_at(&self.b, self.next_type_key_at).ok_or("next type key is unreadable")?;
        let count = members.len() as u32;
        let mut rec = Vec::new();
        rec.extend(class_header(CLS_TYPE));
        rec.extend(5u32.to_le_bytes()); // kind = 5 (StructureType)
        rec.extend((name.encode_utf16().count() as u32).to_le_bytes());
        rec.extend(utf16_bytes(name));
        rec.extend([0u8; 9]); // flag 0 (named UDT) + 8 zero bytes
        rec.extend(key.to_le_bytes());
        rec.extend((count + 1).to_le_bytes()); // next_member_index
        rec.extend(count.to_le_bytes());
        rec.extend(encoded_members);
        rec.extend(count.to_le_bytes());
        for i in 1..=count {
            rec.extend(i.to_le_bytes());
        }
        rec.extend(MARK);

        let at = self.types_end;
        let rec_len = rec.len();
        splice(&mut self.b, at, at, &rec);
        let tc = u32_at(&self.b, self.types_count_at).unwrap_or_default() + 1;
        put_u32(&mut self.b, self.types_count_at, tc);
        put_u32(&mut self.b, self.next_type_key_at + rec_len, key + 1);
        self.shift_b(at, rec_len as isize);
        self.types.push(DataType { key, name: name.to_owned(), members: parsed_members, member_props: parsed_member_props, window: Vec::new() });
        self.reindex()?;
        Ok(key)
    }

    /// Creates an instance of an existing structured data type (`4005` with one child `4005` per member).
    /// `s` sets `source`, `scan_group`, `description`, and `logging_group` on the instance; `member_settings` sets
    /// `address`, `description`, `initial_value`, or `string_bytes` by member name.
    pub fn add_structure_variable(
        &mut self,
        name: &str,
        type_name: &str,
        s: &Settings,
        member_settings: &BTreeMap<String, Settings>,
    ) -> Result<(), String> {
        let name = name.trim();
        let udt = self
            .types
            .iter()
            .find(|t| !t.members.is_empty() && t.name.eq_ignore_ascii_case(type_name.trim()))
            .cloned()
            .ok_or_else(|| format!("structured type '{}' does not exist", type_name.trim()))?;
        if self.find_var(name).is_some() || self.find_folder(name).is_some() {
            return Err(format!("'{name}' already exists"));
        }
        for mk in member_settings.keys() {
            if !udt.members.iter().any(|m| m.1.eq_ignore_ascii_case(mk.trim())) {
                return Err(format!("type '{}' has no member '{mk}'", udt.name));
            }
        }
        let (folder_path, short) = match name.rsplit_once('.') {
            Some((p, sh)) => (Some(p), sh),
            None => (None, name),
        };
        let folder = match folder_path {
            Some(p) => {
                self.add_folder(p)?;
                self.find_folder(p).map(|f| f.id).unwrap_or(0)
            }
            None => 0,
        };
        let node = self.container_of(folder)?;
        if self.taken(node, short) {
            return Err(format!("'{name}' already exists"));
        }
        let external = match s.source.as_deref().map(str::trim) {
            Some(x) if x.eq_ignore_ascii_case("External") => true,
            Some(x) if x.eq_ignore_ascii_case("Internal") => false,
            Some(x) => return Err(format!("invalid source '{x}': must be Internal or External")),
            None => s.scan_group.is_some(),
        };
        let name_id = self.new_name_id();
        let mut props = Vec::new();
        props.push(Prop::u32_value(prop::TYPE, 1, udt.key));
        props.push(Prop::u32_value(prop::NAME, 0x10, name_id));
        if folder != 0 {
            props.push(Prop::u32_value(prop::PARENT, 0x15, folder));
        }
        if let Some(d) = &s.description {
            set_text(&mut props, prop::DESCRIPTION, d);
        }
        if external {
            if let Some(g) = &s.scan_group {
                let gid = self.group_id("scan", g)?;
                set(&mut props, Prop::u32_value(prop::SCAN_GROUP, 0x14, gid));
            } else {
                let scan = self.groups.get("scan").cloned().unwrap_or_default();
                match scan.len() {
                    1 => set(&mut props, Prop::u32_value(prop::SCAN_GROUP, 0x14, *scan.keys().next().unwrap())),
                    0 => return Err("project has no scan groups".into()),
                    _ => return Err(format!("specify scan_group (available: {})", scan.values().cloned().collect::<Vec<_>>().join(", "))),
                }
            }
            set(&mut props, Prop::u32_value(prop::EXTERNAL, 7, 1));
        }
        if let Some(lg) = &s.logging_group {
            if !lg.trim().is_empty() {
                let lid = self.group_id("logging", lg)?;
                set(&mut props, Prop::u32_value(prop::LOGGING_GROUP, 0x14, lid));
            }
        }

        // Build children (one 4005 record per UDT member).
        let mut children_bytes = Vec::new();
        for &(midx, ref mname, mcode) in &udt.members {
            let mty = self.data_type_name(Some(mcode));
            let mut mprops = udt.member_props.get(&midx).cloned().unwrap_or_default();
            let ms = member_settings.iter().find(|(k, _)| k.eq_ignore_ascii_case(mname)).map(|(_, v)| v);
            if let Some(ms) = ms {
                if let Some(d) = &ms.description {
                    set_text(&mut mprops, prop::DESCRIPTION, d);
                }
                if let Some(a) = &ms.address {
                    set_text(&mut mprops, prop::ADDRESS, a);
                }
                if let Some(iv) = ms.initial_value.as_deref().map(str::trim) {
                    if !iv.is_empty() {
                        if external {
                            return Err(format!("initial_value on '{name}.{mname}' is only valid for Internal variables"));
                        }
                        set(&mut mprops, initial(&mty, iv)?);
                    }
                }
                if let Some(nb) = ms.string_bytes {
                    if mty != "STRING" {
                        return Err(format!("string_bytes on '{name}.{mname}' is only valid for STRING"));
                    }
                    set(&mut mprops, Prop::u32_value(prop::BYTES, 3, nb));
                }
            }
            if !external && !matches!(mty.as_str(), "BOOL" | "STRING") && get(&mprops, prop::INITIAL).is_none() {
                mprops.push(initial(&mty, "0")?);
            }
            children_bytes.extend(midx.to_le_bytes());
            children_bytes.extend(class_header(CLS_VAR));
            children_bytes.extend(encode_props(&mprops));
            children_bytes.extend([0u8; 8]); // no dynamics, no children
            children_bytes.extend(MARK);
        }

        let id = u32_at(&self.b, self.next_id_at).unwrap_or_default();
        let enc_props = encode_props(&props);
        let props_len = enc_props.len();
        let mut rec = id.to_le_bytes().to_vec();
        rec.extend(class_header(CLS_VAR));
        rec.extend(enc_props);
        rec.extend(0u32.to_le_bytes()); // ndyn = 0
        rec.extend((udt.members.len() as u32).to_le_bytes());
        rec.extend(children_bytes);
        rec.extend(MARK);

        let at = self.list_end;
        let rec_len = rec.len();
        splice(&mut self.b, at, at, &rec);
        let next_at = self.next_id_at + rec_len;
        put_u32(&mut self.b, next_at, id + 1);
        let count_at = self.count_at;
        let n = u32_at(&self.b, count_at).unwrap_or_default() + 1;
        put_u32(&mut self.b, count_at, n);
        self.shift_b(at, rec_len as isize);
        let full_name = match folder_path {
            Some(p) => {
                let fp = self.find_folder(p).map(|f| f.path.as_str()).unwrap_or(p);
                format!("{fp}.{short}")
            }
            None => short.to_owned(),
        };
        let v_idx = self.vars.len();
        self.var_by_name.insert(full_name.to_ascii_lowercase(), v_idx);
        self.vars.push(Var {
            id,
            at,
            end: at + rec_len,
            props,
            props_end: at + 12 + props_len,
            name: full_name,
            system: false,
        });
        self.ns_add_entry(node, name_id, short)?;
        self.reindex()
    }

    // ---------- indirect variables (0x5F / 0x60 + ndyn=3 CExpression block) ----------

    /// Builds the `{F,2:1.<fid>,Folder}.{T,2:1.<vid>,Var}` reference for a variable in the active target.
    pub fn tag_link(&self, name: &str) -> Result<(u32, String, String), String> {
        let v = self.find_var(name.trim()).ok_or_else(|| format!("variable '{}' not found", name.trim()))?;
        let parent = get(&v.props, prop::PARENT).and_then(Prop::int).unwrap_or(0);
        let leaf = v.name.rsplit('.').next().unwrap_or(&v.name);
        let mut parts: Vec<String> = self.ancestors(parent).into_iter().map(|(fid, fnm)| format!("{{F,2:1.{fid},{fnm}}}")).collect();
        parts.push(format!("{{T,2:1.{},{leaf}}}", v.id));
        Ok((v.id, v.name.clone(), parts.join(".")))
    }

    /// Creates an indirect variable (`prop::INDIRECT = 1`, `prop::INDIRECT_ADDRESS = template`, and the `ndyn = 3`
    /// `CExpression` block verified byte-for-byte against `wRefComErrorCode`/`dwOperErrorCode` in `Compact_Modbus SL_M221_Book.vdz`).
    pub fn add_indirect_variable(
        &mut self,
        name: &str,
        data_type: &str,
        template: &str,
        param_var: &str,
        description: Option<&str>,
    ) -> Result<(), String> {
        let name = name.trim();
        let template = template.trim();
        if !template.contains("%s") {
            return Err("indirect template must contain '%s' (e.g., Folder.%s.Variable)".into());
        }
        let (_, param_full, param_raw) = self.tag_link(param_var)?;
        let (ty_name, code) = CREATABLE_TYPES
            .iter()
            .find(|(t, _)| t.eq_ignore_ascii_case(data_type.trim()))
            .copied()
            .ok_or_else(|| format!("unsupported type '{data_type}' (available: {})", CREATABLE_TYPES.map(|t| t.0).join(", ")))?;
        if self.find_var(name).is_some() || self.find_folder(name).is_some() {
            return Err(format!("'{name}' already exists"));
        }
        let (folder_path, short) = match name.rsplit_once('.') {
            Some((p, sh)) => (Some(p), sh),
            None => (None, name),
        };
        let folder = match folder_path {
            Some(p) => {
                self.add_folder(p)?;
                self.find_folder(p).map(|f| f.id).unwrap_or(0)
            }
            None => 0,
        };
        let node = self.container_of(folder)?;
        if self.taken(node, short) {
            return Err(format!("'{name}' already exists"));
        }
        let mut props = self.template(code, false);
        let name_id = self.new_name_id();
        props.push(Prop::u32_value(prop::NAME, 0x10, name_id));
        if code != 0 {
            props.push(Prop::u32_value(prop::TYPE, 1, code));
        }
        if folder != 0 {
            props.push(Prop::u32_value(prop::PARENT, 0x15, folder));
        }
        if let Some(d) = description {
            set_text(&mut props, prop::DESCRIPTION, d);
        }
        if !matches!(ty_name, "BOOL" | "STRING") && get(&props, prop::INITIAL).is_none() {
            props.push(initial(ty_name, "0")?);
        }
        set(&mut props, Prop::byte_value(prop::INDIRECT, 1));
        set(&mut props, indirect_template_prop(template));

        let dyn_bytes = build_indirect_dyn(&param_raw, &param_full);
        let id = u32_at(&self.b, self.next_id_at).unwrap_or_default();
        let enc_props = encode_props(&props);
        let props_len = enc_props.len();
        let mut rec = id.to_le_bytes().to_vec();
        rec.extend(class_header(CLS_VAR));
        rec.extend(enc_props);
        rec.extend(dyn_bytes);
        rec.extend(0u32.to_le_bytes()); // n_children = 0
        rec.extend(MARK);

        let at = self.list_end;
        let rec_len = rec.len();
        splice(&mut self.b, at, at, &rec);
        let next_at = self.next_id_at + rec_len;
        put_u32(&mut self.b, next_at, id + 1);
        let count_at = self.count_at;
        let n = u32_at(&self.b, count_at).unwrap_or_default() + 1;
        put_u32(&mut self.b, count_at, n);
        self.shift_b(at, rec_len as isize);
        let full_name = match folder_path {
            Some(p) => {
                let fp = self.find_folder(p).map(|f| f.path.as_str()).unwrap_or(p);
                format!("{fp}.{short}")
            }
            None => short.to_owned(),
        };
        let v_idx = self.vars.len();
        self.var_by_name.insert(full_name.to_ascii_lowercase(), v_idx);
        self.vars.push(Var {
            id,
            at,
            end: at + rec_len,
            props,
            props_end: at + 12 + props_len,
            name: full_name,
            system: false,
        });
        self.ns_add_entry(node, name_id, short)?;
        self.reindex()
    }

    /// Updates the template (`prop::INDIRECT_ADDRESS` `0x60`, type `0x17`) of an existing indirect variable,
    /// preserving its dynamic `ndyn` block.
    pub fn set_indirect_template(&mut self, name: &str, template: &str) -> Result<(), String> {
        let template = template.trim();
        if !template.contains("%s") {
            return Err("indirect template must contain '%s'".into());
        }
        let v = self.find_var(name.trim()).cloned().ok_or_else(|| format!("variable '{}' not found", name.trim()))?;
        if get(&v.props, prop::INDIRECT).is_none() {
            return Err(format!("'{}' is not an indirect variable", v.name));
        }
        let mut props = v.props.clone();
        set(&mut props, indirect_template_prop(template));
        self.replace_var_props(v.id, props)?;
        self.reindex()
    }

    /// Safely rewrites the templates (`0x60`) of indirect variables whose fixed portion points to `old_path`
    /// (when renaming or moving a folder or variable). Returns `(indirect_var, old_template, new_template)`.
    pub fn rewrite_indirect_templates(&mut self, old_path: &str, new_path: &str, is_folder: bool) -> Result<Vec<(String, String, String)>, String> {
        let old_path = old_path.trim().trim_matches('.');
        let new_path = new_path.trim().trim_matches('.');
        let old_lower = old_path.to_ascii_lowercase();
        let mut edits: Vec<(u32, String, String, String)> = Vec::new();
        for v in &self.vars {
            let Some(tmpl) = get(&v.props, prop::INDIRECT_ADDRESS).and_then(Prop::text) else { continue };
            let updated = if is_folder {
                let prefix = format!("{old_lower}.");
                if tmpl.to_ascii_lowercase().starts_with(&prefix) {
                    let rest = &tmpl[old_path.len()..]; // starts with '.'
                    Some(if new_path.is_empty() { rest.trim_start_matches('.').to_owned() } else { format!("{new_path}{rest}") })
                } else {
                    None
                }
            } else {
                // For a leaf variable: `Folder.%s.Old` -> `Folder.%s.New` if the leaf after the last '.' matches.
                let old_leaf = old_path.rsplit('.').next().unwrap_or(old_path);
                let new_leaf = new_path.rsplit('.').next().unwrap_or(new_path);
                let old_dir = old_path.rsplit_once('.').map(|(d, _)| d);
                let new_dir = new_path.rsplit_once('.').map(|(d, _)| d);
                if old_dir == new_dir {
                    let suffix = format!(".{}", old_leaf.to_ascii_lowercase());
                    if tmpl.to_ascii_lowercase().ends_with(&suffix) {
                        let head = &tmpl[..tmpl.len() - old_leaf.len()];
                        Some(format!("{head}{new_leaf}"))
                    } else {
                        None
                    }
                } else {
                    None
                }
            };
            if let Some(new_tmpl) = updated {
                if new_tmpl != tmpl {
                    edits.push((v.id, v.name.clone(), tmpl, new_tmpl));
                }
            }
        }
        if edits.is_empty() {
            return Ok(Vec::new());
        }
        let mut out = Vec::with_capacity(edits.len());
        self.batch(|db| {
            for (vid, vname, old_t, new_t) in edits {
                let mut props = db.vars.iter().find(|v| v.id == vid).ok_or("indirect variable disappeared")?.props.clone();
                set(&mut props, indirect_template_prop(&new_t));
                db.replace_var_props(vid, props)?;
                out.push((vname, old_t, new_t));
            }
            Ok(())
        })?;
        Ok(out)
    }
}

/// Property `0x60` (`INDIRECT_ADDRESS`, type `0x17`): `u32 chars | UTF-16`.
fn indirect_template_prop(template: &str) -> Prop {
    let mut raw = (template.encode_utf16().count() as u32).to_le_bytes().to_vec();
    raw.extend(utf16_bytes(template));
    Prop { id: prop::INDIRECT_ADDRESS, ty: 0x17, raw }
}

/// `ndyn = 3` block for an indirect variable (byte-for-byte identical to `wRefComErrorCode`/`dwOperErrorCode` in 6.3).
pub(super) fn build_indirect_dyn(param_raw: &str, param_full: &str) -> Vec<u8> {
    use crate::widgets::bin::Writer;
    use crate::widgets::expr::Expr;

    let tagdb_name = format!("TagDB.{param_full}");
    let param_expr = Expr {
        raw: param_raw.to_owned(),
        compiled: tagdb_name.clone(),
        compiled2: tagdb_name.clone(),
        kind: 0,
        l24: 0x0410,
        l28: 0x2002,
        l2c: 2,
        lists: [
            format!("{param_full}\n"),
            format!("{tagdb_name}\n"),
            String::new(),
            format!("{tagdb_name}\n"),
            String::new(),
            String::new(),
            String::new(),
        ],
        l30: 0x10,
        flags: 0x24,
        placeholders: Vec::new(),
    };
    let empty_expr = Expr {
        raw: String::new(),
        compiled: String::new(),
        compiled2: String::new(),
        kind: 0xFFFF,
        l24: 0x0416,
        l28: 0x2002,
        l2c: 0x20,
        lists: Default::default(),
        l30: 0x20,
        flags: 0x54,
        placeholders: Vec::new(),
    };

    let mut w = Writer::new();
    w.u32(3); // ndyn = 3
    w.u32(0x1C5);
    param_expr.write(&mut w);
    w.u32(0x57);
    empty_expr.write(&mut w);
    w.u32(0x57);
    empty_expr.write(&mut w);
    w.u32(0); // end of ndyn block before n_children(0) + MARK (verified in wRefComErrorCode and dwOperErrorCode)
    w.o
}
