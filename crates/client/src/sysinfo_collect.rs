//! Sammelt Inventardaten für den Server.

use lifeline_protocol::{ClientKind, DeviceInfo, LanInfo};
use sysinfo::System;

use crate::config::AgentConfig;

pub fn build_kind() -> ClientKind {
    if cfg!(feature = "full") {
        ClientKind::Full
    } else {
        ClientKind::Host
    }
}

/// Private IPv4/IPv6-Adressen der Netzwerkkarten (für den LAN-Modus).
pub fn lan_addresses() -> Vec<String> {
    let Ok(ifaces) = if_addrs::get_if_addrs() else {
        return Vec::new();
    };
    let mut out: Vec<String> = ifaces
        .into_iter()
        .filter(|i| !i.is_loopback())
        .map(|i| i.ip())
        .filter(|ip| match ip {
            std::net::IpAddr::V4(v4) => v4.is_private() || v4.is_link_local(),
            // nur Unique-Local-Adressen (fc00::/7), keine öffentlichen
            std::net::IpAddr::V6(v6) => (v6.segments()[0] & 0xfe00) == 0xfc00,
        })
        .map(|ip| ip.to_string())
        .collect();
    out.sort();
    out.dedup();
    out
}

pub fn collect(cfg: &AgentConfig) -> DeviceInfo {
    DeviceInfo {
        hostname: System::host_name().unwrap_or_default(),
        os: System::name().unwrap_or_else(|| std::env::consts::OS.to_string()),
        os_version: System::long_os_version()
            .or_else(System::os_version)
            .unwrap_or_default(),
        kernel_version: System::kernel_version().unwrap_or_default(),
        arch: std::env::consts::ARCH.to_string(),
        agent_version: env!("CARGO_PKG_VERSION").to_string(),
        build_kind: Some(build_kind()),
        lan: LanInfo {
            enabled: cfg.lan.enabled,
            port: cfg.lan.port,
            addresses: if cfg.lan.enabled { lan_addresses() } else { Vec::new() },
        },
        capabilities: vec![lifeline_protocol::CAP_SESSIONS.to_string(), lifeline_protocol::CAP_SCREEN.to_string()],
    }
}
