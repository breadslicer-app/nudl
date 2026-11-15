//! The Bambu Studio oracle must pass the check (no false alarms on the
//! reference). Skipped when `.local/oracle` is absent.

use std::path::PathBuf;

#[test]
fn bambu_oracle_passes_the_check() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/oracle/benchy/oracle.gcode.3mf");
    if !path.exists() {
        eprintln!("skipped: no oracle at {}", path.display());
        return;
    }
    let report = nudl_check::check_file(&path).expect("check");
    assert!(report.passes(), "{:#?}", report.issues);
    assert_eq!(report.gcode.change_layer_count, 240);
    let pkg = report.package.expect("package");
    assert!(pkg.md5_ok);
}
