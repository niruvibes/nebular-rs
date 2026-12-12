use nebular_rs::lut::{DEFAULT_BORDER, FrameRate, LUT_LEN, Lut227, LutBuilder, Polarity};

mod support;

#[test]
fn default_waveform_matches_the_reference() {
    let lut = LutBuilder::default().build().unwrap();
    let mut expected = [0; LUT_LEN];
    for (table, phase) in [0x20, 0x60, 0xa0, 0x20].into_iter().enumerate() {
        expected[table * 56] = 1;
        expected[table * 56 + 1] = phase;
        expected[table * 56 + 5] = 1;
    }
    expected[224] = 2;
    assert_eq!(lut.as_bytes(), &expected);
    assert_eq!(lut.border, DEFAULT_BORDER);
    assert_eq!(lut.rate().hz(), 50.0);
    let ram = lut.ram_block();
    assert_eq!(&ram[..227], &expected);
    assert_eq!(ram[227], 0x80);
    assert_eq!(&ram[228..232], b"NLUT");
    assert_eq!(&ram[232..236], &crc32fast::hash(&ram[..228]).to_le_bytes());
    assert_eq!(&ram[236..], &[0; 20]);
}

#[test]
fn load_binary_and_hex_luts() {
    let dir = support::TestDir::new();
    let path = dir.0.join("waveform");
    let expected = LutBuilder::default().build().unwrap();
    std::fs::write(&path, expected.as_bytes()).unwrap();
    assert_eq!(Lut227::load(&path, DEFAULT_BORDER).unwrap(), expected);

    let mut text = String::from("\u{feff}# custom waveform\n");
    for chunk in expected.as_bytes().chunks(16) {
        for byte in chunk {
            text.push_str(&format!("0x{byte:02x}, "));
        }
        text.push_str("# end of row\n");
    }
    std::fs::write(&path, &text).unwrap();
    assert_eq!(Lut227::load(&path, DEFAULT_BORDER).unwrap(), expected);

    for (bad, message) in [
        ("0xGG", "malformed hexadecimal"),
        ("0xff, 00", "exactly 227 bytes"),
    ] {
        std::fs::write(&path, bad).unwrap();
        assert!(
            Lut227::load(&path, DEFAULT_BORDER)
                .unwrap_err()
                .to_string()
                .contains(message)
        );
    }
}

#[test]
fn custom_waveform_config_and_validation() {
    let rate = FrameRate::from_hz(62.5).unwrap();
    let lut = LutBuilder {
        frames: 63,
        white: Polarity::Negative,
        black: Polarity::Floating,
        rate,
        border: 0x80,
    }
    .build()
    .unwrap();
    assert_eq!(lut.as_bytes()[57], 0xbf);
    assert_eq!(lut.as_bytes()[113], 0xff);
    assert_eq!(lut.rate().code(), 10);
    assert_eq!(lut.ram_block()[227], 0x80);
    assert!(Lut227::from_bytes(&[0; 226], 0).is_err());
    assert!(Lut227::from_bytes(&[0; 227], 0).is_err());
    assert!(FrameRate::from_hz(60.0).is_err());
    assert!(FrameRate::from_code(16).is_err());
    assert!(
        LutBuilder {
            frames: 64,
            ..LutBuilder::default()
        }
        .build()
        .is_err()
    );
    assert!(
        LutBuilder {
            frames: 0,
            ..LutBuilder::default()
        }
        .build()
        .is_err()
    );
}
