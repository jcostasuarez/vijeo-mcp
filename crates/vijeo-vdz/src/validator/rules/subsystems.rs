//! Subsystem validation rules (`<TargetName> - HMI` section):
//! Security (`CSecurityManager::Validate`), Recipes (`RecipeGroups`), and Data Logging (`DataLogging`).

use std::collections::BTreeSet;

use vijeo_core::{DataLoggingReport, RecipesReport, SecurityReport, TargetConfig};

use crate::subsystems::{decode_group_privileges, SecurityTargetFlags};
use crate::tagdb::TagDb;
use crate::validator::catalog::{self, RawDiagnostic};

/// Validates Security, Recipes, and Data Logging subsystems for `target`.
pub fn validate_subsystems(
    target: &TargetConfig,
    security: Option<&SecurityReport>,
    recipes: Option<&RecipesReport>,
    data_logging: Option<&DataLoggingReport>,
    db: Option<&TagDb>,
    out: &mut Vec<RawDiagnostic>,
) {
    validate_subsystems_with_flags(target, security, None, recipes, data_logging, db, out);
}

/// Validates Security (including target-level `SecurityTargetFlags` from `header_flags[21..25]`),
/// Recipes, and Data Logging subsystems for `target`.
pub fn validate_subsystems_with_flags(
    target: &TargetConfig,
    security: Option<&SecurityReport>,
    security_flags: Option<&SecurityTargetFlags>,
    recipes: Option<&RecipesReport>,
    data_logging: Option<&DataLoggingReport>,
    db: Option<&TagDb>,
    out: &mut Vec<RawDiagnostic>,
) {
    let section = catalog::hmi_section(&target.name);

    match security {
        Some(sec) => validate_security(target, sec, security_flags, &section, out),
        None => out.push(catalog::warn_2131_download_security(&section)),
    }
    if let Some(rec) = recipes {
        validate_recipes(rec, &section, out);
    }
    if let Some(dl) = data_logging {
        validate_data_logging(dl, db, &section, out);
    }
}

fn validate_security(
    target: &TargetConfig,
    sec: &SecurityReport,
    security_flags: Option<&SecurityTargetFlags>,
    section: &str,
    out: &mut Vec<RawDiagnostic>,
) {
    if !sec.enabled {
        out.push(catalog::warn_2131_download_security(section));
        return;
    }

    // Password policy strength check (Error 2130)
    if let Some(pol) = &sec.password_policy {
        let min_required = pol.min_uppercase + pol.min_lowercase + pol.min_digits_or_special;
        if pol.min_length > 0 && pol.min_length < min_required {
            out.push(catalog::err_2130_password_strength(section, &target.name));
        }
    }

    // Biometric switch driver presence (for Error 2124)
    let has_biometric_driver = target.drivers.iter().any(|d| {
        d.driver_id
            .as_deref()
            .is_some_and(|id| id.to_ascii_lowercase().contains("biometric"))
            || d.name.to_ascii_lowercase().contains("biometric")
    });

    // Security group authentication & download permission checks.
    // Verified layout (HMIManagers.dll):
    // - Target-level download security enable is `header_flags[24]` (`SecurityTargetFlags::download_security`).
    // - Group download privilege is `raw_flags[4]` (`decode_group_privileges().download_security`).
    // - Group authentication mode is `raw_flags[5]` in 8-byte project-level mode (`fp_only` / `pwd_or_fp` / `pwd_and_fp`).
    let download_security_enabled = security_flags.is_some_and(|f| f.download_security);
    let inline_users_mode = sec.users.iter().any(|u| u.id == 0);
    let mut any_download_group = false;
    for g in &sec.groups {
        let privs = decode_group_privileges(g, inline_users_mode);
        if privs.download_security {
            any_download_group = true;
        } else if security_flags.is_some_and(|f| !f.download_security) {
            out.push(catalog::raw_diag(
                catalog::Severity::Warning,
                2106,
                section,
                format!(
                    "[Security] [{}] [Download Security] The defined security feature is unsecured. Group security settings will be ignored.",
                    g.name
                ),
            ));
        }
        let uses_fingerprint = matches!(
            privs.authentication.as_deref(),
            Some("fp_only" | "pwd_or_fp" | "pwd_and_fp")
        );
        if uses_fingerprint && !has_biometric_driver {
            out.push(catalog::err_2124_no_biometric_driver(section, &target.name, "Security", &g.name));
        }
    }

    if !download_security_enabled {
        out.push(catalog::warn_2131_download_security(section));
    } else if !sec.groups.is_empty() && !any_download_group {
        out.push(catalog::err_2105_no_download_group(section));
    }

    if security_flags.is_some_and(|f| !f.webgate_security) {
        out.push(catalog::raw_diag(
            catalog::Severity::Warning,
            2107,
            section,
            "Target Security is enabled, and Web Gate security is disabled. You cannot write to variables from Web Gate.",
        ));
    }

    // Users assigned to a group must have a password if password auth is required (Error 2120)
    for u in &sec.users {
        if let Some(group_name) = &u.group {
            if !group_name.is_empty() && !u.has_password {
                out.push(catalog::err_2120_needs_password(section, &target.name, group_name, &u.name));
            }
        }
    }
}

fn validate_recipes(rec: &RecipesReport, section: &str, out: &mut Vec<RawDiagnostic>) {
    // Vijeo 6.3 limits: max 32 recipe groups per target, max 256 recipes per group
    const MAX_RECIPE_GROUPS: usize = 32;
    const MAX_RECIPES_PER_GROUP: usize = 256;

    if rec.groups.len() > MAX_RECIPE_GROUPS {
        out.push(catalog::err_2511_resource_limit(section, "Recipe Groups", MAX_RECIPE_GROUPS));
    }

    for group in &rec.groups {
        if group.recipes.len() > MAX_RECIPES_PER_GROUP {
            out.push(catalog::err_2511_resource_limit(section, &group.name, MAX_RECIPES_PER_GROUP));
        }
        let mut seen_names: BTreeSet<String> = BTreeSet::new();
        for (idx, r) in group.recipes.iter().enumerate() {
            let trimmed = r.name.trim();
            if trimmed.is_empty() {
                out.push(catalog::err_2504_invalid_value(section, "Recipes", &group.name, "Name"));
            } else if !seen_names.insert(trimmed.to_ascii_lowercase()) {
                out.push(catalog::err_2505_duplicate_row(section, "Recipes", &group.name, trimmed, idx + 1));
            }
        }
    }
}

fn validate_data_logging(dl: &DataLoggingReport, db: Option<&TagDb>, section: &str, out: &mut Vec<RawDiagnostic>) {
    for group in &dl.groups {
        // Trigger-sampled groups must specify a valid trigger variable (Error 4336 / 4335)
        if group.sampling_type.eq_ignore_ascii_case("Trigger") {
            match group.trigger_variable.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                None => {
                    out.push(catalog::err_4336_requires_variable(section, "Data Logging", &group.name, "Trigger Variable"));
                }
                Some(var_name) => {
                    if let Some(tag_db) = db {
                        if !var_exists(tag_db, var_name) {
                            out.push(catalog::err_4335_undefined_var(
                                section,
                                "Data Logging",
                                &group.name,
                                "Trigger Variable",
                                1,
                            ));
                        }
                    }
                }
            }
        }

        // Optional status variable must exist in TagDatabase if specified
        if let Some(status_var) = group.status_variable.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(tag_db) = db {
                if !var_exists(tag_db, status_var) {
                    out.push(catalog::err_4335_undefined_var(
                        section,
                        "Data Logging",
                        &group.name,
                        "Status Variable",
                        1,
                    ));
                }
            }
        }
    }
}

fn var_exists(db: &TagDb, name: &str) -> bool {
    // Compiled trigger references may include TagDB and a getter.
    if let Some(path) = crate::validator::history::direct(name) {
        return db.declared_type(&path).is_some();
    }
    db.declared_type(name).is_some()
}
