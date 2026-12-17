//! I/O Driver & Equipment validation rules (`<TargetName> - I/O` section).
//!
//! Mirrors `TISIOManagers.dll` / `HMI IO\*_PDL.dll` validation:
//! - Missing or unconfigured (`0.0.0.0`) TCP/Ethernet/EIP equipment address (`Error 1331`)
//! - Invalid IPv4 equipment address (`Error 1125`)
//! - Extended ASCII in driver or equipment names (`Error 1146`)

use std::net::Ipv4Addr;

use vijeo_core::TargetConfig;

use crate::validator::catalog::{self, RawDiagnostic};

/// Validates all I/O drivers and equipment configured on `target`.
pub fn validate_io(target: &TargetConfig, out: &mut Vec<RawDiagnostic>) {
    let section = catalog::io_section(&target.name);

    for driver in &target.drivers {
        if !driver.name.is_ascii() {
            out.push(catalog::err_1146_extended_ascii(&section, "Driver", &driver.name));
        }

        for eq in &driver.equipment {
            if !eq.name.is_ascii() {
                out.push(catalog::err_1146_extended_ascii(&section, "Driver", &eq.name));
            }

            let is_network_proto = eq.protocol_id.as_deref().is_some_and(|p| {
                let low = p.to_ascii_lowercase();
                low.contains("tcp") || low.contains("ethernet") || low.contains("eip") || low.contains("udp")
            }) || driver.driver_id.as_deref().is_some_and(|d| {
                let low = d.to_ascii_lowercase();
                low.contains("tcp") || low.contains("ethernet") || low.contains("somachine")
            });

            if is_network_proto {
                match eq.ip_address.as_deref().map(str::trim) {
                    None | Some("") | Some("0.0.0.0") => {
                        out.push(catalog::err_1331_requires_equipment_address(&section, &eq.name));
                    }
                    Some(ip) if ip.parse::<Ipv4Addr>().is_err() => {
                        out.push(catalog::err_1125_invalid_ip(&section, &driver.name, &eq.name, "IP Address"));
                    }
                    _ => {}
                }
            }

            for sg in &eq.scan_group_details {
                if let Some(ms) = sg.scan_rate_ms {
                    if !vijeo_core::is_valid_vijeo_scan_rate_ms(ms) {
                        out.push(catalog::raw_diag(
                            catalog::Severity::Warning,
                            1110,
                            &section,
                            format!(
                                "[{}] [{}] [Scan Rate] non-standard scan rate ({ms} ms); Vijeo 6.3 supports Fast (50 ms), Medium (250 ms), Slow (1000 ms), or UserDefined (00:02..=60:00 in whole seconds).",
                                eq.name, sg.name
                            ),
                        ));
                    }
                }
            }
        }
    }
}
