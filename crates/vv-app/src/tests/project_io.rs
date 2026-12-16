use super::*;

#[test]
#[cfg(target_os = "linux")]
fn case_insensitive_matches_every_spelling() {
    assert_eq!(
        case_insensitive(&["mp4", "tiff"]),
        ["[mM][pP]4", "[tT][iI][fF][fF]"]
    );
}

#[test]
#[cfg(not(target_os = "linux"))]
fn case_insensitive_keeps_plain_extensions() {
    assert_eq!(case_insensitive(&["mp4", "tiff"]), ["mp4", "tiff"]);
}

fn text_rects(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
    match shape {
        egui::Shape::Text(text) => out.push((
            text.galley.text().to_owned(),
            text.galley.rect.translate(text.pos.to_vec2()),
        )),
        egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| text_rects(s, out)),
        _ => {}
    }
}

#[test]
fn the_export_details_table_keeps_its_texts_apart() {
    let stage = |name: &'static str, accelerator: &str, fps, copy_share| StageRow {
        name: name.into(),
        accelerator: Some(accelerator.to_owned()),
        fps: Some(fps),
        busy_share: Some(1.0),
        copy_share,
    };
    let rows = PipelineRows {
        stages: [
            stage(
                "Decodifica",
                "Vulkan, zero-copy + NVDEC + CPU",
                12345.0,
                Some(1.0),
            ),
            stage("Composizione", "NVIDIA RTX A6000", 4254.0, Some(0.06)),
            stage("Codifica", "NVENC", 9.5, None),
        ],
        output_fps: Some(370.0),
        startup: Some(std::time::Duration::from_millis(400)),
        finalize: Some(std::time::Duration::from_secs(75)),
    };
    let ctx = egui::Context::default();
    let mut texts = Vec::new();
    let mut table_width = 0.0;
    // A grid settles its column widths over the first frames.
    for _ in 0..3 {
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            table_width = ui
                .vertical(|ui| {
                    ui.set_width(EXPORT_DETAILS_WIDTH);
                    rows.show(ui);
                })
                .response
                .rect
                .width();
        });
        texts.clear();
        for clipped in &output.shapes {
            text_rects(&clipped.shape, &mut texts);
        }
        output.textures_delta.clear();
    }

    assert!(table_width <= EXPORT_DETAILS_WIDTH + 0.5, "{table_width}");
    assert!(texts.len() >= 5 + 3 * 5 + 2 + 2, "{} texts", texts.len());
    for (i, (a, rect_a)) in texts.iter().enumerate() {
        for (b, rect_b) in &texts[i + 1..] {
            assert!(
                !rect_a.shrink(0.5).intersects(rect_b.shrink(0.5)),
                "\"{a}\" overlaps \"{b}\""
            );
        }
    }
}
