#![cfg(feature = "cli")]

use std::{fs, process::Command};

mod support;

#[test]
fn preview_writes_png_and_planes_offline() {
    let dir = support::TestDir::new();
    let state = dir.0.join(".nebular-state-com1.json");
    fs::write(&state, b"existing mirror").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_nebular"))
        .current_dir(&dir.0)
        .args([
            "--port",
            "COM1",
            "--no-state",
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
    let planes = fs::read(dir.0.join("card.bin")).unwrap();
    let frame = nebular_rs::Framebuffer::from_bytes(&planes).unwrap();
    let preview = image::open(dir.0.join("card.png")).unwrap().to_rgb8();
    assert_eq!(preview, frame.to_rgb());
    assert!(planes.iter().any(|&value| value != 0));
    assert_eq!(fs::read(state).unwrap(), b"existing mirror");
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

#[test]
fn patch_only_lists_inputs_it_accepts() {
    let output = Command::new(env!("CARGO_BIN_EXE_nebular"))
        .args(["patch", "--help"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let help = String::from_utf8(output.stdout).unwrap();
    for flag in ["--image", "--text", "--fill", "--auto-clean"] {
        assert!(help.contains(flag));
    }
    assert!(!help.contains("--planes"));
}

#[test]
fn restore_requires_source_digest_unless_explicitly_allowed() {
    let dir = support::TestDir::new();
    fs::write(dir.0.join("backup.bin"), []).unwrap();
    for (opt_in, expected) in [
        (
            None,
            "restore requires a backup SHA-256 manifest or --sha256",
        ),
        (
            Some("--allow-unverified"),
            "restore requires exactly 512 KiB",
        ),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_nebular"))
            .current_dir(&dir.0)
            .args(["restore", "backup.bin", "--confirm-restore"])
            .args(opt_in)
            .output()
            .unwrap();
        assert!(!output.status.success());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains(expected), "{error}");
    }
}
