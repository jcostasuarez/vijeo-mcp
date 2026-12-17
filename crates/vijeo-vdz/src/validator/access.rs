//! Offline authorization checks. Compare declared access, never credentials or live sessions.
use crate::{
    screens::{self, ScreenFile},
    subsystems::{access_policy, AccessPolicy},
};
use std::collections::{BTreeMap as Map, BTreeSet as Set};

fn manager(streams: &Map<String, Vec<u8>>) -> Option<&[u8]> {
    streams.iter().find(|(p, _)| p.ends_with("/SecurityManagerStream")).map(|(_, b)| b.as_slice())
}
pub(super) fn accounts(streams: &Map<String, Vec<u8>>, doc: Option<&[u8]>, mut emit: impl FnMut(u32, String)) {
    let Some(raw) = manager(streams) else { return };
    let Some(policy) = access_policy(raw, doc) else {
        emit(99006, "Security manager could not be decoded. Access checks are incomplete.".into());
        return;
    };
    let groups: Set<_> = policy.groups.iter().map(|g| g.name.to_ascii_lowercase()).collect();
    if groups.len() != policy.groups.len() || groups.contains("") || policy.duplicate_users {
        emit(99125, "Duplicate or empty security identifiers. Check user names, user IDs and group names.".into());
    }
    let mut assigned = Set::new();
    let mut valid = 0;
    let mut invalid = 0;
    let mut repeated = false;
    for (uid, group) in &policy.links {
        if !assigned.insert(*uid) {
            repeated = true
        }
        if !group.is_empty() && !groups.contains(&group.to_ascii_lowercase()) || policy.users.as_ref().is_some_and(|ids| !ids.contains(uid))
        {
            invalid += 1
        } else if !group.is_empty() {
            valid += 1
        }
    }
    if repeated {
        emit(99125, "Repeated user IDs in target group assignments. Verify the intended membership.".into())
    }
    if invalid > 0 {
        emit(99126, format!("{invalid} assignment(s) reference a missing user or group. Reconcile the target with the user database."))
    }
    if !policy.config.target_security_enabled {
        return;
    }
    if policy.users.is_none() {
        emit(99006, "Project user directory unavailable. User membership checks are incomplete.".into())
    } else if valid == 0 {
        emit(
            99127,
            "Target security is enabled but no local user has a valid group assignment. Verify runtime or shared user provisioning.".into(),
        )
    }
    if !policy.config.inactivity_timeout_enabled || policy.config.inactivity_timeout_minutes == 0 {
        emit(99128, "Target security has no positive inactivity timeout enabled. Review unattended session logout.".into());
    }
}

// A public operation differs from an authenticated one even if every configured group qualifies.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Access {
    Public,
    Groups(Vec<u16>),
}
#[derive(Default)]
pub(super) struct Audit {
    policy: Option<AccessPolicy>,
    panel: Option<String>,
    panels: Map<String, String>,
    sites: Map<String, Map<Access, String>>,
    issues: Set<(u32, String)>,
    open: Set<String>,
    disabled: Set<String>,
}
impl Audit {
    pub(super) fn new(streams: &Map<String, Vec<u8>>, panels: &[ScreenFile]) -> Self {
        let Some(policy) = manager(streams).and_then(|raw| access_policy(raw, None)) else { return Self::default() };
        let mut a = Self { panel: Some(String::new()), ..Self::default() };
        let mut bases = Map::new();
        for p in panels {
            let group = streams
                .get(&format!("{}/WindowObject", p.dir))
                .and_then(|b| screens::WindowObjectProps::parse(b))
                .map(|x| x.security_group);
            if p.group == screens::BASE {
                bases.insert(p.id, group.clone());
            }
            let Some(g) = group else { continue };
            let label = format!("P{} {}", p.id, p.name);
            if !g.is_empty() && !policy.config.target_security_enabled {
                a.disabled.insert(label.clone());
            }
            if policy.config.target_security_enabled
                && g.is_empty()
                && p.group != screens::MASTER
                && p.name.split(|c: char| !c.is_alphanumeric()).any(|s| {
                    matches!(
                        s.to_ascii_lowercase().as_str(),
                        "maintenance" | "mantenimiento" | "service" | "servicio" | "admin" | "administracion" | "administración"
                    )
                })
            {
                a.issues.insert((99134,format!("{label}: panel name suggests maintenance or administration without a panel group. Review entry controls and individual objects.")));
            }
            // A shared master can be hosted by panels with different permissions.
            if p.group != screens::MASTER {
                a.panels.insert(p.dir.clone(), g);
            }
        }
        let cfg = &policy.config;
        if cfg.target_security_enabled {
            for (kind, id) in [
                ("secured logout", cfg.secured_panel_id),
                ("unsecured logout", cfg.unsecured_panel_id),
                ("secured object", cfg.secured_object_panel_id),
            ] {
                let Some(id) = id else { continue };
                let reason = match bases.get(&id) {
                    None => "is not an existing base panel",
                    Some(Some(g)) if !g.is_empty() => "requires a security group",
                    _ => continue,
                };
                a.issues.insert((99129, format!("The {kind} destination P{id} {reason}. Verify access before login.")));
            }
        }
        a.policy = Some(policy);
        a
    }
    pub(super) fn panel(&mut self, p: &ScreenFile) {
        self.panel = self.panels.get(&p.dir).cloned();
    }
    pub(super) fn user_manager(&mut self, item: &str, panel: &str) {
        // Both standard and small parts use USERMANAGER followed by a revision ID.
        if !item.to_ascii_uppercase().starts_with("USERMANAGER") {
            return;
        }
        if !matches!(self.rights(""), Some(Access::Groups(groups)) if !groups.is_empty()) {
            self.issues.insert((
                99223,
                format!("{panel}: User Manager has no verified panel security group. Secure its host panel and check Target Security. A restricted navigation button alone cannot protect other entry paths."),
            ));
        }
    }
    fn rights(&self, object: &str) -> Option<Access> {
        let policy = self.policy.as_ref()?;
        let panel = self.panel.as_deref()?;
        if !policy.config.target_security_enabled || (panel.is_empty() && object.is_empty()) {
            return Some(Access::Public);
        }
        let mut levels = Vec::new();
        for name in [panel, object].into_iter().filter(|g| !g.is_empty()) {
            let mut groups = policy.groups.iter().filter(|g| g.name.eq_ignore_ascii_case(name));
            let level = groups.next()?.level;
            if groups.next().is_some() {
                return None;
            }
            levels.push(level)
        }
        let allowed = policy
            .groups
            .iter()
            .enumerate()
            .filter(|(_, g)| {
                levels.iter().all(|&required| match policy.mode {
                    1 => g.level >= required,
                    0 => g.level & required != 0,
                    _ => false,
                })
            })
            .map(|(i, _)| i as u16)
            .collect();
        (policy.mode <= 1).then_some(Access::Groups(allowed))
    }
    pub(super) fn site(&mut self, label: &str, group: &str, privileged: &Set<&str>, commands: &Set<String>) {
        let Some(policy) = &self.policy else { return };
        let enabled = policy.config.target_security_enabled;
        if !enabled && !group.is_empty() {
            self.disabled.insert(label.into());
        }
        let Some(rights) = self.rights(group) else { return };
        if matches!(&rights,Access::Groups(v) if v.is_empty()) {
            self.issues.insert((99131, format!("{label}: no configured group satisfies both panel and control permissions.")));
            return;
        }
        for op in privileged {
            if rights == Access::Public {
                self.issues
                    .insert((99132, format!("{label}: {op} has no active panel or control group restriction. Verify authorization.")));
            }
            self.sites.entry(format!("operation {op}")).or_default().entry(rights.clone()).or_insert_with(|| label.into());
        }
        for name in commands {
            if !enabled {
                continue;
            }
            if rights == Access::Public {
                self.open.insert(format!("{name} ({label})"));
            }
            self.sites
                .entry(format!("command {}", name.to_ascii_lowercase()))
                .or_default()
                .entry(rights.clone())
                .or_insert_with(|| label.into());
        }
    }
    pub(super) fn report(mut self, mut emit: impl FnMut(u32, String)) {
        for (op, sites) in self.sites {
            if sites.len() > 1 {
                let mut paths = sites.values();
                self.issues.insert((
                    99133,
                    format!(
                        "Different declared permissions for {op} at {} and {}. Check whether the difference is intentional.",
                        paths.next().unwrap(),
                        paths.next().unwrap()
                    ),
                ));
            }
        }
        for (code, items, reason) in [
            (99130, self.disabled, "group assignments with Target Security disabled"),
            (99135, self.open, "external command sites without a panel or control group on a secured target"),
        ] {
            if !items.is_empty() {
                self.issues.insert((
                    code,
                    format!(
                        "{} {reason}. Review custom access controls. Examples: {}",
                        items.len(),
                        items.into_iter().take(5).collect::<Vec<_>>().join(", ")
                    ),
                ));
            }
        }
        for (code, msg) in self.issues {
            emit(code, msg)
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::{swx, validator, vdz_validate, widgets::bin::Writer};
    pub(in crate::validator) fn fixture(project: bool, enabled: bool, mode: u8, links: &[(u32, &str)]) -> Map<String, Vec<u8>> {
        let mut w = Writer::new();
        w.u16(9);
        w.bstr("private-key");
        let mut flags = [0; 25];
        flags[0] = project as u8;
        flags[4] = enabled as u8;
        flags[6] = mode;
        w.bytes(&flags);
        w.u8(2);
        for (name, level) in [("Staff", 1), ("Tech", 2)] {
            w.bstr(name);
            w.u16(level);
            w.bytes(&[0; 6][..if project { 6 } else { 5 }]);
        }
        w.u8(links.len() as u8);
        for (id, g) in links {
            if project {
                w.u32(*id)
            } else {
                w.bstr(&format!("private-user{id}"));
                w.bstr("secret-value")
            }
            w.bstr(g);
        }
        Map::from([("/SecurityManagerStream".into(), w.o)])
    }
    fn codes(a: Audit) -> Vec<u32> {
        let mut result = vec![];
        a.report(|c, _| result.push(c));
        result
    }
    fn account_codes(s: &Map<String, Vec<u8>>, doc: Option<&[u8]>) -> Vec<u32> {
        let mut result = vec![];
        accounts(s, doc, |c, m| {
            assert!(!m.contains("secret") && !m.contains("private"));
            result.push(c)
        });
        result
    }
    #[test]
    fn inline_accounts_skip_project_users_and_hide_secrets() {
        let s = fixture(false, true, 1, &[(1, "Staff"), (1, "Unknown")]);
        assert_eq!(account_codes(&s, Some(&[])), [99125, 99126, 99128]);
        let s = fixture(false, true, 1, &[]);
        assert_eq!(account_codes(&s, None), [99127, 99128]);
    }
    #[test]
    fn project_membership_distinguishes_missing_from_empty_directory() {
        let s = fixture(true, true, 1, &[(77, "Staff"), (77, "Tech")]);
        assert_eq!(account_codes(&s, None), [99125, 99006, 99128]);
        // Four zero-length CStrings and no project user table.
        let mut doc = Writer::new();
        doc.bytes(&[0; 40]);
        for _ in 0..4 {
            doc.cstring("")
        }
        doc.bytes(&[0; 16]);
        doc.u32(0);
        assert_eq!(account_codes(&s, Some(&doc.o)), [99125, 99126, 99127, 99128]);
        doc.o[72] = 1;
        assert_eq!(account_codes(&s, Some(&doc.o)), [99125, 99006, 99128]);
        for n in [78, 1, 77] {
            doc.u32(n)
        }
        for field in ["A", "", ""] {
            doc.cstring(field)
        }
        assert_eq!(account_codes(&s, Some(&doc.o)), [99125, 99128]);
    }
    #[test]
    fn level_and_bitmask_intersect_panel_and_switch() {
        for (mode, expected) in [(1, vec![]), (0, vec![99131])] {
            let mut a = Audit::new(&fixture(false, true, mode, &[]), &[]);
            a.panel = Some("STAFF".into());
            a.site("Switch", "Tech", &Set::from(["Configuration"]), &Set::new());
            assert_eq!(codes(a), expected);
        }
    }
    #[test]
    fn inherited_and_explicit_permissions_are_equivalent() {
        let mut a = Audit::new(&fixture(false, true, 1, &[]), &[]);
        let cmds = Set::from(["PumpStart".into()]);
        a.site("Key", "Tech", &Set::new(), &cmds);
        a.panel = Some("Tech".into());
        a.site("Button", "", &Set::new(), &cmds);
        assert_eq!(a.sites.values().next().unwrap().len(), 1);
        a.panel = Some(String::new());
        a.site("Touch", "", &Set::from(["ExitRuntime"]), &cmds);
        assert_eq!(codes(a), [99132, 99133, 99135]);
    }
    #[test]
    fn missing_group_or_unreadable_panel_is_not_public() {
        let mut a = Audit::new(&fixture(false, true, 1, &[]), &[]);
        a.site("Key", "Missing", &Set::from(["Configuration"]), &Set::new());
        a.panel = None;
        a.site("Master", "", &Set::from(["Configuration"]), &Set::new());
        assert!(codes(a).is_empty());
        let mut a = Audit::new(&fixture(false, false, 1, &[]), &[]);
        a.site("Key", "Tech", &Set::from(["Configuration"]), &Set::new());
        assert_eq!(codes(a), [99130, 99132]);
    }
    fn seed() -> swx::Cfb {
        swx::open_vdz(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/seed_project.vdz")).unwrap()
    }
    #[test]
    fn user_manager_checks_host_even_with_no_command_sites() {
        for (enabled, group, item, expected) in [
            (true, "", "USERMANAGER290306160501", true),
            (true, "Tech", "USERMANAGER150609103029", false),
            (true, "Missing", "USERMANAGER150609103029", true),
            (false, "Tech", "USERMANAGER290306160501", true),
            (true, "", "PWDCHANGESML270111105812", false),
        ] {
            let mut audit = Audit::new(&fixture(false, enabled, 1, &[]), &[]);
            audit.panel = Some(group.to_owned());
            audit.user_manager(item, "P500");
            assert_eq!(codes(audit).contains(&99223), expected);
        }
    }
    #[test]
    fn restricted_logout_destination_and_maintenance_panel() {
        let mut c = seed();
        let mut streams: Map<_, _> = swx::all_streams(&mut c).into_iter().map(|(p, b)| (p.replace('\\', "/"), b)).collect();
        streams.retain(|k, _| !k.ends_with("/SecurityManagerStream"));
        let mut p = screens::screens(&streams).into_iter().find(|p| p.group == screens::BASE).unwrap();
        p.name = "Menu_Mantenimiento".into();
        let mut raw = fixture(false, true, 1, &[]);
        // Version, BSTR byte count, then UTF-16 key.
        let at = 2 + 4 + 2 * ("private-key".len() + 1) + 13;
        raw.get_mut("/SecurityManagerStream").unwrap()[at..at + 4].copy_from_slice(&p.id.to_le_bytes());
        streams.extend(raw);
        let path = format!("{}/WindowObject", p.dir);
        let mut wo = screens::WindowObjectProps::parse(&streams[&path]).unwrap();
        wo.security_group.clear();
        streams.insert(path.clone(), wo.encode());
        assert_eq!(codes(Audit::new(&streams, std::slice::from_ref(&p))), [99134]);
        wo.security_group = "Staff".into();
        streams.insert(path, wo.encode());
        assert_eq!(codes(Audit::new(&streams, &[p])), [99129]);
    }
    #[test]
    fn both_validators_check_session_policy() {
        use crate::subsystems::{set_security_config, SecurityConfigChanges};
        let mut c = seed();
        for (enabled, count) in [(false, 1), (true, 0)] {
            set_security_config(
                &mut c,
                0,
                &SecurityConfigChanges {
                    target_security_enabled: Some(true),
                    inactivity_timeout_enabled: Some(enabled),
                    inactivity_timeout_minutes: Some(5),
                    ..Default::default()
                },
            )
            .unwrap();
            let a = validator::collect_cfb(&mut c, None, None).unwrap();
            let b = vdz_validate::validate_cfb(&mut c, None, &Default::default()).unwrap();
            assert_eq!(a.diagnostics.iter().filter(|d| d.code == 99128).count(), count);
            assert_eq!(b.diagnostics.iter().filter(|d| d.code == Some(99128) && d.rule == "access_integrity").count(), count);
        }
    }
}
