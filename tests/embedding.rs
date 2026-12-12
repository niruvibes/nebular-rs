use nebular_rs::{EMBEDDED_FW_AVAILABLE, EMBEDDED_FW_FLASH, EMBEDDED_FW_RAM_SAFE};

#[test]
fn build_exports_valid_slices_or_empty_fallbacks() {
    assert_eq!(
        EMBEDDED_FW_AVAILABLE,
        !EMBEDDED_FW_FLASH.is_empty() && !EMBEDDED_FW_RAM_SAFE.is_empty()
    );
    for image in [EMBEDDED_FW_FLASH, EMBEDDED_FW_RAM_SAFE] {
        if image.is_empty() {
            continue;
        }
        assert!((32..=12288).contains(&image.len()));
        assert_eq!(&image[8..12], b"KNLT");
        assert_eq!(
            u32::from_le_bytes(image[12..16].try_into().unwrap()),
            0x0088_0000 + (image.len().div_ceil(256) * 16) as u32
        );
        assert_eq!(
            u32::from_le_bytes(image[24..28].try_into().unwrap()) as usize,
            image.len()
        );
    }
}
