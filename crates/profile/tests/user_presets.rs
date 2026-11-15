//! Bambu Studio user presets: found before the system profiles, inheriting
//! them by name, as Bambu Studio resolves them.

use std::path::{Path, PathBuf};

use nudl_profile::{Kind, VendorDir};

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    std::fs::write(path, text).expect("write");
}

fn fixture(tag: &str) -> (PathBuf, PathBuf) {
    let root = std::env::temp_dir().join(format!("nudl-user-presets-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let system = root.join("system");
    let user = root.join("user").join("123");
    write(
        &system.join("process").join("base.json"),
        r#"{"name": "base", "from": "system", "wall_loops": "2", "wall_sequence": "inner wall/outer wall",
            "compatible_printers": ["Bambu Lab A1 0.4 nozzle"]}"#,
    );
    write(
        &system.join("process").join("0.20mm Standard @BBL A1.json"),
        r#"{"name": "0.20mm Standard @BBL A1", "inherits": "base", "layer_height": "0.2"}"#,
    );
    write(
        &user.join("process").join("Mine.json"),
        r#"{"name": "Mine", "from": "User", "inherits": "0.20mm Standard @BBL A1",
            "wall_sequence": "outer wall/inner wall", "version": "2.2.0.4"}"#,
    );
    // A user preset with the name of the system profile it inherits.
    write(
        &user.join("process").join("base.json"),
        r#"{"name": "base", "from": "User", "inherits": "base", "wall_loops": "3"}"#,
    );
    (root, user)
}

#[test]
fn user_preset_inherits_the_system_profile() {
    let (root, user) = fixture("inherit");
    let v = VendorDir::new(root.join("system")).with_user(vec![user]);
    let raw = v.flatten(Kind::Process, "Mine").expect("flatten");
    assert_eq!(raw.str("wall_sequence"), Some("outer wall/inner wall"));
    assert_eq!(raw.str("layer_height"), Some("0.2"));
    assert_eq!(raw.str("name"), Some("Mine"));
    assert!(raw.get("from").is_none() && raw.get("inherits").is_none());
    assert!(v.is_user_preset(Kind::Process, "Mine"));
    assert!(!v.is_user_preset(Kind::Process, "0.20mm Standard @BBL A1"));
    assert_eq!(v.user_presets(Kind::Process), ["Mine", "base"]);
    let compat = v.inherited_value(Kind::Process, "Mine", "compatible_printers").expect("inherited");
    assert_eq!(compat[0], "Bambu Lab A1 0.4 nozzle");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn user_preset_named_as_its_parent_is_no_cycle() {
    let (root, user) = fixture("same-name");
    let v = VendorDir::new(root.join("system")).with_user(vec![user]);
    let raw = v.flatten(Kind::Process, "base").expect("flatten");
    assert_eq!(raw.str("wall_loops"), Some("3"));
    assert_eq!(raw.str("wall_sequence"), Some("inner wall/outer wall"));
    // System profiles inherit system profiles only.
    let std_raw = v.flatten(Kind::Process, "0.20mm Standard @BBL A1").expect("flatten");
    assert_eq!(std_raw.str("wall_loops"), Some("2"));
    let _ = std::fs::remove_dir_all(root);
}
