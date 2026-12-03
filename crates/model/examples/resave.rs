//! Opens a model as the app does and saves it back as nudl's 3MF project
//! (`save_project`), to check what Bambu Studio reads from nudl's file:
//! `cargo run --profile quick-release -p nudl-model --example resave -- <in> <out.3mf>`.

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let [_, input, output] = &args[..] else {
        eprintln!("usage: resave <in> <out.3mf>");
        std::process::exit(2);
    };
    let objects = nudl_model::load_objects(std::path::Path::new(input), [128.0, 128.0]).expect("load");
    for o in &objects {
        println!("{}: {} profile values", o.name, o.layer_height_profile.len());
    }
    nudl_model::save_project(&objects, std::path::Path::new(output)).expect("save");
}
