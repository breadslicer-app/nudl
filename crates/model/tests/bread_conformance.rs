//! bread-format's conformance files (spec v3, `tests/data/bread-conformance`)
//! as nudl opens and saves them: every valid file nudl prints from saves back
//! as the same bytes, the edits SPEC §7.4 forbids a program are the ones the
//! check nudl runs before saving refuses, and nudl's own edits of the shared
//! file keep what other programs own byte for byte.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use bread_format::{Editor, Remap, check_edit, check_edit_remapped, read_file};
use nudl_model::bread::{BreadLoad, SaveInput, read_bread_owned, save_bread_bytes};
use nudl_model::plates::PlateInfo;

fn data() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/bread-conformance")
}

fn open(bytes: Vec<u8>) -> Result<BreadLoad, nudl_model::LoadError> {
    let mut l = read_bread_owned(bytes, None, "conformance", [128.0, 128.0])?;
    for o in &mut l.objects {
        o.settle_bread();
    }
    Ok(l)
}

fn save(l: &BreadLoad) -> Vec<u8> {
    let origin = l.objects.iter().find_map(|o| o.bread.as_ref().map(|b| Arc::clone(&b.origin)));
    save_bread_bytes(&SaveInput { objects: &l.objects, plates: &[PlateInfo::default()], origin: origin.as_ref() })
        .expect("it saves")
        .bytes
}

/// Each chunk's tag and raw bytes (header included), from the headers.
fn chunks(bytes: &[u8]) -> Vec<([u8; 4], Vec<u8>)> {
    let mut out = Vec::new();
    let mut at = 10;
    while at < bytes.len() {
        let stored = u64::from_le_bytes(bytes[at + 14..at + 22].try_into().unwrap()) as usize;
        let end = at + 26 + stored;
        out.push((bytes[at..at + 4].try_into().unwrap(), bytes[at..end].to_vec()));
        at = end;
    }
    out
}

fn tagged(bytes: &[u8], tag: &[u8; 4]) -> Vec<Vec<u8>> {
    chunks(bytes).into_iter().filter(|(t, _)| t == tag).map(|(_, b)| b).collect()
}

#[test]
fn every_valid_file_saves_back_as_it_was() {
    let mut opened = 0;
    for entry in std::fs::read_dir(data().join("valid")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "bread") {
            continue;
        }
        let bytes = std::fs::read(&path).unwrap();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        match open(bytes.clone()) {
            Ok(l) => {
                opened += 1;
                let saved = save(&l);
                let v1_paint = chunks(&bytes).iter().any(|(t, b)| t == b"SURF" && u16::from_le_bytes([b[4], b[5]]) == 1);
                if v1_paint {
                    // Paint that named no program is given its owner: the
                    // surface chunk alone changes.
                    for (tag, raw) in chunks(&bytes).into_iter().filter(|(t, _)| t != b"SURF") {
                        assert!(tagged(&saved, &tag).contains(&raw), "{name}: {}", String::from_utf8_lossy(&tag));
                    }
                    let (before, after) = (read_file(bytes.as_slice()).unwrap(), read_file(saved.as_slice()).unwrap());
                    check_edit(&before, &after, Editor::Program("nudl")).unwrap();
                } else {
                    assert!(saved == bytes, "{name} saves back as other bytes");
                }
            }
            // Only a file with nothing to print may be refused.
            Err(e) => assert!(e.to_string().contains("no model to print"), "{name}: {e}"),
        }
    }
    assert!(opened >= 20, "{opened}");
}

#[test]
fn the_edits_nudl_may_not_make_are_the_ones_its_check_refuses() {
    for entry in std::fs::read_dir(data().join("edits")).unwrap() {
        let dir = entry.unwrap().path();
        let case: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("case.json")).unwrap()).unwrap();
        let original_bytes = std::fs::read(dir.join("original.bread")).unwrap();
        let original = read_file(original_bytes.as_slice()).unwrap();
        let edited = read_file(std::fs::read(dir.join("edited.bread")).unwrap().as_slice()).unwrap();
        let allowed = case["allowed"].as_bool().unwrap();
        // The check nudl runs before every save (as the editor the case
        // names) lets exactly the allowed edits through.
        let editor = match case["editor"]["program"].as_str() {
            Some(p) => Editor::Program(p),
            None => Editor::MeshRepair,
        };
        assert_eq!(check_edit(&original, &edited, editor).is_ok(), allowed, "{}", dir.display());
        // Opened in nudl and saved unchanged: the same bytes.
        let l = open(original_bytes.clone()).unwrap();
        assert!(save(&l) == original_bytes, "{} saves back as other bytes", dir.display());
    }
}

#[test]
fn nudls_edits_of_the_shared_file_keep_what_others_own() {
    // Every case starts from the same file: a hollowed model with
    // Breadslicer's supports, paint of both, nudl's enforcer and settings, a
    // thumbnail and a private chunk.
    let bytes = std::fs::read(data().join("edits/program-changes-what-is-shared/original.bread")).unwrap();
    let original = read_file(bytes.as_slice()).unwrap();
    let theirs = [b"THMB", b"PROJ", b"SUPP", b"HOLW", b"SPRV", b"META", b"ROLE", b"MESH", b"xmpl"];

    // Moved and turned: the scene and nudl's own entries change.
    let mut l = open(bytes.clone()).unwrap();
    assert_eq!(l.objects.len(), 1);
    l.objects[0].placement.position[0] += 12.5;
    l.objects[0].placement.rotate(&nudl_model::rotation_from_euler_deg([0.0, 0.0, 30.0]));
    let saved = save(&l);
    for tag in theirs {
        assert_eq!(tagged(&saved, tag), tagged(&bytes, tag), "{}", String::from_utf8_lossy(tag));
    }
    let after = read_file(saved.as_slice()).unwrap();
    check_edit(&original, &after, Editor::Program("nudl")).unwrap();
    assert_eq!(after.surface, original.surface, "the paint of both programs");
    assert_eq!(after.volumes, original.volumes, "nudl's enforcer, in the leaf's space");
    let back = open(saved).unwrap();
    assert_eq!(back.objects[0].volumes.len(), 1);

    // The model deleted: its supports, hollow and every entry about it go.
    // No index left names another part, so the private chunk stays.
    let origin = original_origin(&bytes);
    let saved = save_bread_bytes(&SaveInput { objects: &[], plates: &[], origin: Some(&origin) }).unwrap().bytes;
    let after = read_file(saved.as_slice()).unwrap();
    assert!(after.scene.nodes.is_empty() && after.surface.is_empty() && after.volumes.is_empty() && after.supports.is_empty());
    assert_eq!(tagged(&saved, b"xmpl"), tagged(&bytes, b"xmpl"));
    let remap = Remap { nodes: vec![None; original.scene.nodes.len()], meshes: vec![None; original.scene.meshes.len()] };
    check_edit_remapped(&original, &after, Editor::Program("nudl"), &remap).unwrap();
    assert_eq!(tagged(&saved, b"PROJ"), tagged(&bytes, b"PROJ"));
}

fn original_origin(bytes: &[u8]) -> Arc<nudl_model::bread::BreadOrigin> {
    let l = open(bytes.to_vec()).unwrap();
    Arc::clone(&l.objects[0].bread.as_ref().unwrap().origin)
}
