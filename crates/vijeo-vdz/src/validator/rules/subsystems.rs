//! Subsystem validation rules (`<TargetName> - HMI` section):
//! Security (`CSecurityManager::Validate`), Recipes (`RecipeGroups`), and Data Logging (`DataLogging`).

use std::collections::BTreeSet;

use vijeo_core::{DataLoggingReport, RecipesReport, SecurityReport, TargetConfig};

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
    let section = catalog::hmi_section(&target.name);

    match security {
        Some(sec) => validate_security(target, sec, &section, out),
        None => out.push(catalog::warn_2131_download_security(&section)),
    }
    if let Some(rec) = recipes {
        validate_recipes(rec, &section, out);
    }
    if let Some(dl) = data_logging {
        validate_data_logging(dl, db, &section, out);
    }
}

fn validate_security(target: &TargetConfig, sec: &SecurityReport, section: &str, out: &mut Vec<RawDiagnostic>) {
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

    // Security group authentication & download permission checks
    let mut any_download_group = false;
    let mut download_security_enabled = false;
    for g in &sec.groups {
        // raw_flags[0]: download access bit; raw_flags[1]: auth mode (0x02 = fingerprint)
        if g.raw_flags[0] & 0x01 != 0 {
            any_download_group = true;
        }
        if g.raw_flags[0] & 0x02 != 0 {
            download_security_enabled = true;
        }
        let uses_fingerprint = g.raw_flags[1] & 0x02 != 0;
        if uses_fingerprint && !has_biometric_driver {
            out.push(catalog::err_2124_no_biometric_driver(section, &target.name, "Security", &g.name));
        }
    }

    if !download_security_enabled {
        out.push(catalog::warn_2131_download_security(section));
    } else if !sec.groups.is_empty() && !any_download_group {
        out.push(catalog::err_2105_no_download_group(section));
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
    db.find_var(name).is_some() || db.vars.iter().any(|v| v.name.eq_ignore_ascii_case(name))
}
