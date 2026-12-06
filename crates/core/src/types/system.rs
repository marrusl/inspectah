use crate::types::completeness::SourceSystemKind;
use crate::types::os::{OsRelease, OstreeVariant};

pub type ImageRef = String;

/// What we're inspecting. Each variant carries exactly the data
/// its inspectors need. NOT serialized to snapshot JSON — constructed
/// from snapshot fields during pipeline processing.
#[derive(Debug, Clone, PartialEq)]
pub enum SourceSystem {
    PackageBased {
        os_release: OsRelease,
    },
    RpmOstree {
        os_release: OsRelease,
        variant: OstreeVariant,
        base_image: Option<ImageRef>,
    },
    Bootc {
        os_release: OsRelease,
        booted_image: ImageRef,
        staged_image: Option<ImageRef>,
    },
}

/// Migration target. Always bootc-based.
#[derive(Debug, Clone, PartialEq)]
pub enum TargetSystem {
    BootcImage { image_ref: ImageRef },
    CustomImage { image_ref: ImageRef, base: ImageRef },
}

impl SourceSystem {
    pub fn kind(&self) -> SourceSystemKind {
        match self {
            SourceSystem::PackageBased { .. } => SourceSystemKind::PackageBased,
            SourceSystem::RpmOstree { .. } => SourceSystemKind::RpmOstree,
            SourceSystem::Bootc { .. } => SourceSystemKind::Bootc,
        }
    }

    pub fn os_release(&self) -> &OsRelease {
        match self {
            Self::PackageBased { os_release, .. }
            | Self::RpmOstree { os_release, .. }
            | Self::Bootc { os_release, .. } => os_release,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::completeness::SourceSystemKind;
    use crate::types::os::OsRelease;

    #[test]
    fn test_source_system_kind_derivation() {
        let pkg = SourceSystem::PackageBased {
            os_release: OsRelease::default(),
        };
        assert_eq!(pkg.kind(), SourceSystemKind::PackageBased);

        let ostree = SourceSystem::RpmOstree {
            os_release: OsRelease::default(),
            variant: crate::types::os::OstreeVariant::Silverblue,
            base_image: None,
        };
        assert_eq!(ostree.kind(), SourceSystemKind::RpmOstree);

        let bootc = SourceSystem::Bootc {
            os_release: OsRelease::default(),
            booted_image: "registry.example.com/rhel:9".into(),
            staged_image: None,
        };
        assert_eq!(bootc.kind(), SourceSystemKind::Bootc);
    }

    #[test]
    fn test_bootc_source_booted_only() {
        let source = SourceSystem::Bootc {
            os_release: OsRelease::default(),
            booted_image: "registry.redhat.io/rhel9/rhel-bootc:9.4".into(),
            staged_image: Some("registry.redhat.io/rhel9/rhel-bootc:9.5".into()),
        };
        if let SourceSystem::Bootc {
            booted_image,
            staged_image,
            ..
        } = &source
        {
            assert!(!booted_image.is_empty());
            assert!(staged_image.is_some());
        }
    }
}
