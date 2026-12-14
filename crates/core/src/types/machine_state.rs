//! The machine-state class: configuration files that belong to one
//! machine rather than to the image.
//!
//! A *carriable* member is a host identity or generated file whose content
//! is safe to hold: it is an ordinary config entry decided with the reason
//! [`DefaultReason::MachineState`](crate::defaults::reasons::DefaultReason::MachineState),
//! excluded by default and overridable. A *withheld* member (every host
//! credential, and the identity files a copy always breaks) is a
//! [`WithheldConfigEntry`], which has no content field and no include
//! flag, so a credential with content, or an included credential, cannot
//! be written down.
//!
//! The rule table that maps paths to members, the read gate and snapshot
//! validation live in [`crate::machine_state`].

use super::aggregate::AggregatePrevalence;
use super::config::ConfigFileKind;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Why a file belongs to one machine rather than to the image.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MachineStateReason {
    /// Names this machine: machine-id, hostname, iSCSI IQN, Insights id.
    HostIdentity,
    /// Holds a key or a certificate bound to this machine.
    HostCredential,
    /// Written by a tool from settings carried elsewhere.
    Generated,
}

/// A class member whose content the snapshot may hold. Only these can
/// appear in a machine-state reason or lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CarriableMember {
    Hostname,
    Syspurpose,
    NvmeHostId,
    IscsiInitiatorName,
    IpaDefaultConf,
    SaltMinionId,
    AuthselectSwitchable,
    GrubTuned,
}

impl CarriableMember {
    /// Every carriable member, in declaration order.
    pub const ALL: &'static [CarriableMember] = &[
        Self::Hostname,
        Self::Syspurpose,
        Self::NvmeHostId,
        Self::IscsiInitiatorName,
        Self::IpaDefaultConf,
        Self::SaltMinionId,
        Self::AuthselectSwitchable,
        Self::GrubTuned,
    ];

    /// The member's JSON name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hostname => "hostname",
            Self::Syspurpose => "syspurpose",
            Self::NvmeHostId => "nvme_host_id",
            Self::IscsiInitiatorName => "iscsi_initiator_name",
            Self::IpaDefaultConf => "ipa_default_conf",
            Self::SaltMinionId => "salt_minion_id",
            Self::AuthselectSwitchable => "authselect_switchable",
            Self::GrubTuned => "grub_tuned",
        }
    }

    /// How refine offers to carry the member: `Warn` or `Plain`, never
    /// `Never`, since a carriable member's content is held.
    pub const fn override_level(self) -> OverrideLevel {
        match self {
            Self::IscsiInitiatorName | Self::SaltMinionId => OverrideLevel::Warn,
            Self::Hostname
            | Self::Syspurpose
            | Self::NvmeHostId
            | Self::IpaDefaultConf
            | Self::AuthselectSwitchable
            | Self::GrubTuned => OverrideLevel::Plain,
        }
    }

    /// Whether the member names the machine (decision 49): one host's copy
    /// stands for that host alone. In a fleet such a member is at `warn`
    /// when its hosts agree and locked when they differ (spec § 6.9); the
    /// others are configuration. `MachineStateReason` does not answer
    /// this: it classes syspurpose as host identity.
    pub const fn names_machine(self) -> bool {
        match self {
            Self::Hostname
            | Self::IscsiInitiatorName
            | Self::SaltMinionId
            | Self::NvmeHostId
            | Self::IpaDefaultConf => true,
            Self::Syspurpose | Self::AuthselectSwitchable | Self::GrubTuned => false,
        }
    }
}

/// Every class member. A withheld row names one of these.
///
/// Serialized as one flat snake-case string whichever variant holds it:
/// `Carriable(IscsiInitiatorName)` is `"iscsi_initiator_name"`, so a
/// carriable member has one spelling in Rust and one in JSON.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MachineStateMember {
    // Withheld by rule: content never held; not opened when matched by
    // path, alias or inode.
    MachineId,
    InsightsState,
    RhsmConsumer,
    RhsmEntitlement,
    LvmSystemDevices,
    KerberosKeytab,
    SshHostKey,
    SshHostCertificate,
    PrivateKeyFile,
    ConfigAgentKey,
    /// A service's shared secret or private key at a fixed path: chrony's
    /// NTP keys, bind's rndc key, unbound's control keys.
    ServiceKey,
    /// A PKCS#12 archive (`.p12`, `.pfx`) found by its structure in an
    /// unmanaged payload. Withheld whether or not it holds a private key:
    /// an encrypted archive hides its entries, so a truststore is
    /// withheld too (Mark Russell, 2026-11-25).
    Pkcs12Archive,
    /// A Java JKS or JCEKS keystore found by its magic in an unmanaged
    /// payload. Withheld whether or not it holds a private key: telling a
    /// truststore apart means walking every entry, so a truststore of
    /// certificates only is withheld too, and is rebuilt at deploy time.
    JavaKeystore,
    /// Carriable members, withheld only when their read failed and on a
    /// fleet aggregate.
    Carriable(CarriableMember),
}

impl MachineStateMember {
    /// Every member withheld by rule, in declaration order. The carriable
    /// members are [`CarriableMember::ALL`].
    pub const WITHHELD: &'static [MachineStateMember] = &[
        Self::MachineId,
        Self::InsightsState,
        Self::RhsmConsumer,
        Self::RhsmEntitlement,
        Self::LvmSystemDevices,
        Self::KerberosKeytab,
        Self::SshHostKey,
        Self::SshHostCertificate,
        Self::PrivateKeyFile,
        Self::ConfigAgentKey,
        Self::ServiceKey,
        Self::Pkcs12Archive,
        Self::JavaKeystore,
    ];

    /// Withheld members no path rule names: the payload check finds them
    /// by their bytes alone.
    pub const BY_CONTENT_ONLY: &'static [MachineStateMember] =
        &[Self::Pkcs12Archive, Self::JavaKeystore];

    /// The member's JSON name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MachineId => "machine_id",
            Self::InsightsState => "insights_state",
            Self::RhsmConsumer => "rhsm_consumer",
            Self::RhsmEntitlement => "rhsm_entitlement",
            Self::LvmSystemDevices => "lvm_system_devices",
            Self::KerberosKeytab => "kerberos_keytab",
            Self::SshHostKey => "ssh_host_key",
            Self::SshHostCertificate => "ssh_host_certificate",
            Self::PrivateKeyFile => "private_key_file",
            Self::ConfigAgentKey => "config_agent_key",
            Self::ServiceKey => "service_key",
            Self::Pkcs12Archive => "pkcs12_archive",
            Self::JavaKeystore => "java_keystore",
            Self::Carriable(m) => m.as_str(),
        }
    }

    /// The member named `name` in JSON.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::WITHHELD
            .iter()
            .copied()
            .chain(CarriableMember::ALL.iter().copied().map(Self::Carriable))
            .find(|m| m.as_str() == name)
    }

    /// Why the file belongs to one machine.
    pub const fn reason(self) -> MachineStateReason {
        use MachineStateReason::{Generated, HostCredential, HostIdentity};
        match self {
            Self::MachineId | Self::InsightsState | Self::LvmSystemDevices => HostIdentity,
            Self::RhsmConsumer
            | Self::RhsmEntitlement
            | Self::KerberosKeytab
            | Self::SshHostKey
            | Self::SshHostCertificate
            | Self::PrivateKeyFile
            | Self::ConfigAgentKey
            | Self::ServiceKey
            | Self::Pkcs12Archive
            | Self::JavaKeystore => HostCredential,
            Self::Carriable(m) => match m {
                CarriableMember::AuthselectSwitchable | CarriableMember::GrubTuned => Generated,
                CarriableMember::Hostname
                | CarriableMember::Syspurpose
                | CarriableMember::NvmeHostId
                | CarriableMember::IscsiInitiatorName
                | CarriableMember::IpaDefaultConf
                | CarriableMember::SaltMinionId => HostIdentity,
            },
        }
    }

    /// What replaces the file on a machine deployed from an image built
    /// on `base`. Derived from the member and the scanned host's release,
    /// never stored, so no snapshot can carry a notice that disagrees with
    /// its member.
    pub const fn notice(self, base: BaseRelease) -> ProvisioningNotice {
        use ProvisioningNotice::{Automatic, None as NoNotice, Owed};
        use ProvisioningStep as Step;
        use RecreatedBy::{CarriedSetting, FirmwareUuid, FirstBoot, Provisioning};
        match self {
            Self::MachineId => Automatic { by: FirstBoot },
            Self::InsightsState => Owed {
                step: Step::InsightsRegister,
            },
            Self::RhsmConsumer | Self::RhsmEntitlement => Owed {
                step: Step::SubscriptionRegister,
            },
            Self::LvmSystemDevices => Automatic { by: Provisioning },
            Self::KerberosKeytab => Owed {
                step: Step::RealmJoin,
            },
            Self::SshHostCertificate => Owed {
                step: Step::ResignSshHostCerts,
            },
            Self::SshHostKey => Automatic { by: FirstBoot },
            Self::PrivateKeyFile | Self::ServiceKey => Owed {
                step: Step::DeliverPrivateKey,
            },
            Self::Pkcs12Archive => Owed {
                step: Step::SupplyPkcs12Archive,
            },
            Self::JavaKeystore => Owed {
                step: Step::SupplyJavaKeystore,
            },
            Self::ConfigAgentKey => Owed {
                step: Step::RebootstrapConfigAgent,
            },
            Self::Carriable(m) => match m {
                CarriableMember::IscsiInitiatorName => Automatic { by: FirstBoot },
                CarriableMember::SaltMinionId => Owed {
                    step: Step::RebootstrapConfigAgent,
                },
                CarriableMember::IpaDefaultConf => Owed {
                    step: Step::RealmJoin,
                },
                CarriableMember::Hostname => Automatic { by: Provisioning },
                CarriableMember::Syspurpose => Owed {
                    step: Step::SubscriptionRegister,
                },
                CarriableMember::NvmeHostId => match base {
                    BaseRelease::El10 => Automatic { by: FirmwareUuid },
                    BaseRelease::El9 | BaseRelease::Unmeasured => Owed {
                        step: Step::RegenerateNvmeHostId,
                    },
                },
                CarriableMember::AuthselectSwitchable => Automatic { by: CarriedSetting },
                CarriableMember::GrubTuned => NoNotice,
            },
        }
    }

    /// How refine offers to carry the member. Every withheld member is
    /// `Never`: the snapshot holds no content to ship.
    pub const fn override_level(self) -> OverrideLevel {
        match self {
            Self::Carriable(m) => m.override_level(),
            _ => OverrideLevel::Never,
        }
    }
}

impl Serialize for MachineStateMember {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for MachineStateMember {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        Self::from_name(&name).ok_or_else(|| {
            serde::de::Error::custom(format!("unknown machine-state member: {name:?}"))
        })
    }
}

/// The release of the bootc base the Containerfile builds on, as far as a
/// member's notice depends on it. Only the NVMe host id differs today.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BaseRelease {
    /// A RHEL 9 base, which a RHEL 8 or 9 host resolves to by default.
    /// `nvme-cli`'s install scriptlet writes `/etc/nvme/hostnqn` and
    /// `hostid` when the base is composed, and nothing on a deployed
    /// machine rewrites them, so every machine built from it shares one
    /// NVMe host identity.
    El9,
    /// A RHEL 10 base. It ships no NVMe host id files, and libnvme derives
    /// the identity from each machine's firmware UUID.
    El10,
    /// Any other base, including a derived image or a snapshot with no
    /// target. Not measured, so a member whose notice depends on the
    /// release owes its step: writing a machine's own id is safe whatever
    /// the base does.
    Unmeasured,
}

impl BaseRelease {
    /// The base release for the target image reference, the one the
    /// Containerfile's `FROM` names. Only the repository is read, and all
    /// of it must match: `rhel9/rhel-bootc` or `rhel10/rhel-bootc` on any
    /// registry, or as a short name, tagged or pinned by digest, is that
    /// release's base. Any other repository, a derived image nested under
    /// another path included, is not measured.
    pub fn of_image(image_ref: &str) -> Self {
        let name = image_ref.split('@').next().unwrap_or(image_ref);
        let name = match name.rfind('/') {
            Some(slash) => name[slash..]
                .find(':')
                .map_or(name, |colon| &name[..slash + colon]),
            None => name,
        };
        let repository = match name.split_once('/') {
            Some((host, path)) if is_registry_host(host) => path,
            _ => name,
        };
        match repository {
            RHEL9_BOOTC_REPOSITORY => Self::El9,
            RHEL10_BOOTC_REPOSITORY => Self::El10,
            _ => Self::Unmeasured,
        }
    }
}

/// The RHEL 9 bootc base repository, without its registry.
const RHEL9_BOOTC_REPOSITORY: &str = "rhel9/rhel-bootc";
/// The RHEL 10 bootc base repository, without its registry.
const RHEL10_BOOTC_REPOSITORY: &str = "rhel10/rhel-bootc";

/// Whether an image reference's first path component names a registry
/// rather than the start of the repository, by the container image
/// reference rule: it holds a `.` or a `:` (a domain, a port, an IPv6
/// address), or it is `localhost`.
fn is_registry_host(component: &str) -> bool {
    component.contains(['.', ':']) || component == "localhost"
}

/// How refine offers to carry a member anyway.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverrideLevel {
    /// Not offered: the snapshot holds no content for it.
    Never,
    /// Offered behind a confirmation.
    Warn,
    /// Offered like any other include.
    Plain,
    /// Not offered: the row's disposition offers no decision
    /// ([`crate::types::finding::Disposition::level`]).
    Locked,
}

/// What replaces a machine-state file on a machine deployed from the image.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProvisioningNotice {
    /// The operator runs a step when deploying a machine from the image.
    Owed { step: ProvisioningStep },
    /// Something recreates the file without the operator.
    Automatic { by: RecreatedBy },
    /// Nothing replaces it and nothing needs to.
    None,
}

/// A step the operator owes at provisioning, in the order every surface
/// lists them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProvisioningStep {
    RealmJoin,
    SubscriptionRegister,
    InsightsRegister,
    ResignSshHostCerts,
    DeliverPrivateKey,
    SupplyPkcs12Archive,
    SupplyJavaKeystore,
    RebootstrapConfigAgent,
    RegenerateNvmeHostId,
}

impl ProvisioningStep {
    /// Every step, in declaration order.
    pub const ALL: &'static [ProvisioningStep] = &[
        Self::RealmJoin,
        Self::SubscriptionRegister,
        Self::InsightsRegister,
        Self::ResignSshHostCerts,
        Self::DeliverPrivateKey,
        Self::SupplyPkcs12Archive,
        Self::SupplyJavaKeystore,
        Self::RebootstrapConfigAgent,
        Self::RegenerateNvmeHostId,
    ];

    /// The step as display text.
    pub const fn command(self) -> &'static str {
        match self {
            Self::RealmJoin => "ipa-client-install, realm join or adcli join",
            Self::SubscriptionRegister => "subscription-manager register or rhc connect",
            Self::InsightsRegister => "insights-client --register or rhc connect",
            Self::ResignSshHostCerts => "re-sign the SSH host certificates",
            Self::DeliverPrivateKey => "re-issue the key, or deliver it at deploy time",
            Self::SupplyPkcs12Archive => PKCS12_STEP,
            Self::SupplyJavaKeystore => JAVA_KEYSTORE_STEP,
            Self::RebootstrapConfigAgent => "re-bootstrap the configuration management agent",
            Self::RegenerateNvmeHostId => NVME_HOST_ID_STEP,
        }
    }

    /// The short form the Containerfile and the export header use: the
    /// leading command and its alternatives in brackets.
    pub const fn short(self) -> &'static str {
        match self {
            Self::RealmJoin => "realm join (or ipa-client-install, adcli join)",
            Self::SubscriptionRegister => "subscription-manager register (or rhc connect)",
            Self::InsightsRegister => "insights-client --register (or rhc connect)",
            Self::ResignSshHostCerts => "re-sign the SSH host certificates",
            Self::DeliverPrivateKey => "deliver the private keys at deploy time",
            Self::SupplyPkcs12Archive => {
                "supply the PKCS#12 archives at deploy time (withheld whether or not they \
                 hold a private key, truststores too)"
            }
            Self::SupplyJavaKeystore => {
                "supply the Java keystores at deploy time (withheld whether or not they \
                 hold a private key, truststores too)"
            }
            Self::RebootstrapConfigAgent => "re-bootstrap the configuration management agent",
            Self::RegenerateNvmeHostId => NVME_HOST_ID_STEP,
        }
    }

    /// The leading command alone, for the one-line notice the export
    /// header and the scan's stderr carry. Spelled out per step rather
    /// than cut from [`Self::short`], so no step loses a required write.
    pub const fn leading(self) -> &'static str {
        match self {
            Self::RealmJoin => "realm join",
            Self::SubscriptionRegister => "subscription-manager register",
            Self::InsightsRegister => "insights-client --register",
            Self::ResignSshHostCerts => "re-sign the SSH host certificates",
            Self::DeliverPrivateKey => "deliver the private keys at deploy time",
            Self::SupplyPkcs12Archive => "supply the PKCS#12 archives at deploy time",
            Self::SupplyJavaKeystore => "supply the Java keystores at deploy time",
            Self::RebootstrapConfigAgent => "re-bootstrap the configuration management agent",
            Self::RegenerateNvmeHostId => NVME_HOST_ID_WRITES,
        }
    }
}

/// The PKCS#12 step in full. Every archive is withheld, a truststore
/// holding only certificates included, because an encrypted archive hides
/// whether it holds a key; the operator supplies each one the deployed
/// machine needs.
const PKCS12_STEP: &str = "supply each PKCS#12 archive at deploy time: it is withheld whether \
     or not it holds a private key, so a truststore holding only certificates is left out too";

/// The Java keystore step in full. Every JKS and JCEKS keystore is
/// withheld, a truststore holding only certificates included, because
/// telling the two apart means walking every entry; the operator builds
/// or supplies each one the deployed machine needs.
const JAVA_KEYSTORE_STEP: &str = "supply each Java keystore at deploy time, from a secret or a \
     build step: it is withheld whether or not it holds a private key, so a truststore holding \
     only certificates is left out too";

/// How a machine gets its own NVMe host id: what `nvme-cli`'s install
/// scriptlet runs, on the deployed machine instead of at compose time.
/// `nvme gen-hostnqn` derives the NQN from the machine's firmware UUID.
const NVME_HOST_ID_WRITES: &str =
    "nvme gen-hostnqn > /etc/nvme/hostnqn and its UUID to /etc/nvme/hostid";

/// The NVMe step in full. The base's initramfs carries the base's two
/// files, so an NVMe-oF connection made in early boot would still use the
/// shared id. dracut's `95nvmf` writes `rd.nvmf.hostnqn=` and
/// `rd.nvmf.hostid=` over those files, and a kernel argument given at
/// install wins over the initramfs's own command line.
const NVME_HOST_ID_STEP: &str = "nvme gen-hostnqn > /etc/nvme/hostnqn and its UUID to \
     /etc/nvme/hostid; with NVMe-oF boot, also pass both as rd.nvmf.hostnqn= and \
     rd.nvmf.hostid= kernel arguments at install";

/// What recreates a file without the operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecreatedBy {
    /// A unit creates it when missing.
    FirstBoot,
    /// The installer, cloud-init or DHCP sets it.
    Provisioning,
    /// The tool that wrote it reruns from a setting the image carries.
    CarriedSetting,
    /// Nothing writes it: the identity is derived from the machine's
    /// firmware UUID.
    FirmwareUuid,
}

/// A configuration file the scan found and whose content the snapshot
/// does not hold. Never staged, never included: the type has nowhere to
/// put either.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WithheldConfigEntry {
    /// Normalized absolute path.
    pub path: String,
    /// Which branch found it.
    pub kind: ConfigFileKind,
    #[serde(default)]
    pub package: Option<String>,
    pub member: MachineStateMember,
    /// From stat of the file the path resolves to. `None` when the stat
    /// failed.
    #[serde(default)]
    pub mode: Option<u32>,
    #[serde(default)]
    pub size: Option<u64>,
    /// Hosts that have the path, on a fleet aggregate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aggregate: Option<AggregatePrevalence>,
}

/// An unmanaged file the read gate withheld: an alias or hard link of a
/// withheld member's file, a keytab, a file holding a PEM private key
/// anywhere in its bytes, a DER private key or a PKCS#12 archive. No disposition, so it cannot be included.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WithheldUnmanagedEntry {
    pub path: String,
    pub member: MachineStateMember,
    #[serde(default)]
    pub mode: Option<u32>,
    #[serde(default)]
    pub size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aggregate: Option<AggregatePrevalence>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::os::OsRelease;

    #[test]
    fn every_member_round_trips_as_one_flat_string() {
        let all = MachineStateMember::WITHHELD.iter().copied().chain(
            CarriableMember::ALL
                .iter()
                .copied()
                .map(MachineStateMember::Carriable),
        );
        for member in all {
            let json = serde_json::to_string(&member).unwrap();
            assert_eq!(json, format!("\"{}\"", member.as_str()));
            let back: MachineStateMember = serde_json::from_str(&json).unwrap();
            assert_eq!(back, member);
        }
        for member in CarriableMember::ALL {
            let json = serde_json::to_string(member).unwrap();
            assert_eq!(json, format!("\"{}\"", member.as_str()));
            assert_ne!(member.override_level(), OverrideLevel::Never);
        }
        assert!(serde_json::from_str::<MachineStateMember>("\"no_such\"").is_err());
    }

    #[test]
    fn every_credential_is_never_overridable() {
        for member in MachineStateMember::WITHHELD {
            assert_eq!(member.override_level(), OverrideLevel::Never);
        }
        for member in CarriableMember::ALL {
            assert_ne!(
                MachineStateMember::Carriable(*member).reason(),
                MachineStateReason::HostCredential,
                "a carriable member is never a credential"
            );
        }
    }

    #[test]
    fn withheld_entry_has_nowhere_to_hold_content() {
        let json = r#"{"path":"/etc/krb5.keytab","kind":"unowned","package":null,
            "member":"kerberos_keytab","mode":384,"size":82,"content":"secret"}"#;
        let entry: WithheldConfigEntry = serde_json::from_str(json).unwrap();
        let back = serde_json::to_string(&entry).unwrap();
        assert!(!back.contains("content"));
        assert!(!back.contains("secret"));
        assert_eq!(entry.member, MachineStateMember::KerberosKeytab);
    }

    #[test]
    fn notices_serialize_with_their_kind() {
        let owed = MachineStateMember::KerberosKeytab.notice(BaseRelease::El9);
        assert_eq!(
            serde_json::to_string(&owed).unwrap(),
            r#"{"kind":"owed","step":"realm_join"}"#
        );
        let auto = MachineStateMember::Carriable(CarriableMember::IscsiInitiatorName)
            .notice(BaseRelease::El9);
        assert_eq!(
            serde_json::to_string(&auto).unwrap(),
            r#"{"kind":"automatic","by":"first_boot"}"#
        );
    }

    fn os(id: &str, version_id: &str) -> OsRelease {
        OsRelease {
            id: id.into(),
            version_id: version_id.into(),
            ..Default::default()
        }
    }

    #[test]
    fn the_base_release_follows_the_target_images_repository() {
        let cases = [
            ("registry.redhat.io/rhel9/rhel-bootc:9.6", BaseRelease::El9),
            ("registry.redhat.io/rhel9/rhel-bootc:9.8", BaseRelease::El9),
            (
                "registry.redhat.io/rhel10/rhel-bootc:10.2",
                BaseRelease::El10,
            ),
            (
                "registry.redhat.io/rhel10/rhel-bootc@sha256:0123456789abcdef",
                BaseRelease::El10,
            ),
            (
                "mirror.example.com:5000/rhel9/rhel-bootc:9.6",
                BaseRelease::El9,
            ),
            (
                "registry.redhat.io/rhel11/rhel-bootc:11.0",
                BaseRelease::Unmeasured,
            ),
            (
                "registry.redhat.io/rhel9/rhel-bootc-extra:9.6",
                BaseRelease::Unmeasured,
            ),
            (
                "quay.io/centos-bootc/centos-bootc:stream10",
                BaseRelease::Unmeasured,
            ),
            ("quay.io/fedora/fedora-bootc:44", BaseRelease::Unmeasured),
            ("quay.io/example/base:latest", BaseRelease::Unmeasured),
            (
                "quay.io/example/base@sha256:0123456789abcdef",
                BaseRelease::Unmeasured,
            ),
            // Any registry: localhost, a port, an IPv6 host, uppercase host
            // and tag, or no tag at all.
            ("localhost/rhel10/rhel-bootc:10.2", BaseRelease::El10),
            ("[fd00::1]:5000/rhel9/rhel-bootc:9.6", BaseRelease::El9),
            (
                "REGISTRY.REDHAT.IO/rhel9/rhel-bootc:LATEST",
                BaseRelease::El9,
            ),
            ("registry.redhat.io/rhel10/rhel-bootc", BaseRelease::El10),
            (
                "registry.redhat.io/RHEL9/rhel-bootc:9.6",
                BaseRelease::Unmeasured,
            ),
            // A short name is the same repository on whichever registry
            // the search list resolves it to.
            ("rhel9/rhel-bootc:9.8", BaseRelease::El9),
            ("rhel-bootc:9.8", BaseRelease::Unmeasured),
            // A nested path is another repository, a derived image here,
            // however it ends.
            (
                "registry.example/team/rhel10/rhel-bootc:derived",
                BaseRelease::Unmeasured,
            ),
            ("quay.io/org/rhel9/rhel-bootc", BaseRelease::Unmeasured),
            ("team/rhel10/rhel-bootc:derived", BaseRelease::Unmeasured),
            (
                "localhost:5000/team/rhel9/rhel-bootc@sha256:0123456789abcdef",
                BaseRelease::Unmeasured,
            ),
        ];
        for (image, expected) in cases {
            assert_eq!(BaseRelease::of_image(image), expected, "{image}");
        }
    }

    /// The default target for a RHEL host maps to the release its
    /// Containerfile builds on: RHEL 8 has no bootc base and resolves to
    /// the RHEL 9 one.
    #[test]
    fn a_default_target_maps_to_the_release_it_resolves_to() {
        let cases = [
            ("8.10", BaseRelease::El9),
            ("9.8", BaseRelease::El9),
            ("10.2", BaseRelease::El10),
        ];
        for (version, expected) in cases {
            let target =
                crate::baseline::resolve_base_image(&os("rhel", version), None, None, None)
                    .expect("a RHEL host resolves");
            assert_eq!(
                BaseRelease::of_image(&target.image_ref),
                expected,
                "{version}: {}",
                target.image_ref
            );
        }
    }

    /// The export's one-line notice keeps both NVMe writes, and the full
    /// step tells an NVMe-oF boot setup to give early boot the same id.
    #[test]
    fn the_nvme_step_names_both_writes_and_early_boot() {
        let step = ProvisioningStep::RegenerateNvmeHostId;
        for text in [step.command(), step.short(), step.leading()] {
            assert!(text.contains("/etc/nvme/hostnqn"), "{text}");
            assert!(text.contains("/etc/nvme/hostid"), "{text}");
        }
        for text in [step.command(), step.short()] {
            assert!(text.contains("rd.nvmf.hostnqn="), "{text}");
            assert!(text.contains("rd.nvmf.hostid="), "{text}");
        }
    }

    /// A step's leading command is its short form without the
    /// alternatives in brackets, and never empty.
    #[test]
    fn every_leading_command_starts_its_short_form() {
        for step in ProvisioningStep::ALL {
            let leading = step.leading();
            assert!(!leading.is_empty(), "{step:?}");
            assert!(step.short().starts_with(leading), "{step:?}");
            assert!(!leading.contains(" ("), "{step:?}: {leading}");
        }
    }

    /// The RHEL 9 base bakes one NVMe host id into every machine, so a
    /// machine owes its own; RHEL 10 derives it from the firmware. No other
    /// member's notice depends on the release.
    #[test]
    fn the_nvme_host_id_is_owed_unless_the_base_derives_it() {
        let nvme = MachineStateMember::Carriable(CarriableMember::NvmeHostId);
        let owed = ProvisioningNotice::Owed {
            step: ProvisioningStep::RegenerateNvmeHostId,
        };
        assert_eq!(nvme.notice(BaseRelease::El9), owed);
        assert_eq!(nvme.notice(BaseRelease::Unmeasured), owed);
        assert_eq!(
            nvme.notice(BaseRelease::El10),
            ProvisioningNotice::Automatic {
                by: RecreatedBy::FirmwareUuid
            }
        );
        let others = MachineStateMember::WITHHELD.iter().copied().chain(
            CarriableMember::ALL
                .iter()
                .copied()
                .map(MachineStateMember::Carriable),
        );
        for member in others.filter(|m| *m != nvme) {
            let notice = member.notice(BaseRelease::El9);
            assert_eq!(member.notice(BaseRelease::El10), notice, "{member:?}");
            assert_eq!(member.notice(BaseRelease::Unmeasured), notice, "{member:?}");
        }
        assert!(
            ProvisioningStep::RegenerateNvmeHostId
                .command()
                .starts_with("nvme gen-hostnqn")
        );
    }
}
