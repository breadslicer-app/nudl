use super::*;

fn a1() -> SlicingParams {
    // The A1's 0.4 nozzle: 0.08..0.28 mm, 0.2 mm layers, 0.2 mm first layer.
    SlicingParams { layer_height: 0.2, first_object_layer_height: 0.2, min_layer_height: 0.08, max_layer_height: 0.28, object_height: 20.0 }
}

#[test]
fn ranges_profile_is_bambus() {
    let p = a1();
    // No ranges: the first layer, then the layer height to the top.
    assert_eq!(layer_height_profile_from_ranges(&p, &[]), vec![0.0, 0.2, 20.0, 0.2]);
    assert!(check_object_layers_fixed(&p, &layer_height_profile_from_ranges(&p, &[])));
    let r = [LayerHeightRange { min_z: 5.0, max_z: 8.0, height: 0.1 }];
    let prof = layer_height_profile_from_ranges(&p, &r);
    assert_eq!(prof, vec![0.0, 0.2, 5.0, 0.2, 5.0, 0.1, 8.0, 0.1, 8.0, 0.2, 20.0, 0.2]);
    assert!(!check_object_layers_fixed(&p, &prof));
}

#[test]
fn an_own_profile_is_kept_only_when_it_fits() {
    let p = a1();
    let own = [0.0, 0.2, 0.2, 0.2, 0.2, 0.12, 20.0, 0.2];
    assert_eq!(update_layer_height_profile(&p, &own, &[]), (own.to_vec(), false));
    // Not reaching the top, an odd count, a wrong first layer: the plain one.
    let plain = layer_height_profile_from_ranges(&p, &[]);
    assert_eq!(update_layer_height_profile(&p, &[0.0, 0.2, 0.2, 0.2, 10.0, 0.2], &[]), (plain.clone(), false));
    assert_eq!(update_layer_height_profile(&p, &own[..7], &[]), (plain.clone(), false));
    assert_eq!(update_layer_height_profile(&p, &[0.0, 0.16, 0.2, 0.2, 20.0, 0.2], &[]), (plain.clone(), false));
    // A height past the nozzle's limits: reset, and said.
    assert_eq!(update_layer_height_profile(&p, &[0.0, 0.2, 0.2, 0.2, 20.0, 0.3], &[]), (plain, true));
}

#[test]
fn layers_follow_the_profile() {
    let p = a1();
    let layers = generate_object_layers(&p, &[0.0, 0.2, 0.2, 0.2, 0.2, 0.1, 20.0, 0.1]);
    assert_eq!(layers.len(), 1 + 198);
    assert!((layers[1].height() - 0.1).abs() < 1e-9);
    assert!((layers.last().unwrap().top - 20.0).abs() < 1e-6);
}

#[test]
fn smoothing_keeps_the_first_layer_and_the_limits() {
    let p = a1();
    let mut prof = vec![0.0, 0.2, 0.2, 0.2];
    let mut z = 0.2;
    for k in 0..60 {
        let h = if k % 10 < 5 { 0.08 } else { 0.28 };
        prof.push(z);
        prof.push(h);
        z += h;
    }
    let s = smooth_height_profile(&prof, &p, SMOOTH_RADIUS, false);
    assert_eq!(s.len(), prof.len());
    assert_eq!(&s[..4], &prof[..4]);
    assert!(s.iter().skip(1).step_by(2).all(|&h| (0.08..=0.28).contains(&h)));
    let kept = smooth_height_profile(&prof, &p, 3, true);
    assert!(kept.iter().zip(&prof).skip(1).step_by(2).all(|(a, b)| a <= b));
}

#[test]
fn a_stroke_changes_the_band_only() {
    let p = a1();
    let mut prof = layer_height_profile_from_ranges(&p, &[]);
    adjust_layer_height_profile(&p, &mut prof, 10.0, 0.05, 2.0, LayerHeightEditAction::Increase);
    let at = |prof: &[f64], z: f64| {
        let i = prof.chunks(2).position(|c| c[0] > z).unwrap() - 1;
        prof[2 * i + 1]
    };
    assert!((at(&prof, 10.0) - 0.25).abs() < 1e-9, "{prof:?}");
    assert!((at(&prof, 5.0) - 0.2).abs() < 1e-9);
    assert!((prof[prof.len() - 2] - 20.0).abs() < 1e-9);
    // Within the first layer nothing happens.
    let before = prof.clone();
    adjust_layer_height_profile(&p, &mut prof, 0.1, 0.05, 2.0, LayerHeightEditAction::Increase);
    assert_eq!(prof, before);
}
