use super::*;
use image::GenericImageView;

fn linked(corner: Corner) -> RenderSpec {
    RenderSpec {
        grayscale: true,
        status: Some(corner),
        stores: vec![("Epic".into(), 0xf2e9dc), ("GOG".into(), 0x7934b2)],
        store_corner: corner,
    }
}

#[test]
fn word_masks_keep_overlapping_strokes_and_open_counters() {
    // In the outlined Inter master each t is two overlapping contours.
    // Even-odd export used to punch a hole at both intersections.
    for x in [86, 205] {
        assert!((9..36).all(|y| NOT_INSTALLED[(x, y)][0] > 240));
    }
    assert!(NOT_INSTALLED[(60, 30)][0] < 10, "o must remain open inside");
    assert!(
        NOT_INSTALLED[(288, 30)][0] > 240,
        "e crossbar must join its stem"
    );
}

#[test]
fn portrait_badges_use_a_fifteen_pixel_inset_on_standard_covers() {
    for corner in Corner::ALL {
        for status_only in [false, true] {
            let mut spec = linked(corner);
            if status_only {
                spec.stores.clear();
            } else {
                spec.status = None;
            }
            let row = layout(600., 900., false, &spec).unwrap();
            let outer = &row[0];
            let x = if corner.right() {
                600. - (outer.x + outer.width)
            } else {
                outer.x
            };
            let y = if corner.top() {
                outer.y
            } else {
                900. - (outer.y + outer.height)
            };
            assert_eq!([x, y, outer.height].map(f32::round), [15., 15., 63.]);
        }
    }
}

#[test]
fn store_labels_share_a_type_scale_and_fit_the_grid() {
    let spec = RenderSpec {
        store_corner: Corner::TopLeft,
        ..linked(Corner::TopRight)
    };
    for width in [231., 342., 600., 660.] {
        let row = layout(width, width * 1.5, false, &spec).unwrap();
        assert_eq!(row.len(), 3);
        let [epic, gog, download] = row.as_slice() else {
            unreachable!()
        };
        assert!((epic.width - gog.width).abs() < 0.01);
        assert_eq!(epic.height, download.height);
        assert!(epic.height <= width * 0.11);
        assert!(gog.x + gog.width < download.x);
    }
    // Compare ink height of the E, the uppercase GOG and the N on the same canvas.
    let ink = |mask: &GrayImage, end| {
        (0..mask.height())
            .filter(|&y| (0..end).any(|x| mask[(x, y)][0] > 127))
            .count()
    };
    let cap = ink(&EPIC, 32);
    assert!(cap.abs_diff(ink(&GOG, GOG.width())) <= 2);
    assert!(cap.abs_diff(ink(&NOT_INSTALLED, 40)) <= 2);
}

#[test]
fn hero_row_stays_compact_and_clear_of_the_cropped_edges() {
    for (w, h) in [(1920., 620.), (3840., 1240.), (1600., 650.), (1280., 720.)] {
        for corner in [Corner::TopRight, Corner::BottomRight] {
            let row = layout(w, h, true, &linked(corner)).unwrap();
            assert_eq!(row.len(), 3);
            assert!(row.iter().all(|p| p.height <= h * 0.061 && p.x >= w * 0.80));
            assert!(
                row.iter()
                    .all(|p| p.y >= h * 0.23 && p.y + p.height <= h * 0.77)
            );
            assert!(
                row.windows(2)
                    .all(|pair| pair[0].x > pair[1].x + pair[1].width)
            );
        }
    }
}

#[test]
fn xbox_and_game_pass_masks_render_in_three_store_rows() {
    for (label, mask) in [("Xbox", &*XBOX), ("Game Pass", &*GAME_PASS)] {
        assert_eq!(mask.height(), EPIC.height());
        assert!(mask.pixels().any(|pixel| pixel[0] == 255));
        let mut spec = linked(Corner::BottomRight);
        spec.stores.push((label.into(), 0x107c10));
        for (width, height, hero) in [(600., 900., false), (1920., 620., true)] {
            let row = layout(width, height, hero, &spec).unwrap();
            assert_eq!(row.len(), 4);
            assert!(row.iter().any(|entry| std::ptr::eq(entry.badge.mask, mask)));
            assert!(
                row.iter()
                    .all(|entry| entry.x > 0. && entry.x + entry.width < width)
            );
        }
    }
}

#[test]
fn portrait_rows_stay_within_the_canvas_and_center_title() {
    let title = fallback("L’été des étoiles — Über die Berge").unwrap();
    let title = image::load_from_memory(&title).unwrap().into_rgba8();
    assert_eq!(title.dimensions(), (600, 900));
    assert!(title.pixels().any(|p| p.0 == [255, 255, 255, 255]));
    assert!(title.pixels().any(|p| p[0] == 0 && p[3] > 20));
    for corner in Corner::ALL {
        let mut marked = title.clone();
        paint(ArtworkSlot::Portrait, &mut marked, &linked(corner)).unwrap();
        assert_eq!(
            title.view(0, 150, 600, 600).pixels().collect::<Vec<_>>(),
            marked.view(0, 150, 600, 600).pixels().collect::<Vec<_>>()
        );
        assert_ne!(title, marked);
        for (x, y) in [(0, 0), (599, 0), (0, 899), (599, 899)] {
            assert_eq!(marked[(x, y)][3], 0);
        }
    }
}

#[test]
fn portrait_desaturates_before_badges_and_hero_stays_colored() {
    for (slot, dimensions) in [
        (ArtworkSlot::Portrait, (600, 900)),
        (ArtworkSlot::Hero, (1920, 620)),
    ] {
        let background = Rgba([22, 131, 170, 255]);
        let mut image = RgbaImage::from_pixel(dimensions.0, dimensions.1, background);
        paint(slot, &mut image, &linked(Corner::TopRight)).unwrap();
        assert_eq!(
            image[(0, 0)],
            if slot == ArtworkSlot::Portrait {
                let luma = background.to_luma()[0];
                Rgba([luma, luma, luma, 255])
            } else {
                background
            }
        );
        assert!(image.pixels().any(|p| p.0 == [121, 52, 178, 255]));
        if slot == ArtworkSlot::Hero {
            assert!(
                image
                    .view(0, 0, 1920, 146)
                    .pixels()
                    .all(|(_, _, p)| p == background)
            );
        }
    }
}

#[test]
fn rejects_tiny_overlays_and_empty_or_unavailable_titles() {
    for (width, height, hero) in [(90., 135., false), (384., 124., true)] {
        let row = layout(width, height, hero, &linked(Corner::TopRight)).unwrap();
        assert!(row.iter().all(|badge| badge.height == 10.));
    }
    let mut image = RgbaImage::new(30, 30);
    assert!(
        paint(
            ArtworkSlot::Portrait,
            &mut image,
            &linked(Corner::BottomLeft)
        )
        .is_err()
    );
    for title in [" ", "\u{10ffff}"] {
        assert!(fallback(title).is_err());
    }
    assert!(fallback(&"UnbrokenWordWithSomeLength".repeat(8)).is_ok());
}

#[test]
#[ignore = "writes synthetic visual review PNGs"]
fn export_visual_fixtures() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/visual-cues");
    std::fs::create_dir_all(&root).unwrap();
    // Transparent overlays for review at Steam's thumbnail and banner scales.
    for (name, slot, w, h, stores) in [
        (
            "epic",
            ArtworkSlot::Portrait,
            600,
            900,
            vec![("Epic".into(), 0x24262b)],
        ),
        (
            "gog",
            ArtworkSlot::Portrait,
            600,
            900,
            vec![("GOG".into(), 0x5100dc)],
        ),
        (
            "hero-row",
            ArtworkSlot::Hero,
            1920,
            620,
            vec![("Epic".into(), 0x24262b), ("GOG".into(), 0x5100dc)],
        ),
    ] {
        let mut canvas = RgbaImage::new(w, h);
        let spec = RenderSpec {
            status: Some(Corner::TopRight),
            stores,
            store_corner: if slot == ArtworkSlot::Hero {
                Corner::TopRight
            } else {
                Corner::TopLeft
            },
            ..Default::default()
        };
        paint(slot, &mut canvas, &spec).unwrap();
        canvas.save(root.join(format!("cue-{name}.png"))).unwrap();
    }
    for (slot, dimensions, name) in [
        (ArtworkSlot::Portrait, (600, 900), "portrait"),
        (ArtworkSlot::Hero, (1920, 620), "hero"),
        (ArtworkSlot::Hero, (3840, 1240), "large-hero"),
    ] {
        let base = RgbaImage::from_fn(dimensions.0, dimensions.1, |x, y| {
            let wave = ((x as f32 / 30.0).sin() * 32.0 + 32.0) as u8;
            let stripe = (((x / 60 + y / 80) % 2) * 80) as u8;
            Rgba([25 + wave, 70 + stripe, (y % 182) as u8 + 65, 255])
        });
        let source = encode(DynamicImage::ImageRgba8(base)).unwrap();
        let defaults = RenderSpec {
            status: Some(if slot == ArtworkSlot::Hero {
                Corner::BottomRight
            } else {
                Corner::TopRight
            }),
            store_corner: if slot == ArtworkSlot::Hero {
                Corner::BottomRight
            } else {
                Corner::BottomLeft
            },
            ..linked(Corner::BottomLeft)
        };
        let default_output = render(slot, &source, &defaults).unwrap();
        std::fs::write(
            root.join(format!("cue-{name}-defaults.png")),
            default_output,
        )
        .unwrap();
        for corner in [Corner::TopRight, Corner::BottomRight] {
            let spec = linked(corner);
            let start = std::time::Instant::now();
            let output = render(slot, &source, &spec).unwrap();
            println!(
                "{name} {corner:?}: {:?}, {} bytes",
                start.elapsed(),
                output.len()
            );
            std::fs::write(root.join(format!("cue-{name}-{corner:?}.png")), output).unwrap();
        }
    }
    let source = fallback("The Observatory at the End of the World").unwrap();
    let defaults = RenderSpec {
        status: Some(Corner::TopRight),
        ..linked(Corner::BottomLeft)
    };
    let output = render(ArtworkSlot::Portrait, &source, &defaults).unwrap();
    std::fs::write(root.join("cue-transparent-title.png"), output).unwrap();
}

#[test]
fn accepts_jpeg_and_returns_the_original_png_when_no_effect_applies() {
    let base = image::RgbImage::from_pixel(120, 180, image::Rgb([130, 180, 200]));
    let png = encode(DynamicImage::ImageRgb8(base.clone())).unwrap();
    let mut jpeg = Cursor::new(Vec::new());
    base.write_to(&mut jpeg, ImageFormat::Jpeg).unwrap();
    for source in [&png, jpeg.get_ref()] {
        let painted = render(ArtworkSlot::Portrait, source, &linked(Corner::TopLeft)).unwrap();
        assert_eq!(image::guess_format(&painted).unwrap(), ImageFormat::Png);
        assert_eq!(
            image::load_from_memory(&painted).unwrap().dimensions(),
            (120, 180)
        );
    }
    assert_eq!(
        render(ArtworkSlot::Portrait, &png, &RenderSpec::default()).unwrap(),
        png
    );
    assert_eq!(
        render(ArtworkSlot::Landscape, &png, &linked(Corner::TopLeft)).unwrap(),
        png
    );
}

#[test]
fn linked_store_order_reads_left_to_right_at_both_anchors() {
    for corner in [Corner::BottomLeft, Corner::BottomRight] {
        let mut placed = layout(600.0, 900.0, false, &linked(corner)).unwrap();
        placed.sort_by(|a, b| a.x.total_cmp(&b.x));
        let colors: Vec<_> = placed
            .iter()
            .filter(|placement| !placement.badge.square)
            .map(|placement| placement.badge.color)
            .collect();
        assert_eq!(colors, [[242, 233, 220], [121, 52, 178]]);
    }
}
