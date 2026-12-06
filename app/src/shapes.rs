//! Lines and rectangles drawn in the image view and attached to analysis views.
//!
//! A shape is stored as two directed corner pixels, `start` → `end`, never normalised (the
//! direction is the profile's sample order).

use rx_data::raster::{Line, Point};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ShapeKind {
    // Saved views use the capitalised names.
    #[serde(alias = "line")]
    Line,
    #[serde(alias = "rect")]
    Rect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Shape {
    pub kind: ShapeKind,
    pub start: [i32; 2],
    pub end: [i32; 2],
}

impl Shape {
    pub fn new(kind: ShapeKind, start: [i32; 2], end: [i32; 2]) -> Self {
        Self { kind, start, end }
    }

    /// Whole image as a rectangle.
    pub fn full_rect(w: usize, h: usize) -> Self {
        Self::new(
            ShapeKind::Rect,
            [0, 0],
            [w.max(1) as i32 - 1, h.max(1) as i32 - 1],
        )
    }

    /// Horizontal line through the middle row.
    pub fn middle_line(w: usize, h: usize) -> Self {
        let y = (h / 2) as i32;
        Self::new(ShapeKind::Line, [0, y], [w.max(1) as i32 - 1, y])
    }

    pub fn with_kind(self, kind: ShapeKind) -> Self {
        Self { kind, ..self }
    }

    pub fn line(&self) -> Line {
        Line::new(
            Point::new(self.start[0], self.start[1]),
            Point::new(self.end[0], self.end[1]),
        )
    }

    /// Inclusive pixel bounds `(x0, y0, x1, y1)`.
    pub fn bounds(&self) -> (i32, i32, i32, i32) {
        (
            self.start[0].min(self.end[0]),
            self.start[1].min(self.end[1]),
            self.start[0].max(self.end[0]),
            self.start[1].max(self.end[1]),
        )
    }

    /// `[x, y, w, h]` of the bounds.
    pub fn xywh(&self) -> [i32; 4] {
        let (x0, y0, x1, y1) = self.bounds();
        [x0, y0, x1 - x0 + 1, y1 - y0 + 1]
    }

    /// Moves the shape back inside a `w`×`h` image.
    pub fn fit_to(&self, w: usize, h: usize) -> Self {
        let l = self.line().fit_to_size(w as i32, h as i32);
        Self::new(self.kind, [l.start.x, l.start.y], [l.end.x, l.end.y])
    }

    pub fn translated(&self, dx: i32, dy: i32) -> Self {
        Self::new(
            self.kind,
            [self.start[0] + dx, self.start[1] + dy],
            [self.end[0] + dx, self.end[1] + dy],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_and_size() {
        let s = Shape::new(ShapeKind::Rect, [5, 9], [2, 3]);
        assert_eq!(s.bounds(), (2, 3, 5, 9));
        assert_eq!(s.xywh(), [2, 3, 4, 7]);
        assert_eq!(Shape::full_rect(10, 4).xywh(), [0, 0, 10, 4]);
        assert_eq!(Shape::middle_line(10, 4).line().count(), 10);
    }

    #[test]
    fn fit_keeps_direction() {
        let s = Shape::new(ShapeKind::Line, [12, 1], [8, 1]).fit_to(10, 5);
        assert!(s.start[0] > s.end[0]);
        assert!(s.start[0] <= 9);
    }
}
