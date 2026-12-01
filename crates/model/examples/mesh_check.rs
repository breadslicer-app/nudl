//! What the slicer's gate finds in model files, as they load (before any
//! repair), and how long opening them takes with and without the repair:
//! `cargo run --profile quick-release -p nudl-model --example mesh_check --
//! [--caliper] <model>...`.

use std::time::Instant;

use sc_mesh_core::indexed_mesh::validated::MeshEdgeManifoldError;

fn main() {
    let mut caliper = false;
    let mut files = Vec::new();
    for a in std::env::args().skip(1) {
        if a == "--caliper" {
            caliper = true;
        } else {
            files.push(std::path::PathBuf::from(a));
        }
    }
    for f in &files {
        let t = Instant::now();
        let loaded = sc_mesh_formats::load_mesh_from_path(f, None, None).expect("load");
        let mesh = loaded.graph.merge_meshes().expect("merge").expect("a mesh");
        let load_ms = t.elapsed().as_secs_f64() * 1000.0;
        let t = Instant::now();
        let verdict = match mesh.validate_vertices() {
            Err(e) => format!("{} bad vertices", e.len()),
            Ok(()) => match mesh.validated_faces() {
                Err(e) => format!("{} bad faces (first: {})", e.len(), e[0]),
                Ok(faces) => match faces.validate_edge_manifold() {
                    Ok(()) => "closed and manifold".to_owned(),
                    Err(errors) => {
                        let (mut open, mut many, mut flipped, mut four) = (0, 0, 0, 0);
                        for e in &errors {
                            match e {
                                MeshEdgeManifoldError::BoundaryEdge { .. } => open += 1,
                                MeshEdgeManifoldError::NonManifoldEdge { face_indices, .. } => {
                                    many += 1;
                                    if face_indices.len() == 4 {
                                        four += 1;
                                    }
                                }
                                MeshEdgeManifoldError::InconsistentWindingOrder { .. } => flipped += 1,
                                MeshEdgeManifoldError::EmptyMesh => {}
                            }
                        }
                        format!("{open} open edges, {many} edges of 3+ faces ({four} of 4), {flipped} flipped")
                    }
                },
            },
        };
        let check_ms = t.elapsed().as_secs_f64() * 1000.0;
        let sliceable = mesh.is_sliceable();
        nudl_model::use_caliper(caliper);
        let t = Instant::now();
        let objects = nudl_model::load_objects(f, [128.0, 128.0]).expect("load objects");
        let open_ms = t.elapsed().as_secs_f64() * 1000.0;
        let repaired = objects.iter().filter(|o| o.repaired.is_some()).count();
        println!(
            "{}: {} faces; {verdict}; sliceable as is: {sliceable}; read {load_ms:.0} ms, gate {check_ms:.0} ms; opened{} in {open_ms:.0} ms, {repaired} repaired {:?}",
            f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            mesh.faces().len(),
            if caliper { " with Caliper" } else { "" },
            objects.first().and_then(|o| o.repaired.as_ref()),
        );
    }
}
