//! Проверки готовой программы без обращения к сети.

use std::process::Command;

fn run(args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_trailfilm")).args(args).output().unwrap();
    let text = [out.stdout, out.stderr].concat();
    (out.status.success(), String::from_utf8_lossy(&text).into_owned())
}

#[test]
fn prints_help_and_credits() {
    let (ok, text) = run(&["--help"]);
    assert!(ok && text.contains("Usage: trailfilm"));
    let (ok, text) = run(&["--credits"]);
    assert!(ok && text.contains("EOxCloudless") && text.contains("EU-DEM"));
}

#[test]
fn explains_what_went_wrong() {
    let (ok, text) = run(&["no-such-file.gpx"]);
    assert!(!ok && text.contains("cannot read"), "{text}");

    let dir = std::env::temp_dir().join(format!("trailfilm-cli-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let track = dir.join("walk.gpx");
    std::fs::write(&track, r#"<gpx><trk><trkseg><trkpt lat="46.43" lon="13.74"/><trkpt lat="46.44" lon="13.75"/></trkseg></trk></gpx>"#).unwrap();
    let cache = dir.join("empty-cache");
    let (ok, text) = run(&[track.to_str().unwrap(), "--offline", "--cache", cache.to_str().unwrap()]);
    assert!(!ok && text.contains("not in the cache"), "{text}");
    std::fs::remove_dir_all(dir).unwrap();
}
