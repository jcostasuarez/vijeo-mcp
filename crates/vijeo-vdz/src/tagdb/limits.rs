//! Scalar limits use the same numeric variant as the variable. A VXML
//! export formats either variant as text and cannot detect a mismatch.
use super::edit::int_bounds_f64;
use super::props::{get, set};
use super::{is_numeric_type, is_signed_int_type, prop, prop_numeric_f64, Prop, TagDb, Var};

const SCALE: [u32; 4] = [prop::RAW_MIN, prop::RAW_MAX, prop::SCALED_MIN, prop::SCALED_MAX];
const RANGE: [u32; 2] = [prop::MIN, prop::MAX];

fn limit(ty: &str, id: u32, n: f64) -> Result<Prop, String> {
    if !n.is_finite() {
        return Err(format!("non-finite limit for {ty}"));
    }
    if ty == "REAL" {
        return Ok(Prop::double_value(id, n));
    }
    let (lo, hi) = int_bounds_f64(ty).ok_or_else(|| format!("invalid numeric type {ty}"))?;
    if n.fract() != 0.0 || n < lo || n > hi {
        return Err(format!("limit {n} must be a whole {ty} value in {lo}..={hi}"));
    }
    // Designer uses variant 3 for both signed and unsigned integers.
    Ok(Prop::u32_value(id, 3, n as i64 as u32))
}

pub(super) fn set_range(props: &mut Vec<Prop>, ty: &str, min: f64, max: f64) -> Result<(), String> {
    if min > max {
        return Err("input_range: min must not exceed max".into());
    }
    let a = limit(ty, prop::MIN, min)?;
    let b = limit(ty, prop::MAX, max)?;
    set(props, Prop::byte_value(prop::INPUT_RANGE, 1));
    set(props, a);
    set(props, b);
    Ok(())
}

pub(super) fn set_scaling(props: &mut Vec<Prop>, ty: &str, values: [f64; 4]) -> Result<(), String> {
    if values[0] >= values[1] {
        return Err("data_scaling: raw_max must be greater than raw_min".into());
    }
    let fields = SCALE.into_iter().zip(values).map(|(id, n)| limit(ty, id, n)).collect::<Result<Vec<_>, _>>()?;
    set(props, Prop::byte_value(prop::DATA_SCALING, 1));
    for field in fields {
        set(props, field);
    }
    Ok(())
}

impl TagDb {
    pub(crate) fn input_limits(&self, var: &Var, ty: &str) -> Option<(f64, f64)> {
        let props = &var.props;
        if get(props, prop::INPUT_RANGE)?.int()? == 0 || !is_numeric_type(ty) || ty == "UDINT" {
            return None;
        }
        // Missing limits can be editor defaults. Do not invent zero bounds.
        let read = |id| prop_numeric_f64(props, id, is_signed_int_type(ty));
        Some((read(prop::MIN)?, read(prop::MAX)?))
    }

    // Same implicit endpoints as the Designer CSV projection. Call after storage validation.
    pub(crate) fn scaling_limits(&self, var: &Var) -> Option<[f64; 4]> {
        if get(&var.props, prop::DATA_SCALING)?.int()? == 0 {
            return None;
        }
        let ty = self.data_type_name(get(&var.props, prop::TYPE)?.int());
        let signed = is_signed_int_type(&ty);
        Some(SCALE.map(|id| {
            prop_numeric_f64(&var.props, id, signed).unwrap_or(if matches!(id, prop::RAW_MAX | prop::SCALED_MAX) { 100.0 } else { 0.0 })
        }))
    }

    pub(crate) fn initial_number(&self, var: &Var, ty: &str) -> Option<f64> {
        if get(&var.props, prop::SCAN_GROUP).is_some() || !is_numeric_type(ty) {
            return None;
        }
        prop_numeric_f64(&var.props, prop::INITIAL, is_signed_int_type(ty))
    }

    /// Convert only explicitly stored, lossless numeric endpoints. Omitted defaults stay omitted.
    pub(crate) fn repair_limits(&mut self, index: usize, confirmed: Option<[f64; 4]>, automatic: bool) -> Result<Option<String>, String> {
        let var = &self.vars[index];
        if confirmed.is_none() && (!automatic || self.check_numeric_storage(var).is_ok()) {
            return Ok(None);
        }
        let ty = self.data_type_name(get(&var.props, prop::TYPE).and_then(Prop::int));
        let mut candidate = var.clone();
        if var.system || !is_numeric_type(&ty) {
            return Err("Not an editable numeric variable".into());
        }
        let mut detail = Vec::new();
        for (flag, keys) in [(prop::INPUT_RANGE, RANGE.as_slice()), (prop::DATA_SCALING, SCALE.as_slice())] {
            for id in std::iter::once(&flag).chain(keys) {
                if var.props.iter().filter(|p| p.id == *id).count() > 1 {
                    return Err(format!("Duplicate numeric property {id}"));
                }
            }
            let active = get(&var.props, flag).and_then(Prop::int).is_some_and(|n| n != 0);
            if flag == prop::DATA_SCALING {
                if let Some(values) = confirmed {
                    if !active || get(&var.props, prop::SCAN_GROUP).is_none() {
                        return Err("Confirmed scaling requires an existing active external scale".into());
                    }
                    if self.scaling_limits(var) == Some(values) && self.check_numeric_storage(var).is_ok() {
                        continue;
                    }
                    set_scaling(&mut candidate.props, &ty, values)?;
                    detail.push(format!("confirmed scale {:?} -> {values:?}", self.scaling_limits(var)));
                    continue;
                }
            }
            if !automatic || !active {
                continue;
            }
            for p in &mut candidate.props {
                if !keys.contains(&p.id) || p.ty == if ty == "REAL" { 5 } else { 3 } {
                    continue;
                }
                let n = match (ty.as_str(), p.ty) {
                    ("REAL", 3) => p.int().filter(|n| *n <= i32::MAX as u32).map(f64::from),
                    (_, 5) => p.double(),
                    _ => None,
                }
                .ok_or_else(|| format!("Ambiguous numeric storage for field {}", p.id))?;
                let normalized = limit(&ty, p.id, n)?;
                detail.push(format!("{} {n} (variant {} -> {})", p.id, p.ty, normalized.ty));
                *p = normalized;
            }
        }
        self.check_numeric_storage(&candidate)?;
        if candidate.props == var.props {
            return Ok(None);
        }
        let id = var.id;
        self.replace_var_props(id, candidate.props)?;
        Ok(Some(format!("{ty}: {}", detail.join(", "))))
    }

    pub(crate) fn check_numeric_storage(&self, var: &Var) -> Result<(), String> {
        let props = &var.props;
        let enabled = |id| get(props, id).and_then(Prop::int).is_some_and(|n| n != 0);
        if !enabled(prop::INPUT_RANGE) && !enabled(prop::DATA_SCALING) {
            return Ok(());
        }
        let ty = self.data_type_name(get(props, prop::TYPE).and_then(Prop::int));
        if !is_numeric_type(&ty) {
            return Err(format!("{ty} cannot have an input range or data scaling"));
        }
        let expected = if ty == "REAL" { 5 } else { 3 };
        let read = |id, default| prop_numeric_f64(props, id, is_signed_int_type(&ty)).unwrap_or(default);
        for (flag, fields, label) in
            [(prop::INPUT_RANGE, RANGE.as_slice(), "input_range"), (prop::DATA_SCALING, SCALE.as_slice(), "data_scaling")]
        {
            if !enabled(flag) {
                continue;
            }
            if fields.iter().any(|&id| get(props, id).is_some_and(|p| p.ty != expected)) {
                return Err(format!(
                    "Wrong {label} storage for {ty}. Reapply {label} with the intended limits and verify the CSV in Designer."
                ));
            }
            for &id in fields {
                if get(props, id).is_some() {
                    limit(&ty, id, read(id, f64::NAN))?;
                }
            }
        }
        if self.input_limits(var, &ty).is_some_and(|(min, max)| min > max) {
            return Err("input_range: min must not exceed max".into());
        }
        // Designer may omit default limits entirely.
        if enabled(prop::DATA_SCALING) {
            if get(props, prop::SCAN_GROUP).is_none() {
                return Err("data_scaling requires an external variable".into());
            }
            if read(prop::RAW_MIN, 0.0) >= read(prop::RAW_MAX, 100.0) {
                return Err("data_scaling: raw_max must be greater than raw_min".into());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_numeric_variants_and_bounds() {
        for ty in ["INT", "UINT", "DINT", "UDINT", "Integer", "REAL"] {
            let mut props = Vec::new();
            set_range(&mut props, ty, 1.0, 999.0).unwrap();
            set_scaling(&mut props, ty, [10.0, 4095.0, 5.0, 1000.0]).unwrap();
            for id in RANGE.into_iter().chain(SCALE) {
                assert_eq!(get(&props, id).unwrap().ty, if ty == "REAL" { 5 } else { 3 });
            }
        }
        let mut props = Vec::new();
        set_scaling(&mut props, "INT", [-32768.0, 32767.0, -100.0, 100.0]).unwrap();
        assert_eq!(prop_numeric_f64(&props, prop::RAW_MIN, true), Some(-32768.0));
        set_scaling(&mut props, "UDINT", [0.0, 4294967295.0, 0.0, 10.0]).unwrap();
        assert_eq!(prop_numeric_f64(&props, prop::RAW_MAX, false), Some(4294967295.0));
        let before = props.clone();
        for vals in [[0.0; 4], [2.0, 1.0, 0.0, 1.0], [1.0, 2.5, 3.0, 4.0], [0.0, 40000.0, 2.0, 4.0], [0.0, 5.0, f64::NAN, 4.0]] {
            assert!(set_scaling(&mut props, "INT", vals).is_err());
            assert_eq!(props, before);
        }
    }
}

#[cfg(test)]
mod repair_tests {
    use super::*;
    use crate::{swx, validator};
    use std::path::Path;

    fn legacy(max: f64) -> (swx::Cfb, TagDb, usize) {
        let mut c = swx::open_vdz(&Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/seed_project.vdz")).unwrap();
        let mut db = validator::validated_services(&mut c).unwrap();
        db.add_scan_group(123456, "TR51").unwrap();
        db.import_csv("Type,Name,Data Type,Data Source,Scan Group,Device Address,DataScaling,RawMin,RawMax,ScaledMin,ScaledMax\nVariable,Temp27,INT,External,TR51,40001,Enable,0,4095,-50,250",None,&Default::default()).unwrap();
        let i = db.vars.iter().position(|v| v.name == "Temp27").unwrap();
        let mut fields = db.vars[i].props.clone();
        set(&mut fields, Prop::double_value(prop::RAW_MAX, max));
        set(&mut fields, Prop::double_value(prop::SCALED_MIN, -50.0));
        db.replace_var_props(db.vars[i].id, fields).unwrap();
        (c, db, i)
    }

    #[test]
    fn repair_preserves_signed_limits_and_csv() {
        let (mut c, db, _) = legacy(4095.);
        swx::write_stream(&mut c, "/Services/TagDatabase", &db.b).unwrap();
        swx::write_stream(&mut c, "/Services/NameServer", &db.ns).unwrap();
        let req = serde_json::from_str(r#"{"path":"test.vdz"}"#).unwrap();
        let result = crate::repair::plan(&mut c, None, &req).unwrap();
        assert!(result.dry_run && result.verified);
        assert!(result.changes.iter().any(|i| i.kind == "numeric_limits" && i.location == "Temp27"), "{result:?}");
        let db = validator::validated_services(&mut c).unwrap();
        let v = db.find_var("Temp27").unwrap();
        db.check_numeric_storage(v).unwrap();
        assert_eq!(db.scaling_limits(v), Some([0., 4095., -50., 250.]));
        assert!(db.export_csv("Target1", "English", &Default::default()).unwrap().csv_text.contains("Temp27"));
        assert!(crate::repair::plan(&mut c, None, &req).unwrap().changes.is_empty());
    }

    #[test]
    fn repair_never_guesses_lost_or_unrepresentable_limits() {
        for max in [0., -1., 1.5, 65536., f64::NAN] {
            let (_, mut db, i) = legacy(max);
            let before = db.b.clone();
            assert!(db.repair_limits(i, None, true).is_err());
            assert_eq!(db.b, before);
            assert!(db.repair_limits(i, Some([0., 0., -50., 250.]), false).is_err());
            assert_eq!(db.b, before);
            assert!(db.repair_limits(i, Some([0., 4095., -50., 250.]), false).unwrap().is_some());
            assert_eq!(db.scaling_limits(&db.vars[i]), Some([0., 4095., -50., 250.]));
        }
    }

    #[test]
    fn repair_real_range_verifies_variant_and_rejects_ambiguous_sign() {
        let (_, mut db, _) = legacy(15.);
        db.add_variable("Pressure", "REAL", &Default::default()).unwrap();
        let i = db.vars.iter().position(|v| v.name == "Pressure").unwrap();
        let id = db.vars[i].id;
        let mut fields = db.vars[i].props.clone();
        set_range(&mut fields, "REAL", -2.5, 200.).unwrap();
        set(&mut fields, Prop::u32_value(prop::MAX, 3, 200));
        db.replace_var_props(id, fields).unwrap();
        assert!(db.repair_limits(i, None, true).unwrap().is_some());
        assert_eq!(db.input_limits(&db.vars[i], "REAL"), Some((-2.5, 200.)));
        assert_eq!(get(&db.vars[i].props, prop::MAX).unwrap().ty, 5);
        let mut fields = db.vars[i].props.clone();
        set(&mut fields, Prop::u32_value(prop::MAX, 3, u32::MAX));
        db.replace_var_props(id, fields).unwrap();
        let before = db.b.clone();
        assert!(db.repair_limits(i, None, true).is_err());
        assert_eq!(db.b, before);
    }

    #[test]
    fn repair_scan_labels_requires_exact_name_and_namespace() {
        let (_, mut db, i) = legacy(10.);
        db.add_scan_group(34567, "TR51.Aux").unwrap();
        let id = db.vars[i].id;
        let before = db.b.clone();
        assert_eq!(db.rename_scan_entries(&[("TR51".into(), "TR52".into(), vec![42])], true).unwrap(), 0);
        assert_eq!(db.b, before);
        assert_eq!(db.rename_scan_entries(&[("TR51".into(), "TR52".into(), vec![123456])], true).unwrap(), 1);
        assert_eq!(db.find_var("Temp27").unwrap().id, id);
        assert!(db.groups["scan"].values().any(|s| s == "TR51.Aux"));
        assert!(db.groups["scan"].values().any(|s| s == "TR52"));
    }
}
