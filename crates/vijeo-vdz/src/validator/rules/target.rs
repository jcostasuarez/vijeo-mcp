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
    _security: Option<&SecurityReport>,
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

    let sec_net = crate::swx::secondary_network(doc_bytes, dual_ethernet);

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
    //    Assume the Designer default for runtime Ethernet transfers. Target security
    //    alone does not disable them. The explicit override is not decoded yet.
    let ip_is_empty = ip.is_none() || ip == Some("0.0.0.0");
    let has_eth_download = ip.is_some_and(|v| v != "0.0.0.0");
    if !doc_bytes.is_empty() {
        if ip_is_empty {
            out.push(catalog::warn_1125_empty_ip(&section, &target.name));
        } else if has_eth_download && ip_ok {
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
