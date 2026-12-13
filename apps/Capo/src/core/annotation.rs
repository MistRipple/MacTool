//! Pure-Rust lightweight vector annotation engine with selection-relative coordinates,
//! hit-testing, movement/resize, and Undo/Redo command stack.

use crate::core::geometry::{Point, Rect};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RgbaColor {
    pub r: f64,
    pub g: f64,
    pub b: f64,
    pub a: f64,
}

impl RgbaColor {
    pub const RED: Self = Self::rgb(0.95, 0.23, 0.22);
    pub const ORANGE: Self = Self::rgb(0.98, 0.56, 0.14);
    pub const YELLOW: Self = Self::rgb(0.98, 0.80, 0.15);
    pub const GREEN: Self = Self::rgb(0.18, 0.78, 0.35);
    pub const BLUE: Self = Self::rgb(0.08, 0.52, 0.98);
    pub const PURPLE: Self = Self::rgb(0.68, 0.32, 0.88);
    pub const WHITE: Self = Self::rgb(1.0, 1.0, 1.0);
    pub const BLACK: Self = Self::rgb(0.10, 0.10, 0.12);

    pub const PALETTE: [Self; 8] = [
        Self::RED,
        Self::ORANGE,
        Self::YELLOW,
        Self::GREEN,
        Self::BLUE,
        Self::PURPLE,
        Self::WHITE,
        Self::BLACK,
    ];

    pub const fn rgb(r: f64, g: f64, b: f64) -> Self {
        Self { r, g, b, a: 1.0 }
    }

    pub const fn rgba(r: f64, g: f64, b: f64, a: f64) -> Self {
        Self { r, g, b, a }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnnotationTool {
    Select,
    Rect,
    Ellipse,
    Arrow,
    Pen,
    Mosaic,
    Blur,
    Spotlight,
    StepCounter,
    Text,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedactStyle {
    Mosaic,
    Blur,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedactMode {
    Brush,
    Rect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpotlightShape {
    Rect,
    Ellipse,
}

#[derive(Debug, Clone, PartialEq)]
pub enum AnnotationKind {
    Rect {
        rect: Rect,
        corner_radius: f64,
    },
    Ellipse {
        rect: Rect,
    },
    Arrow {
        start: Point,
        end: Point,
    },
    Freehand {
        points: Vec<Point>,
    },
    Redact {
        style: RedactStyle,
        /// Optional freehand stroke points; when empty, `bounds` acts as a rectangular redaction block.
        points: Vec<Point>,
        bounds: Rect,
        brush_radius: f64,
        intensity: u32,
    },
    Spotlight {
        shape: SpotlightShape,
        rect: Rect,
        /// Background veil dim opacity (`0.36` / `0.54` / `0.72`).
        dim_opacity: f64,
    },
    StepCounter {
        center: Point,
        number: u32,
        radius: f64,
    },
    Text {
        origin: Point,
        text: String,
        font_size: f64,
        /// Cached visual bounding box in selection-relative logical points.
        measured_size: (f64, f64),
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct AnnotationItem {
    pub id: u64,
    pub color: RgbaColor,
    pub stroke_width: f64,
    pub kind: AnnotationKind,
}

impl AnnotationItem {
    pub fn bounding_box(&self) -> Rect {
        match &self.kind {
            AnnotationKind::Rect { rect, .. }
            | AnnotationKind::Ellipse { rect }
            | AnnotationKind::Spotlight { rect, .. } => *rect,
            AnnotationKind::Arrow { start, end } => {
                let pad = (self.stroke_width * 3.0).max(10.0);
                let base = Rect::from_points(*start, *end);
                Rect::new(
                    base.x - pad,
                    base.y - pad,
                    base.width + pad * 2.0,
                    base.height + pad * 2.0,
                )
            }
            AnnotationKind::Freehand { points } => {
                if points.is_empty() {
                    Rect::new(0.0, 0.0, 0.0, 0.0)
                } else {
                    let pad = (self.stroke_width * 0.75).max(4.0);
                    let mut min_x = f64::INFINITY;
                    let mut min_y = f64::INFINITY;
                    let mut max_x = f64::NEG_INFINITY;
                    let mut max_y = f64::NEG_INFINITY;
                    for p in points {
                        min_x = min_x.min(p.x);
                        min_y = min_y.min(p.y);
                        max_x = max_x.max(p.x);
                        max_y = max_y.max(p.y);
                    }
                    Rect::new(
                        min_x - pad,
                        min_y - pad,
                        (max_x - min_x) + pad * 2.0,
                        (max_y - min_y) + pad * 2.0,
                    )
                }
            }
            AnnotationKind::Redact {
                points,
                bounds,
                brush_radius,
                ..
            } => {
                if points.is_empty() {
                    *bounds
                } else {
                    let mut min_x = f64::INFINITY;
                    let mut min_y = f64::INFINITY;
                    let mut max_x = f64::NEG_INFINITY;
                    let mut max_y = f64::NEG_INFINITY;
                    for p in points {
                        min_x = min_x.min(p.x);
                        min_y = min_y.min(p.y);
                        max_x = max_x.max(p.x);
                        max_y = max_y.max(p.y);
                    }
                    Rect::new(
                        min_x - *brush_radius,
                        min_y - *brush_radius,
                        (max_x - min_x) + *brush_radius * 2.0,
                        (max_y - min_y) + *brush_radius * 2.0,
                    )
                }
            }
            AnnotationKind::StepCounter { center, radius, .. } => Rect::new(
                center.x - *radius,
                center.y - *radius,
                *radius * 2.0,
                *radius * 2.0,
            ),
            AnnotationKind::Text {
                origin,
                measured_size,
                ..
            } => Rect::new(
                origin.x,
                origin.y,
                measured_size.0.max(24.0),
                measured_size.1.max(20.0),
            ),
        }
    }

    pub fn hit_test(&self, pt: Point) -> bool {
        let tol = (self.stroke_width * 1.5).max(8.0);
        match &self.kind {
            AnnotationKind::Rect { rect, .. } => {
                let outer = Rect::new(
                    rect.x - tol,
                    rect.y - tol,
                    rect.width + tol * 2.0,
                    rect.height + tol * 2.0,
                );
                if !outer.contains(pt) {
                    return false;
                }
                let inner_w = rect.width - tol * 2.0;
                let inner_h = rect.height - tol * 2.0;
                if inner_w > 0.0 && inner_h > 0.0 {
                    let inner = Rect::new(rect.x + tol, rect.y + tol, inner_w, inner_h);
                    !inner.contains(pt)
                } else {
                    true
                }
            }
            AnnotationKind::Ellipse { rect } => {
                let rx = (rect.width * 0.5).max(1.0);
                let ry = (rect.height * 0.5).max(1.0);
                let nx = (pt.x - rect.mid_x()) / rx;
                let ny = (pt.y - rect.mid_y()) / ry;
                let d = (nx * nx + ny * ny).sqrt();
                let band = tol / rx.min(ry);
                (d - 1.0).abs() <= band.max(0.18)
            }
            AnnotationKind::Arrow { start, end } => {
                point_to_segment_distance(pt, *start, *end) <= tol.max(10.0)
            }
            AnnotationKind::Freehand { points } => {
                if points.is_empty() {
                    false
                } else {
                    let r = tol.max(self.stroke_width + 4.0);
                    (points[0].x - pt.x).hypot(points[0].y - pt.y) <= r
                        || points
                            .windows(2)
                            .any(|pair| point_to_segment_distance(pt, pair[0], pair[1]) <= r)
                }
            }
            AnnotationKind::Redact {
                points,
                bounds,
                brush_radius,
                ..
            } => {
                if points.is_empty() {
                    bounds.contains(pt)
                } else {
                    let r = (*brush_radius).max(tol);
                    (points[0].x - pt.x).hypot(points[0].y - pt.y) <= r
                        || points
                            .windows(2)
                            .any(|pair| point_to_segment_distance(pt, pair[0], pair[1]) <= r)
                }
            }
            AnnotationKind::Spotlight { shape, rect, .. } => match shape {
                SpotlightShape::Rect => rect.contains(pt),
                SpotlightShape::Ellipse => {
                    let rx = (rect.width * 0.5).max(1.0);
                    let ry = (rect.height * 0.5).max(1.0);
                    let nx = (pt.x - rect.mid_x()) / rx;
                    let ny = (pt.y - rect.mid_y()) / ry;
                    nx * nx + ny * ny <= 1.05
                }
            },
            AnnotationKind::StepCounter { center, radius, .. } => {
                (pt.x - center.x).hypot(pt.y - center.y) <= *radius + 4.0
            }
            AnnotationKind::Text { .. } => self.bounding_box().contains(pt),
        }
    }

    pub fn translate(&mut self, dx: f64, dy: f64) {
        match &mut self.kind {
            AnnotationKind::Rect { rect, .. }
            | AnnotationKind::Ellipse { rect }
            | AnnotationKind::Spotlight { rect, .. } => {
                rect.x += dx;
                rect.y += dy;
            }
            AnnotationKind::Arrow { start, end } => {
                start.x += dx;
                start.y += dy;
                end.x += dx;
                end.y += dy;
            }
            AnnotationKind::Freehand { points } => {
                for p in points {
                    p.x += dx;
                    p.y += dy;
                }
            }
            AnnotationKind::Redact { points, bounds, .. } => {
                bounds.x += dx;
                bounds.y += dy;
                for p in points {
                    p.x += dx;
                    p.y += dy;
                }
            }
            AnnotationKind::StepCounter { center, .. } => {
                center.x += dx;
                center.y += dy;
            }
            AnnotationKind::Text { origin, .. } => {
                origin.x += dx;
                origin.y += dy;
            }
        }
    }
}

#[derive(Debug, Clone)]
enum UndoCommand {
    Add {
        index: usize,
        item: AnnotationItem,
    },
    Remove {
        index: usize,
        item: AnnotationItem,
    },
    Modify {
        index: usize,
        before: AnnotationItem,
        after: AnnotationItem,
    },
}

/// Manages all vector annotations for a single capture session, including selection,
/// auto-incrementing step counters, and Undo/Redo history.
#[derive(Debug, Default)]
pub struct AnnotationDocument {
    items: Vec<AnnotationItem>,
    undo_stack: Vec<UndoCommand>,
    redo_stack: Vec<UndoCommand>,
    next_id: u64,
    pub selected_id: Option<u64>,
}

impl AnnotationDocument {
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            next_id: 1,
            selected_id: None,
        }
    }

    pub fn items(&self) -> &[AnnotationItem] {
        &self.items
    }

    /// Keep annotations attached to the captured pixels when the crop origin changes.
    /// History uses the same logical-point coordinates as the visible items.
    pub fn rebase_crop(&mut self, old: Rect, new: Rect) {
        let dx = old.x - new.x;
        let dy = old.y - new.y;
        if dx == 0.0 && dy == 0.0 {
            return;
        }
        for item in &mut self.items {
            item.translate(dx, dy);
        }
        for command in self.undo_stack.iter_mut().chain(&mut self.redo_stack) {
            match command {
                UndoCommand::Add { item, .. } | UndoCommand::Remove { item, .. } => {
                    item.translate(dx, dy);
                }
                UndoCommand::Modify { before, after, .. } => {
                    before.translate(dx, dy);
                    after.translate(dx, dy);
                }
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// Computes the next sequential step counter number (`max existing + 1`).
    pub fn next_step_number(&self) -> u32 {
        self.items
            .iter()
            .filter_map(|it| match it.kind {
                AnnotationKind::StepCounter { number, .. } => Some(number),
                _ => None,
            })
            .max()
            .unwrap_or(0)
            + 1
    }

    pub fn push(&mut self, mut item: AnnotationItem) -> u64 {
        if item.id == 0 {
            item.id = self.alloc_id();
        }
        let id = item.id;
        let index = self.items.len();
        self.items.push(item.clone());
        self.undo_stack.push(UndoCommand::Add { index, item });
        self.redo_stack.clear();
        self.selected_id = Some(id);
        id
    }

    pub fn remove_by_id(&mut self, id: u64) -> bool {
        let Some(index) = self.items.iter().position(|it| it.id == id) else {
            return false;
        };
        let item = self.items.remove(index);
        self.undo_stack.push(UndoCommand::Remove { index, item });
        self.redo_stack.clear();
        if self.selected_id == Some(id) {
            self.selected_id = None;
        }
        true
    }

    pub fn commit_modify(&mut self, id: u64, before: AnnotationItem, after: AnnotationItem) {
        if before == after {
            return;
        }
        if let Some(index) = self.items.iter().position(|it| it.id == id) {
            self.items[index] = after.clone();
            self.undo_stack.push(UndoCommand::Modify {
                index,
                before,
                after,
            });
            self.redo_stack.clear();
        }
    }

    pub fn get_by_id(&self, id: u64) -> Option<&AnnotationItem> {
        self.items.iter().find(|it| it.id == id)
    }

    pub fn get_by_id_mut(&mut self, id: u64) -> Option<&mut AnnotationItem> {
        self.items.iter_mut().find(|it| it.id == id)
    }

    /// Top-most hit test (reverse Z-order).
    pub fn hit_test_topmost(&self, pt: Point) -> Option<u64> {
        self.items
            .iter()
            .rev()
            .find(|it| it.hit_test(pt))
            .map(|it| it.id)
    }

    pub fn undo(&mut self) -> bool {
        let Some(cmd) = self.undo_stack.pop() else {
            return false;
        };
        match &cmd {
            UndoCommand::Add { index, .. } => {
                if *index < self.items.len() {
                    let removed = self.items.remove(*index);
                    if self.selected_id == Some(removed.id) {
                        self.selected_id = None;
                    }
                }
            }
            UndoCommand::Remove { index, item } => {
                let idx = (*index).min(self.items.len());
                self.items.insert(idx, item.clone());
                self.selected_id = Some(item.id);
            }
            UndoCommand::Modify { index, before, .. } => {
                if *index < self.items.len() {
                    self.items[*index] = before.clone();
                    self.selected_id = Some(before.id);
                }
            }
        }
        self.redo_stack.push(cmd);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(cmd) = self.redo_stack.pop() else {
            return false;
        };
        match &cmd {
            UndoCommand::Add { index, item } => {
                let idx = (*index).min(self.items.len());
                self.items.insert(idx, item.clone());
                self.selected_id = Some(item.id);
            }
            UndoCommand::Remove { index, .. } => {
                if *index < self.items.len() {
                    let removed = self.items.remove(*index);
                    if self.selected_id == Some(removed.id) {
                        self.selected_id = None;
                    }
                }
            }
            UndoCommand::Modify { index, after, .. } => {
                if *index < self.items.len() {
                    self.items[*index] = after.clone();
                    self.selected_id = Some(after.id);
                }
            }
        }
        self.undo_stack.push(cmd);
        true
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.selected_id = None;
    }
}

/// Computes the 7 vertices of a tapered Snipaste-style solid arrow polygon from `start` to `end`.
pub fn tapered_arrow_polygon(start: Point, end: Point, stroke_width: f64) -> Option<[Point; 7]> {
    let dx = end.x - start.x;
    let dy = end.y - start.y;
    let len = dx.hypot(dy);
    if len < 3.0 {
        return None;
    }
    let ux = dx / len;
    let uy = dy / len;
    let px = -uy;
    let py = ux;

    // On a short drag the available length takes precedence over preferred minimum sizes.
    let head_len = (stroke_width * 4.4).max(11.0).min(len * 0.48);
    let head_half_w = (stroke_width * 2.25).max(5.5).min(head_len * 0.55);
    let neck_half_w = (stroke_width * 0.85).max(2.0).min(head_half_w * 0.45);
    let tail_half_w = (stroke_width * 0.28).max(0.8).min(neck_half_w * 0.4);

    let neck = Point::new(end.x - ux * head_len, end.y - uy * head_len);

    Some([
        Point::new(start.x + px * tail_half_w, start.y + py * tail_half_w),
        Point::new(neck.x + px * neck_half_w, neck.y + py * neck_half_w),
        Point::new(neck.x + px * head_half_w, neck.y + py * head_half_w),
        end,
        Point::new(neck.x - px * head_half_w, neck.y - py * head_half_w),
        Point::new(neck.x - px * neck_half_w, neck.y - py * neck_half_w),
        Point::new(start.x - px * tail_half_w, start.y - py * tail_half_w),
    ])
}

/// Constrains `end` relative to `start` so width == height (for Shift+Rect / Shift+Ellipse).
pub fn constrain_square(start: Point, end: Point) -> Point {
    let dx = end.x - start.x;
    let dy = end.y - start.y;
    let side = dx.abs().max(dy.abs());
    Point::new(
        start.x + side * if dx < 0.0 { -1.0 } else { 1.0 },
        start.y + side * if dy < 0.0 { -1.0 } else { 1.0 },
    )
}

fn point_to_segment_distance(p: Point, a: Point, b: Point) -> f64 {
    let vx = b.x - a.x;
    let vy = b.y - a.y;
    let len2 = vx * vx + vy * vy;
    if len2 <= 1e-9 {
        return (p.x - a.x).hypot(p.y - a.y);
    }
    let t = (((p.x - a.x) * vx + (p.y - a.y) * vy) / len2).clamp(0.0, 1.0);
    let proj_x = a.x + t * vx;
    let proj_y = a.y + t * vy;
    (p.x - proj_x).hypot(p.y - proj_y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undo_redo_add_modify_remove_cycle() {
        let mut doc = AnnotationDocument::new();
        let id = doc.push(AnnotationItem {
            id: 0,
            color: RgbaColor::RED,
            stroke_width: 3.0,
            kind: AnnotationKind::Rect {
                rect: Rect::new(10.0, 10.0, 80.0, 50.0),
                corner_radius: 4.0,
            },
        });
        assert_eq!(doc.items().len(), 1);

        let before = doc.get_by_id(id).unwrap().clone();
        let mut after = before.clone();
        after.translate(20.0, 15.0);
        doc.commit_modify(id, before.clone(), after.clone());
        assert_eq!(
            doc.get_by_id(id).unwrap().bounding_box(),
            Rect::new(30.0, 25.0, 80.0, 50.0)
        );

        assert!(doc.undo());
        assert_eq!(
            doc.get_by_id(id).unwrap().bounding_box(),
            Rect::new(10.0, 10.0, 80.0, 50.0)
        );

        assert!(doc.redo());
        assert_eq!(
            doc.get_by_id(id).unwrap().bounding_box(),
            Rect::new(30.0, 25.0, 80.0, 50.0)
        );

        assert!(doc.remove_by_id(id));
        assert!(doc.is_empty());
        assert!(doc.undo());
        assert_eq!(doc.items().len(), 1);
    }

    #[test]
    fn resize_keeps_undo_redo_and_hit_testing_in_the_new_crop_coordinates() {
        let mut doc = AnnotationDocument::new();
        let id = doc.push(AnnotationItem {
            id: 0,
            color: RgbaColor::RED,
            stroke_width: 2.0,
            kind: AnnotationKind::Arrow {
                start: Point::new(10.0, 14.0),
                end: Point::new(20.0, 14.0),
            },
        });
        let mut before = doc.get_by_id(id).unwrap().clone();
        let mut after = before.clone();
        after.translate(0.0, 12.0);
        doc.commit_modify(id, before.clone(), after.clone());
        assert!(doc.remove_by_id(id));
        assert!(doc.undo());
        assert!(doc.undo()); // Modify and Remove are now on the redo stack.

        let initial = Rect::new(30.0, 10.0, 40.0, 40.0);
        let expanded = Rect::new(18.5, 2.0, 55.0, 50.0);
        doc.rebase_crop(initial, expanded);
        before.translate(11.5, 8.0);
        after.translate(11.5, 8.0);
        assert_eq!(doc.get_by_id(id), Some(&before));
        assert_eq!(doc.hit_test_topmost(Point::new(26.5, 22.0)), Some(id));
        assert!(doc.undo()); // Add is the sole entry on the undo stack.
        assert!(doc.is_empty());
        assert!(doc.redo());
        assert_eq!(doc.get_by_id(id), Some(&before));
        assert!(doc.redo());
        assert_eq!(doc.get_by_id(id), Some(&after));
        assert!(doc.redo());
        assert!(doc.is_empty());
        assert!(doc.undo());
        assert_eq!(doc.get_by_id(id), Some(&after));
    }

    #[test]
    fn short_arrows_keep_a_tip_and_a_tapered_shaft() {
        let start = Point::new(0.0, 0.0);
        assert!(tapered_arrow_polygon(start, Point::new(2.99, 0.0), 3.5).is_none());
        for length in [3.0, 4.0, 10.0, 22.9, 23.0] {
            for stroke in [1.0, 3.5, 8.0] {
                let tip = Point::new(length, 0.0);
                let [tail, neck, head, end, bottom_head, bottom_neck, bottom_tail] =
                    tapered_arrow_polygon(start, tip, stroke).unwrap();
                assert_eq!(end, tip);
                assert_eq!(tail.x, start.x);
                assert!(start.x < neck.x && neck.x == head.x && head.x < tip.x);
                assert!(0.0 < tail.y && tail.y < neck.y && neck.y < head.y);
                assert_eq!(bottom_tail, Point::new(tail.x, -tail.y));
                assert_eq!(bottom_neck, Point::new(neck.x, -neck.y));
                assert_eq!(bottom_head, Point::new(head.x, -head.y));
            }
        }
    }

    #[test]
    fn step_counter_increments_and_arrow_polygon_is_valid() {
        let mut doc = AnnotationDocument::new();
        assert_eq!(doc.next_step_number(), 1);
        doc.push(AnnotationItem {
            id: 0,
            color: RgbaColor::RED,
            stroke_width: 2.0,
            kind: AnnotationKind::StepCounter {
                center: Point::new(50.0, 50.0),
                number: 1,
                radius: 13.0,
            },
        });
        assert_eq!(doc.next_step_number(), 2);

        let poly =
            tapered_arrow_polygon(Point::new(0.0, 0.0), Point::new(100.0, 0.0), 3.0).unwrap();
        assert_eq!(poly[3], Point::new(100.0, 0.0));
        assert!(poly[2].y > poly[1].y);
    }
}
