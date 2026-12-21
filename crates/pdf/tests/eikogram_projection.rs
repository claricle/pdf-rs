//! Eikogram projection tests over the shared pdf-testsuite corpus: every
//! readable fixture page projects into a drawing, the known Annex H fixtures
//! carry the expected drawing vocabulary, and a drawing lowered back into a
//! PDF page round-trips to the same drawing.

use std::fs;
use std::path::{Path, PathBuf};

use eikogram::{
    Arrangement, ClipShape, Color, DrawBody, Drawing, FillStyle, FromDrawing, ImageArrangement,
    Item, LineCap, LineJoin, PathGeometry, PathPaint, Segment, ShapeKind, Stroke, ToDrawing, Width,
};
use eikogram_pdf::eikogram::{document_to_drawing, drawing_to_document, page_to_drawing};
use eikogram_pdf::{parse, Document};

fn suite_dir() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("PDF_TESTSUITE") {
        return Some(PathBuf::from(path));
    }
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .find_map(|dir| {
            let candidate = dir.join("pdf-testsuite");
            (candidate
                .join("expectations")
                .join("manifest.json")
                .exists())
            .then_some(candidate)
        })
}

fn corpus_paths(corpus: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let mut stack = vec![corpus.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).expect("corpus directory is readable") {
            let path = entry.expect("corpus entry is readable").path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|extension| extension == "pdf") {
                paths.push(path);
            }
        }
    }
    paths.sort();
    paths
}

fn relative(corpus: &Path, path: &Path) -> String {
    path.strip_prefix(corpus)
        .expect("corpus path")
        .to_string_lossy()
        .replace('\\', "/")
}

fn read_fixture(suite: &Path, relative_path: &str) -> Document {
    let bytes = fs::read(suite.join("corpus").join(relative_path)).expect("fixture is readable");
    parse(&bytes).expect("fixture parses")
}

fn approx(left: f64, right: f64) -> bool {
    (left - right).abs() <= 1e-4 * left.abs().max(right.abs()).max(1.0)
}

fn quantized(value: f64) -> i64 {
    (value * 10_000.0).round() as i64
}

fn geometry_key(geometry: &PathGeometry) -> String {
    let mut key = format!("{:?}|", geometry.join);
    for segment in &geometry.segments {
        match segment {
            Segment::MoveTo { x, y } => {
                key.push_str(&format!("M{} {};", quantized(*x), quantized(*y)))
            }
            Segment::LineTo { x, y } => {
                key.push_str(&format!("L{} {};", quantized(*x), quantized(*y)))
            }
            Segment::CubicTo {
                x1,
                y1,
                x2,
                y2,
                x,
                y,
            } => key.push_str(&format!(
                "C{} {} {} {} {} {};",
                quantized(*x1),
                quantized(*y1),
                quantized(*x2),
                quantized(*y2),
                quantized(*x),
                quantized(*y)
            )),
            Segment::ArcTo {
                rx,
                ry,
                rotation,
                large,
                sweep,
                x,
                y,
            } => key.push_str(&format!(
                "A{} {} {} {} {} {} {};",
                quantized(*rx),
                quantized(*ry),
                quantized(*rotation),
                large,
                sweep,
                quantized(*x),
                quantized(*y)
            )),
            Segment::Close => key.push('Z'),
        }
        key.push(';');
    }
    key
}

fn shape_key(kind: &ShapeKind) -> String {
    match kind {
        ShapeKind::Rect {
            x,
            y,
            width,
            height,
        } => format!(
            "rect:{} {} {} {}",
            quantized(*x),
            quantized(*y),
            quantized(*width),
            quantized(*height)
        ),
        ShapeKind::RoundedRect {
            x,
            y,
            width,
            height,
            rx,
            ry,
        } => format!(
            "rrect:{} {} {} {} {} {}",
            quantized(*x),
            quantized(*y),
            quantized(*width),
            quantized(*height),
            quantized(*rx),
            quantized(*ry)
        ),
        ShapeKind::Ellipse { cx, cy, rx, ry } => format!(
            "ellipse:{} {} {} {}",
            quantized(*cx),
            quantized(*cy),
            quantized(*rx),
            quantized(*ry)
        ),
    }
}

fn width_key(width: &Width) -> String {
    match width {
        Width::Scaled(value) => format!("scaled:{}", quantized(*value)),
        other => format!("{other:?}"),
    }
}

fn paint_key(paint: &PathPaint) -> String {
    let fill = match &paint.fill {
        None => "none".to_string(),
        Some(fill) => match &fill.style {
            FillStyle::None => "none-fill".to_string(),
            FillStyle::Solid { color } => format!("solid:{:?}", color),
            FillStyle::PatternRef { id } => format!("pattern:{id}"),
            FillStyle::HatchRef { id } => format!("hatch:{id}"),
        },
    };
    let stroke = match &paint.stroke {
        None => "none".to_string(),
        Some(Stroke::Solid {
            color,
            width,
            dash,
            cap,
            join,
        }) => format!(
            "solid:{:?}:{}:{:?}:{:?}:{:?}",
            color,
            width_key(width),
            dash.as_ref().map(|dash| dash
                .0
                .iter()
                .map(|value| quantized(*value))
                .collect::<Vec<_>>()),
            cap,
            join
        ),
        Some(Stroke::NoneWithZeroWidth) => "none-zero".to_string(),
        Some(Stroke::FromFill { color }) => format!("from-fill:{color:?}"),
    };
    format!(
        "fill={fill};stroke={stroke};clip={:?};sff={}",
        paint.clip, paint.stroke_from_fill
    )
}

fn body_key(body: &DrawBody) -> String {
    match body {
        DrawBody::Shape(shape) => format!("shape:{}", shape_key(&shape.kind)),
        DrawBody::Path(path) => format!("path:{}", geometry_key(&path.geometry)),
        DrawBody::Text(text) => format!(
            "text:{} {} {} {:?} {:?} {:?} {} {:?} {:?} {:?} {:?}",
            quantized(text.x),
            quantized(text.y),
            quantized(text.font_height),
            text.face,
            text.color,
            text.rotation,
            text.weight,
            text.anchor,
            text.baseline,
            text.content,
            text.font_continuation
        ),
        DrawBody::Image(image) => format!(
            "image:{:?}:{}:{}:{}",
            image.raster.format,
            image.raster.payload.len(),
            image.raster.payload.first().copied().unwrap_or(0),
            match &image.arrangement {
                ImageArrangement::Calibrated {
                    width,
                    height,
                    x,
                    y,
                } => format!(
                    "cal:{} {} {} {}",
                    quantized(*x),
                    quantized(*y),
                    quantized(*width),
                    quantized(*height)
                ),
                ImageArrangement::Placed {
                    x,
                    y,
                    width,
                    height,
                } => format!(
                    "placed:{} {} {} {}",
                    quantized(*x),
                    quantized(*y),
                    quantized(*width),
                    quantized(*height)
                ),
                ImageArrangement::BodyBounds {
                    x,
                    y,
                    width,
                    height,
                } => format!("body:{} {} {} {}", x, quantized(*y), width, height),
                ImageArrangement::Device {
                    destination,
                    extent,
                    ..
                } => format!(
                    "device:{} {} {} {}",
                    destination.x, destination.y, extent.x, extent.y
                ),
            }
        ),
        DrawBody::BareRect(rect) => format!(
            "bare:{} {} {} {} {}",
            rect.x, rect.y, rect.width, rect.height, rect.fill
        ),
    }
}

fn item_key(item: &Item) -> String {
    match item {
        Item::GroupOpen { transform } => format!(
            "group-open:{} {} {} {} {} {}",
            quantized(transform.m11),
            quantized(transform.m12),
            quantized(transform.m21),
            quantized(transform.m22),
            quantized(transform.dx),
            quantized(transform.dy)
        ),
        Item::GroupClose => "group-close".to_string(),
        Item::StatePush => "state-push".to_string(),
        Item::StatePop => "state-pop".to_string(),
        Item::DefineClip(def) => {
            let shape = match &def.shape {
                ClipShape::Bounds(geometry) => format!("bounds:{}", geometry_key(geometry)),
                ClipShape::Path(geometry) => format!("path:{}", geometry_key(geometry)),
            };
            format!("define-clip:{}:{}", def.id, shape)
        }
        Item::DefineRasterPattern(def) => format!("raster-pattern:{}", def.id),
        Item::DefineHatchPattern(def) => format!("hatch-pattern:{}", def.id),
        Item::ClipRectangle(rect) => format!(
            "clip-rect:{} {} {} {}",
            rect.left, rect.top, rect.right, rect.bottom
        ),
        Item::ClipReset => "clip-reset".to_string(),
        Item::ClipFromPath => "clip-from-path".to_string(),
        Item::Draw(draw) => format!(
            "draw:{}:{}:{}:{:?}:{:?}:{:?}:{:?}:{:?}",
            body_key(&draw.body),
            paint_key(&draw.paint),
            draw.arrangement == Arrangement::DeferredPath,
            draw.origin,
            draw.scale,
            draw.clip_bracket,
            draw.world_transform.is_some(),
            draw.provenance.is_some() || draw.device_paint.is_some()
        ),
    }
}

fn drawing_key(drawing: &Drawing) -> String {
    let mut key = format!(
        "canvas:{} {} scale={} preamble={:?}\n",
        quantized(drawing.canvas.width),
        quantized(drawing.canvas.height),
        drawing.canvas.scale,
        drawing.canvas.preamble
    );
    for item in &drawing.items {
        key.push_str(&item_key(item));
        key.push('\n');
    }
    key
}

fn assert_same_drawing(relative_path: &str, original: &Drawing, round_trip: &Drawing) {
    let left = drawing_key(original);
    let right = drawing_key(round_trip);
    assert_eq!(
        left, right,
        "{relative_path}: drawing changed through the PDF round trip"
    );
}

#[test]
fn known_annex_h_fixtures_project_to_the_expected_drawings() {
    let Some(suite) = suite_dir() else {
        eprintln!("skipping: no pdf-testsuite checkout next to this repo");
        return;
    };

    // simple-graphics: two stroked lines, a filled/stroked rectangle, and a
    // closed filled/stroked cubic — all faithful.
    let document = read_fixture(&suite, "annex-h/simple-graphics.pdf");
    let projected = document_to_drawing(&document).expect("simple-graphics projects");
    assert!(projected.loss.is_faithful(), "{}", projected.loss);
    assert_eq!(projected.drawing.items.len(), 4);
    match &projected.drawing.items[0] {
        Item::Draw(draw) => {
            assert_eq!(draw.arrangement, Arrangement::DeferredPath);
            let DrawBody::Path(path) = &draw.body else {
                panic!("expected a path");
            };
            assert!(matches!(
                path.geometry.segments.as_slice(),
                [Segment::MoveTo { .. }, Segment::LineTo { .. }]
            ));
            let Some(Stroke::Solid { width, .. }) = &draw.paint.stroke else {
                panic!("expected a stroke");
            };
            assert!(matches!(width, Width::Scaled(value) if approx(*value, 1.0)));
        }
        other => panic!("expected a draw, got {other:?}"),
    }
    match &projected.drawing.items[1] {
        Item::Draw(draw) => {
            let Some(Stroke::Solid { width, dash, .. }) = &draw.paint.stroke else {
                panic!("expected a stroke");
            };
            assert!(matches!(width, Width::Scaled(value) if approx(*value, 4.0)));
            assert!(dash.as_ref().is_some_and(|dash| dash.0 == vec![4.0, 6.0]));
        }
        other => panic!("expected a draw, got {other:?}"),
    }
    match &projected.drawing.items[2] {
        Item::Draw(draw) => {
            let DrawBody::Shape(shape) = &draw.body else {
                panic!("expected a rectangle shape");
            };
            assert!(matches!(
                shape.kind,
                ShapeKind::Rect { x, y, width, height }
                    if approx(x, 150.0)
                        && approx(y, 225.0)
                        && approx(width, 50.0)
                        && approx(height, 75.0)
            ));
            let Some(fill) = &draw.paint.fill else {
                panic!("expected a fill");
            };
            assert_eq!(
                fill.style,
                FillStyle::Solid {
                    color: Color::new(128, 191, 255)
                }
            );
            let Some(Stroke::Solid {
                color, cap, join, ..
            }) = &draw.paint.stroke
            else {
                panic!("expected a stroke");
            };
            assert_eq!(*color, Color::new(255, 0, 0));
            assert_eq!(*cap, Some(LineCap::Butt));
            assert_eq!(*join, Some(LineJoin::Miter { limit: 10.0 }));
        }
        other => panic!("expected a draw, got {other:?}"),
    }
    match &projected.drawing.items[3] {
        Item::Draw(draw) => {
            let DrawBody::Path(path) = &draw.body else {
                panic!("expected a path");
            };
            assert!(matches!(
                path.geometry.segments.last(),
                Some(Segment::Close)
            ));
            let Some(fill) = &draw.paint.fill else {
                panic!("expected a fill");
            };
            assert_eq!(
                fill.style,
                FillStyle::Solid {
                    color: Color::new(179, 179, 179)
                }
            );
        }
        other => panic!("expected a draw, got {other:?}"),
    }

    // simple-text-string: two merged text runs and an underline path.
    let document = read_fixture(&suite, "annex-h/simple-text-string.pdf");
    let projected = document_to_drawing(&document).expect("simple-text-string projects");
    assert!(projected.loss.is_faithful(), "{}", projected.loss);
    assert_eq!(projected.drawing.items.len(), 3);
    let text_of = |index: usize| match &projected.drawing.items[index] {
        Item::Draw(draw) => match &draw.body {
            DrawBody::Text(text) => text.clone(),
            other => panic!("expected text, got {other:?}"),
        },
        other => panic!("expected a draw, got {other:?}"),
    };
    let first = text_of(0);
    assert_eq!(first.content, "Hello 32000-2");
    assert_eq!(first.face.as_deref(), Some("Helvetica"));
    assert!(approx(first.x, 72.0) && approx(first.y, 300.0));
    assert!(approx(first.font_height, 24.0));
    let second = text_of(1);
    assert_eq!(second.content, "World");
    assert!(approx(second.x, 228.1) && approx(second.y, 300.0));
    match &projected.drawing.items[2] {
        Item::Draw(draw) => {
            let DrawBody::Path(path) = &draw.body else {
                panic!("expected an underline path");
            };
            match path.geometry.segments.as_slice() {
                [Segment::MoveTo { x: x0, y: y0 }, Segment::LineTo { x: x1, y: y1 }] => {
                    assert!(approx(*x0, 133.3) && approx(*y0, 302.0));
                    assert!(approx(*x1, 221.4) && approx(*y1, 302.0));
                }
                other => panic!("unexpected underline segments: {other:?}"),
            }
            let Some(Stroke::Solid { width, .. }) = &draw.paint.stroke else {
                panic!("expected a stroke");
            };
            assert!(matches!(width, Width::Scaled(value) if approx(*value, 1.2)));
        }
        other => panic!("expected a draw, got {other:?}"),
    }

    // minimal-pdf-file: one text run.
    let document = read_fixture(&suite, "annex-h/minimal-pdf-file.pdf");
    let drawing = document.to_drawing().expect("minimal page is faithful");
    assert_eq!(drawing.items.len(), 1);
    match &drawing.items[0] {
        Item::Draw(draw) => match &draw.body {
            DrawBody::Text(text) => {
                assert_eq!(text.content, "Minimal PDF file");
                assert!(approx(text.x, 125.0) && approx(text.y, 300.0));
                assert!(approx(text.font_height, 20.0));
                assert_eq!(text.face.as_deref(), Some("Helvetica"));
            }
            other => panic!("expected text, got {other:?}"),
        },
        other => panic!("expected a draw, got {other:?}"),
    }

    // hierarchical-lists: marked content is lost loudly; the text runs
    // still project.
    let document = read_fixture(&suite, "annex-h/hierarchical-lists.pdf");
    let page = document.pages().into_iter().next().unwrap();
    let projected = page_to_drawing(&page).unwrap();
    let codes: Vec<&str> = projected
        .loss
        .entries()
        .iter()
        .map(|entry| entry.code.as_str())
        .collect();
    assert!(codes.contains(&"marked-content"), "{codes:?}");
    let texts: Vec<&eikogram::TextDraw> = projected
        .drawing
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Draw(draw) => match &draw.body {
                DrawBody::Text(text) => Some(text),
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(texts.len(), 13);
    assert_eq!(texts[0].content, "INDEX");
    assert_eq!(texts[1].content, "1. ");
    assert_eq!(texts[12].content, "Wolves ");
    // The CTM translate (50, 500) plus the line leading (30) step.
    assert!(approx(texts[0].x, 50.0) && approx(texts[0].y, 100.0));
    assert!(approx(texts[1].x, 50.0) && approx(texts[1].y, 130.0));
    assert!(document.to_drawing().is_err());
}

#[test]
fn every_corpus_page_projects_and_round_trips_through_a_lowered_document() {
    let Some(suite) = suite_dir() else {
        eprintln!("skipping: no pdf-testsuite checkout next to this repo");
        return;
    };
    let corpus = suite.join("corpus");
    let mut projected_pages = 0usize;
    let mut lossy_pages = 0usize;
    let mut faithful_pages = 0usize;

    for path in corpus_paths(&corpus) {
        let relative_path = relative(&corpus, &path);
        let bytes = fs::read(&path).expect("fixture is readable");
        let Ok(document) = parse(&bytes) else {
            continue;
        };
        for page in document.pages() {
            let projected = page_to_drawing(&page)
                .unwrap_or_else(|loss| panic!("{relative_path}: page projection failed: {loss}"));
            projected_pages += 1;
            if projected.loss.is_faithful() {
                faithful_pages += 1;
            } else {
                lossy_pages += 1;
            }

            let lowered = drawing_to_document(&projected.drawing)
                .unwrap_or_else(|loss| panic!("{relative_path}: lowering failed: {loss}"));
            let lowered_bytes = eikogram_pdf::to_bytes(&lowered.document);
            let reparsed = parse(&lowered_bytes).unwrap_or_else(|error| {
                panic!("{relative_path}: lowered PDF does not reparse: {error}")
            });
            let pages = reparsed.pages();
            assert_eq!(pages.len(), 1, "{relative_path}: lowered PDF page count");
            let reprojected = page_to_drawing(&pages[0])
                .unwrap_or_else(|loss| panic!("{relative_path}: reprojection failed: {loss}"));
            assert_same_drawing(&relative_path, &projected.drawing, &reprojected.drawing);

            // A faithful page projects to a drawing the PDF lowering can
            // express faithfully too. A lossy page lowers the approximated
            // drawing (the approximation is now explicit geometry), so the
            // reprojection may be faithful.
            if projected.loss.is_faithful() {
                assert!(
                    reprojected.loss.is_faithful(),
                    "{relative_path}: a faithful drawing became lossy on the round trip: {}",
                    reprojected.loss
                );
            }
        }
    }

    assert!(
        projected_pages >= 20,
        "the corpus unexpectedly shrank: only {projected_pages} pages projected"
    );
    assert!(
        faithful_pages > 0,
        "no faithful page projections in the corpus"
    );
    assert!(lossy_pages > 0, "no lossy page projections in the corpus");
}

#[test]
fn document_to_drawing_and_from_drawing_traits_work_end_to_end() {
    let Some(suite) = suite_dir() else {
        eprintln!("skipping: no pdf-testsuite checkout next to this repo");
        return;
    };
    let document = read_fixture(&suite, "annex-h/simple-graphics.pdf");
    let drawing = document.to_drawing().expect("faithful trait projection");
    let lowered = Document::from_drawing(&drawing).expect("faithful trait lowering");
    let bytes = eikogram_pdf::to_bytes(&lowered);
    let reparsed = parse(&bytes).expect("lowered document reparses");
    let round_tripped = reparsed.to_drawing().expect("round-trip projection");
    assert_same_drawing("annex-h/simple-graphics.pdf", &drawing, &round_tripped);
}

#[test]
fn fixtures_without_pages_fail_to_project() {
    let Some(suite) = suite_dir() else {
        eprintln!("skipping: no pdf-testsuite checkout next to this repo");
        return;
    };
    let mut checked = 0;
    for path in corpus_paths(&suite.join("corpus")) {
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        let Ok(document) = parse(&bytes) else {
            continue;
        };
        if document.pages().is_empty() {
            let loss = document_to_drawing(&document).unwrap_err();
            assert_eq!(
                loss.entries().first().map(|entry| entry.code.as_str()),
                Some("no-pages")
            );
            checked += 1;
        }
    }
    // The synthetic structure fixtures carry no page tree.
    assert!(checked >= 1, "expected at least one page-less fixture");
}
