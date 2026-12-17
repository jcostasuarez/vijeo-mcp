//! Deterministic edits to a private, disposable CFB. The backend publishes only verified copies.
mod panels;
use crate::{
    catalog::Catalog,
    swx::{self, Cfb},
    tagdb::TagDb,
    validator, vdz, vdz_validate,
};
use std::collections::{BTreeMap, BTreeSet};
use vdz_validate::{DiagnosticSeverity, ValidateOptions, ValidationReport};
use vijeo_core::{RepairItem, TargetConfig, VdzRepairReport, VdzRepairRequest, VijeoError, VijeoResult};
use VijeoError::Refused;

struct Findings<'a> {
    target: &'a str,
    report: &'a mut VdzRepairReport,
}
impl Findings<'_> {
    fn item(&self, kind: &str, location: &str, detail: String) -> RepairItem {
        RepairItem { target: self.target.into(), kind: kind.into(), location: location.into(), detail }
    }
    fn change(&mut self, kind: &str, location: &str, detail: String) {
        self.report.changes.push(self.item(kind, location, detail))
    }
    fn review(&mut self, kind: &str, location: &str, detail: String) {
        self.report.review.push(self.item(kind, location, detail))
    }
}

fn numeric(db: &mut TagDb, req: &VdzRepairRequest, out: &mut Findings) -> VijeoResult<()> {
    let mut names = BTreeSet::new();
    let mut ids = BTreeSet::new();
    for var in &db.vars {
        if !ids.insert(var.id) || !names.insert(var.name.to_ascii_lowercase()) {
            return Err(Refused(format!("Ambiguous variable identity in {}: {}", out.target, var.name)));
        }
    }
    for name in req.scaling.keys() {
        if !db.vars.iter().any(|v| v.name == *name) {
            return Err(VijeoError::invalid("scaling", format!("Unknown exact variable name {name}")));
        }
    }
    for i in (0..db.vars.len()).rev() {
        let name = db.vars[i].name.clone();
        let confirmed = req.scaling.get(&name).copied();
        match db.repair_limits(i, confirmed, req.automatic) {
            Ok(Some(message)) => out.change("numeric_limits", &name, message),
            Err(e) if confirmed.is_some() => return Err(VijeoError::invalid("scaling", format!("{name}: {e}"))),
            Err(e) => out.review("numeric_limits", &name, e),
            _ => {}
        }
    }
    Ok(())
}

fn equipment(c: &mut Cfb, t: &TargetConfig, db: &mut TagDb, streams: &BTreeMap<String, Vec<u8>>, out: &mut Findings) -> VijeoResult<()> {
    let pairs = swx::single_scan_equipment(streams);
    for (internal, equip) in &pairs {
        let matches = |s: &str| db.groups.get("scan").into_iter().flat_map(|g| g.values()).filter(|x| x.eq_ignore_ascii_case(s)).count();
        if internal.eq_ignore_ascii_case(equip) || matches(internal) == 0 {
            continue;
        }
        let id = swx::scan_group_ns_id(c, &t.storage, internal).filter(|n| *n != 0);
        if matches(internal) != 1
            || matches(equip) != 0
            || pairs.iter().filter(|(a, b)| a.eq_ignore_ascii_case(internal) || b.eq_ignore_ascii_case(equip)).count() != 1
            || id.is_none()
        {
            out.review("equipment_label", internal, format!("Cannot establish a unique link to {equip}"));
            continue;
        }
        let id = id.unwrap();
        match db.rename_scan_entries(&[(internal.clone(), equip.clone(), vec![id])], true).map_err(Refused)? {
            1 => out.change("equipment_label", internal, format!("{internal} -> {equip} (NameServer ID {id})")),
            0 => out.review("equipment_label", internal, "NameServer ID mismatch".into()),
            _ => return Err(Refused("Ambiguous scan group".into())),
        }
    }
    Ok(())
}

fn ethernet(c: &mut Cfb, t: &TargetConfig, cat: Option<&Catalog>, req: &VdzRepairRequest, out: &mut Findings) -> VijeoResult<()> {
    let dual = t.model.as_deref().and_then(|m| cat?.dual_ethernet(m)) == Some(true);
    let path = format!("/Targets/{}/PrimaryTarget/Document", t.storage);
    let doc = dual.then(|| swx::stream(c, &path)).flatten();
    let layout = doc.as_deref().and_then(swx::parse_target_doc_layout);
    if let Some(previous) = doc.as_deref().and_then(swx::preceding_eth2_address) {
        if previous != "0.0.0.0" && t.download.ip_address.as_deref() != Some(previous.as_str()) {
            out.review("legacy_eth2_slot",&path,format!("The former write slot holds {previous}, different from the download address. Verify this against a known-good project. This slot is preserved."));
        }
    }
    let Some(fix) = &req.eth2 else {
        if dual {
            let info = swx::read_eth2(c, &t.storage)
                .map(|e| {
                    format!(
                        "IP {}, mask {}, gateway {}. Confirm against the commissioning record before changing ETH2.",
                        e.ip_address, e.subnet_mask, e.default_gateway
                    )
                })
                .unwrap_or_else(|| "Unrecognized ETH2 layout".into());
            out.review("eth2", "PrimaryTarget/Document", info);
        }
        return Ok(());
    };
    let Some(dhcp) = layout.and_then(|l| l.eth2_dhcp_enabled_at) else {
        return Err(Refused("ETH2 requires a known dual-Ethernet model and a recognized target document".into()));
    };
    if doc.as_deref().and_then(|b| b.get(dhcp..dhcp + 4)) != Some(&[0, 0, 0, 0][..]) {
        return Err(Refused("Cannot restore static ETH2 while DHCP2 is enabled or unknown".into()));
    }
    let (Some(ip), Some(mask), Some(gw)) = (&fix.ip_address, &fix.subnet_mask, &fix.default_gateway) else {
        return Err(VijeoError::invalid("eth2", "Provide ip_address, subnet_mask and default_gateway"));
    };
    let before = swx::read_eth2(c, &t.storage).ok_or_else(|| Refused("ETH2 unreadable".into()))?;
    let changes = swx::ExtendedTargetChanges {
        eth2: Some(swx::Eth2Changes { ip_address: Some(ip.clone()), subnet_mask: Some(mask.clone()), default_gateway: Some(gw.clone()) }),
        ..Default::default()
    };
    swx::edit_target_extended(c, t, &changes, true)?;
    let after = swx::read_eth2(c, &t.storage).ok_or_else(|| Refused("ETH2 failed verification".into()))?;
    if (&after.ip_address, &after.subnet_mask, &after.default_gateway) != (ip, mask, gw) {
        return Err(Refused("ETH2 readback mismatch".into()));
    }
    if before != after {
        out.change("eth2", &path, format!("{before:?} -> {after:?}"))
    }
    Ok(())
}

fn check_regressions(before: &ValidationReport, after: &ValidationReport) -> VijeoResult<()> {
    if before.targets_checked != after.targets_checked {
        return Err(Refused("Target inventory changed".into()));
    }
    let mut errors = BTreeMap::new();
    let key = |d: &vdz_validate::ValidationDiagnostic| (d.target.clone(), d.location.clone(), d.code, d.rule.clone(), d.message.clone());
    for d in before.diagnostics.iter().filter(|d| d.severity == DiagnosticSeverity::Error) {
        *errors.entry(key(d)).or_insert(0usize) += 1;
    }
    for d in after.diagnostics.iter().filter(|d| d.severity == DiagnosticSeverity::Error) {
        let remaining = errors.entry(key(d)).or_default();
        if *remaining == 0 {
            return Err(Refused(format!("Repair introduced an error at {} / {}: {}", d.target, d.location, d.message)));
        }
        *remaining -= 1;
    }
    Ok(())
}

pub fn plan(c: &mut Cfb, cat: Option<&Catalog>, req: &VdzRepairRequest) -> VijeoResult<VdzRepairReport> {
    if req.target.is_none() && (!req.scaling.is_empty() || !req.panels.is_empty() || req.eth2.is_some()) {
        return Err(VijeoError::invalid("target", "Explicit corrections require a named target"));
    }
    let mut db = validator::validated_services(c)?;
    let names = swx::target_names(c).ok_or_else(|| Refused("Missing target names".into()))?;
    let targets = swx::read_targets(c, Some(&names));
    if names.is_empty()
        || db.targets != names.len()
        || names.len() != targets.len()
        || names.iter().map(|n| n.to_ascii_lowercase()).collect::<BTreeSet<_>>().len() != names.len()
    {
        return Err(Refused("Ambiguous target inventory".into()));
    }
    let opts = ValidateOptions { target: None, include_scripts: true, include_unused: false };
    let before = vdz_validate::validate_cfb(c, cat, &opts)?;
    let mut report =
        VdzRepairReport { dry_run: req.dry_run, before_errors: before.errors, before_warnings: before.warnings, ..Default::default() };
    let mut tag_changes = false;
    for (k, t) in targets.iter().enumerate() {
        if req.target.as_ref().is_some_and(|n| !n.eq_ignore_ascii_case(&t.name)) {
            continue;
        }
        db.select(k)?;
        report.targets.push(t.name.clone());
        let mut out = Findings { target: &t.name, report: &mut report };
        let prefix = format!("/Targets/{}/", t.storage);
        let streams = vdz::target_streams_matching(c, k, |p| {
            p.starts_with(&prefix)
                && (p.ends_with("/DeviceList")
                    || p.ends_with("/ProtocolList")
                    || ((p.contains("/WindowList/") || p.contains("/PopupWindowList/"))
                        && matches!(
                            p.rsplit('/').next(),
                            Some(
                                "WindowList"
                                    | "FolderList"
                                    | "WindowEditorProperties"
                                    | "WindowObject"
                                    | "PopupWindows"
                                    | "PageListProperties"
                                    | "GraphicalObject"
                                    | "ActionsManagerStream"
                            )
                        )))
        })
        .into_iter()
        .collect();
        let start = out.report.changes.len();
        numeric(&mut db, req, &mut out)?;
        if req.automatic {
            equipment(c, t, &mut db, &streams, &mut out)?;
        }
        tag_changes |= start != out.report.changes.len();
        panels::repair(c, k, &streams, req, &mut out)?;
        ethernet(c, t, cat, req, &mut out)?;
    }
    if report.targets.is_empty() {
        return Err(VijeoError::TargetNotFound(req.target.clone().unwrap_or_default()));
    }
    if tag_changes {
        swx::write_stream(c, "/Services/TagDatabase", &db.b)?;
        validator::validated_services(c)?;
    }
    let after = if report.changes.is_empty() { before.clone() } else { vdz_validate::validate_cfb(c, cat, &opts)? };
    check_regressions(&before, &after)?;
    report.after_errors = after.errors;
    report.after_warnings = after.warnings;
    if after.errors > 0 {
        report.notes.push(format!("{} existing errors remain. Review vdz_validate before deployment.", after.errors))
    }
    report.verified = true;
    Ok(report)
}

#[cfg(test)]
mod tests;
