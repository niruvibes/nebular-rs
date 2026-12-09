use std::{fs, process::Command};

#[test]
fn preview_writes_png_and_planes_offline() {
    let dir = std::env::temp_dir().join(format!("nebular-preview-{:016x}", rand::random::<u64>()));
    fs::create_dir(&dir).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_nebular"))
        .current_dir(&dir)
        .args([
            "render-preview",
            "--text",
            "OFFLINE TEST",
            "--output",
            "card",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let planes = fs::read(dir.join("card.bin")).unwrap();
    let frame = nebular_rs::Framebuffer::from_bytes(&planes).unwrap();
    let preview = image::open(dir.join("card.png")).unwrap().to_rgb8();
    assert_eq!(preview, frame.to_rgb());
    assert!(planes.iter().any(|&value| value != 0));
    fs::remove_file(dir.join("card.png")).unwrap();
    fs::remove_file(dir.join("card.bin")).unwrap();
    fs::remove_dir(dir).unwrap();
}

#[test]
fn destructive_subcommands_require_confirmation_before_io() {
    for (args, expected) in [
        (
            vec!["flash", "--firmware", "missing.bin"],
            "--confirm-flash",
        ),
        (vec!["restore", "missing.bin"], "--confirm-restore"),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_nebular"))
            .args(args)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains(expected));
    }
}
