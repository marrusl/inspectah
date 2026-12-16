#[test]
fn omitted_include_defaults_to_true() {
    let json = r#"{"schema_version": 39, "rpm": {"packages_added": [{"name": "httpd", "arch": "x86_64", "state": "added"}]}}"#;
    let snap = inspectah_refine::normalize::load_for_refine(&crate::own_base::own_base_json(json))
        .unwrap();
    assert!(
        snap.rpm.as_ref().unwrap().packages_added[0]
            .disposition
            .is_included(),
        "omitted include must default to true"
    );
}

#[test]
fn explicit_false_preserved() {
    let json = r#"{"schema_version": 39, "rpm": {"packages_added": [{"name": "httpd", "arch": "x86_64", "state": "added", "disposition": {"kind": "decided", "include": false, "edited": false}}]}}"#;
    let snap = inspectah_refine::normalize::load_for_refine(&crate::own_base::own_base_json(json))
        .unwrap();
    assert!(
        !snap.rpm.as_ref().unwrap().packages_added[0]
            .disposition
            .is_included(),
        "explicit include: false must be preserved"
    );
}

#[test]
fn explicit_true_preserved() {
    let json = r#"{"schema_version": 39, "rpm": {"packages_added": [{"name": "httpd", "arch": "x86_64", "state": "added", "disposition": {"kind": "decided", "include": true, "edited": false}}]}}"#;
    let snap = inspectah_refine::normalize::load_for_refine(&crate::own_base::own_base_json(json))
        .unwrap();
    assert!(
        snap.rpm.as_ref().unwrap().packages_added[0]
            .disposition
            .is_included()
    );
}

#[test]
fn omitted_config_include_defaults_to_true() {
    let json = r#"{"schema_version": 39, "config": {"files": [{"path": "/etc/httpd/conf/httpd.conf", "kind": "rpm_owned_modified", "category": "other"}]}}"#;
    let snap = inspectah_refine::normalize::load_for_refine(&crate::own_base::own_base_json(json))
        .unwrap();
    assert!(
        snap.config.as_ref().unwrap().files[0]
            .disposition
            .is_included(),
        "omitted config include must default to true"
    );
}

#[test]
fn explicit_config_false_preserved() {
    let json = r#"{"schema_version": 39, "config": {"files": [{"path": "/etc/httpd/conf/httpd.conf", "kind": "rpm_owned_modified", "category": "other", "disposition": {"kind": "decided", "include": false, "edited": false}}]}}"#;
    let snap = inspectah_refine::normalize::load_for_refine(&crate::own_base::own_base_json(json))
        .unwrap();
    assert!(
        !snap.config.as_ref().unwrap().files[0]
            .disposition
            .is_included(),
        "explicit config include: false must be preserved"
    );
}

#[test]
fn base_image_only_include_false_preserved() {
    let json = r#"{"schema_version": 39, "rpm": {"packages_added": [], "base_image_only": [{"name": "kernel", "arch": "x86_64", "state": "base_image_only", "disposition": {"kind": "decided", "include": false, "edited": false}}]}}"#;
    let snap = inspectah_refine::normalize::load_for_refine(&crate::own_base::own_base_json(json))
        .unwrap();
    assert!(
        !snap.rpm.as_ref().unwrap().base_image_only[0]
            .disposition
            .is_included()
    );
}

#[test]
fn base_image_only_omitted_include_defaults_true() {
    let json = r#"{"schema_version": 39, "rpm": {"packages_added": [], "base_image_only": [{"name": "kernel", "arch": "x86_64", "state": "base_image_only"}]}}"#;
    let snap = inspectah_refine::normalize::load_for_refine(&crate::own_base::own_base_json(json))
        .unwrap();
    assert!(
        snap.rpm.as_ref().unwrap().base_image_only[0]
            .disposition
            .is_included(),
        "omitted base_image_only include must default to true"
    );
}

#[test]
fn mixed_present_and_absent_includes() {
    let json = r#"{"schema_version": 39, "rpm": {"packages_added": [
        {"name": "httpd", "arch": "x86_64", "state": "added", "disposition": {"kind": "decided", "include": false, "edited": false}},
        {"name": "vim", "arch": "x86_64", "state": "added", "disposition": {"kind": "decided", "include": true, "edited": false}},
        {"name": "curl", "arch": "x86_64", "state": "added"}
    ]}}"#;
    let snap = inspectah_refine::normalize::load_for_refine(&crate::own_base::own_base_json(json))
        .unwrap();
    let pkgs = &snap.rpm.as_ref().unwrap().packages_added;
    assert!(
        !pkgs[0].disposition.is_included(),
        "httpd: explicit false preserved"
    );
    assert!(
        pkgs[1].disposition.is_included(),
        "vim: explicit true preserved"
    );
    assert!(
        pkgs[2].disposition.is_included(),
        "curl: omitted defaulted to true"
    );
}

#[test]
fn empty_snapshot_loads() {
    let json = r#"{"schema_version": 39}"#;
    let snap = inspectah_refine::normalize::load_for_refine(&crate::own_base::own_base_json(json))
        .unwrap();
    assert!(snap.rpm.is_none());
    assert!(snap.config.is_none());
}

#[test]
fn reject_below_floor_schema() {
    let json = r#"{"schema_version": 16}"#;
    let result =
        inspectah_refine::normalize::load_for_refine(&crate::own_base::own_base_json(json));
    assert!(result.is_err(), "schema_version 16 must be rejected");
}

#[test]
fn reject_future_schema() {
    let json = r#"{"schema_version": 999}"#;
    let result =
        inspectah_refine::normalize::load_for_refine(&crate::own_base::own_base_json(json));
    assert!(result.is_err(), "schema_version 999 must be rejected");
}

#[test]
fn snapshot_with_all_sections_roundtrip() {
    let json = r#"{"schema_version": 39, "rpm": {"packages_added": [
        {"name": "httpd", "arch": "x86_64", "state": "added", "disposition": {"kind": "decided", "include": true, "edited": false}},
        {"name": "vim", "arch": "x86_64", "state": "added", "disposition": {"kind": "decided", "include": true, "edited": false}}
    ], "base_image_only": [
        {"name": "kernel", "arch": "x86_64", "state": "base_image_only", "disposition": {"kind": "decided", "include": false, "edited": false}}
    ]}, "config": {"files": [
        {"path": "/etc/httpd/conf/httpd.conf", "kind": "rpm_owned_modified", "category": "other", "disposition": {"kind": "decided", "include": true, "edited": false}}
    ]}}"#;
    let snap = inspectah_refine::normalize::load_for_refine(&crate::own_base::own_base_json(json))
        .unwrap();
    let rpm = snap.rpm.as_ref().unwrap();
    assert!(rpm.packages_added[0].disposition.is_included());
    assert!(rpm.packages_added[1].disposition.is_included());
    assert!(!rpm.base_image_only[0].disposition.is_included());
    assert!(
        snap.config.as_ref().unwrap().files[0]
            .disposition
            .is_included()
    );
}
