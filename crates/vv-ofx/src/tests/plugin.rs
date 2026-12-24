use super::*;
use crate::ParamKind;
use crate::testing::fixture_bundle;

const INFO: InstanceInfo = InstanceInfo {
    width: 5,
    height: 3,
    frame_rate: 25.0,
    duration: 100.0,
};

fn plugin(name: &str) -> Plugin {
    let id = format!("org.venturi.fixture.{name}");
    Plugin::load_bundle(&fixture_bundle())
        .unwrap()
        .into_iter()
        .find(|p| p.id() == id)
        .unwrap()
}

fn instance(name: &str) -> Instance {
    plugin(name).instance(&INFO).unwrap()
}

/// Opaque pixels, all different, whose values are exact in 8 bits too.
fn picture() -> Vec<f32> {
    (0..INFO.width * INFO.height)
        .flat_map(|i| [i, 2 * i, 3 * i, 255].map(|v| v as f32 / 255.0))
        .collect()
}

#[test]
fn only_the_plugins_that_can_filter_a_clip_are_listed() {
    let plugins = Plugin::load_bundle(&fixture_bundle()).unwrap();
    let ids: Vec<&str> = plugins.iter().map(Plugin::id).collect();
    assert_eq!(
        ids,
        [
            "org.venturi.fixture.gain",
            "org.venturi.fixture.gradient",
            "org.venturi.fixture.failing"
        ]
    );
    let gain = &plugins[0];
    assert_eq!(gain.version(), (1, 2));
    assert_eq!(gain.label(), "Fixture Gain");
    assert_eq!(gain.group(), "Venturi/Test");
}

#[test]
fn params_are_described_for_the_ui() {
    let gain = plugin("gain");
    let param = |name: &str| gain.params().iter().find(|p| p.name == name).unwrap();

    let slider = param("gain");
    assert_eq!(slider.kind, ParamKind::Double);
    assert_eq!(slider.label, "Gain");
    assert_eq!(slider.default, Some(ParamValue::Doubles(vec![1.0])));

    let mode = param("mode");
    assert_eq!(mode.kind, ParamKind::Choice);
    assert_eq!(mode.options, ["Color", "Alpha"]);

    assert_eq!(param("offset_x").parent.as_deref(), Some("advanced"));
}

#[test]
fn a_gain_multiplies_the_color_and_keeps_the_alpha() {
    let mut gain = instance("gain");
    gain.set_param("gain", ParamValue::Doubles(vec![2.0]))
        .unwrap();
    let mut rgba = picture();
    gain.render(0.0, &mut rgba).unwrap();
    for (after, before) in rgba.as_chunks::<4>().0.iter().zip(picture().as_chunks().0) {
        let [r, g, b, a] = *before;
        assert_eq!(*after, [2.0 * r, 2.0 * g, 2.0 * b, a]);
    }
}

#[test]
fn a_neutral_effect_leaves_the_pixels() {
    let mut rgba = picture();
    instance("gain").render(0.0, &mut rgba).unwrap();
    assert_eq!(rgba, picture());
}

#[test]
fn an_offset_reads_the_pixels_on_the_right() {
    let mut gain = instance("gain");
    gain.set_param("offset_x", ParamValue::Ints(vec![1]))
        .unwrap();
    let mut rgba = picture();
    gain.render(0.0, &mut rgba).unwrap();
    let row = INFO.width as usize * 4;
    for (after, before) in rgba.chunks_exact(row).zip(picture().chunks_exact(row)) {
        assert_eq!(after[..row - 4], before[4..]);
        assert_eq!(after[row - 4..], [0.0; 4]);
    }
}

#[test]
fn plugins_see_the_bottom_row_first() {
    let mut rgba = picture();
    instance("gradient").render(0.0, &mut rgba).unwrap();
    let expected: Vec<f32> = (0..INFO.height)
        .rev()
        .flat_map(|y| (0..INFO.width).flat_map(move |x| [x, y, 0, 255]))
        .map(|byte| byte as f32 / 255.0)
        .collect();
    assert_eq!(rgba, expected);
}

#[test]
fn a_failed_render_leaves_the_pixels() {
    let mut rgba = picture();
    let failed = instance("failing").render(0.0, &mut rgba);
    assert!(matches!(failed, Err(OfxError::Action { .. })));
    assert_eq!(rgba, picture());
}

#[test]
fn a_buffer_of_another_size_is_refused() {
    let mut rgba = picture();
    rgba.pop();
    assert_eq!(
        instance("gain").render(0.0, &mut rgba),
        Err(OfxError::BadFrame)
    );
}

#[test]
fn instances_keep_their_own_values() {
    let gain = plugin("gain");
    let (mut a, b) = (gain.instance(&INFO).unwrap(), gain.instance(&INFO).unwrap());
    a.set_param("gain", ParamValue::Doubles(vec![3.0])).unwrap();
    assert_eq!(a.param("gain"), Some(ParamValue::Doubles(vec![3.0])));
    assert_eq!(b.param("gain"), Some(ParamValue::Doubles(vec![1.0])));
}

#[test]
fn instances_render_at_the_same_time() {
    std::thread::scope(|scope| {
        for factor in 1..=4u8 {
            scope.spawn(move || {
                let mut gain = instance("gain");
                gain.set_param("gain", ParamValue::Doubles(vec![factor.into()]))
                    .unwrap();
                for time in 0..20 {
                    let mut rgba = picture();
                    gain.render(time.into(), &mut rgba).unwrap();
                    assert_eq!(rgba[4], picture()[4] * f32::from(factor));
                }
            });
        }
    });
}
