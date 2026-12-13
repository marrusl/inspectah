//! Kickstart renderer — produces kickstart-suggestion.ks for deploy-time settings.

use inspectah_core::snapshot::InspectionSnapshot;

use super::comment::hidden_characters_note_for;
use super::language_packages::sanitize_for_comment;
use super::safety::{BareWord, has_line_break_or_non_tab_control, single_quote};

/// The kickstart syntax version for the host's release, as Anaconda
/// names it: `RHEL<major>` for RHEL and CentOS Stream, `F<release>` for
/// Fedora. `None` when no release is recorded or its major version is
/// not a number.
fn kickstart_version(snap: &InspectionSnapshot) -> Option<String> {
    let os = snap.os_release.as_ref()?;
    let major: u32 = os.version_id.split('.').next()?.parse().ok()?;
    match os.id.as_str() {
        "rhel" | "centos" => Some(format!("RHEL{major}")),
        "fedora" => Some(format!("F{major}")),
        _ => None,
    }
}

/// Render a kickstart suggestion file from the snapshot.
pub fn render_kickstart(snap: &InspectionSnapshot) -> String {
    let mut lines: Vec<String> = Vec::new();
    if let Some(version) = kickstart_version(snap) {
        lines.push(format!("#version={version}"));
        lines.push(String::new());
    }
    lines.extend([
        "# Kickstart suggestion -- review and adapt for your environment".into(),
        "# These settings belong at deploy time, not baked into the image.".into(),
        String::new(),
    ]);

    // Network
    if let Some(network) = &snap.network {
        let dhcp_conns: Vec<_> = network
            .connections
            .iter()
            .filter(|c| c.method == "auto" || c.method == "dhcp")
            .collect();
        let static_conns: Vec<_> = network
            .connections
            .iter()
            .filter(|c| c.method == "manual" || c.method == "static")
            .collect();

        if !dhcp_conns.is_empty() {
            lines.push("# --- DHCP connections ---".into());
            for c in &dhcp_conns {
                let name = if c.name.is_empty() { "eth0" } else { &c.name };
                // A bare option value on a directive line: proved, so it
                // cannot add an option or, with a line break, a directive.
                match BareWord::parse_name(name) {
                    Ok(device) => lines.push(format!(
                        "network --bootproto=dhcp --device={device} --activate"
                    )),
                    Err(e) => lines.push(format!(
                        "# FIXME: network connection {} not written: the name is refused ({e}); \
                         set --device to its interface name",
                        sanitize_for_comment(name)
                    )),
                }
            }
            lines.push(String::new());
        }

        if !static_conns.is_empty() {
            lines.push("# --- Static connections ---".into());
            lines.push("# FIXME: fill in IP, netmask, gateway for each static connection".into());
            for c in &static_conns {
                lines.push(format!(
                    "# network --bootproto=static --device={} --ip=FIXME --netmask=FIXME --gateway=FIXME",
                    c.name
                ));
            }
            lines.push(String::new());
        }

        // Hostname — source hostname noted for reference, not hardcoded.
        // A fleet has no one source name: each host's is its own record
        // (spec § 6.11), and no host's name stands for the others.
        let hostname = snap
            .meta
            .get("hostname")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if snap.aggregate_meta.is_some() {
            lines.push("# FIXME: set each host's hostname at deploy time".into());
            lines.push("# network --hostname=FIXME".into());
            lines.push(String::new());
        } else if !hostname.is_empty() {
            lines.push(format!(
                "# FIXME: source hostname was '{hostname}'. Set target hostname at deploy time"
            ));
            lines.push("# network --hostname=FIXME".into());
            lines.push(String::new());
        }

        // /etc/hosts additions, a single host's only: on a fleet
        // `/etc/hosts` is ordinary config, and per-site lines belong to
        // configuration management (spec § 6.7).
        if snap.aggregate_meta.is_none() && !network.hosts_additions.is_empty() {
            lines.push("# --- /etc/hosts additions ---".into());
            // Single quotes keep `$(...)` and backquotes inert in the
            // %post shell. A line break is refused: inside the quotes the
            // shell would keep it, but the kickstart parser reads the
            // script line by line, and a `%end` line closes the section.
            let mut refused = Vec::new();
            lines.push("%post".into());
            for h in &network.hosts_additions {
                if has_line_break_or_non_tab_control(h) {
                    refused.push(format!(
                        "# FIXME: /etc/hosts line {} not written: it holds a line break or control character",
                        sanitize_for_comment(h)
                    ));
                } else {
                    lines.extend(hidden_characters_note_for(h));
                    lines.push(format!("printf '%s\\n' {} >> /etc/hosts", single_quote(h)));
                }
            }
            lines.push("%end".into());
            lines.extend(refused);
            lines.push(String::new());
        }

        // Static routes
        if !network.static_routes.is_empty() {
            lines.push("# --- Static route files detected ---".into());
            lines.push(
                "# These files were present on the source host. Review each and translate".into(),
            );
            lines.push(
                "# to NM connection properties (+ipv4.routes) or kickstart route directives."
                    .into(),
            );
            for r in &network.static_routes {
                lines.push(format!(
                    "# FIXME: review {} and add equivalent route to NM connection or kickstart",
                    r.path
                ));
            }
            lines.push(String::new());
        }

        // IP policy rules
        let policy_rules: Vec<_> = network
            .ip_rules
            .iter()
            .filter(|r| !r.trim().is_empty())
            .collect();
        if !policy_rules.is_empty() {
            lines.push("# --- Policy routing rules detected ---".into());
            let limit = policy_rules.len().min(10);
            for r in &policy_rules[..limit] {
                lines.push(format!("# ip rule: {r}"));
            }
            lines.push(
                "# FIXME: translate ip rules to NM connection properties or dispatcher scripts"
                    .into(),
            );
            lines.push(String::new());
        }
    }

    lines.push("# --- Examples ---".into());
    lines.push("# network --bootproto=dhcp --device=eth0".into());
    lines.push("# network --hostname=myhost.example.com".into());
    lines.push(
        "# network --bootproto=static --ip=192.168.1.10 --netmask=255.255.255.0 --gateway=192.168.1.1"
            .into(),
    );
    lines.push(String::new());

    // Storage: remote mounts
    if let Some(storage) = &snap.storage {
        let nfs_mounts: Vec<_> = storage
            .fstab_entries
            .iter()
            .filter(|e| e.fstype.to_lowercase().contains("nfs"))
            .collect();
        let cifs_mounts: Vec<_> = storage
            .fstab_entries
            .iter()
            .filter(|e| e.fstype.to_lowercase().contains("cifs"))
            .collect();

        if !nfs_mounts.is_empty() || !cifs_mounts.is_empty() {
            lines.push("# --- Remote filesystem mounts detected ---".into());
            for m in &nfs_mounts {
                lines.push(format!("# NFS: {} -> {}", m.device, m.mount_point));
                lines.push("#   FIXME: provide NFS credentials at deploy time".into());
            }
            for m in &cifs_mounts {
                lines.push(format!("# CIFS: {} -> {}", m.device, m.mount_point));
                lines.push(
                    "#   FIXME: provide CIFS credentials (username/password) at deploy time".into(),
                );
            }
            lines.push(String::new());
        }
    }

    super::comment::join_lines(&lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `#version=` header names the host's release: RHEL and CentOS
    /// Stream by major version, Fedora as `F<release>`. With no release
    /// recorded, or one that is not a plain number, there is no header.
    #[test]
    fn test_kickstart_version_header() {
        let rows = [
            (Some(("rhel", "10.2")), Some("#version=RHEL10")),
            (Some(("rhel", "9.8")), Some("#version=RHEL9")),
            (Some(("centos", "10")), Some("#version=RHEL10")),
            (Some(("fedora", "44")), Some("#version=F44")),
            (Some(("rhel", "")), None),
            (Some(("rhel", "9\n%pre")), None),
            (None, None),
        ];
        for (os, header) in rows {
            let mut snap = InspectionSnapshot::new();
            snap.os_release = os.map(|(id, version_id)| inspectah_core::types::os::OsRelease {
                id: id.into(),
                version_id: version_id.into(),
                ..Default::default()
            });
            let ks = render_kickstart(&snap);
            let first = ks.lines().next().unwrap_or_default();
            match header {
                Some(h) => assert_eq!(first, h, "{os:?}: {ks}"),
                None => assert!(!ks.contains("#version="), "{os:?}: {ks}"),
            }
            assert!(
                ks.contains("# Kickstart suggestion"),
                "{os:?}: the file keeps its header comment: {ks}"
            );
        }
    }

    #[test]
    fn test_kickstart_with_network() {
        let mut snap = InspectionSnapshot::new();
        snap.network = Some(inspectah_core::types::network::NetworkSection {
            connections: vec![inspectah_core::types::network::NMConnection {
                name: "eth0".into(),
                method: "auto".into(),
                ..Default::default()
            }],
            ..Default::default()
        });
        let ks = render_kickstart(&snap);
        assert!(ks.contains("network --bootproto=dhcp --device=eth0"));
    }

    #[test]
    fn test_kickstart_examples_section() {
        let snap = InspectionSnapshot::new();
        let ks = render_kickstart(&snap);
        assert!(ks.contains("# --- Examples ---"));
    }
}
