use image::{DynamicImage, Rgb, RgbImage, Rgba, RgbaImage};
use nebular_rs::{
    Canvas, DitherMode, FitMode, FrameMirror, Framebuffer, Rotation,
    image::{Color, FRAME_LEN, HEIGHT, PLANE_LEN, Rect, TextFont, WIDTH, changed_ranges},
};

mod support;

#[test]
fn e3hg_packing_corners_and_orientation() {
    let mut frame = Framebuffer::default();
    frame.set_pixel(383, 0, Color::Black);
    frame.set_pixel(383, 7, Color::Black);
    frame.set_pixel(383, 8, Color::Red);
    frame.set_pixel(0, 183, Color::Black);
    frame.set_pixel(0, 0, Color::Red);
    assert_eq!(frame.as_bytes().len(), FRAME_LEN);
    assert_eq!(frame.as_bytes()[0], 0x81);
    assert_eq!(frame.as_bytes()[1], 0);
    assert_eq!(frame.as_bytes()[PLANE_LEN - 1], 1);
    assert_eq!(frame.as_bytes()[PLANE_LEN + 1], 0x80);
    assert_eq!(frame.as_bytes()[PLANE_LEN + 383 * 23], 0x80);
    assert_eq!(frame.get_pixel(0, 184), None);
    assert_eq!(frame.get_pixel(0, 183), Some(Color::Black));
    assert_eq!(frame.to_rgb().get_pixel(383, 8).0, [220, 0, 0]);
    assert_eq!(Framebuffer::from_bytes(frame.as_bytes()).unwrap(), frame);
    let canvas = Canvas::from_image(
        &DynamicImage::ImageRgb8(frame.to_rgb()),
        WIDTH,
        HEIGHT,
        FitMode::Center,
        Rotation::Deg0,
    )
    .unwrap();
    assert_eq!(
        Framebuffer::from_canvas(&canvas, DitherMode::Threshold).unwrap(),
        frame
    );
}

#[test]
fn patch_byte_alignment_preserves_neighbours_and_detects_red() {
    let rect = Rect {
        x: 4,
        y: 7,
        width: 2,
        height: 3,
    };
    let mut frame = Framebuffer::default();
    frame.set_pixel(4, 5, Color::Red);
    frame.set_pixel(6, 7, Color::Red);
    let mut tile = Canvas::new(2, 3);
    tile.clear(Color::Black);
    let patch = frame
        .patch_rect(rect, &tile, DitherMode::Threshold)
        .unwrap();
    assert_eq!(patch.window().args(), [0, 1, 378, 379]);
    assert_eq!(patch.frame().get_pixel(4, 5), Some(Color::Red));
    assert_eq!(patch.frame().get_pixel(6, 7), Some(Color::Red));
    assert_eq!(patch.frame().get_pixel(5, 9), Some(Color::Black));
    assert_eq!(patch.frame().get_pixel(5, 10), Some(Color::White));
    assert_eq!(patch.ranges(), &[8694..8696, 8717..8719]);
    assert!(patch.validate_bw().is_err());
    assert!(
        Framebuffer::default()
            .patch_rect(rect, &tile, DitherMode::Threshold)
            .unwrap()
            .validate_bw()
            .is_ok()
    );
    assert!(
        Rect {
            x: u32::MAX,
            ..rect
        }
        .window()
        .is_err()
    );
    assert!(Rect { width: 0, ..rect }.window().is_err());
}

#[test]
fn coalescing_copies_small_gaps_and_bounds_transactions() {
    let before = vec![0; 264];
    let mut after = before.clone();
    for index in [0, 6, 13, 150, 157] {
        after[index] = 1;
    }
    after[15..=145].fill(2);
    let ranges = changed_ranges(&before, &after).unwrap();
    assert_eq!(ranges, [0..7, 13..141, 141..151, 157..158]);
    let mut applied = before.clone();
    for range in ranges {
        applied[range.clone()].copy_from_slice(&after[range]);
    }
    assert_eq!(applied, after);
    assert!(changed_ranges(&before, &before).unwrap().is_empty());
    assert!(changed_ranges(&before, &[]).is_err());
}

#[test]
fn alpha_is_composited_before_rotation_and_resize() {
    let image = DynamicImage::ImageRgba8(RgbaImage::from_fn(2, 1, |x, _| {
        if x == 0 {
            Rgba([220, 0, 0, 255])
        } else {
            Rgba([0, 0, 0, 0])
        }
    }));
    let canvas = Canvas::from_image(&image, 1, 2, FitMode::Stretch, Rotation::Deg90).unwrap();
    assert_eq!(canvas.as_rgb().get_pixel(0, 0).0, [220, 0, 0]);
    assert_eq!(canvas.as_rgb().get_pixel(0, 1).0, [255, 255, 255]);
    let canvas = Canvas::from_image(&image, 4, 4, FitMode::Contain, Rotation::Deg180).unwrap();
    assert_eq!(canvas.as_rgb().get_pixel(3, 0).0, [255, 255, 255]);
    let [r, g, b] = canvas.as_rgb().get_pixel(3, 1).0;
    assert!(r > 200 && g < 10 && b < 10);
    let canvas = Canvas::from_image(&image, 4, 4, FitMode::Cover, Rotation::Deg270).unwrap();
    assert_eq!(canvas.dimensions(), (4, 4));
    assert!(canvas.as_rgb().pixels().any(|pixel| pixel[1] < 255));
}

#[test]
fn all_dither_modes_quantize_and_bw_excludes_red() {
    let source = DynamicImage::ImageRgb8(RgbImage::from_fn(WIDTH, HEIGHT, |x, _| {
        Rgb(match x {
            0..128 => [128, 128, 128],
            128..256 => [220, 0, 0],
            _ => [255, 255, 255],
        })
    }));
    let canvas =
        Canvas::from_image(&source, WIDTH, HEIGHT, FitMode::Center, Rotation::Deg0).unwrap();
    let modes = [
        (DitherMode::Threshold, true),
        (DitherMode::FloydSteinbergBw, false),
        (DitherMode::FloydSteinbergBwr, true),
        (DitherMode::AtkinsonBw, false),
        (DitherMode::AtkinsonBwr, true),
        (DitherMode::OrderedBayer4x4Bw, false),
        (DitherMode::OrderedBayer4x4Bwr, true),
    ];
    for (mode, red) in modes {
        let frame = Framebuffer::from_canvas(&canvas, mode).unwrap();
        assert_eq!(frame.get_pixel(350, 40), Some(Color::White));
        assert_eq!(
            frame.as_bytes()[PLANE_LEN..].iter().any(|&byte| byte != 0),
            red
        );
        assert_eq!(frame, Framebuffer::from_canvas(&canvas, mode).unwrap());
        if mode != DitherMode::Threshold {
            let gray: Vec<_> = (0..16)
                .flat_map(|y| (0..16).map(move |x| (x, y)))
                .map(|(x, y)| frame.get_pixel(x, y).unwrap())
                .collect();
            assert!(
                gray.contains(&Color::White) && gray.contains(&Color::Black),
                "{mode:?}"
            );
            assert!(!gray.contains(&Color::Red));
        } else {
            assert_eq!(frame.get_pixel(0, 0), Some(Color::White));
        }
    }
}

#[test]
fn drawing_primitives_and_bitmap_text() {
    let mut canvas = Canvas::new(40, 40);
    canvas.clear(Color::White);
    canvas.set_pixel(39, 39, Color::Red);
    canvas.draw_rect(0, 0, 7, 7, Color::Black);
    canvas.fill_rect(-1, 10, 3, 2, Color::Red);
    canvas.draw_line(-5, 14, 6, 14, Color::Black);
    canvas.draw_circle(10, 20, 4, Color::Black);
    canvas.draw_text(0, 30, "AB", 8.0, Color::Black, &TextFont::Bitmap);
    let rgb = canvas.as_rgb();
    let pixel = |x, y| rgb.get_pixel(x, y).0;
    assert_eq!(pixel(39, 39), Color::Red.rgb());
    assert_eq!(pixel(6, 6), Color::Black.rgb());
    assert_eq!(pixel(3, 3), Color::White.rgb());
    assert_eq!(pixel(1, 11), Color::Red.rgb());
    assert_eq!(pixel(2, 11), Color::White.rgb());
    assert_eq!(pixel(0, 14), Color::Black.rgb());
    assert_eq!(pixel(6, 14), Color::Black.rgb());
    assert_eq!(pixel(10, 24), Color::Black.rgb());
    assert_eq!(pixel(10, 20), Color::White.rgb());
    assert!(
        rgb.enumerate_pixels()
            .any(|(x, y, p)| x < 8 && y >= 30 && p.0 == [0, 0, 0])
    );
    assert!(
        rgb.enumerate_pixels()
            .any(|(x, y, p)| (8..16).contains(&x) && y >= 30 && p.0 == [0, 0, 0])
    );

    let card = Canvas::test_card_with_font("TEST", &TextFont::Bitmap);
    let frame = Framebuffer::from_canvas(&card, DitherMode::Threshold).unwrap();
    assert_eq!(frame.get_pixel(0, 0), Some(Color::Black));
    assert_eq!(frame.get_pixel(20, 125), Some(Color::Black));
    assert_eq!(frame.get_pixel(200, 125), Some(Color::Red));
}

#[test]
fn centered_text_draws_multiple_lines() {
    let mut canvas = Canvas::new(48, 32);
    canvas.centered_text("A\nA", Color::Black, &TextFont::Bitmap);
    let ink = |x, y| canvas.as_rgb().get_pixel(x, y).0 == Color::Black.rgb();
    assert!((0..16).any(|y| (16..32).any(|x| ink(x, y))));
    assert!((16..32).any(|y| (16..32).any(|x| ink(x, y))));
    assert!((0..32).all(|y| !ink(0, y) && !ink(47, y)));
}

#[test]
fn text_at_maximum_coordinates_is_clipped() {
    for font in [TextFont::Bitmap, TextFont::default()] {
        let mut canvas = Canvas::new(48, 32);
        canvas.draw_text(
            i32::MAX - 1,
            i32::MAX - 1,
            "ABC\nDEF",
            16.0,
            Color::Black,
            &font,
        );
        assert!(canvas.as_rgb().pixels().all(|p| p.0 == Color::White.rgb()));
    }
}

#[test]
fn cover_crops_extreme_aspect_ratio_before_resize() {
    let source = DynamicImage::ImageRgb8(RgbImage::from_fn(1, 10_000, |_, y| {
        Rgb(if (4_999..5_001).contains(&y) {
            [220, 0, 0]
        } else {
            [255; 3]
        })
    }));
    let canvas =
        Canvas::from_image(&source, WIDTH, HEIGHT, FitMode::Cover, Rotation::Deg0).unwrap();
    assert_eq!(canvas.dimensions(), (384, 184));
    assert!(canvas.as_rgb().pixels().all(|p| p.0 == [220, 0, 0]));
}

#[test]
fn frame_mirror_round_trips_and_rejects_corrupt_hex() {
    let dir = support::TestDir::new();
    let path = dir.0.join("state.json");
    let mut frame = Framebuffer::filled(Color::Red);
    frame.set_pixel(12, 17, Color::Black);
    let mirror = FrameMirror::new("mock".to_owned(), 0x1234, 7, &frame);
    std::fs::write(&path, serde_json::to_vec(&mirror).unwrap()).unwrap();
    let mut loaded: FrameMirror = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(
        (&*loaded.port, loaded.token, loaded.partial_count),
        ("mock", 0x1234, 7)
    );
    assert_eq!(loaded.frame().unwrap(), frame);
    loaded.frame_hex.replace_range(..2, "gg");
    assert!(
        loaded
            .frame()
            .unwrap_err()
            .to_string()
            .contains("invalid hex")
    );
}
