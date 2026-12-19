//! The eikogram projection: the PDF page model <-> Eikogram Drawing Model.
//!
//! PDF is two layers: a container document model (objects, pages, resources,
//! streams) and, inside a page, a content stream that is a vector drawing
//! program. This module is the projection between that drawing program and
//! the format-neutral Eikogram Drawing Model ([`eikogram::Drawing`]):
//!
//! * **to drawing** — [`page_to_drawing`] (and the [`ToDrawing`] impls on
//!   [`Document`], first page, and [`Page`]) interprets the page content
//!   stream operators (m, l, c, v, y, h, re, S, f, B, W, q/Q, cm, colour,
//!   text, image XObjects, ...) and emits the Eikogram vocabulary: resolved
//!   y-down output-space geometry, [`PathDraw`] / [`ShapeDraw`] items,
//!   resolved fills/strokes, text runs, clip definitions, and image
//!   XObjects as [`Raster`] references. Everything the drawing model cannot
//!   carry is recorded in the [`LossReport`] (see the stable codes below).
//! * **from drawing** — [`drawing_to_document`] (and the [`FromDrawing`] impl
//!   for [`Document`]) writes a [`Drawing`] into a PDF page content stream:
//!   paths and shapes, paint, text runs, image XObjects, clip brackets, and
//!   transform groups.
//!
//! # Losses (loud, never silent)
//!
//! The [`ToDrawing`] / [`FromDrawing`] trait methods return `Err(LossReport)`
//! when the projection loses anything: a faithful projection answers `Ok`.
//! Callers that want the best-effort drawing *and* its loss report use
//! [`page_to_drawing`] / [`document_to_drawing`] / [`drawing_to_document`],
//! which return a [`ProjectedDrawing`] / [`LoweredDocument`] pairing the
//! model with its [`LossReport`].
//!
//! Stable loss codes emitted by the page-to-drawing direction include:
//!
//! | code | meaning |
//! |---|---|
//! | `operator-unsupported` | content-stream operator not interpreted |
//! | `operator-malformed` | operand count/type did not match the operator |
//! | `marked-content` | `BMC` / `BDC` / `EMC` / `MP` / `DP` structure tags |
//! | `fill-rule` | even-odd fill rule (`f*`, `B*`, `b*`) not carried |
//! | `clip-fill-rule` | even-odd clip rule (`W*`) not carried |
//! | `clip-intersection` | a clip intersecting an active clip |
//! | `dash-phase` | non-zero dash phase not carried |
//! | `color-space-cmyk` | DeviceCMYK colour approximated as sRGB |
//! | `color-space-unsupported` | ICC / named / other colour space |
//! | `pattern-fill` | pattern colour (`scn` with a pattern name) |
//! | `text-advance` | glyph advance after a text run is not carried |
//! | `text-tj-adjustment` | `TJ` numeric adjustments not carried |
//! | `text-encoding` | non-ASCII text bytes decoded approximately |
//! | `text-char-spacing`, `text-word-spacing`, `text-horizontal-scaling`,
//!   `text-rise`, `text-rendering-mode` | text-state parameters not carried |
//! | `text-transform`, `text-rotation-rounded` | text matrix rotation facts |
//! | `font-missing`, `font-cid`, `font-type3`, `font-program` | font facts |
//! | `image-filter-unsupported`, `image-smask`, `image-mask`,
//!   `image-transform-rotated` | image XObject facts |
//! | `page-mediabox-defaulted`, `page-mediabox-invalid`, `page-rotate`,
//!   `page-crop-box` | page-level facts |
//!
//! Stable loss codes emitted by the drawing-to-PDF direction include:
//! `shape-approximated` (ellipse / rounded rect as cubic Béziers),
//! `arc-approximated`, `fill-pattern-unsupported`, `hatch-pattern-unsupported`,
//! `stroke-none-with-zero-width`, `clip-missing`, `clip-reset-unsupported`,
//! `clip-from-path-unsupported`, `image-png-unsupported`,
//! `image-jpeg-unreadable`, `text-style`, `text-anchor`, `text-baseline`,
//! `text-encoding-non-ascii`, `font-defaulted`, `run-provenance`,
//! `run-device-paint`, `run-scale`, `canvas-scale`, `canvas-flag`.
//!
//! # Geometry convention
//!
//! PDF user space is y-up with the origin at the MediaBox lower-left; the
//! Eikogram Drawing Model is y-down output space. The page transformer
//! resolves every coordinate at operator time:
//! `x_out = x_pdf - MediaBox.llx`, `y_out = MediaBox.ury - y_pdf`, with the
//! current transformation matrix applied first. Lengths (font height, stroke
//! width, dash lengths) are scaled by the CTM and carry over unchanged in the
//! unit-preserving flip. The inverse lowering applies `y_pdf = height - y_out`
//! on a page whose MediaBox is `[0 0 width height]`.

use std::collections::HashMap;

use eikogram::{
    Arrangement, BareRect, BaselineMode, Canvas, ClipDef, ClipShape, Color, CoordJoin, Dash, Draw,
    DrawBody, Drawing, Fill, FillStyle, FromDrawing, ImageArrangement, ImageDraw, Item, LineCap,
    LineJoin, LossReport, Matrix, PathDraw, PathGeometry, PathPaint, Preamble, Raster,
    RasterFormat, Segment, ShapeDraw, ShapeKind, Stroke, TextAnchor, TextDraw, ToDrawing, Width,
};

use crate::content::{parse_content, ContentItem, InlineImage, Operation};
use crate::filters;
use crate::model::{Document, Object, Value};
use crate::page::{deref, resource_in, Page};

/// The result of a successful page-to-drawing projection: the drawing plus
/// the loss report (empty when faithful).
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectedDrawing {
    pub drawing: Drawing,
    pub loss: LossReport,
}

/// The result of a successful drawing-to-PDF lowering: the document plus the
/// loss report (empty when faithful).
#[derive(Clone, Debug)]
pub struct LoweredDocument {
    pub document: Document,
    pub loss: LossReport,
}

// ---------------------------------------------------------------------------
// Small numeric / matrix helpers (PDF affine convention: [a b c d e f]).
// ---------------------------------------------------------------------------

fn mul(a: &Matrix, b: &Matrix) -> Matrix {
    Matrix {
        m11: a.m11 * b.m11 + a.m12 * b.m21,
        m12: a.m11 * b.m12 + a.m12 * b.m22,
        m21: a.m21 * b.m11 + a.m22 * b.m21,
        m22: a.m21 * b.m12 + a.m22 * b.m22,
        dx: a.dx * b.m11 + a.dy * b.m21 + b.dx,
        dy: a.dx * b.m12 + a.dy * b.m22 + b.dy,
    }
}

fn apply(m: &Matrix, x: f64, y: f64) -> (f64, f64) {
    (m.m11 * x + m.m21 * y + m.dx, m.m12 * x + m.m22 * y + m.dy)
}

fn apply_linear(m: &Matrix, x: f64, y: f64) -> (f64, f64) {
    (m.m11 * x + m.m21 * y, m.m12 * x + m.m22 * y)
}

fn matrix_of(values: &[f64]) -> Matrix {
    Matrix {
        m11: values[0],
        m12: values[1],
        m21: values[2],
        m22: values[3],
        dx: values[4],
        dy: values[5],
    }
}

/// The MediaBox-to-output-space mapping: translate away from `llx` and flip
/// the PDF y axis around the MediaBox top (`ury`).
#[derive(Clone, Copy, Debug)]
struct Viewport {
    llx: f64,
    ury: f64,
    width: f64,
    height: f64,
}

impl Viewport {
    fn output(&self, x: f64, y: f64) -> (f64, f64) {
        (x - self.llx, self.ury - y)
    }
}

fn number_of(value: &Value) -> Option<f64> {
    match value {
        Value::Integer(number) => Some(*number as f64),
        Value::Real(number) => Some(*number),
        _ => None,
    }
}

fn name_of(value: &Value) -> Option<&[u8]> {
    match value {
        Value::Name(name) => Some(name),
        _ => None,
    }
}

fn unit_to_u8(value: f64) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn cmyk_to_color(c: f64, m: f64, y: f64, k: f64) -> Color {
    let c = c.clamp(0.0, 1.0);
    let m = m.clamp(0.0, 1.0);
    let y = y.clamp(0.0, 1.0);
    let k = k.clamp(0.0, 1.0);
    Color::new(
        unit_to_u8((1.0 - c) * (1.0 - k)),
        unit_to_u8((1.0 - m) * (1.0 - k)),
        unit_to_u8((1.0 - y) * (1.0 - k)),
    )
}

fn dict_get<'a>(dict: &'a [(Value, Value)], key: &[u8]) -> Option<&'a Value> {
    dict.iter()
        .find(|(name, _)| matches!(name, Value::Name(name) if name == key))
        .map(|(_, value)| value)
}

fn operands_f64(operation: &Operation, arity: usize) -> Option<Vec<f64>> {
    if operation.operands.len() != arity {
        return None;
    }
    operation.operands.iter().map(number_of).collect()
}

// ---------------------------------------------------------------------------
// Drawing -> PDF lowering.
// ---------------------------------------------------------------------------

/// Format a number for a PDF content stream. PDF has no exponent notation,
/// so fixed decimal notation is emitted and trailing zeroes trimmed.
fn fmt_number(value: f64) -> String {
    if !value.is_finite() {
        return "0".to_string();
    }
    let mut text = format!("{value:.6}");
    if text.contains('.') {
        while text.ends_with('0') {
            text.pop();
        }
        if text.ends_with('.') {
            text.pop();
        }
    }
    if text == "-0" || text.is_empty() {
        "0".to_string()
    } else {
        text
    }
}

fn pdf_string_literal(content: &str) -> String {
    let mut out = String::from("(");
    for ch in content.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '(' => out.push_str("\\("),
            ')' => out.push_str("\\)"),
            c if (' '..='~').contains(&c) => out.push(c),
            c if (c as u32) < 0x100 => out.push_str(&format!("\\{:03o}", c as u32)),
            _ => {}
        }
    }
    out.push(')');
    out
}

fn pdf_string(content: &str) -> (String, bool) {
    if content.chars().all(|ch| (ch as u32) < 0x80) {
        (pdf_string_literal(content), false)
    } else {
        let mut out = String::from("<FEFF");
        for unit in content.encode_utf16() {
            out.push_str(&format!("{unit:04X}"));
        }
        out.push('>');
        (out, true)
    }
}

fn parse_hex_color(text: &str) -> Option<Color> {
    let hex = text.strip_prefix('#').unwrap_or(text);
    match hex.len() {
        6 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            Some(Color::new(r, g, b))
        }
        3 => {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
            Some(Color::new(r, g, b))
        }
        _ => None,
    }
}

/// Parse the frame dimensions and component count out of a JPEG payload by
/// walking its marker segments to the SOF marker.
fn jpeg_frame(bytes: &[u8]) -> Option<(u32, u32, u8)> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut index = 2usize;
    while index + 1 < bytes.len() {
        if bytes[index] != 0xFF {
            index += 1;
            continue;
        }
        // Skip fill bytes.
        while index < bytes.len() && bytes[index] == 0xFF {
            index += 1;
        }
        let Some(&marker) = bytes.get(index) else {
            break;
        };
        index += 1;
        // Standalone markers (SOI, EOI, RSTn, TEM).
        if marker == 0xD8 || marker == 0xD9 || marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
            continue;
        }
        let Some(high) = bytes.get(index) else {
            break;
        };
        let Some(low) = bytes.get(index + 1) else {
            break;
        };
        let length = usize::from(u16::from_be_bytes([*high, *low]));
        if length < 2 {
            break;
        }
        let is_sof = matches!(
            marker,
            0xC0 | 0xC1
                | 0xC2
                | 0xC3
                | 0xC5
                | 0xC6
                | 0xC7
                | 0xC9
                | 0xCA
                | 0xCB
                | 0xCD
                | 0xCE
                | 0xCF
        );
        if is_sof {
            let segment = bytes.get(index + 2..index + length)?;
            if segment.len() < 6 {
                return None;
            }
            let height = u32::from(u16::from_be_bytes([segment[1], segment[2]]));
            let width = u32::from(u16::from_be_bytes([segment[3], segment[4]]));
            let components = segment[5];
            return Some((width, height, components));
        }
        if index + length > bytes.len() {
            break;
        }
        index += length;
    }
    None
}

struct PendingImage {
    name: String,
    payload: Vec<u8>,
    width: u32,
    height: u32,
    color_space: &'static str,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OpenKind {
    Group,
    State,
}

struct Lowerer {
    width: f64,
    height: f64,
    content: String,
    loss: LossReport,
    clips: HashMap<u32, ClipShape>,
    fonts: Vec<String>,
    font_names: HashMap<String, String>,
    images: Vec<PendingImage>,
    open: Vec<OpenKind>,
}

impl Lowerer {
    fn new(width: f64, height: f64) -> Self {
        Lowerer {
            width,
            height,
            content: String::new(),
            loss: LossReport::faithful(),
            clips: HashMap::new(),
            fonts: Vec::new(),
            font_names: HashMap::new(),
            images: Vec::new(),
            open: Vec::new(),
        }
    }

    fn line(&mut self, text: &str) {
        self.content.push_str(text);
        self.content.push('\n');
    }

    fn to_pdf(&self, x: f64, y: f64) -> (f64, f64) {
        (x, self.height - y)
    }

    fn conjugate(&self, transform: &Matrix) -> Matrix {
        // F is the output flip (x, y) -> (x, height - y); F is its own
        // inverse. A transform authored in output space lowers to
        // C = F * T * F in PDF user space, where multiply(a, b) applies a
        // then b.
        let flip = Matrix {
            m11: 1.0,
            m12: 0.0,
            m21: 0.0,
            m22: -1.0,
            dx: 0.0,
            dy: self.height,
        };
        mul(&flip, &mul(transform, &flip))
    }

    fn emit_cm(&mut self, matrix: &Matrix) {
        self.line(&format!(
            "{} {} {} {} {} {} cm",
            fmt_number(matrix.m11),
            fmt_number(matrix.m12),
            fmt_number(matrix.m21),
            fmt_number(matrix.m22),
            fmt_number(matrix.dx),
            fmt_number(matrix.dy)
        ));
    }

    fn emit_geometry(&mut self, geometry: &PathGeometry) {
        let mut current: Option<(f64, f64)> = None;
        for segment in &geometry.segments {
            match *segment {
                Segment::MoveTo { x, y } => {
                    let (px, py) = self.to_pdf(x, y);
                    self.line(&format!("{} {} m", fmt_number(px), fmt_number(py)));
                    current = Some((x, y));
                }
                Segment::LineTo { x, y } => {
                    let (px, py) = self.to_pdf(x, y);
                    self.line(&format!("{} {} l", fmt_number(px), fmt_number(py)));
                    current = Some((x, y));
                }
                Segment::CubicTo {
                    x1,
                    y1,
                    x2,
                    y2,
                    x,
                    y,
                } => {
                    let (p1x, p1y) = self.to_pdf(x1, y1);
                    let (p2x, p2y) = self.to_pdf(x2, y2);
                    let (px, py) = self.to_pdf(x, y);
                    self.line(&format!(
                        "{} {} {} {} {} {} c",
                        fmt_number(p1x),
                        fmt_number(p1y),
                        fmt_number(p2x),
                        fmt_number(p2y),
                        fmt_number(px),
                        fmt_number(py)
                    ));
                    current = Some((x, y));
                }
                Segment::ArcTo {
                    rx,
                    ry,
                    rotation,
                    large,
                    sweep,
                    x,
                    y,
                } => {
                    let from = current.unwrap_or((x, y));
                    let cubics = arc_to_cubics(from, rx, ry, rotation, large, sweep, (x, y));
                    if !cubics.is_empty() {
                        self.loss.push(
                            "arc-approximated",
                            "an elliptical arc segment is emitted as cubic Béziers in PDF",
                        );
                    }
                    for cubic in cubics {
                        let (p1x, p1y) = self.to_pdf(cubic[0].0, cubic[0].1);
                        let (p2x, p2y) = self.to_pdf(cubic[1].0, cubic[1].1);
                        let (px, py) = self.to_pdf(cubic[2].0, cubic[2].1);
                        self.line(&format!(
                            "{} {} {} {} {} {} c",
                            fmt_number(p1x),
                            fmt_number(p1y),
                            fmt_number(p2x),
                            fmt_number(p2y),
                            fmt_number(px),
                            fmt_number(py)
                        ));
                    }
                    current = Some((x, y));
                }
                Segment::Close => {
                    self.line("h");
                }
            }
        }
    }

    fn register_font(&mut self, face: &str) -> String {
        if let Some(name) = self.font_names.get(face) {
            return name.clone();
        }
        let name = format!("F{}", self.fonts.len() + 1);
        self.fonts.push(face.to_string());
        self.font_names.insert(face.to_string(), name.clone());
        name
    }

    fn emit_rect_clip(&mut self, x: f64, y: f64, width: f64, height: f64) {
        let (x, width) = if width < 0.0 {
            (x + width, -width)
        } else {
            (x, width)
        };
        let (y, height) = if height < 0.0 {
            (y + height, -height)
        } else {
            (y, height)
        };
        let (px, py) = self.to_pdf(x, y + height);
        self.line(&format!(
            "{} {} {} {} re W n",
            fmt_number(px),
            fmt_number(py),
            fmt_number(width),
            fmt_number(height)
        ));
    }

    fn emit_clip_shape(&mut self, shape: &ClipShape) {
        let geometry = match shape {
            ClipShape::Bounds(geometry) | ClipShape::Path(geometry) => geometry,
        };
        self.emit_geometry(geometry);
        self.line("W n");
    }

    fn open_group(&mut self) {
        self.line("q");
        self.open.push(OpenKind::Group);
    }

    fn close_group(&mut self) {
        match self.open.pop() {
            Some(OpenKind::Group) => self.line("Q"),
            Some(OpenKind::State) => {
                self.open.push(OpenKind::State);
                self.loss.push(
                    "group-close-mismatch",
                    "GroupClose found inside an open state push",
                );
            }
            None => self
                .loss
                .push("group-unclosed", "GroupClose without a matching GroupOpen"),
        }
    }

    fn push_state(&mut self) {
        self.line("q");
        self.open.push(OpenKind::State);
    }

    fn pop_state(&mut self) {
        match self.open.pop() {
            Some(OpenKind::State) => self.line("Q"),
            Some(OpenKind::Group) => {
                self.open.push(OpenKind::Group);
                self.loss.push(
                    "state-pop-mismatch",
                    "StatePop found inside an open transform group",
                );
            }
            None => self
                .loss
                .push("state-underflow", "StatePop without a matching StatePush"),
        }
    }

    fn close_open(&mut self) {
        while let Some(kind) = self.open.pop() {
            self.line("Q");
            match kind {
                OpenKind::Group => self
                    .loss
                    .push("group-unclosed", "a transform group was left open"),
                OpenKind::State => self
                    .loss
                    .push("state-unclosed", "a pushed canvas state was left open"),
            }
        }
    }

    fn emit_items(&mut self, items: &[Item]) {
        let mut index = 0usize;
        while index < items.len() {
            match &items[index] {
                Item::GroupOpen { transform } => {
                    let matrix = self.conjugate(transform);
                    self.open_group();
                    self.emit_cm(&matrix);
                    index += 1;
                }
                Item::GroupClose => {
                    self.close_group();
                    index += 1;
                }
                Item::StatePush => {
                    self.push_state();
                    index += 1;
                }
                Item::StatePop => {
                    self.pop_state();
                    index += 1;
                }
                Item::DefineClip(def) => {
                    if self.clips.insert(def.id, def.shape.clone()).is_some() {
                        self.loss.push(
                            "clip-redefined",
                            format!("clip id {} was defined more than once", def.id),
                        );
                    }
                    index += 1;
                }
                Item::DefineRasterPattern(_) => {
                    self.loss.push(
                        "raster-pattern-unsupported",
                        "a raster pattern definition has no PDF tiling-pattern lowering here",
                    );
                    index += 1;
                }
                Item::DefineHatchPattern(_) => {
                    self.loss.push(
                        "hatch-pattern-unsupported",
                        "a hatch pattern definition has no PDF tiling-pattern lowering here",
                    );
                    index += 1;
                }
                Item::ClipRectangle(rect) => {
                    self.emit_rect_clip(
                        rect.left as f64,
                        rect.top as f64,
                        (rect.right - rect.left) as f64,
                        (rect.bottom - rect.top) as f64,
                    );
                    index += 1;
                }
                Item::ClipReset => {
                    self.loss.push(
                        "clip-reset-unsupported",
                        "PDF cannot reset the clipping path without restoring a saved state",
                    );
                    index += 1;
                }
                Item::ClipFromPath => {
                    self.loss.push(
                        "clip-from-path-unsupported",
                        "ClipFromPath has no current drawing path in the PDF lowering",
                    );
                    index += 1;
                }
                Item::Draw(draw) => {
                    if let Some(clip_id) = draw.paint.clip {
                        let mut end = index + 1;
                        while end < items.len() {
                            match &items[end] {
                                Item::Draw(next) if next.paint.clip == Some(clip_id) => end += 1,
                                _ => break,
                            }
                        }
                        match self.clips.get(&clip_id).cloned() {
                            Some(shape) => {
                                self.line("q");
                                self.emit_clip_shape(&shape);
                                for item in &items[index..end] {
                                    if let Item::Draw(next) = item {
                                        self.emit_draw(next);
                                    }
                                }
                                self.line("Q");
                            }
                            None => {
                                self.loss.push(
                                    "clip-missing",
                                    format!("a drawn run references undefined clip id {clip_id}"),
                                );
                                for item in &items[index..end] {
                                    if let Item::Draw(next) = item {
                                        self.emit_draw(next);
                                    }
                                }
                            }
                        }
                        index = end;
                    } else {
                        self.emit_draw(draw);
                        index += 1;
                    }
                }
            }
        }
    }

    fn emit_draw(&mut self, draw: &Draw) {
        if draw.provenance.is_some() {
            self.loss.push(
                "run-provenance",
                "a run's carried provenance payload has no PDF content-stream form",
            );
        }
        if draw.device_paint.is_some() {
            self.loss.push(
                "run-device-paint",
                "a run's resolved device paint has no PDF content-stream form",
            );
        }
        if let Some(scale) = draw.scale {
            if scale != 1 {
                self.loss.push(
                    "run-scale",
                    format!("a run's device-unit scale override ({scale}) is not carried"),
                );
            }
        }

        let mut brackets = 0usize;
        if let Some(rect) = draw.clip_bracket {
            self.line("q");
            self.emit_rect_clip(
                rect.left as f64,
                rect.top as f64,
                (rect.right - rect.left) as f64,
                (rect.bottom - rect.top) as f64,
            );
            brackets += 1;
        }
        if let Some(transform) = &draw.world_transform {
            let matrix = self.conjugate(transform);
            self.line("q");
            self.emit_cm(&matrix);
            brackets += 1;
        }
        if let Some(origin) = draw.origin {
            self.line("q");
            self.line(&format!(
                "1 0 0 1 {} {} cm",
                fmt_number(origin.x as f64),
                fmt_number(-(origin.y as f64))
            ));
            brackets += 1;
        }

        self.emit_draw_body(draw);

        for _ in 0..brackets {
            self.line("Q");
        }
    }

    fn emit_draw_body(&mut self, draw: &Draw) {
        match &draw.body {
            DrawBody::Shape(shape) => {
                self.emit_shape(&shape.kind);
                let op = self.emit_paint(&draw.paint);
                self.line(op);
            }
            DrawBody::Path(path) => {
                self.emit_geometry(&path.geometry);
                let op = self.emit_paint(&draw.paint);
                self.line(op);
            }
            DrawBody::Text(text) => self.emit_text(text),
            DrawBody::Image(image) => self.emit_image(image),
            DrawBody::BareRect(rect) => self.emit_bare_rect(rect),
        }
    }

    fn emit_shape(&mut self, kind: &ShapeKind) {
        match *kind {
            ShapeKind::Rect {
                x,
                y,
                width,
                height,
            } => {
                let (x, width) = if width < 0.0 {
                    (x + width, -width)
                } else {
                    (x, width)
                };
                let (y, height) = if height < 0.0 {
                    (y + height, -height)
                } else {
                    (y, height)
                };
                let (px, py) = self.to_pdf(x, y + height);
                self.line(&format!(
                    "{} {} {} {} re",
                    fmt_number(px),
                    fmt_number(py),
                    fmt_number(width),
                    fmt_number(height)
                ));
            }
            ShapeKind::Ellipse { cx, cy, rx, ry } => {
                self.loss.push(
                    "shape-approximated",
                    "an ellipse is emitted as four cubic Béziers in PDF",
                );
                self.emit_geometry(&ellipse_geometry(cx, cy, rx, ry));
            }
            ShapeKind::RoundedRect {
                x,
                y,
                width,
                height,
                rx,
                ry,
            } => {
                self.loss.push(
                    "shape-approximated",
                    "a rounded rectangle is emitted as cubic Béziers in PDF",
                );
                self.emit_geometry(&rounded_rect_geometry(x, y, width, height, rx, ry));
            }
        }
    }

    fn emit_paint(&mut self, paint: &PathPaint) -> &'static str {
        let mut fill_color: Option<Color> = None;
        if let Some(fill) = &paint.fill {
            match &fill.style {
                FillStyle::None => {}
                FillStyle::Solid { color } => fill_color = Some(*color),
                FillStyle::PatternRef { id } => self.loss.push(
                    "fill-pattern-unsupported",
                    format!("a pattern fill reference ({id}) is not lowered to a PDF pattern"),
                ),
                FillStyle::HatchRef { id } => self.loss.push(
                    "hatch-pattern-unsupported",
                    format!("a hatch fill reference ({id}) is not lowered to a PDF pattern"),
                ),
            }
        }

        struct StrokeSpec {
            color: Color,
            width: f64,
            dash: Option<Vec<f64>>,
            cap: Option<LineCap>,
            join: Option<LineJoin>,
        }
        let mut stroke_spec: Option<StrokeSpec> = None;
        if let Some(stroke) = &paint.stroke {
            match stroke {
                Stroke::Solid {
                    color,
                    width,
                    dash,
                    cap,
                    join,
                } => {
                    let width = match width {
                        Width::Scaled(value) => *value,
                        Width::OnePixel | Width::OneLegacy => 1.0,
                        Width::Count(count) => *count as f64,
                        Width::Zero => 0.0,
                    };
                    stroke_spec = Some(StrokeSpec {
                        color: *color,
                        width,
                        dash: dash.as_ref().map(|dash| dash.0.clone()),
                        cap: *cap,
                        join: join.clone(),
                    });
                }
                Stroke::NoneWithZeroWidth => self.loss.push(
                    "stroke-none-with-zero-width",
                    "the doubly-unpainted zero-width stroke quirk is not carried",
                ),
                Stroke::FromFill { color } => {
                    stroke_spec = Some(StrokeSpec {
                        color: *color,
                        width: 1.0,
                        dash: None,
                        cap: None,
                        join: None,
                    });
                }
            }
        }
        if paint.stroke_from_fill && stroke_spec.is_none() {
            if let Some(color) = fill_color {
                stroke_spec = Some(StrokeSpec {
                    color,
                    width: 1.0,
                    dash: None,
                    cap: None,
                    join: None,
                });
            }
        }

        if let Some(color) = fill_color {
            self.line(&format!(
                "{} {} {} rg",
                fmt_number(f64::from(color.red) / 255.0),
                fmt_number(f64::from(color.green) / 255.0),
                fmt_number(f64::from(color.blue) / 255.0)
            ));
        }
        if let Some(spec) = &stroke_spec {
            self.line(&format!(
                "{} {} {} RG",
                fmt_number(f64::from(spec.color.red) / 255.0),
                fmt_number(f64::from(spec.color.green) / 255.0),
                fmt_number(f64::from(spec.color.blue) / 255.0)
            ));
            self.line(&format!("{} w", fmt_number(spec.width)));
            // PDF graphics state is sticky across draws; write every stroke
            // parameter so a previous draw's dash/cap/join cannot leak.
            let cap = spec.cap.unwrap_or(LineCap::Butt);
            let cap_code = match cap {
                LineCap::Butt => 0,
                LineCap::Round => 1,
                LineCap::Square => 2,
            };
            self.line(&format!("{cap_code} J"));
            let join = spec.join.clone().unwrap_or(LineJoin::Miter { limit: 10.0 });
            let (join_code, limit) = match &join {
                LineJoin::Miter { limit } => (0, *limit),
                LineJoin::Round => (1, 10.0),
                LineJoin::Bevel => (2, 10.0),
            };
            self.line(&format!("{join_code} j"));
            self.line(&format!("{} M", fmt_number(limit)));
            let dash = spec.dash.clone().unwrap_or_default();
            let body: Vec<String> = dash.iter().map(|value| fmt_number(*value)).collect();
            self.line(&format!("[{}] 0 d", body.join(" ")));
        }

        match (fill_color.is_some(), stroke_spec.is_some()) {
            (true, true) => "B",
            (true, false) => "f",
            (false, true) => "S",
            (false, false) => "n",
        }
    }

    fn emit_bare_rect(&mut self, rect: &BareRect) {
        let parsed = (|| -> Option<(f64, f64, f64, f64)> {
            let x = rect.x.trim().parse::<f64>().ok()?;
            let y = rect.y.trim().parse::<f64>().ok()?;
            let width = rect.width.trim().parse::<f64>().ok()?;
            let height = rect.height.trim().parse::<f64>().ok()?;
            Some((x, y, width, height))
        })();
        let Some((x, y, width, height)) = parsed else {
            self.loss.push(
                "bare-rect-unparsed",
                "a BareRect's textual geometry values are not numeric",
            );
            return;
        };
        if let Some(color) = parse_hex_color(&rect.fill) {
            self.line(&format!(
                "{} {} {} rg",
                fmt_number(f64::from(color.red) / 255.0),
                fmt_number(f64::from(color.green) / 255.0),
                fmt_number(f64::from(color.blue) / 255.0)
            ));
        } else {
            self.loss.push(
                "bare-rect-fill",
                format!("a BareRect fill colour {:?} is not a hex colour", rect.fill),
            );
        }
        let (px, py) = self.to_pdf(x, y + height);
        self.line(&format!(
            "{} {} {} {} re f",
            fmt_number(px),
            fmt_number(py),
            fmt_number(width),
            fmt_number(height)
        ));
    }

    fn emit_text(&mut self, text: &TextDraw) {
        if text.italic {
            self.loss.push(
                "text-style",
                "an italic text style is not carried by the PDF content stream",
            );
        }
        if text.underline {
            self.loss.push(
                "text-style",
                "an underline text style is not carried by the PDF content stream",
            );
        }
        if text.strikeout {
            self.loss.push(
                "text-style",
                "a strikeout text style is not carried by the PDF content stream",
            );
        }
        if text.weight != 0 {
            self.loss.push(
                "text-style",
                format!(
                    "text weight {} is not carried by the PDF content stream",
                    text.weight
                ),
            );
        }
        if text.anchor != TextAnchor::Start {
            self.loss.push(
                "text-anchor",
                "a text anchor other than Start is treated as Start",
            );
        }
        if text.baseline != BaselineMode::AtY {
            self.loss
                .push("text-baseline", "a raised text baseline is treated as AtY");
        }
        if text.native.is_some() {
            self.loss.push(
                "text-native",
                "recovered native font facts are not carried by the PDF content stream",
            );
        }
        if text.device_run.is_some() {
            self.loss.push(
                "text-device-run",
                "resolved device text facts are not carried by the PDF content stream",
            );
        }

        let face = match &text.face {
            Some(face) if !face.is_empty() => face.clone(),
            _ => {
                self.loss
                    .push("font-defaulted", "a text run without a face uses Helvetica");
                "Helvetica".to_string()
            }
        };
        let resource = self.register_font(&face);

        let (literal, non_ascii) = pdf_string(&text.content);
        if non_ascii {
            self.loss.push(
                "text-encoding-non-ascii",
                "non-ASCII text is emitted as a UTF-16BE hex string; the simple font's encoding does not cover it",
            );
        }

        let rotation = text.rotation.unwrap_or(0) as f64;
        let radians = rotation.to_radians();
        let (sin, cos) = radians.sin_cos();
        let (px, py) = self.to_pdf(text.x, text.y);

        self.line("BT");
        self.line(&format!(
            "/{} {} Tf",
            resource,
            fmt_number(text.font_height)
        ));
        self.line(&format!(
            "{} {} {} rg",
            fmt_number(f64::from(text.color.red) / 255.0),
            fmt_number(f64::from(text.color.green) / 255.0),
            fmt_number(f64::from(text.color.blue) / 255.0)
        ));
        self.line(&format!(
            "{} {} {} {} {} {} Tm",
            fmt_number(cos),
            fmt_number(-sin),
            fmt_number(sin),
            fmt_number(cos),
            fmt_number(px),
            fmt_number(py)
        ));
        self.line(&format!("{literal} Tj"));
        self.line("ET");
    }

    fn emit_image(&mut self, image: &ImageDraw) {
        let (payload, frame) = match &image.raster.format {
            RasterFormat::Jpeg { .. } => {
                let frame = jpeg_frame(&image.raster.payload);
                if frame.is_none() {
                    self.loss.push(
                        "image-jpeg-unreadable",
                        "a JPEG raster payload has no readable SOF frame header",
                    );
                    return;
                }
                (image.raster.payload.clone(), frame.unwrap())
            }
            RasterFormat::Png => {
                self.loss.push(
                    "image-png-unsupported",
                    "a PNG raster payload cannot be embedded in a PDF image XObject without re-encoding",
                );
                return;
            }
        };
        let (pixel_width, pixel_height, components) = frame;
        let color_space = match components {
            1 => "DeviceGray",
            3 => "DeviceRGB",
            4 => "DeviceCMYK",
            _ => {
                self.loss.push(
                    "image-colorspace",
                    format!("a JPEG with {components} colour components has no PDF colour space"),
                );
                return;
            }
        };

        let (x, y, width, height) = match &image.arrangement {
            ImageArrangement::Calibrated {
                width,
                height,
                x,
                y,
            } => (*x, *y, *width, *height),
            ImageArrangement::Placed {
                x,
                y,
                width,
                height,
            } => (*x, *y, *width, *height),
            ImageArrangement::BodyBounds {
                x,
                y,
                width,
                height,
            } => (*x as f64, *y, *width as f64, *height as f64),
            ImageArrangement::Device {
                destination,
                extent,
                ..
            } => (
                destination.x as f64,
                destination.y as f64,
                extent.x as f64,
                extent.y as f64,
            ),
        };
        let (x, width) = if width < 0.0 {
            (x + width, -width)
        } else {
            (x, width)
        };
        let (y, height) = if height < 0.0 {
            (y + height, -height)
        } else {
            (y, height)
        };

        let name = format!("Im{}", self.images.len() + 1);
        self.images.push(PendingImage {
            name: name.clone(),
            payload,
            width: pixel_width,
            height: pixel_height,
            color_space,
        });

        let (px, py) = self.to_pdf(x, y + height);
        self.line("q");
        self.line(&format!(
            "{} 0 0 {} {} {} cm",
            fmt_number(width),
            fmt_number(height),
            fmt_number(px),
            fmt_number(py)
        ));
        self.line(&format!("/{name} Do"));
        self.line("Q");
    }

    fn build_document(&self) -> Document {
        let mut objects: HashMap<i64, Object> = HashMap::new();

        let name = |text: &str| Value::name(text.as_bytes());
        let integer = |value: i64| Value::Integer(value);
        let reference = |oid: i64| Value::Reference { oid, gen: 0 };
        let dictionary = |entries: Vec<(Value, Value)>| Value::Dictionary(entries);

        // 1 Catalog, 2 Pages, 3 Page, 4 Contents stream, then fonts and images.
        objects.insert(
            1,
            Object::indirect(
                dictionary(vec![
                    (name("Type"), name("Catalog")),
                    (name("Pages"), reference(2)),
                ]),
                1,
                0,
            ),
        );
        objects.insert(
            2,
            Object::indirect(
                dictionary(vec![
                    (name("Type"), name("Pages")),
                    (name("Kids"), Value::Array(vec![reference(3)])),
                    (name("Count"), integer(1)),
                ]),
                2,
                0,
            ),
        );

        let mut resource_entries: Vec<(Value, Value)> = Vec::new();

        let mut font_entries: Vec<(Value, Value)> = Vec::new();
        let mut next_oid = 5i64;
        for (index, face) in self.fonts.iter().enumerate() {
            let font_name = format!("F{}", index + 1);
            let oid = next_oid;
            next_oid += 1;
            objects.insert(
                oid,
                Object::indirect(
                    dictionary(vec![
                        (name("Type"), name("Font")),
                        (name("Subtype"), name("Type1")),
                        (name("BaseFont"), Value::name(face.as_bytes())),
                        (name("Encoding"), name("WinAnsiEncoding")),
                    ]),
                    oid,
                    0,
                ),
            );
            font_entries.push((Value::name(font_name.into_bytes()), reference(oid)));
        }
        if !font_entries.is_empty() {
            resource_entries.push((name("Font"), Value::Dictionary(font_entries)));
        }

        let mut xobject_entries: Vec<(Value, Value)> = Vec::new();
        for image in &self.images {
            let oid = next_oid;
            next_oid += 1;
            objects.insert(
                oid,
                Object::indirect(
                    Value::Stream {
                        dict: vec![
                            (name("Type"), name("XObject")),
                            (name("Subtype"), name("Image")),
                            (name("Width"), integer(i64::from(image.width))),
                            (name("Height"), integer(i64::from(image.height))),
                            (name("ColorSpace"), name(image.color_space)),
                            (name("BitsPerComponent"), integer(8)),
                            (name("Filter"), name("DCTDecode")),
                        ],
                        bytes: image.payload.clone(),
                    },
                    oid,
                    0,
                ),
            );
            xobject_entries.push((Value::name(image.name.as_bytes().to_vec()), reference(oid)));
        }
        if !xobject_entries.is_empty() {
            resource_entries.push((name("XObject"), Value::Dictionary(xobject_entries)));
        }

        objects.insert(
            3,
            Object::indirect(
                dictionary(vec![
                    (name("Type"), name("Page")),
                    (name("Parent"), reference(2)),
                    (
                        name("MediaBox"),
                        Value::Array(vec![
                            integer(0),
                            integer(0),
                            Value::Real(self.width),
                            Value::Real(self.height),
                        ]),
                    ),
                    (name("Resources"), Value::Dictionary(resource_entries)),
                    (name("Contents"), reference(4)),
                ]),
                3,
                0,
            ),
        );
        objects.insert(
            4,
            Object::indirect(
                Value::Stream {
                    dict: Vec::new(),
                    bytes: self.content.as_bytes().to_vec(),
                },
                4,
                0,
            ),
        );

        let trailer = Value::Dictionary(vec![
            (name("Size"), integer(next_oid)),
            (name("Root"), reference(1)),
        ]);

        Document {
            version: Some("1.4".to_string()),
            linearization: None,
            xref: None,
            objects,
            trailer: Some(trailer),
        }
    }
}

fn ellipse_geometry(cx: f64, cy: f64, rx: f64, ry: f64) -> PathGeometry {
    let k = 0.552_284_749_830_793_6;
    let mut geometry = PathGeometry::new(CoordJoin::Tuple);
    geometry.push(Segment::MoveTo { x: cx + rx, y: cy });
    geometry.push(Segment::CubicTo {
        x1: cx + rx,
        y1: cy + k * ry,
        x2: cx + k * rx,
        y2: cy + ry,
        x: cx,
        y: cy + ry,
    });
    geometry.push(Segment::CubicTo {
        x1: cx - k * rx,
        y1: cy + ry,
        x2: cx - rx,
        y2: cy + k * ry,
        x: cx - rx,
        y: cy,
    });
    geometry.push(Segment::CubicTo {
        x1: cx - rx,
        y1: cy - k * ry,
        x2: cx - k * rx,
        y2: cy - ry,
        x: cx,
        y: cy - ry,
    });
    geometry.push(Segment::CubicTo {
        x1: cx + k * rx,
        y1: cy - ry,
        x2: cx + rx,
        y2: cy - k * ry,
        x: cx + rx,
        y: cy,
    });
    geometry.push(Segment::Close);
    geometry
}

fn rounded_rect_geometry(
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    rx: f64,
    ry: f64,
) -> PathGeometry {
    let k = 0.552_284_749_830_793_6;
    let rx = rx.abs().min(width.abs() / 2.0);
    let ry = ry.abs().min(height.abs() / 2.0);
    let mut geometry = PathGeometry::new(CoordJoin::Tuple);
    geometry.push(Segment::MoveTo { x: x + rx, y });
    geometry.push(Segment::LineTo {
        x: x + width - rx,
        y,
    });
    geometry.push(Segment::CubicTo {
        x1: x + width - rx + k * rx,
        y1: y,
        x2: x + width,
        y2: y + ry - k * ry,
        x: x + width,
        y: y + ry,
    });
    geometry.push(Segment::LineTo {
        x: x + width,
        y: y + height - ry,
    });
    geometry.push(Segment::CubicTo {
        x1: x + width,
        y1: y + height - ry + k * ry,
        x2: x + width - rx + k * rx,
        y2: y + height,
        x: x + width - rx,
        y: y + height,
    });
    geometry.push(Segment::LineTo {
        x: x + rx,
        y: y + height,
    });
    geometry.push(Segment::CubicTo {
        x1: x + rx - k * rx,
        y1: y + height,
        x2: x,
        y2: y + height - ry + k * ry,
        x,
        y: y + height - ry,
    });
    geometry.push(Segment::LineTo { x, y: y + ry });
    geometry.push(Segment::CubicTo {
        x1: x,
        y1: y + ry - k * ry,
        x2: x + rx - k * rx,
        y2: y,
        x: x + rx,
        y,
    });
    geometry.push(Segment::Close);
    geometry
}

/// Approximate an elliptical arc (SVG endpoint parameterisation) with cubic
/// Bézier segments. Returns triples of (control1, control2, endpoint).
fn arc_to_cubics(
    from: (f64, f64),
    rx: f64,
    ry: f64,
    rotation_degrees: f64,
    large: bool,
    sweep: bool,
    to: (f64, f64),
) -> Vec<[(f64, f64); 3]> {
    if from == to {
        return Vec::new();
    }
    let mut rx = rx.abs();
    let mut ry = ry.abs();
    if rx == 0.0 || ry == 0.0 {
        return vec![[from, to, to]];
    }
    let phi = rotation_degrees.to_radians();
    let (sin_phi, cos_phi) = phi.sin_cos();
    let dx = (from.0 - to.0) / 2.0;
    let dy = (from.1 - to.1) / 2.0;
    let x1p = cos_phi * dx + sin_phi * dy;
    let y1p = -sin_phi * dx + cos_phi * dy;
    let lambda = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry);
    if lambda > 1.0 {
        let scale = lambda.sqrt();
        rx *= scale;
        ry *= scale;
    }
    let numerator = (rx * rx * ry * ry - rx * rx * y1p * y1p - ry * ry * x1p * x1p).max(0.0);
    let denominator = rx * rx * y1p * y1p + ry * ry * x1p * x1p;
    let coefficient = if denominator == 0.0 {
        0.0
    } else {
        (if large == sweep { -1.0 } else { 1.0 }) * (numerator / denominator).sqrt()
    };
    let cxp = coefficient * (rx * y1p / ry);
    let cyp = coefficient * (-ry * x1p / rx);
    let cx = cos_phi * cxp - sin_phi * cyp + (from.0 + to.0) / 2.0;
    let cy = sin_phi * cxp + cos_phi * cyp + (from.1 + to.1) / 2.0;

    fn vector_angle(ux: f64, uy: f64, vx: f64, vy: f64) -> f64 {
        let dot = ux * vx + uy * vy;
        let length = (ux * ux + uy * uy).sqrt() * (vx * vx + vy * vy).sqrt();
        if length == 0.0 {
            return 0.0;
        }
        let angle = (dot / length).clamp(-1.0, 1.0).acos();
        if ux * vy - uy * vx < 0.0 {
            -angle
        } else {
            angle
        }
    }

    let ux = (x1p - cxp) / rx;
    let uy = (y1p - cyp) / ry;
    let vx = (-x1p - cxp) / rx;
    let vy = (-y1p - cyp) / ry;
    let theta1 = vector_angle(1.0, 0.0, ux, uy);
    let mut delta = vector_angle(ux, uy, vx, vy);
    if !sweep && delta > 0.0 {
        delta -= std::f64::consts::TAU;
    } else if sweep && delta < 0.0 {
        delta += std::f64::consts::TAU;
    }
    let segments = (delta.abs() / (std::f64::consts::FRAC_PI_2))
        .ceil()
        .max(1.0) as usize;
    let segment_angle = delta / segments as f64;
    let alpha = 4.0 / 3.0 * (segment_angle / 4.0).tan();

    let point = |angle: f64| -> (f64, f64) {
        let (sin_t, cos_t) = angle.sin_cos();
        let x = cx + rx * cos_t * cos_phi - ry * sin_t * sin_phi;
        let y = cy + rx * cos_t * sin_phi + ry * sin_t * cos_phi;
        (x, y)
    };
    let derivative = |angle: f64| -> (f64, f64) {
        let (sin_t, cos_t) = angle.sin_cos();
        let x = -rx * sin_t * cos_phi - ry * cos_t * sin_phi;
        let y = -rx * sin_t * sin_phi + ry * cos_t * cos_phi;
        (x, y)
    };

    let mut cubics = Vec::with_capacity(segments);
    for index in 0..segments {
        let start = theta1 + segment_angle * index as f64;
        let end = start + segment_angle;
        let (p0x, p0y) = point(start);
        let (p1x, p1y) = point(end);
        let (d0x, d0y) = derivative(start);
        let (d1x, d1y) = derivative(end);
        cubics.push([
            (p0x + alpha * d0x, p0y + alpha * d0y),
            (p1x - alpha * d1x, p1y - alpha * d1y),
            (p1x, p1y),
        ]);
    }
    cubics
}

/// Lower an Eikogram Drawing into a PDF document with one page.
///
/// # Errors
///
/// Returns a [`LossReport`] when the drawing cannot form a page (a non-finite
/// or non-positive canvas). Projection losses are reported in the returned
/// [`LoweredDocument::loss`].
pub fn drawing_to_document(drawing: &Drawing) -> Result<LoweredDocument, LossReport> {
    let canvas = &drawing.canvas;
    if !canvas.width.is_finite()
        || !canvas.height.is_finite()
        || canvas.width <= 0.0
        || canvas.height <= 0.0
    {
        return Err(LossReport::loss(
            "canvas-invalid",
            format!(
                "canvas dimensions {} x {} cannot form a PDF page",
                canvas.width, canvas.height
            ),
        ));
    }
    let mut lowerer = Lowerer::new(canvas.width, canvas.height);
    if canvas.scale != 1 {
        lowerer.loss.push(
            "canvas-scale",
            format!(
                "the canvas scale {} is not carried into a PDF page",
                canvas.scale
            ),
        );
    }
    if canvas.degenerate_y_repair {
        lowerer
            .loss
            .push("canvas-flag", "degenerate_y_repair is not carried into PDF");
    }
    if canvas.alias_namespace {
        lowerer
            .loss
            .push("canvas-flag", "alias_namespace is not carried into PDF");
    }
    let preamble = canvas.preamble;
    let has_preamble = preamble.tx != 0.0 || preamble.ty != 0.0;
    if has_preamble {
        lowerer.line("q");
        lowerer.line(&format!(
            "1 0 0 1 {} {} cm",
            fmt_number(preamble.tx),
            fmt_number(-preamble.ty)
        ));
    }
    lowerer.emit_items(&drawing.items);
    lowerer.close_open();
    if has_preamble {
        lowerer.line("Q");
    }
    let document = lowerer.build_document();
    Ok(LoweredDocument {
        document,
        loss: lowerer.loss,
    })
}

// ---------------------------------------------------------------------------
// PDF page -> Drawing.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum ColorValue {
    Gray(f64),
    Rgb(f64, f64, f64),
    Cmyk(f64, f64, f64, f64),
    Unsupported,
    Pattern,
}

impl ColorValue {
    fn resolve(&self) -> Option<Color> {
        match *self {
            ColorValue::Gray(value) => {
                let channel = unit_to_u8(value);
                Some(Color::new(channel, channel, channel))
            }
            ColorValue::Rgb(r, g, b) => {
                Some(Color::new(unit_to_u8(r), unit_to_u8(g), unit_to_u8(b)))
            }
            ColorValue::Cmyk(c, m, y, k) => Some(cmyk_to_color(c, m, y, k)),
            ColorValue::Unsupported | ColorValue::Pattern => None,
        }
    }
}

#[derive(Clone, Debug)]
struct TextState {
    font_name: Option<Vec<u8>>,
    font_size: f64,
    leading: f64,
    char_spacing: f64,
    word_spacing: f64,
    horizontal_scale: f64,
    rise: f64,
    render_mode: i64,
    text_matrix: Matrix,
    line_matrix: Matrix,
}

impl Default for TextState {
    fn default() -> Self {
        TextState {
            font_name: None,
            font_size: 0.0,
            leading: 0.0,
            char_spacing: 0.0,
            word_spacing: 0.0,
            horizontal_scale: 100.0,
            rise: 0.0,
            render_mode: 0,
            text_matrix: Matrix::identity(),
            line_matrix: Matrix::identity(),
        }
    }
}

#[derive(Clone, Debug)]
struct State {
    ctm: Matrix,
    fill: ColorValue,
    stroke: ColorValue,
    line_width: f64,
    line_cap: i64,
    line_join: i64,
    miter_limit: f64,
    dash: Vec<f64>,
    dash_phase: f64,
    text: TextState,
    clip: Option<u32>,
}

impl Default for State {
    fn default() -> Self {
        State {
            ctm: Matrix::identity(),
            fill: ColorValue::Gray(0.0),
            stroke: ColorValue::Gray(0.0),
            line_width: 1.0,
            line_cap: 0,
            line_join: 0,
            miter_limit: 10.0,
            dash: Vec::new(),
            dash_phase: 0.0,
            text: TextState::default(),
            clip: None,
        }
    }
}

#[derive(Default)]
struct PathAccumulator {
    segments: Vec<Segment>,
    current: Option<(f64, f64)>,
    start: Option<(f64, f64)>,
    pending_clip: Option<bool>,
    rect: Option<ShapeKind>,
}

struct Projector<'a> {
    page: Page<'a>,
    viewport: Viewport,
    items: Vec<Item>,
    loss: LossReport,
    state: State,
    stack: Vec<State>,
    path: PathAccumulator,
    next_clip: u32,
    resources: Vec<Option<&'a Value>>,
    text_merge: Option<usize>,
    text_needs_advance: bool,
    form_depth: usize,
}

impl<'a> Projector<'a> {
    fn doc(&self) -> &'a Document {
        self.page.document()
    }

    fn current_resources(&self) -> Option<&'a Value> {
        self.resources.last().copied().flatten()
    }

    fn lookup_resource(&self, category: &[u8], name: &[u8]) -> Option<&'a Value> {
        resource_in(self.doc(), self.current_resources(), category, name)
    }

    fn point(&self, x: f64, y: f64) -> (f64, f64) {
        let (px, py) = apply(&self.state.ctm, x, y);
        self.viewport.output(px, py)
    }

    fn malformed(&mut self, operation: &Operation) {
        self.loss.push(
            "operator-malformed",
            format!(
                "operator {} has unexpected operands",
                String::from_utf8_lossy(&operation.operator)
            ),
        );
    }

    fn run(&mut self, items: &[ContentItem]) {
        for item in items {
            match item {
                ContentItem::Operator(operation) => self.operator(operation),
                ContentItem::InlineImage(image) => self.inline_image(image),
            }
        }
    }

    fn operator(&mut self, operation: &Operation) {
        let name = operation.operator.as_slice();
        if name != b"Tj" && name != b"TJ" {
            self.text_merge = None;
        }
        match name {
            b"q" => self.stack.push(self.state.clone()),
            b"Q" => {
                if let Some(state) = self.stack.pop() {
                    self.state = state;
                } else {
                    self.loss
                        .push("graphics-state-underflow", "Q without a matching q");
                }
            }
            b"cm" => {
                if let Some(values) = operands_f64(operation, 6) {
                    let matrix = matrix_of(&values);
                    self.state.ctm = mul(&matrix, &self.state.ctm);
                } else {
                    self.malformed(operation);
                }
            }
            b"w" => {
                if let Some(values) = operands_f64(operation, 1) {
                    self.state.line_width = values[0];
                } else {
                    self.malformed(operation);
                }
            }
            b"J" => {
                if let Some(values) = operands_f64(operation, 1) {
                    let cap = values[0] as i64;
                    if !(0..=2).contains(&cap) {
                        self.loss.push(
                            "line-cap",
                            format!("line cap {cap} is not a PDF line cap value"),
                        );
                    }
                    self.state.line_cap = cap;
                } else {
                    self.malformed(operation);
                }
            }
            b"j" => {
                if let Some(values) = operands_f64(operation, 1) {
                    let join = values[0] as i64;
                    if !(0..=2).contains(&join) {
                        self.loss.push(
                            "line-join",
                            format!("line join {join} is not a PDF line join value"),
                        );
                    }
                    self.state.line_join = join;
                } else {
                    self.malformed(operation);
                }
            }
            b"M" => {
                if let Some(values) = operands_f64(operation, 1) {
                    self.state.miter_limit = values[0];
                } else {
                    self.malformed(operation);
                }
            }
            b"d" => self.operator_dash(operation),
            b"ri" => self.loss.push(
                "operator-unsupported",
                "operator ri (rendering intent) is not carried",
            ),
            b"i" => self.loss.push(
                "operator-unsupported",
                "operator i (flatness) is not carried",
            ),
            b"gs" => {
                let detail = operation
                    .operands
                    .first()
                    .and_then(name_of)
                    .map(|name| {
                        format!("ExtGState {} is not carried", String::from_utf8_lossy(name))
                    })
                    .unwrap_or_else(|| "operator gs is not carried".to_string());
                self.loss.push("operator-gs", detail);
            }

            b"m" => {
                if let Some(values) = operands_f64(operation, 2) {
                    self.path_move_to(values[0], values[1]);
                } else {
                    self.malformed(operation);
                }
            }
            b"l" => {
                if let Some(values) = operands_f64(operation, 2) {
                    self.path_line_to(values[0], values[1]);
                } else {
                    self.malformed(operation);
                }
            }
            b"c" => {
                if let Some(values) = operands_f64(operation, 6) {
                    self.path_curve_to(
                        (values[0], values[1]),
                        (values[2], values[3]),
                        (values[4], values[5]),
                    );
                } else {
                    self.malformed(operation);
                }
            }
            b"v" => {
                if let Some(values) = operands_f64(operation, 4) {
                    let current = self.path.current.unwrap_or((values[2], values[3]));
                    self.path_curve_to(current, (values[0], values[1]), (values[2], values[3]));
                } else {
                    self.malformed(operation);
                }
            }
            b"y" => {
                if let Some(values) = operands_f64(operation, 4) {
                    self.path_curve_to(
                        (values[0], values[1]),
                        (values[2], values[3]),
                        (values[2], values[3]),
                    );
                } else {
                    self.malformed(operation);
                }
            }
            b"h" => self.path_close(),
            b"re" => {
                if let Some(values) = operands_f64(operation, 4) {
                    self.path_rect(values[0], values[1], values[2], values[3]);
                } else {
                    self.malformed(operation);
                }
            }
            b"W" => self.path.pending_clip = Some(false),
            b"W*" => self.path.pending_clip = Some(true),
            b"n" => self.consume_path(false, false, false, false),
            b"S" => self.consume_path(false, true, false, false),
            b"s" => self.consume_path(false, true, true, false),
            b"f" | b"F" => self.consume_path(true, false, false, false),
            b"f*" => self.consume_path(true, false, false, true),
            b"B" => self.consume_path(true, true, false, false),
            b"B*" => self.consume_path(true, true, false, true),
            b"b" => self.consume_path(true, true, true, false),
            b"b*" => self.consume_path(true, true, true, true),

            b"BT" => {
                self.state.text.text_matrix = Matrix::identity();
                self.state.text.line_matrix = Matrix::identity();
                self.text_needs_advance = false;
            }
            b"ET" => {}
            b"Tc" => {
                if let Some(values) = operands_f64(operation, 1) {
                    if values[0] != 0.0 {
                        self.loss.push(
                            "text-char-spacing",
                            format!("character spacing {} is not carried", values[0]),
                        );
                    }
                    self.state.text.char_spacing = values[0];
                } else {
                    self.malformed(operation);
                }
            }
            b"Tw" => {
                if let Some(values) = operands_f64(operation, 1) {
                    if values[0] != 0.0 {
                        self.loss.push(
                            "text-word-spacing",
                            format!("word spacing {} is not carried", values[0]),
                        );
                    }
                    self.state.text.word_spacing = values[0];
                } else {
                    self.malformed(operation);
                }
            }
            b"Tz" => {
                if let Some(values) = operands_f64(operation, 1) {
                    if values[0] != 100.0 {
                        self.loss.push(
                            "text-horizontal-scaling",
                            format!("horizontal text scaling {} is not carried", values[0]),
                        );
                    }
                    self.state.text.horizontal_scale = values[0];
                } else {
                    self.malformed(operation);
                }
            }
            b"TL" => {
                if let Some(values) = operands_f64(operation, 1) {
                    self.state.text.leading = values[0];
                } else {
                    self.malformed(operation);
                }
            }
            b"Tf" => {
                let font = operation
                    .operands
                    .first()
                    .and_then(name_of)
                    .map(|s| s.to_vec());
                let size = operation.operands.get(1).and_then(number_of);
                match (font, size) {
                    (Some(font), Some(size)) => {
                        self.state.text.font_name = Some(font);
                        self.state.text.font_size = size;
                    }
                    _ => self.malformed(operation),
                }
            }
            b"Tr" => {
                if let Some(values) = operands_f64(operation, 1) {
                    let mode = values[0] as i64;
                    if mode != 0 {
                        self.loss.push(
                            "text-rendering-mode",
                            format!("text rendering mode {mode} is not carried"),
                        );
                    }
                    self.state.text.render_mode = mode;
                } else {
                    self.malformed(operation);
                }
            }
            b"Ts" => {
                if let Some(values) = operands_f64(operation, 1) {
                    if values[0] != 0.0 {
                        self.loss.push(
                            "text-rise",
                            format!("text rise {} is not carried", values[0]),
                        );
                    }
                    self.state.text.rise = values[0];
                } else {
                    self.malformed(operation);
                }
            }
            b"Td" => {
                if let Some(values) = operands_f64(operation, 2) {
                    self.move_text(values[0], values[1], false);
                } else {
                    self.malformed(operation);
                }
            }
            b"TD" => {
                if let Some(values) = operands_f64(operation, 2) {
                    self.move_text(values[0], values[1], true);
                } else {
                    self.malformed(operation);
                }
            }
            b"Tm" => {
                if let Some(values) = operands_f64(operation, 6) {
                    let matrix = matrix_of(&values);
                    self.state.text.text_matrix = matrix;
                    self.state.text.line_matrix = matrix;
                    self.text_needs_advance = false;
                } else {
                    self.malformed(operation);
                }
            }
            b"T*" => {
                let leading = self.state.text.leading;
                self.move_text(0.0, -leading, false);
            }
            b"Tj" => match operation.operands.first().and_then(Value::as_bytes) {
                Some(bytes) => {
                    let bytes = bytes.to_vec();
                    self.show_text(&bytes);
                }
                None => self.malformed(operation),
            },
            b"TJ" => match operation.operands.first() {
                Some(Value::Array(items)) => self.show_tj(items),
                _ => self.malformed(operation),
            },
            b"'" => match operation.operands.first().and_then(Value::as_bytes) {
                Some(bytes) => {
                    let bytes = bytes.to_vec();
                    let leading = self.state.text.leading;
                    self.move_text(0.0, -leading, false);
                    self.show_text(&bytes);
                }
                None => self.malformed(operation),
            },
            b"\"" => {
                let word_spacing = operation.operands.first().and_then(number_of);
                let char_spacing = operation.operands.get(1).and_then(number_of);
                let text = operation
                    .operands
                    .get(2)
                    .and_then(Value::as_bytes)
                    .map(|b| b.to_vec());
                match (word_spacing, char_spacing, text) {
                    (Some(word_spacing), Some(char_spacing), Some(bytes)) => {
                        if word_spacing != 0.0 {
                            self.loss.push(
                                "text-word-spacing",
                                format!("word spacing {word_spacing} is not carried"),
                            );
                        }
                        if char_spacing != 0.0 {
                            self.loss.push(
                                "text-char-spacing",
                                format!("character spacing {char_spacing} is not carried"),
                            );
                        }
                        self.state.text.word_spacing = word_spacing;
                        self.state.text.char_spacing = char_spacing;
                        let leading = self.state.text.leading;
                        self.move_text(0.0, -leading, false);
                        self.show_text(&bytes);
                    }
                    _ => self.malformed(operation),
                }
            }

            b"g" => {
                if let Some(values) = operands_f64(operation, 1) {
                    self.state.fill = ColorValue::Gray(values[0]);
                } else {
                    self.malformed(operation);
                }
            }
            b"G" => {
                if let Some(values) = operands_f64(operation, 1) {
                    self.state.stroke = ColorValue::Gray(values[0]);
                } else {
                    self.malformed(operation);
                }
            }
            b"rg" => {
                if let Some(values) = operands_f64(operation, 3) {
                    self.state.fill = ColorValue::Rgb(values[0], values[1], values[2]);
                } else {
                    self.malformed(operation);
                }
            }
            b"RG" => {
                if let Some(values) = operands_f64(operation, 3) {
                    self.state.stroke = ColorValue::Rgb(values[0], values[1], values[2]);
                } else {
                    self.malformed(operation);
                }
            }
            b"k" => {
                if let Some(values) = operands_f64(operation, 4) {
                    self.loss.push(
                        "color-space-cmyk",
                        "a DeviceCMYK colour is approximated as sRGB; the colour profile is not carried",
                    );
                    self.state.fill = ColorValue::Cmyk(values[0], values[1], values[2], values[3]);
                } else {
                    self.malformed(operation);
                }
            }
            b"K" => {
                if let Some(values) = operands_f64(operation, 4) {
                    self.loss.push(
                        "color-space-cmyk",
                        "a DeviceCMYK colour is approximated as sRGB; the colour profile is not carried",
                    );
                    self.state.stroke =
                        ColorValue::Cmyk(values[0], values[1], values[2], values[3]);
                } else {
                    self.malformed(operation);
                }
            }
            b"cs" => match operation.operands.first().and_then(name_of) {
                Some(name) => {
                    let name = name.to_vec();
                    self.set_color_space(true, &name);
                }
                None => self.malformed(operation),
            },
            b"CS" => match operation.operands.first().and_then(name_of) {
                Some(name) => {
                    let name = name.to_vec();
                    self.set_color_space(false, &name);
                }
                None => self.malformed(operation),
            },
            b"sc" | b"SC" => {
                let fill = name == b"sc";
                match operation
                    .operands
                    .iter()
                    .map(number_of)
                    .collect::<Option<Vec<f64>>>()
                {
                    Some(components) => self.set_color_components(fill, &components),
                    None => self.malformed(operation),
                }
            }
            b"scn" | b"SCN" => {
                let fill = name == b"scn";
                if let Some(Value::Name(pattern)) = operation.operands.last() {
                    self.loss.push(
                        "pattern-fill",
                        format!(
                            "a pattern colour ({}) is not carried by the drawing model",
                            String::from_utf8_lossy(pattern)
                        ),
                    );
                    let value = ColorValue::Pattern;
                    if fill {
                        self.state.fill = value;
                    } else {
                        self.state.stroke = value;
                    }
                } else {
                    match operation
                        .operands
                        .iter()
                        .map(number_of)
                        .collect::<Option<Vec<f64>>>()
                    {
                        Some(components) => self.set_color_components(fill, &components),
                        None => self.malformed(operation),
                    }
                }
            }
            b"sh" => self.loss.push(
                "shading-unsupported",
                "a shading (sh) fill is not carried by the drawing model",
            ),
            b"Do" => match operation.operands.first().and_then(name_of) {
                Some(name) => {
                    let name = name.to_vec();
                    self.invoke_xobject(&name);
                }
                None => self.malformed(operation),
            },
            b"BMC" | b"EMC" | b"MP" | b"DP" => self.loss.push(
                "marked-content",
                format!(
                    "marked-content operator {} is not carried by the drawing model",
                    String::from_utf8_lossy(name)
                ),
            ),
            b"BDC" => {
                let tag = operation
                    .operands
                    .first()
                    .and_then(name_of)
                    .map(|tag| String::from_utf8_lossy(tag).into_owned())
                    .unwrap_or_default();
                self.loss.push(
                    "marked-content",
                    format!(
                        "marked-content operator BDC ({tag}) is not carried by the drawing model"
                    ),
                );
            }
            b"BX" | b"EX" => self.loss.push(
                "operator-unsupported",
                format!(
                    "compatibility operator {} is not carried",
                    String::from_utf8_lossy(name)
                ),
            ),
            _ => self.loss.push(
                "operator-unsupported",
                format!(
                    "content-stream operator {} is not interpreted",
                    String::from_utf8_lossy(name)
                ),
            ),
        }
    }

    fn operator_dash(&mut self, operation: &Operation) {
        let array = operation.operands.first();
        let phase = operation.operands.get(1).and_then(number_of);
        let Some(phase) = phase else {
            self.malformed(operation);
            return;
        };
        let Some(Value::Array(items)) = array else {
            self.malformed(operation);
            return;
        };
        let Some(values) = items.iter().map(number_of).collect::<Option<Vec<f64>>>() else {
            self.malformed(operation);
            return;
        };
        if phase != 0.0 {
            self.loss.push(
                "dash-phase",
                format!("dash phase {phase} is not carried by the drawing model"),
            );
        }
        self.state.dash = values;
        self.state.dash_phase = phase;
    }

    fn set_color_space(&mut self, fill: bool, name: &[u8]) {
        let value = match name {
            b"DeviceGray" => ColorValue::Gray(0.0),
            b"DeviceRGB" => ColorValue::Rgb(0.0, 0.0, 0.0),
            b"DeviceCMYK" => {
                self.loss.push(
                    "color-space-cmyk",
                    "a DeviceCMYK colour space is approximated as sRGB; the colour profile is not carried",
                );
                ColorValue::Cmyk(0.0, 0.0, 0.0, 1.0)
            }
            b"Pattern" => ColorValue::Pattern,
            other => {
                let name = other.to_vec();
                if self.lookup_resource(b"ColorSpace", &name).is_some() {
                    self.loss.push(
                        "color-space-unsupported",
                        format!(
                            "named colour space {} is not carried by the drawing model",
                            String::from_utf8_lossy(&name)
                        ),
                    );
                } else {
                    self.loss.push(
                        "color-space-unsupported",
                        format!(
                            "colour space {} is not carried by the drawing model",
                            String::from_utf8_lossy(&name)
                        ),
                    );
                }
                ColorValue::Unsupported
            }
        };
        if fill {
            self.state.fill = value;
        } else {
            self.state.stroke = value;
        }
    }

    fn set_color_components(&mut self, fill: bool, components: &[f64]) {
        let current = if fill {
            self.state.fill.clone()
        } else {
            self.state.stroke.clone()
        };
        let new = match current {
            ColorValue::Gray(_) if components.len() == 1 => Some(ColorValue::Gray(components[0])),
            ColorValue::Rgb(..) if components.len() == 3 => {
                Some(ColorValue::Rgb(components[0], components[1], components[2]))
            }
            ColorValue::Cmyk(..) if components.len() == 4 => {
                self.loss.push(
                    "color-space-cmyk",
                    "a DeviceCMYK colour is approximated as sRGB; the colour profile is not carried",
                );
                Some(ColorValue::Cmyk(
                    components[0],
                    components[1],
                    components[2],
                    components[3],
                ))
            }
            ColorValue::Unsupported => Some(ColorValue::Unsupported),
            _ => None,
        };
        match new {
            Some(value) => {
                if fill {
                    self.state.fill = value;
                } else {
                    self.state.stroke = value;
                }
            }
            None => self.loss.push(
                "operator-malformed",
                "colour components do not match the current colour space",
            ),
        }
    }

    fn stroke_scale(&mut self) -> f64 {
        let matrix = self.state.ctm;
        let sx = (matrix.m11 * matrix.m11 + matrix.m12 * matrix.m12).sqrt();
        let sy = (matrix.m21 * matrix.m21 + matrix.m22 * matrix.m22).sqrt();
        let scale = sx.max(sy).max(1.0);
        if (sx - sy).abs() > 1e-9 * scale {
            self.loss.push(
                "stroke-width-nonuniform",
                format!(
                    "non-uniform CTM scale ({sx} x {sy}); stroke width uses the geometric mean"
                ),
            );
            (sx * sy).sqrt()
        } else {
            sx
        }
    }

    fn build_paint(&mut self, fill: bool, stroke: bool) -> Option<PathPaint> {
        let mut paint = PathPaint {
            fill: None,
            stroke: None,
            clip: self.state.clip,
            stroke_from_fill: false,
        };
        if fill {
            match self.state.fill.resolve() {
                Some(color) => paint.fill = Some(Fill::solid(color)),
                None => self.loss.push(
                    "paint-dropped",
                    "a fill colour the drawing model cannot express was dropped",
                ),
            }
        }
        if stroke {
            let color = self.state.stroke.resolve();
            match color {
                Some(color) => {
                    let scale = self.stroke_scale();
                    let cap = match self.state.line_cap {
                        1 => LineCap::Round,
                        2 => LineCap::Square,
                        _ => LineCap::Butt,
                    };
                    let join = match self.state.line_join {
                        1 => LineJoin::Round,
                        2 => LineJoin::Bevel,
                        _ => LineJoin::Miter {
                            limit: self.state.miter_limit,
                        },
                    };
                    let dash = if self.state.dash.is_empty() {
                        None
                    } else {
                        Some(Dash(
                            self.state.dash.iter().map(|value| value * scale).collect(),
                        ))
                    };
                    paint.stroke = Some(Stroke::Solid {
                        color,
                        width: Width::Scaled(self.state.line_width * scale),
                        dash,
                        cap: Some(cap),
                        join: Some(join),
                    });
                }
                None => self.loss.push(
                    "paint-dropped",
                    "a stroke colour the drawing model cannot express was dropped",
                ),
            }
        }
        if paint.fill.is_none() && paint.stroke.is_none() {
            None
        } else {
            Some(paint)
        }
    }

    fn path_move_to(&mut self, x: f64, y: f64) {
        let (ox, oy) = self.point(x, y);
        self.path.segments.push(Segment::MoveTo { x: ox, y: oy });
        self.path.current = Some((x, y));
        self.path.start = Some((x, y));
        self.path.rect = None;
    }

    fn path_line_to(&mut self, x: f64, y: f64) {
        let (ox, oy) = self.point(x, y);
        self.path.segments.push(Segment::LineTo { x: ox, y: oy });
        self.path.current = Some((x, y));
        self.path.rect = None;
    }

    fn path_curve_to(&mut self, c1: (f64, f64), c2: (f64, f64), end: (f64, f64)) {
        let (x1, y1) = self.point(c1.0, c1.1);
        let (x2, y2) = self.point(c2.0, c2.1);
        let (x, y) = self.point(end.0, end.1);
        self.path.segments.push(Segment::CubicTo {
            x1,
            y1,
            x2,
            y2,
            x,
            y,
        });
        self.path.current = Some(end);
        self.path.rect = None;
    }

    fn path_close(&mut self) {
        if self.path.current.is_some() && !self.path.segments.is_empty() {
            self.path.segments.push(Segment::Close);
            self.path.current = self.path.start;
        }
    }

    fn path_rect(&mut self, x: f64, y: f64, width: f64, height: f64) {
        let candidate = if self.path.segments.is_empty() {
            self.rect_candidate(x, y, width, height)
        } else {
            None
        };
        let corners = [
            (x, y),
            (x + width, y),
            (x + width, y + height),
            (x, y + height),
        ];
        for (index, corner) in corners.iter().enumerate() {
            let (ox, oy) = self.point(corner.0, corner.1);
            if index == 0 {
                self.path.segments.push(Segment::MoveTo { x: ox, y: oy });
            } else {
                self.path.segments.push(Segment::LineTo { x: ox, y: oy });
            }
        }
        self.path.segments.push(Segment::Close);
        self.path.current = Some((x, y));
        self.path.start = Some((x, y));
        self.path.rect = candidate;
    }

    fn rect_candidate(&self, x: f64, y: f64, width: f64, height: f64) -> Option<ShapeKind> {
        let corners = [
            self.point(x, y),
            self.point(x + width, y),
            self.point(x + width, y + height),
            self.point(x, y + height),
        ];
        let min_x = corners
            .iter()
            .map(|point| point.0)
            .fold(f64::INFINITY, f64::min);
        let max_x = corners
            .iter()
            .map(|point| point.0)
            .fold(f64::NEG_INFINITY, f64::max);
        let min_y = corners
            .iter()
            .map(|point| point.1)
            .fold(f64::INFINITY, f64::min);
        let max_y = corners
            .iter()
            .map(|point| point.1)
            .fold(f64::NEG_INFINITY, f64::max);
        let epsilon = 1e-7
            * (1.0
                + min_x
                    .abs()
                    .max(max_x.abs())
                    .max(min_y.abs())
                    .max(max_y.abs()));
        for corner in corners {
            let on_x = (corner.0 - min_x).abs() <= epsilon || (corner.0 - max_x).abs() <= epsilon;
            let on_y = (corner.1 - min_y).abs() <= epsilon || (corner.1 - max_y).abs() <= epsilon;
            if !(on_x && on_y) {
                return None;
            }
        }
        Some(ShapeKind::Rect {
            x: min_x,
            y: min_y,
            width: max_x - min_x,
            height: max_y - min_y,
        })
    }

    fn consume_path(&mut self, fill: bool, stroke: bool, close: bool, even_odd: bool) {
        if close
            && !self.path.segments.is_empty()
            && !matches!(self.path.segments.last(), Some(Segment::Close))
        {
            self.path.segments.push(Segment::Close);
        }
        let segments = std::mem::take(&mut self.path.segments);
        let rect = self.path.rect.take();
        let pending_clip = self.path.pending_clip.take();
        self.path.current = None;
        self.path.start = None;
        self.path.rect = None;

        if even_odd && (fill || stroke) {
            self.loss.push(
                "fill-rule",
                "the even-odd fill rule is not carried by the drawing model",
            );
        }

        if (fill || stroke) && !segments.is_empty() {
            if let Some(paint) = self.build_paint(fill, stroke) {
                let (body, arrangement) = match rect {
                    Some(kind) => (
                        DrawBody::Shape(ShapeDraw { kind }),
                        Arrangement::RegionFillFirst,
                    ),
                    None => (
                        DrawBody::Path(PathDraw {
                            geometry: PathGeometry {
                                segments: segments.clone(),
                                join: CoordJoin::Tuple,
                            },
                            program: None,
                        }),
                        Arrangement::DeferredPath,
                    ),
                };
                self.items.push(Item::Draw(Draw {
                    paint,
                    arrangement,
                    body,
                    ..Draw::default()
                }));
            }
        }

        if let Some(even_odd_clip) = pending_clip {
            if even_odd_clip {
                self.loss.push(
                    "clip-fill-rule",
                    "an even-odd clip rule is not carried by the drawing model",
                );
            }
            if self.state.clip.is_some() {
                self.loss.push(
                    "clip-intersection",
                    "a clip intersecting an active clip; the drawing model carries a single clip region",
                );
            }
            let id = self.next_clip;
            self.next_clip += 1;
            self.items.push(Item::DefineClip(ClipDef {
                id,
                shape: ClipShape::Path(PathGeometry {
                    segments,
                    join: CoordJoin::Tuple,
                }),
            }));
            self.state.clip = Some(id);
        }
    }

    fn move_text(&mut self, tx: f64, ty: f64, set_leading: bool) {
        if set_leading {
            self.state.text.leading = -ty;
        }
        let translation = Matrix {
            m11: 1.0,
            m12: 0.0,
            m21: 0.0,
            m22: 1.0,
            dx: tx,
            dy: ty,
        };
        let line_matrix = mul(&translation, &self.state.text.line_matrix);
        self.state.text.line_matrix = line_matrix;
        self.state.text.text_matrix = line_matrix;
        self.text_needs_advance = false;
    }

    fn describe_font(&mut self, resource_name: &[u8]) -> Option<String> {
        let Some(font_dict) = self.lookup_resource(b"Font", resource_name) else {
            self.loss.push(
                "font-missing",
                format!(
                    "font resource {} is not defined",
                    String::from_utf8_lossy(resource_name)
                ),
            );
            return None;
        };
        let document = self.doc();
        let base = font_dict
            .get(b"BaseFont")
            .and_then(|value| deref(document, value))
            .and_then(name_of)
            .map(|bytes| String::from_utf8_lossy(bytes).into_owned());
        let subtype = font_dict
            .get(b"Subtype")
            .and_then(|value| deref(document, value))
            .and_then(name_of)
            .map(|bytes| bytes.to_vec());
        let label = base
            .clone()
            .unwrap_or_else(|| String::from_utf8_lossy(resource_name).into_owned());
        if subtype.as_deref() == Some(b"Type0") {
            self.loss.push(
                "font-cid",
                format!(
                    "font {label} is a composite (Type0) font whose character map is not carried"
                ),
            );
        }
        if subtype.as_deref() == Some(b"Type3") {
            self.loss.push(
                "font-type3",
                format!("font {label} is a Type3 font whose glyph procedures are not carried"),
            );
        }
        let embedded = font_dict
            .get(b"FontDescriptor")
            .and_then(|value| deref(document, value))
            .is_some_and(|descriptor| {
                descriptor.get(b"FontFile").is_some()
                    || descriptor.get(b"FontFile2").is_some()
                    || descriptor.get(b"FontFile3").is_some()
            });
        if embedded {
            self.loss.push(
                "font-program",
                format!(
                    "the embedded font program for {label} is not carried by the drawing model"
                ),
            );
        }
        Some(base.unwrap_or_else(|| String::from_utf8_lossy(resource_name).into_owned()))
    }

    fn build_text_draw(&mut self, content: &str) -> TextDraw {
        let text_state = self.state.text.clone();
        let combined = mul(&text_state.text_matrix, &self.state.ctm);
        let (ox, oy) = apply(&combined, 0.0, 0.0);
        let (x, y) = self.viewport.output(ox, oy);
        let (vx, vy) = apply_linear(&combined, 0.0, text_state.font_size);
        let font_height = (vx * vx + vy * vy).sqrt();

        let (dx, dy) = apply_linear(&combined, 1.0, 0.0);
        let (ex, ey) = apply_linear(&combined, 0.0, 1.0);
        let sx = (dx * dx + dy * dy).sqrt();
        let sy = (ex * ex + ey * ey).sqrt();
        let dot = dx * ex + dy * ey;
        let det = dx * ey - dy * ex;
        let scale = sx.max(sy).max(1.0);
        if (sx - sy).abs() > 1e-6 * scale || dot.abs() > 1e-6 * scale * scale || det < 0.0 {
            self.loss.push(
                "text-transform",
                "a text matrix with shear, non-uniform scaling, or reflection is not carried by the drawing model",
            );
        }
        let angle = (-dy).atan2(dx).to_degrees();
        let rotation = if angle.abs() < 1e-4 {
            None
        } else {
            let rounded = angle.round();
            if (angle - rounded).abs() > 1e-3 {
                self.loss.push(
                    "text-rotation-rounded",
                    format!("text rotation {angle:.4} degrees is rounded to {rounded}"),
                );
            }
            Some(rounded as i32)
        };

        let face = match text_state.font_name.clone() {
            Some(name) => self.describe_font(&name),
            None => {
                self.loss
                    .push("text-no-font", "text is shown without a selected font");
                None
            }
        };
        let color = match self.state.fill.resolve() {
            Some(color) => color,
            None => {
                self.loss.push(
                    "text-color",
                    "the text fill colour is not representable; black is used",
                );
                Color::black()
            }
        };

        TextDraw {
            x,
            y,
            font_height,
            face,
            color,
            rotation,
            italic: false,
            underline: false,
            strikeout: false,
            weight: 0,
            anchor: TextAnchor::Start,
            baseline: BaselineMode::AtY,
            content: content.to_string(),
            native: None,
            font_continuation: false,
            device_run: None,
        }
    }

    fn show_tj(&mut self, items: &[Value]) {
        let mut bytes = Vec::new();
        let mut adjusted = false;
        for item in items {
            match item {
                Value::LiteralString(raw) | Value::HexString(raw) => bytes.extend_from_slice(raw),
                Value::Integer(value) => adjusted |= *value != 0,
                Value::Real(value) => adjusted |= *value != 0.0,
                _ => {}
            }
        }
        if adjusted {
            self.loss.push(
                "text-tj-adjustment",
                "TJ numeric adjustments are not carried by the drawing model",
            );
        }
        if !bytes.is_empty() {
            self.show_text(&bytes);
        }
    }

    fn show_text(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let content = decode_pdf_text(bytes, &mut self.loss);
        if content.is_empty() {
            return;
        }
        if let Some(index) = self.text_merge {
            let mut merged = false;
            if let Some(Item::Draw(draw)) = self.items.get_mut(index) {
                if let DrawBody::Text(text) = &mut draw.body {
                    text.content.push_str(&content);
                    merged = true;
                }
            }
            if merged {
                self.text_needs_advance = true;
                return;
            }
        }
        if self.text_needs_advance {
            self.loss.push(
                "text-advance",
                "a text run follows another without a positioning operator; glyph advance is not carried by the drawing model",
            );
        }
        let text = self.build_text_draw(&content);
        let paint = PathPaint {
            fill: None,
            stroke: None,
            clip: self.state.clip,
            stroke_from_fill: false,
        };
        let draw = Draw {
            paint,
            arrangement: Arrangement::RegionFillFirst,
            body: DrawBody::Text(text),
            ..Draw::default()
        };
        self.text_merge = Some(self.items.len());
        self.text_needs_advance = true;
        self.items.push(Item::Draw(draw));
    }

    fn define_clip(&mut self, geometry: PathGeometry) {
        if self.state.clip.is_some() {
            self.loss.push(
                "clip-intersection",
                "a clip intersecting an active clip; the drawing model carries a single clip region",
            );
        }
        let id = self.next_clip;
        self.next_clip += 1;
        self.items.push(Item::DefineClip(ClipDef {
            id,
            shape: ClipShape::Path(geometry),
        }));
        self.state.clip = Some(id);
    }

    fn rect_geometry(&self, x: f64, y: f64, width: f64, height: f64) -> PathGeometry {
        let mut geometry = PathGeometry::new(CoordJoin::Tuple);
        let corners = [
            (x, y),
            (x + width, y),
            (x + width, y + height),
            (x, y + height),
        ];
        for (index, corner) in corners.iter().enumerate() {
            let (ox, oy) = self.point(corner.0, corner.1);
            if index == 0 {
                geometry.push(Segment::MoveTo { x: ox, y: oy });
            } else {
                geometry.push(Segment::LineTo { x: ox, y: oy });
            }
        }
        geometry.push(Segment::Close);
        geometry
    }

    fn invoke_xobject(&mut self, name: &[u8]) {
        let Some(object) = self.lookup_resource(b"XObject", name) else {
            self.loss.push(
                "xobject-missing",
                format!(
                    "XObject resource {} is not defined",
                    String::from_utf8_lossy(name)
                ),
            );
            return;
        };
        let Value::Stream { dict, bytes } = object else {
            self.loss.push(
                "xobject-unsupported",
                format!("XObject {} is not a stream", String::from_utf8_lossy(name)),
            );
            return;
        };
        let Some(subtype) = dict_get(dict, b"Subtype").and_then(name_of) else {
            self.loss.push(
                "xobject-unsupported",
                format!("XObject {} has no /Subtype", String::from_utf8_lossy(name)),
            );
            return;
        };
        match subtype {
            b"Image" => self.invoke_image(dict, bytes),
            b"Form" => self.invoke_form(dict, bytes),
            other => self.loss.push(
                "xobject-unsupported",
                format!(
                    "XObject subtype {} is not supported",
                    String::from_utf8_lossy(other)
                ),
            ),
        }
    }

    fn invoke_image(&mut self, dict: &'a [(Value, Value)], bytes: &'a [u8]) {
        let filters: Vec<Vec<u8>> = match dict_get(dict, b"Filter") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Name(name)) => vec![name.clone()],
            Some(Value::Array(items)) => items
                .iter()
                .filter_map(|item| match item {
                    Value::Name(name) => Some(name.clone()),
                    _ => None,
                })
                .collect(),
            Some(_) => Vec::new(),
        };
        let is_jpeg = filters.len() == 1 && matches!(filters[0].as_slice(), b"DCTDecode" | b"DCT");
        if !is_jpeg {
            self.loss.push(
                "image-filter-unsupported",
                format!(
                    "an image XObject filter chain [{}] is not carried as a raster reference",
                    filters
                        .iter()
                        .map(|name| String::from_utf8_lossy(name).into_owned())
                        .collect::<Vec<_>>()
                        .join(" ")
                ),
            );
            return;
        }
        if dict_get(dict, b"SMask").is_some_and(|value| !matches!(value, Value::Null)) {
            self.loss.push(
                "image-smask",
                "an image XObject soft mask is not carried by the raster reference",
            );
        }
        if matches!(dict_get(dict, b"ImageMask"), Some(Value::Boolean(true))) {
            self.loss.push(
                "image-mask",
                "an image mask XObject is not carried by the raster reference",
            );
        }
        let corners = [
            self.point(0.0, 0.0),
            self.point(1.0, 0.0),
            self.point(1.0, 1.0),
            self.point(0.0, 1.0),
        ];
        let min_x = corners
            .iter()
            .map(|point| point.0)
            .fold(f64::INFINITY, f64::min);
        let max_x = corners
            .iter()
            .map(|point| point.0)
            .fold(f64::NEG_INFINITY, f64::max);
        let min_y = corners
            .iter()
            .map(|point| point.1)
            .fold(f64::INFINITY, f64::min);
        let max_y = corners
            .iter()
            .map(|point| point.1)
            .fold(f64::NEG_INFINITY, f64::max);
        let epsilon = 1e-7
            * (1.0
                + min_x
                    .abs()
                    .max(max_x.abs())
                    .max(min_y.abs())
                    .max(max_y.abs()));
        let axis_aligned = corners.iter().all(|corner| {
            let on_x = (corner.0 - min_x).abs() <= epsilon || (corner.0 - max_x).abs() <= epsilon;
            let on_y = (corner.1 - min_y).abs() <= epsilon || (corner.1 - max_y).abs() <= epsilon;
            on_x && on_y
        });
        if !axis_aligned {
            self.loss.push(
                "image-transform-rotated",
                "an image drawn under a rotated/skewed CTM is placed by its bounding box",
            );
        }
        let raster = Raster {
            format: RasterFormat::Jpeg { zero_padded: false },
            payload: bytes.to_vec(),
        };
        let arrangement = ImageArrangement::Placed {
            x: min_x,
            y: min_y,
            width: max_x - min_x,
            height: max_y - min_y,
        };
        let paint = PathPaint {
            fill: None,
            stroke: None,
            clip: self.state.clip,
            stroke_from_fill: false,
        };
        self.items.push(Item::Draw(Draw {
            paint,
            arrangement: Arrangement::RegionFillFirst,
            body: DrawBody::Image(ImageDraw {
                raster,
                arrangement,
            }),
            ..Draw::default()
        }));
    }

    fn invoke_form(&mut self, dict: &'a [(Value, Value)], bytes: &'a [u8]) {
        if self.form_depth >= 16 {
            self.loss
                .push("form-depth", "Form XObject recursion limit reached");
            return;
        }
        let saved_state = self.state.clone();
        let saved_merge = self.text_merge.take();
        let saved_advance = self.text_needs_advance;
        self.text_merge = None;
        self.text_needs_advance = false;
        self.resources.push(self.current_resources());

        if let Some(Value::Array(items)) = dict_get(dict, b"Matrix") {
            let values: Option<Vec<f64>> = items.iter().map(number_of).collect();
            if let Some(values) = values.filter(|values| values.len() == 6) {
                let matrix = matrix_of(&values);
                self.state.ctm = mul(&matrix, &self.state.ctm);
            }
        }
        if let Some(resources) = dict_get(dict, b"Resources") {
            if let Some(resolved) = deref(self.doc(), resources) {
                *self.resources.last_mut().expect("pushed") = Some(resolved);
            }
        }
        if let Some(Value::Array(items)) = dict_get(dict, b"BBox") {
            let values: Option<Vec<f64>> = items.iter().map(number_of).collect();
            if let Some(values) = values {
                if values.len() == 4 {
                    let geometry = self.rect_geometry(
                        values[0],
                        values[1],
                        values[2] - values[0],
                        values[3] - values[1],
                    );
                    self.define_clip(geometry);
                }
            }
        }
        if dict_get(dict, b"Group").is_some() {
            self.loss.push(
                "form-group",
                "a Form XObject transparency group is not carried by the drawing model",
            );
        }

        match filters::decode_stream(dict, bytes) {
            Ok(content) => match parse_content(&content) {
                Ok(items) => {
                    self.form_depth += 1;
                    self.run(&items);
                    self.form_depth -= 1;
                }
                Err(error) => self.loss.push(
                    "form-content",
                    format!("cannot parse a Form XObject content stream: {error}"),
                ),
            },
            Err(error) => self.loss.push(
                "form-content",
                format!("cannot decode a Form XObject content stream: {error}"),
            ),
        }

        self.resources.pop();
        self.state = saved_state;
        self.text_merge = saved_merge;
        self.text_needs_advance = saved_advance;
    }

    fn inline_image(&mut self, image: &InlineImage) {
        self.text_merge = None;
        let filter = image.header.iter().find(|(key, _)| key == b"Filter");
        let is_jpeg = match filter.map(|(_, value)| value) {
            Some(Value::Name(name)) => matches!(name.as_slice(), b"DCTDecode" | b"DCT"),
            Some(Value::Array(items)) => {
                items.len() == 1
                    && matches!(items.first(), Some(Value::Name(name)) if matches!(name.as_slice(), b"DCTDecode" | b"DCT"))
            }
            _ => false,
        };
        if !is_jpeg {
            self.loss.push(
                "image-filter-unsupported",
                "a non-DCTDecode inline image is not carried as a raster reference",
            );
            return;
        }
        let corners = [
            self.point(0.0, 0.0),
            self.point(1.0, 0.0),
            self.point(1.0, 1.0),
            self.point(0.0, 1.0),
        ];
        let min_x = corners
            .iter()
            .map(|point| point.0)
            .fold(f64::INFINITY, f64::min);
        let max_x = corners
            .iter()
            .map(|point| point.0)
            .fold(f64::NEG_INFINITY, f64::max);
        let min_y = corners
            .iter()
            .map(|point| point.1)
            .fold(f64::INFINITY, f64::min);
        let max_y = corners
            .iter()
            .map(|point| point.1)
            .fold(f64::NEG_INFINITY, f64::max);
        let raster = Raster {
            format: RasterFormat::Jpeg { zero_padded: false },
            payload: image.data.clone(),
        };
        let arrangement = ImageArrangement::Placed {
            x: min_x,
            y: min_y,
            width: max_x - min_x,
            height: max_y - min_y,
        };
        let paint = PathPaint {
            fill: None,
            stroke: None,
            clip: self.state.clip,
            stroke_from_fill: false,
        };
        self.items.push(Item::Draw(Draw {
            paint,
            arrangement: Arrangement::RegionFillFirst,
            body: DrawBody::Image(ImageDraw {
                raster,
                arrangement,
            }),
            ..Draw::default()
        }));
    }
}

fn decode_pdf_text(bytes: &[u8], loss: &mut LossReport) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    if bytes.iter().all(|byte| *byte < 0x80) {
        return bytes.iter().map(|&byte| byte as char).collect();
    }
    loss.push(
        "text-encoding",
        "non-ASCII PDF text bytes decoded approximately; the font encoding is not carried by the drawing model",
    );
    if bytes.starts_with(&[0xFE, 0xFF]) && bytes.len().is_multiple_of(2) {
        let units: Vec<u16> = (2..bytes.len())
            .step_by(2)
            .map(|i| u16::from_be_bytes([bytes[i], bytes[i + 1]]))
            .collect();
        if let Ok(text) = String::from_utf16(&units) {
            return text;
        }
    }
    bytes.iter().map(|&byte| win_ansi_char(byte)).collect()
}

fn win_ansi_char(byte: u8) -> char {
    match byte {
        0x80 => '\u{20AC}',
        0x82 => '\u{201A}',
        0x83 => '\u{0192}',
        0x84 => '\u{201E}',
        0x85 => '\u{2026}',
        0x86 => '\u{2020}',
        0x87 => '\u{2021}',
        0x88 => '\u{02C6}',
        0x89 => '\u{2030}',
        0x8A => '\u{0160}',
        0x8B => '\u{2039}',
        0x8C => '\u{0152}',
        0x8E => '\u{017D}',
        0x91 => '\u{2018}',
        0x92 => '\u{2019}',
        0x93 => '\u{201C}',
        0x94 => '\u{201D}',
        0x95 => '\u{2022}',
        0x96 => '\u{2013}',
        0x97 => '\u{2014}',
        0x98 => '\u{02DC}',
        0x99 => '\u{2122}',
        0x9A => '\u{0161}',
        0x9B => '\u{203A}',
        0x9C => '\u{0153}',
        0x9E => '\u{017E}',
        0x9F => '\u{0178}',
        other => other as char,
    }
}

fn viewport_for(page: &Page<'_>, loss: &mut LossReport) -> Result<Viewport, LossReport> {
    const LETTER: [f64; 4] = [0.0, 0.0, 612.0, 792.0];
    let media_box = match page.media_box() {
        Some(rect)
            if rect.iter().all(|value| value.is_finite())
                && rect[2] > rect[0]
                && rect[3] > rect[1] =>
        {
            rect
        }
        Some(_) => {
            loss.push(
                "page-mediabox-invalid",
                "the page /MediaBox is not a valid positive rectangle; US Letter is used",
            );
            LETTER
        }
        None => {
            loss.push(
                "page-mediabox-defaulted",
                "the page has no /MediaBox; US Letter is used",
            );
            LETTER
        }
    };
    let rotation = page.rotate() % 360;
    if rotation != 0 {
        loss.push(
            "page-rotate",
            format!("page /Rotate {rotation} is not carried by the drawing model"),
        );
    }
    if let Some(crop) = page.crop_box() {
        let differs = crop
            .iter()
            .zip(media_box.iter())
            .any(|(left, right)| (left - right).abs() > 1e-9);
        if differs {
            loss.push(
                "page-crop-box",
                "the page /CropBox differs from /MediaBox and is not carried by the drawing model",
            );
        }
    }
    let viewport = Viewport {
        llx: media_box[0],
        ury: media_box[3],
        width: media_box[2] - media_box[0],
        height: media_box[3] - media_box[1],
    };
    if !viewport.width.is_finite()
        || !viewport.height.is_finite()
        || viewport.width <= 0.0
        || viewport.height <= 0.0
    {
        return Err(LossReport::loss(
            "page-mediabox-invalid",
            "the page /MediaBox has no positive extent",
        ));
    }
    Ok(viewport)
}

/// Project one page of a document into the Eikogram Drawing Model.
///
/// Returns the drawing together with the [`LossReport`] of everything the
/// drawing model could not carry (empty when faithful). A failure means the
/// page could not be projected at all (no readable content stream, an
/// undecodable stream filter, or an unparsable operator stream).
///
/// # Errors
///
/// Returns a [`LossReport`] explaining why the projection could not run.
pub fn page_to_drawing(page: &Page<'_>) -> Result<ProjectedDrawing, LossReport> {
    let page = *page;
    let mut loss = LossReport::faithful();
    let viewport = viewport_for(&page, &mut loss)?;
    let bytes = page
        .content_bytes()
        .map_err(|error| LossReport::loss("content-stream", error.to_string()))?;
    let items = parse_content(&bytes)
        .map_err(|error| LossReport::loss("content-parse", error.to_string()))?;

    let mut projector = Projector {
        page,
        viewport,
        items: Vec::new(),
        loss,
        state: State::default(),
        stack: Vec::new(),
        path: PathAccumulator::default(),
        next_clip: 0,
        resources: vec![page.resources()],
        text_merge: None,
        text_needs_advance: false,
        form_depth: 0,
    };
    projector.run(&items);

    let canvas = Canvas {
        width: viewport.width,
        height: viewport.height,
        preamble: Preamble { tx: 0.0, ty: 0.0 },
        degenerate_y_repair: false,
        alias_namespace: false,
        scale: 1,
    };
    Ok(ProjectedDrawing {
        drawing: Drawing {
            canvas,
            items: projector.items,
        },
        loss: projector.loss,
    })
}

/// Project the first page of a document into the Eikogram Drawing Model.
///
/// # Errors
///
/// Returns a [`LossReport`] when the document has no page or the page cannot
/// be projected.
pub fn document_to_drawing(document: &Document) -> Result<ProjectedDrawing, LossReport> {
    let pages = document.pages();
    let Some(page) = pages.first() else {
        return Err(LossReport::loss(
            "no-pages",
            "the document has no page to project",
        ));
    };
    page_to_drawing(page)
}

/// Project a page into a drawing through the eikogram projection contract.
///
/// The trait answers `Ok` only when the projection is faithful; a lossy
/// projection answers `Err(LossReport)` listing the losses. Use
/// [`page_to_drawing`] for the best-effort drawing together with its report.
impl<'a> ToDrawing for Page<'a> {
    fn to_drawing(&self) -> Result<Drawing, LossReport> {
        let projected = page_to_drawing(self)?;
        if projected.loss.is_faithful() {
            Ok(projected.drawing)
        } else {
            Err(projected.loss)
        }
    }
}

/// Project the first page of a document through the eikogram projection
/// contract (see the [`Page`] impl for the loss semantics).
impl ToDrawing for Document {
    fn to_drawing(&self) -> Result<Drawing, LossReport> {
        let projected = document_to_drawing(self)?;
        if projected.loss.is_faithful() {
            Ok(projected.drawing)
        } else {
            Err(projected.loss)
        }
    }
}

/// Lower a drawing into a one-page document through the eikogram projection
/// contract.
///
/// The trait answers `Ok` only when the lowering is faithful; a lossy
/// lowering answers `Err(LossReport)` listing the losses. Use
/// [`drawing_to_document`] for the best-effort document together with its
/// report.
impl FromDrawing for Document {
    fn from_drawing(drawing: &Drawing) -> Result<Self, LossReport> {
        let lowered = drawing_to_document(drawing)?;
        if lowered.loss.is_faithful() {
            Ok(lowered.document)
        } else {
            Err(lowered.loss)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Object;

    fn name(text: &str) -> Value {
        Value::name(text.as_bytes().to_vec())
    }

    fn dict(entries: Vec<(&str, Value)>) -> Value {
        Value::Dictionary(
            entries
                .into_iter()
                .map(|(key, value)| (name(key), value))
                .collect(),
        )
    }

    fn reference(oid: i64) -> Value {
        Value::Reference { oid, gen: 0 }
    }

    fn build_document(content: &str, resources: Value) -> Document {
        let mut objects: HashMap<i64, Object> = HashMap::new();
        objects.insert(
            1,
            Object::indirect(
                dict(vec![("Type", name("Catalog")), ("Pages", reference(2))]),
                1,
                0,
            ),
        );
        objects.insert(
            2,
            Object::indirect(
                dict(vec![
                    ("Type", name("Pages")),
                    ("Kids", Value::Array(vec![reference(3)])),
                    ("Count", Value::Integer(1)),
                ]),
                2,
                0,
            ),
        );
        objects.insert(
            3,
            Object::indirect(
                dict(vec![
                    ("Type", name("Page")),
                    ("Parent", reference(2)),
                    (
                        "MediaBox",
                        Value::Array(vec![
                            Value::Integer(0),
                            Value::Integer(0),
                            Value::Integer(400),
                            Value::Integer(600),
                        ]),
                    ),
                    ("Resources", resources),
                    ("Contents", reference(4)),
                ]),
                3,
                0,
            ),
        );
        objects.insert(
            4,
            Object::indirect(
                Value::Stream {
                    dict: Vec::new(),
                    bytes: content.as_bytes().to_vec(),
                },
                4,
                0,
            ),
        );
        Document {
            version: Some("1.4".to_string()),
            linearization: None,
            xref: None,
            objects,
            trailer: Some(dict(vec![
                ("Size", Value::Integer(5)),
                ("Root", reference(1)),
            ])),
        }
    }

    fn add_helvetica(mut document: Document) -> Document {
        document.insert(Object::indirect(
            dict(vec![
                ("Type", name("Font")),
                ("Subtype", name("Type1")),
                ("BaseFont", name("Helvetica")),
            ]),
            5,
            0,
        ));
        if let Some(page) = document.objects.get_mut(&3) {
            if let Value::Dictionary(entries) = &mut page.value {
                for (key, value) in entries.iter_mut() {
                    if matches!(key, Value::Name(raw) if raw == b"Resources") {
                        *value = dict(vec![("Font", dict(vec![("F1", reference(5))]))]);
                    }
                }
            }
        }
        document
    }

    fn font_document(content: &str) -> Document {
        let document = build_document(content, dict(vec![]));
        add_helvetica(document)
    }

    fn loss_codes(report: &LossReport) -> Vec<&str> {
        report
            .entries()
            .iter()
            .map(|entry| entry.code.as_str())
            .collect()
    }

    fn close(left: f64, right: f64) -> bool {
        (left - right).abs() < 1e-4
    }

    fn draw_of(drawing: &Drawing, index: usize) -> &Draw {
        match &drawing.items[index] {
            Item::Draw(draw) => draw,
            other => panic!("item {index} is not a draw: {other:?}"),
        }
    }

    #[test]
    fn a_stroked_line_projects_to_a_deferred_path() {
        let document = build_document("50 250 m 50 350 l S", dict(vec![]));
        let page = document.pages().into_iter().next().unwrap();
        let projected = page_to_drawing(&page).unwrap();
        assert!(projected.loss.is_faithful(), "{}", projected.loss);
        assert_eq!(projected.drawing.canvas.width, 400.0);
        assert_eq!(projected.drawing.canvas.height, 600.0);
        assert_eq!(projected.drawing.items.len(), 1);
        let draw = draw_of(&projected.drawing, 0);
        assert_eq!(draw.arrangement, Arrangement::DeferredPath);
        let DrawBody::Path(path) = &draw.body else {
            panic!("expected a path");
        };
        match &path.geometry.segments[..] {
            [Segment::MoveTo { x: x0, y: y0 }, Segment::LineTo { x: x1, y: y1 }] => {
                assert!(close(*x0, 50.0) && close(*y0, 350.0));
                assert!(close(*x1, 50.0) && close(*y1, 250.0));
            }
            other => panic!("unexpected segments: {other:?}"),
        }
        assert!(draw.paint.fill.is_none());
        let Some(Stroke::Solid {
            color,
            width,
            dash,
            cap,
            join,
        }) = &draw.paint.stroke
        else {
            panic!("expected a solid stroke");
        };
        assert_eq!(*color, Color::new(0, 0, 0));
        assert!(matches!(width, Width::Scaled(value) if close(*value, 1.0)));
        assert!(dash.is_none());
        assert_eq!(*cap, Some(LineCap::Butt));
        assert_eq!(*join, Some(LineJoin::Miter { limit: 10.0 }));
    }

    #[test]
    fn a_rectangle_becomes_a_rect_shape_with_resolved_colours() {
        let document = build_document(
            "1.0 0.0 0.0 RG 0.5 0.75 1.0 rg 150 300 50 75 re B",
            dict(vec![]),
        );
        let projected = document_to_drawing(&document).unwrap();
        assert!(projected.loss.is_faithful(), "{}", projected.loss);
        let draw = draw_of(&projected.drawing, 0);
        assert_eq!(draw.arrangement, Arrangement::RegionFillFirst);
        let DrawBody::Shape(shape) = &draw.body else {
            panic!("expected a shape");
        };
        assert!(matches!(
            shape.kind,
            ShapeKind::Rect { x, y, width, height }
                if close(x, 150.0) && close(y, 225.0) && close(width, 50.0) && close(height, 75.0)
        ));
        let fill = draw.paint.fill.as_ref().unwrap();
        assert_eq!(
            fill.style,
            FillStyle::Solid {
                color: Color::new(128, 191, 255)
            }
        );
        let Some(Stroke::Solid { color, .. }) = &draw.paint.stroke else {
            panic!("expected a stroke");
        };
        assert_eq!(*color, Color::new(255, 0, 0));
    }

    #[test]
    fn fill_rule_and_dash_phase_are_reported_loudly() {
        let document = build_document("[4 6] 2 d 0 0 m 10 10 l 10 0 l f*", dict(vec![]));
        let page = document.pages().into_iter().next().unwrap();
        let projected = page_to_drawing(&page).unwrap();
        let codes = loss_codes(&projected.loss);
        assert!(codes.contains(&"dash-phase"), "{codes:?}");
        assert!(codes.contains(&"fill-rule"), "{codes:?}");
        assert!(document.to_drawing().is_err());
    }

    #[test]
    fn consecutive_text_runs_merge_and_resolve_position_face_and_size() {
        let document = font_document("BT /F1 24 Tf 72 300 Td (Hello ) Tj (32000-2) Tj ET");
        let projected = document_to_drawing(&document).unwrap();
        assert!(projected.loss.is_faithful(), "{}", projected.loss);
        assert_eq!(projected.drawing.items.len(), 1);
        let draw = draw_of(&projected.drawing, 0);
        let DrawBody::Text(text) = &draw.body else {
            panic!("expected text");
        };
        assert!(close(text.x, 72.0) && close(text.y, 300.0));
        assert!(close(text.font_height, 24.0), "{}", text.font_height);
        assert_eq!(text.face.as_deref(), Some("Helvetica"));
        assert_eq!(text.content, "Hello 32000-2");
        assert_eq!(text.color, Color::black());
        assert_eq!(text.rotation, None);
        assert_eq!(text.anchor, TextAnchor::Start);
        assert_eq!(text.baseline, BaselineMode::AtY);
        assert_eq!(draw.paint.clip, None);
    }

    #[test]
    fn a_rotated_text_matrix_maps_to_a_clockwise_rotation() {
        let document = font_document("BT /F1 12 Tf 0 1 -1 0 100 200 Tm (R) Tj ET");
        let projected = document_to_drawing(&document).unwrap();
        assert!(projected.loss.is_faithful(), "{}", projected.loss);
        let DrawBody::Text(text) = &draw_of(&projected.drawing, 0).body else {
            panic!("expected text");
        };
        assert!(close(text.x, 100.0) && close(text.y, 400.0));
        assert_eq!(text.rotation, Some(-90));
        assert!(close(text.font_height, 12.0));
    }

    #[test]
    fn cm_scaling_resolves_geometry_and_stroke_width() {
        let document = build_document("q 2 0 0 2 10 20 cm 0 0 m 10 0 l S Q", dict(vec![]));
        let projected = document_to_drawing(&document).unwrap();
        assert!(projected.loss.is_faithful(), "{}", projected.loss);
        let draw = draw_of(&projected.drawing, 0);
        let DrawBody::Path(path) = &draw.body else {
            panic!("expected a path");
        };
        match &path.geometry.segments[..] {
            [Segment::MoveTo { x: x0, y: y0 }, Segment::LineTo { x: x1, y: y1 }] => {
                assert!(close(*x0, 10.0) && close(*y0, 580.0), "{x0},{y0}");
                assert!(close(*x1, 30.0) && close(*y1, 580.0), "{x1},{y1}");
            }
            other => panic!("unexpected segments: {other:?}"),
        }
        let Some(Stroke::Solid { width, .. }) = &draw.paint.stroke else {
            panic!("expected a stroke");
        };
        assert!(matches!(width, Width::Scaled(value) if close(*value, 2.0)));
    }

    #[test]
    fn a_clip_path_defines_a_clip_and_attaches_it_to_following_draws() {
        let document = build_document("q 0 0 100 100 re W n 10 10 m 20 20 l S Q", dict(vec![]));
        let projected = document_to_drawing(&document).unwrap();
        assert!(projected.loss.is_faithful(), "{}", projected.loss);
        assert_eq!(projected.drawing.items.len(), 2);
        match &projected.drawing.items[0] {
            Item::DefineClip(def) => {
                assert_eq!(def.id, 0);
                match &def.shape {
                    ClipShape::Path(geometry) => assert_eq!(geometry.segments.len(), 5),
                    other => panic!("unexpected clip shape {other:?}"),
                }
            }
            other => panic!("expected a clip definition, got {other:?}"),
        }
        let draw = draw_of(&projected.drawing, 1);
        assert_eq!(draw.paint.clip, Some(0));
    }

    #[test]
    fn marked_content_and_unknown_operators_are_recorded() {
        let document = build_document("/P <</MCID 0>> BDC EMC mystery", dict(vec![]));
        let projected = document_to_drawing(&document).unwrap();
        let codes = loss_codes(&projected.loss);
        assert_eq!(
            codes
                .iter()
                .filter(|code| **code == "marked-content")
                .count(),
            2,
            "{codes:?}"
        );
        assert!(codes.contains(&"operator-unsupported"), "{codes:?}");
        assert!(projected.drawing.items.is_empty());
    }

    #[test]
    fn lowering_a_drawing_round_trips_through_serialized_pdf() {
        let document = build_document(
            "0 0 100 50 re S BT /F1 12 Tf 10 20 Td (Hi) Tj ET",
            dict(vec![]),
        );
        let document = add_helvetica(document);
        let projected = document_to_drawing(&document).unwrap();
        assert!(projected.loss.is_faithful(), "{}", projected.loss);

        let lowered = drawing_to_document(&projected.drawing).unwrap();
        assert!(lowered.loss.is_faithful(), "{}", lowered.loss);
        let bytes = crate::to_bytes(&lowered.document);
        let reparsed = crate::parse(&bytes).unwrap();
        let pages = reparsed.pages();
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0].media_box(), Some([0.0, 0.0, 400.0, 600.0]));
        let reprojected = page_to_drawing(&pages[0]).unwrap();
        assert!(reprojected.loss.is_faithful(), "{}", reprojected.loss);
        assert_eq!(
            reprojected.drawing.items.len(),
            projected.drawing.items.len()
        );
        let original_rect = draw_of(&projected.drawing, 0);
        let round_trip_rect = draw_of(&reprojected.drawing, 0);
        match (&original_rect.body, &round_trip_rect.body) {
            (
                DrawBody::Shape(ShapeDraw { kind: left }),
                DrawBody::Shape(ShapeDraw { kind: right }),
            ) => match (left, right) {
                (
                    ShapeKind::Rect {
                        x: lx,
                        y: ly,
                        width: lw,
                        height: lh,
                    },
                    ShapeKind::Rect {
                        x: rx,
                        y: ry,
                        width: rw,
                        height: rh,
                    },
                ) => {
                    assert!(close(*lx, *rx) && close(*ly, *ry));
                    assert!(close(*lw, *rw) && close(*lh, *rh));
                }
                other => panic!("unexpected shapes: {other:?}"),
            },
            other => panic!("unexpected bodies: {other:?}"),
        }
        let DrawBody::Text(original_text) = &draw_of(&projected.drawing, 1).body else {
            panic!("expected text");
        };
        let DrawBody::Text(round_text) = &draw_of(&reprojected.drawing, 1).body else {
            panic!("expected text");
        };
        assert_eq!(original_text.content, round_text.content);
        assert_eq!(original_text.face, round_text.face);
        assert!(close(original_text.x, round_text.x));
        assert!(close(original_text.y, round_text.y));
        assert!(close(original_text.font_height, round_text.font_height));
    }

    #[test]
    fn lowering_a_png_raster_is_reported_loudly() {
        let mut drawing = Drawing::new(Canvas {
            width: 100.0,
            height: 100.0,
            preamble: Preamble { tx: 0.0, ty: 0.0 },
            degenerate_y_repair: false,
            alias_namespace: false,
            scale: 1,
        });
        drawing.items.push(Item::Draw(Draw {
            body: DrawBody::Image(ImageDraw {
                raster: Raster {
                    format: RasterFormat::Png,
                    payload: vec![1, 2, 3],
                },
                arrangement: ImageArrangement::Placed {
                    x: 0.0,
                    y: 0.0,
                    width: 10.0,
                    height: 10.0,
                },
            }),
            ..Draw::default()
        }));
        let lowered = drawing_to_document(&drawing).unwrap();
        assert!(loss_codes(&lowered.loss).contains(&"image-png-unsupported"));
        assert!(Document::from_drawing(&drawing).is_err());
    }

    fn minimal_jpeg() -> Vec<u8> {
        let mut jpeg = vec![0xFF, 0xD8];
        jpeg.extend_from_slice(&[
            0xFF, 0xC0, 0x00, 0x11, 0x08, 0x00, 0x02, 0x00, 0x03, 0x03, 0x01, 0x11, 0x00, 0x02,
            0x11, 0x01, 0x03, 0x11, 0x01,
        ]);
        jpeg.extend_from_slice(&[0xFF, 0xD9]);
        jpeg
    }

    #[test]
    fn a_jpeg_image_lowers_to_a_dctdecode_xobject_and_projects_back() {
        let payload = minimal_jpeg();
        let mut drawing = Drawing::new(Canvas {
            width: 100.0,
            height: 100.0,
            preamble: Preamble { tx: 0.0, ty: 0.0 },
            degenerate_y_repair: false,
            alias_namespace: false,
            scale: 1,
        });
        drawing.items.push(Item::Draw(Draw {
            body: DrawBody::Image(ImageDraw {
                raster: Raster {
                    format: RasterFormat::Jpeg { zero_padded: false },
                    payload: payload.clone(),
                },
                arrangement: ImageArrangement::Placed {
                    x: 10.0,
                    y: 20.0,
                    width: 30.0,
                    height: 40.0,
                },
            }),
            ..Draw::default()
        }));
        let lowered = drawing_to_document(&drawing).unwrap();
        assert!(lowered.loss.is_faithful(), "{}", lowered.loss);
        let bytes = crate::to_bytes(&lowered.document);
        assert!(bytes
            .windows(b"/DCTDecode".len())
            .any(|window| window == b"/DCTDecode"));
        let reparsed = crate::parse(&bytes).unwrap();
        let projected = document_to_drawing(&reparsed).unwrap();
        let draw = draw_of(&projected.drawing, 0);
        let DrawBody::Image(image) = &draw.body else {
            panic!("expected an image");
        };
        assert_eq!(image.raster.payload, payload);
        match &image.arrangement {
            ImageArrangement::Placed {
                x,
                y,
                width,
                height,
            } => {
                assert!(close(*x, 10.0) && close(*y, 20.0));
                assert!(close(*width, 30.0) && close(*height, 40.0));
            }
            other => panic!("unexpected arrangement {other:?}"),
        }
    }

    #[test]
    fn flate_encoded_content_streams_are_decoded() {
        use flate2::write::ZlibEncoder;
        use flate2::Compression;
        use std::io::Write;

        let mut document = build_document("", dict(vec![]));
        let content = b"10 10 m 20 20 l S";
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(content).unwrap();
        let compressed = encoder.finish().unwrap();
        document.insert(Object::indirect(
            Value::Stream {
                dict: vec![(name("Filter"), name("FlateDecode"))],
                bytes: compressed,
            },
            4,
            0,
        ));
        let projected = document_to_drawing(&document).unwrap();
        assert!(projected.loss.is_faithful(), "{}", projected.loss);
        assert_eq!(projected.drawing.items.len(), 1);
    }

    #[test]
    fn a_clipped_drawing_round_trips_through_the_lowered_pdf() {
        let document = build_document("q 0 0 100 100 re W n 10 10 m 20 20 l S Q", dict(vec![]));
        let projected = document_to_drawing(&document).unwrap();
        assert!(projected.loss.is_faithful(), "{}", projected.loss);
        let lowered = drawing_to_document(&projected.drawing).unwrap();
        assert!(lowered.loss.is_faithful(), "{}", lowered.loss);
        let reparsed = crate::parse(&crate::to_bytes(&lowered.document)).unwrap();
        let reprojected = document_to_drawing(&reparsed).unwrap();
        assert!(reprojected.loss.is_faithful(), "{}", reprojected.loss);
        assert_eq!(
            reprojected.drawing.items.len(),
            projected.drawing.items.len()
        );
        match (&projected.drawing.items[0], &reprojected.drawing.items[0]) {
            (Item::DefineClip(left), Item::DefineClip(right)) => {
                assert_eq!(left.id, right.id);
                let (ClipShape::Path(left_geometry), ClipShape::Path(right_geometry)) =
                    (&left.shape, &right.shape)
                else {
                    panic!("expected path clips");
                };
                assert_eq!(left_geometry.segments.len(), right_geometry.segments.len());
            }
            other => panic!("expected clip definitions, got {other:?}"),
        }
        assert_eq!(draw_of(&reprojected.drawing, 1).paint.clip, Some(0));
    }

    #[test]
    fn an_ellipse_lowering_is_marked_as_approximated() {
        let mut drawing = Drawing::new(Canvas {
            width: 100.0,
            height: 100.0,
            preamble: Preamble { tx: 0.0, ty: 0.0 },
            degenerate_y_repair: false,
            alias_namespace: false,
            scale: 1,
        });
        drawing.items.push(Item::Draw(Draw {
            body: DrawBody::Shape(ShapeDraw {
                kind: ShapeKind::Ellipse {
                    cx: 50.0,
                    cy: 50.0,
                    rx: 20.0,
                    ry: 10.0,
                },
            }),
            paint: PathPaint {
                fill: Some(Fill::solid(Color::new(1, 2, 3))),
                stroke: None,
                clip: None,
                stroke_from_fill: false,
            },
            ..Draw::default()
        }));
        let lowered = drawing_to_document(&drawing).unwrap();
        let codes = loss_codes(&lowered.loss);
        assert!(codes.contains(&"shape-approximated"), "{codes:?}");
        let reparsed = crate::parse(&crate::to_bytes(&lowered.document)).unwrap();
        let reprojected = document_to_drawing(&reparsed).unwrap();
        assert_eq!(reprojected.drawing.items.len(), 1);
        let DrawBody::Path(path) = &draw_of(&reprojected.drawing, 0).body else {
            panic!("expected an approximated ellipse path");
        };
        assert!(path.geometry.segments.len() >= 5);
    }
}
