use super::*;
use crate::core::geometry::Point;

#[test]
fn narrow_annotations_keep_the_last_word_on_its_wrapped_line() {
    let mut canvas = RgbaBuffer::new(120, 170);
    for pixel in canvas.data.chunks_exact_mut(4) {
        pixel[3] = 255;
    }
    let base = rgba_to_cgimage(&canvas, None).unwrap();
    let crop = Rect::new(0.0, 0.0, 120.0, 170.0);
    let draw = |text: &str| {
        let item = AnnotationItem {
            id: 0,
            color: RgbaColor::WHITE,
            stroke_width: 3.5,
            kind: AnnotationKind::Text {
                origin: Point::new(20.0, 16.0),
                text: text.into(),
                font_size: 20.75,
                measured_size: (100.0, 100.0),
            },
        };
        let image = render_annotated_crop(&base, crop, 1.0, &[item]).unwrap();
        cgimage_to_rgba(&image).unwrap()
    };
    for (soft, hard) in [
        ("AAAA BBBB", "AAAA\nBBBB"),
        ("甲乙丙丁甲乙丙丁", "甲乙丙丁\n甲乙丙丁"),
    ] {
        let wrapped = draw(soft);
        assert!(
            wrapped.data == draw(hard).data,
            "soft and explicit break differ for {soft}"
        );
        assert!(
            (45..85).any(|y| (20..120).any(|x| wrapped.get_rgb(x, y).r > 100)),
            "{soft}"
        );
    }
}

#[test]
fn long_clipboard_card_png_keeps_every_row_and_rejects_partial_layout() {
    let prefix = "Line 这一行有文字\n".repeat(120);
    let render_saved = |body: &str, last: &str| {
        let image = render_text_card_cgimage(&format!("{body}{last}")).unwrap();
        let file = StagedOutput::new(std::env::temp_dir().join("capo-text-card.png")).unwrap();
        save_cgimage_to_path(&image, file.path(), ExportImageFormat::Png, 1.0).unwrap();
        let bytes = std::fs::read(file.path()).unwrap();
        cgimage_to_rgba(&decode_cgimage_from_bytes(&bytes).unwrap()).unwrap()
    };
    let a = render_saved(&prefix, "AAAA");
    let b = render_saved(&prefix, "BBBB");
    assert_eq!((a.width, a.height), (b.width, b.height));
    let rows: Vec<_> = a
        .data
        .chunks_exact(a.width as usize * 4)
        .enumerate()
        .filter(|(_, row)| row.chunks_exact(4).any(|px| px[0] > 130))
        .map(|(y, _)| y)
        .collect();
    assert_eq!(rows.chunk_by(|a, b| *b == *a + 1).count(), 121);
    let last_line = (a.height as usize - 80) * a.width as usize * 4;
    assert!(a.data[..last_line] == b.data[..last_line]);
    assert!(a.data[last_line..] != b.data[last_line..]);
    let paragraph = "自动换行的文字里也有 emoji 🙂 和英文单词。".repeat(120);
    let a = render_saved(&paragraph, "甲");
    let b = render_saved(&paragraph, "乙");
    assert!(a.height > 1520);
    assert_eq!((a.width, a.height), (b.width, b.height));
    let last_line = (a.height as usize - 80) * a.width as usize * 4;
    assert!(a.data[..last_line] == b.data[..last_line]);
    assert!(a.data[last_line..] != b.data[last_line..]);
    assert!(render_text_card_cgimage(&"行\n".repeat(10_000)).is_none());
    assert!(render_text_card_cgimage(&"x".repeat(1_048_577)).is_none());
}
