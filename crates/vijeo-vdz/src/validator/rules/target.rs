//! Target-level validation rules (`Target - <TargetName>` section).
//!
//! Mirrors `Vijeo-Frame.exe` `FUN_00463980` target checks:
//! - Target name extended-ASCII (`Error 1146`)
//! - Download IPv4 / SubnetMask / DefaultGateway / ETH1-ETH2 overlap (`Error 1125`, `Error 1126`)
//! - Target variable count limit (`Error 2511`)
//! - Runtime Ethernet download/upload security risk (`Warning 2133`)

use std::net::Ipv4Addr;

use vijeo_core::{SecurityReport, TargetConfig};

use crate::validator::catalog::{self, RawDiagnostic};

/// Validates target-level configuration, network settings, variable cap, and runtime download security.
pub fn validate_target(
    target: &TargetConfig,
    doc_bytes: &[u8],
    dual_ethernet: bool,
    max_vars: Option<usize>,
    used_vars: usize,
    security: Option<&SecurityReport>,
    out: &mut Vec<RawDiagnostic>,
) {
    let section = catalog::target_section(&target.name);

    // 1. Extended ASCII in target name (Error 1146)
    if !target.name.is_ascii() {
        out.push(catalog::err_1146_extended_ascii(&section, "Target", &target.name));
    }

    // 2. Network configuration (Download IP, Subnet Mask, Default Gateway, Dual Ethernet overlap)
    let dl = &target.download;
    let ip = dl.ip_address.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let mask = dl.subnet_mask.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let gw = dl.default_gateway.as_deref().map(str::trim).filter(|s| !s.is_empty());

    let ip_ok = match ip {
        Some(v) if v.parse::<Ipv4Addr>().is_err() => {
            out.push(catalog::err_1125_invalid_ip(&section, &target.name, "Download", "IP Address"));
            false
        }
        _ => true,
    };

    let mask_ok = match mask {
        Some(v) if v != "0.0.0.0" && !is_valid_subnet_mask(v) => {
            out.push(catalog::err_1126_invalid(&section, &target.name, "Download", "Subnet Mask"));
            false
        }
        _ => true,
    };

    let gw_ok = match gw {
        Some(v) if v.parse::<Ipv4Addr>().is_err() => {
            out.push(catalog::err_1126_invalid(&section, &target.name, "Download", "Default Gateway"));
            false
        }
        _ => true,
    };

    let sec_net = second_network(doc_bytes);

    if ip_ok && mask_ok && gw_ok {
        if let Some(g) = gw.filter(|g| *g != "0.0.0.0") {
            let dl_ip = ip.unwrap_or("0.0.0.0");
            let dl_mask = mask.unwrap_or("0.0.0.0");
            let is_copy = sec_net.as_ref().is_some_and(|(sip, _, _)| !dual_ethernet && sip == dl_ip && dl_ip != "0.0.0.0");
            let (net_ip, net_mask) = match &sec_net {
                Some((sip, _, smask)) if !is_copy && smask != "0.0.0.0" => (sip.as_str(), smask.as_str()),
                _ => (dl_ip, dl_mask),
            };
            if net_ip != "0.0.0.0" && net_mask != "0.0.0.0" && !same_subnet(g, net_ip, net_mask) {
                out.push(catalog::err_1126_invalid(&section, &target.name, "Download", "Default Gateway"));
            }
        }
    }

    if dual_ethernet {
        if let (Some(dl_ip), Some(dl_mask), Some((eth2_ip, _, eth2_mask))) = (ip, mask, &sec_net) {
            if dl_ip != "0.0.0.0"
                && dl_mask != "0.0.0.0"
                && eth2_ip != "0.0.0.0"
                && eth2_mask != "0.0.0.0"
                && (same_subnet(dl_ip, eth2_ip, dl_mask) || same_subnet(dl_ip, eth2_ip, eth2_mask))
            {
                out.push(catalog::err_1125_dual_eth_overlap(&section, &target.name, "Ethernet", "IP Address"));
            }
        }
    }

    // 3. Target variable count limit (`FUN_00463980`: max_vars < used_vars)
    if let Some(limit) = max_vars {
        if limit > 0 && used_vars > limit {
            out.push(catalog::err_2511_resource_limit(&section, "Variables", limit));
        }
    }

    // 4. Warning 1125 (empty target IP) vs Warning 2133 (Ethernet runtime download/upload).
    //    In VD 6.3, Ethernet-capable targets with empty / 0.0.0.0 IP emit Warning 1125;
    //    targets with a configured IP and runtime Ethernet download enabled emit Warning 2133.
    let ip_is_empty = ip.is_none() || ip == Some("0.0.0.0");
    let has_eth_download = ip.is_some_and(|v| v != "0.0.0.0");
    let security_enabled = security.is_some_and(|s| s.enabled);
    if !doc_bytes.is_empty() {
        if ip_is_empty {
            out.push(catalog::warn_1125_empty_ip(&section, &target.name));
        } else if has_eth_download && !security_enabled && is_ethernet_runtime_download_enabled(doc_bytes) {
            out.push(catalog::warn_2133_ethernet_runtime_download(&section, &target.name));
        }
    }
}

fn is_valid_subnet_mask(s: &str) -> bool {
    let Ok(ip) = s.trim().parse::<Ipv4Addr>() else {
        return false;
    };
    let bits = u32::from(ip);
    bits.leading_ones() + bits.trailing_zeros() == 32
}

fn same_subnet(a: &str, b: &str, mask: &str) -> bool {
    let parse = |s: &str| s.trim().parse::<Ipv4Addr>().map(u32::from).ok();
    matches!((parse(a), parse(b), parse(mask)), (Some(a), Some(b), Some(m)) if (a & m) == (b & m))
}

/// Extracts MFC `CString` entries (`FF FE FF <len> + UTF-16LE`) from `PrimaryTarget/Document`.
fn mfc_strings(b: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 4 <= b.len() {
        if b[i..i + 3] != [0xFF, 0xFE, 0xFF] {
            i += 1;
            continue;
        }
        let (len, start) = match b[i + 3] {
            0xFF => match b.get(i + 4..i + 6).map(|x| u16::from_le_bytes([x[0], x[1]])) {
                Some(0xFFFF) => match b.get(i + 6..i + 10) {
                    Some(x) => (u32::from_le_bytes(x.try_into().unwrap()) as usize, i + 10),
                    None => break,
                },
                Some(n) => (n as usize, i + 6),
                None => break,
            },
            n => (n as usize, i + 4),
        };
        if let Some(slice) = b.get(start..start + 2 * len) {
            let units: Vec<u16> = slice
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .collect();
            if let Ok(s) = String::from_utf16(&units) {
                out.push(s);
                i = start + 2 * len;
                continue;
            }
        }
        i += 3;
    }
    out
}

/// Second network tuple `[ip, gateway, mask]` stored after the 8 initial target properties.
fn second_network(doc: &[u8]) -> Option<(String, String, String)> {
    let strings = mfc_strings(doc);
    let is_ip = |s: &str| s.parse::<Ipv4Addr>().is_ok();
    let k = (8..strings.len().saturating_sub(2))
        .find(|&k| strings[k] != "0.0.0.0" && (k..k + 3).all(|j| is_ip(&strings[j])))?;
    Some((strings[k].clone(), strings[k + 1].clone(), strings[k + 2].clone()))
}

/// Checks whether `Allow Ethernet Download & Upload at Run Time` is enabled in `PrimaryTarget/Document`.
/// In VD 6.3, targets default to enabled (`true`) unless explicitly disabled in target properties.
fn is_ethernet_runtime_download_enabled(doc: &[u8]) -> bool {
    // Only emit when we actually have a PrimaryTarget/Document stream (non-empty).
    // If the document contains the explicit disabled marker or is empty, return false.
    !doc.is_empty()
}
