//! Lists the non-printing volumes and settings regions nudl reads from a
//! 3MF (Bambu's modifiers, negative and support volumes, objects' settings
//! and layer ranges): `cargo run -p nudl-model --example volumes -- <file.3mf>`.

fn main() {
    let Some(path) = std::env::args().nth(1) else {
        eprintln!("usage: volumes <file.3mf>");
        std::process::exit(2);
    };
    let path = std::path::Path::new(&path);
    match nudl_model::volumes::read_3mf_settings(path) {
        Some(objects) => {
            for (i, o) in objects.iter().enumerate() {
                println!("object {i}: settings {:?}", o.settings);
                for p in &o.parts {
                    println!("  part {:?} {:?}: {:?}", p.kind, p.name, p.settings);
                }
                for r in &o.layer_ranges {
                    println!("  layers {}..{} mm: {:?}", r.min_z, r.max_z, r.settings);
                }
            }
        }
        None => println!("no Bambu settings"),
    }
    match nudl_model::load_on_bed_volumes(path, (128.0, 128.0)) {
        Ok(m) => {
            println!("printed: {} faces in {} parts", m.mesh.faces().len(), m.parts.len());
            for v in &m.volumes {
                let shape = match &v.shape {
                    nudl_model::BedShape::Mesh(mesh) => format!("mesh of {} faces", mesh.faces().len()),
                    nudl_model::BedShape::Prism { min_z, max_z, .. } => format!("prism over z {min_z:.2}..{max_z:.2}"),
                };
                println!("  {:?} {:?}: {shape}, {:?}", v.kind, v.name, v.settings);
            }
            for (name, keys) in &m.object_only {
                println!("  {name}: per-object only {keys:?}");
            }
        }
        Err(e) => println!("cannot load: {e}"),
    }
}
