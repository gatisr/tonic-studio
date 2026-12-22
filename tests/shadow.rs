//! A custom style named like a builtin voice of another engine wins; each name is listed once.
use std::sync::Arc;
use std::time::Duration;

use tonic_studio::engine_spec::VoiceKind;
use tonic_studio::engines::Engines;
use tonic_studio::mock::{mock_engine, mock_spec, mock_styles};
use tonic_studio::styles::{StyleEntry, StyleKind};
use tonic_studio::voices::FixedVoices;

#[test]
fn custom_style_shadows_a_builtin_voice_of_the_same_name() {
    let styles = mock_styles();
    let m1 = styles.entries.read().unwrap().get("M1").unwrap().clone();
    let custom = StyleEntry {
        kind: StyleKind::Custom,
        ..m1
    };
    styles
        .entries
        .write()
        .unwrap()
        .insert("xx-female".into(), custom);
    let fixed = mock_spec(VoiceKind::Builtin);
    let voices = Arc::new(FixedVoices(fixed.fixed_voices.clone()));
    // The builtin engine comes first, so only the priority rule can make the style win.
    let a = mock_engine(
        tonic_studio::engine_spec::EngineSpec {
            name: "fixed",
            ..fixed
        },
        voices,
        Duration::ZERO,
    );
    let b = mock_engine(mock_spec(VoiceKind::Styles), styles, Duration::ZERO);
    let engines = Engines::new(vec![a.0, b.0]).unwrap();
    let listed = engines.listed();
    let hits: Vec<_> = listed.iter().filter(|(_, v)| v.0 == "xx-female").collect();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].0, "mock");
    assert_eq!(engines.of("xx-female").spec().name, "mock");
    assert!(
        listed
            .iter()
            .any(|(e, v)| *e == "fixed" && v.0 == "xx-male")
    );
}
