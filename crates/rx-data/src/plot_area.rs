//! Window layout around the image (ADR 0005): the image has its own fixed place, all analysis
//! views share one area below or beside it. The area is a row of slots, each holding one or more
//! views as tabs; a view can also sit in its own window. Pure geometry, no GUI types.

use serde::{Deserialize, Serialize};

/// Space between the image, the splitter and the slots.
pub const GAP: f32 = 8.0;
/// A new view gets its own slot only while every slot keeps this size (along the row).
const MIN_WIDTH: f32 = 340.0;
const MIN_HEIGHT: f32 = 230.0;
/// The image keeps this much (or 60 % of a small window), so its toolbar stays usable.
const MIN_IMAGE_WIDTH: f32 = 400.0;
const MIN_IMAGE_HEIGHT: f32 = 240.0;
/// Smallest slot a user can drag.
const MIN_DRAG: f32 = 120.0;
const SHARE: std::ops::RangeInclusive<f32> = 0.15..=0.8;

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(&self, (x, y): (f32, f32)) -> bool {
        x >= self.x && x <= self.x + self.w && y >= self.y && y <= self.y + self.h
    }

    /// Part `from..to` (0–1) along the row direction.
    fn part(&self, side: Side, from: f32, to: f32) -> Self {
        match side {
            Side::Below => Self::new(self.x + self.w * from, self.y, self.w * (to - from), self.h),
            Side::Beside => Self::new(self.x, self.y + self.h * from, self.w, self.h * (to - from)),
        }
    }
}

/// Where the views are, seen from the image.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Side {
    /// Below the image, slots side by side.
    #[default]
    #[serde(alias = "below", alias = "bottom")]
    Below,
    /// Right of the image, slots on top of each other.
    #[serde(alias = "beside", alias = "right")]
    Beside,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Slot {
    pub tabs: Vec<u32>,
    pub active: u32,
    weight: f32,
}

impl Slot {
    fn new(id: u32, weight: f32) -> Self {
        Self {
            tabs: vec![id],
            active: id,
            weight,
        }
    }
}

/// A view in its own window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Window {
    pub id: u32,
    pub rect: Rect,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlotArea {
    pub slots: Vec<Slot>,
    pub windows: Vec<Window>,
    side: Side,
    /// Part of the space the views take.
    share: f32,
}

impl Default for PlotArea {
    fn default() -> Self {
        Self {
            slots: Vec::new(),
            windows: Vec::new(),
            side: Side::Below,
            share: 0.4,
        }
    }
}

/// Screen rectangles of one frame.
#[derive(Debug, Clone, PartialEq)]
pub struct Geometry {
    pub image: Rect,
    /// Handle between the image and the views.
    pub splitter: Option<Rect>,
    pub views: Rect,
    pub slots: Vec<Rect>,
    /// Handles between neighbouring slots.
    pub gaps: Vec<Rect>,
}

/// What happens when a dragged view is released.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Target {
    /// Becomes a tab of this slot.
    Tab(usize),
    /// Gets its own slot at this index.
    Slot(usize),
    /// Gets its own window.
    Window,
    /// Already there.
    Stay,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Drop {
    pub target: Target,
    /// Place the view would take (`None` for a window).
    pub preview: Option<Rect>,
    /// View the target is described with ("next to …") and whether the drop comes after it.
    pub near: Option<(u32, bool)>,
}

impl PlotArea {
    pub fn side(&self) -> Side {
        self.side
    }

    /// Every view, docked ones first.
    pub fn ids(&self) -> impl Iterator<Item = u32> + '_ {
        let docked = self.slots.iter().flat_map(|s| s.tabs.iter().copied());
        docked.chain(self.windows.iter().map(|w| w.id))
    }

    pub fn contains(&self, id: u32) -> bool {
        self.ids().any(|i| i == id)
    }

    pub fn geometry(&self, area: Rect) -> Geometry {
        if self.slots.is_empty() {
            return Geometry {
                image: area,
                splitter: None,
                views: Rect::default(),
                slots: Vec::new(),
                gaps: Vec::new(),
            };
        }
        let (len, min) = match self.side {
            Side::Below => (area.h, MIN_IMAGE_HEIGHT),
            Side::Beside => (area.w, MIN_IMAGE_WIDTH),
        };
        let len = len.max(1.0);
        // The image and the views are separated along the other axis than the slots.
        let cut = |from: f32, to: f32| {
            let across = match self.side {
                Side::Below => Side::Beside,
                Side::Beside => Side::Below,
            };
            area.part(across, from / len, to / len)
        };
        let usable = (len - GAP).max(0.0);
        let img = (usable * (1.0 - self.share)).max(min.min(usable * 0.6));
        let views = cut(img + GAP, len.max(img + GAP));

        let row = match self.side {
            Side::Below => views.w,
            Side::Beside => views.h,
        }
        .max(1.0);
        let free = (row - GAP * (self.slots.len() - 1) as f32).max(0.0);
        let total: f32 = self.slots.iter().map(|s| s.weight).sum();
        let (mut slots, mut gaps, mut at) = (Vec::new(), Vec::new(), 0.0);
        for (i, s) in self.slots.iter().enumerate() {
            if i > 0 {
                gaps.push(views.part(self.side, at / row, (at + GAP) / row));
                at += GAP;
            }
            let l = free * s.weight / total;
            slots.push(views.part(self.side, at / row, (at + l) / row));
            at += l;
        }
        Geometry {
            image: cut(0.0, img),
            splitter: Some(cut(img, img + GAP)),
            views,
            slots,
            gaps,
        }
    }

    /// Slots that fit into `area` at a readable size.
    fn room(&self, area: Rect) -> usize {
        let (len, min) = match self.side {
            Side::Below => (area.w, MIN_WIDTH),
            Side::Beside => (area.h, MIN_HEIGHT),
        };
        (((len + GAP) / (min + GAP)) as usize).max(1)
    }

    fn mean_weight(&self) -> f32 {
        if self.slots.is_empty() {
            1.0
        } else {
            self.slots.iter().map(|s| s.weight).sum::<f32>() / self.slots.len() as f32
        }
    }

    /// Docks `id`: beside the other views while there is room, else as a tab on the last one.
    pub fn add(&mut self, id: u32, area: Rect) {
        self.remove(id);
        let room = self.room(area);
        let w = self.mean_weight();
        let full = self.slots.len() >= room;
        match self.slots.last_mut() {
            Some(last) if full => {
                last.tabs.push(id);
                last.active = id;
            }
            _ => self.slots.push(Slot::new(id, w)),
        }
    }

    /// Docks `id` in a slot of its own, whatever the size.
    pub fn add_slot(&mut self, id: u32) {
        self.remove(id);
        let w = self.mean_weight();
        self.slots.push(Slot::new(id, w));
    }

    pub fn remove(&mut self, id: u32) {
        self.take(id);
        self.slots.retain(|s| !s.tabs.is_empty());
    }

    /// Removes `id` but keeps its slot, so slot indices stay valid.
    fn take(&mut self, id: u32) {
        for s in &mut self.slots {
            if let Some(i) = s.tabs.iter().position(|t| *t == id) {
                s.tabs.remove(i);
                if s.active == id {
                    // The right neighbour moves up, like closing a browser tab.
                    s.active = s.tabs.get(i).or(s.tabs.last()).copied().unwrap_or(0);
                }
            }
        }
        self.windows.retain(|w| w.id != id);
    }

    /// Drops views that no longer exist.
    pub fn retain(&mut self, keep: impl Fn(u32) -> bool) {
        for id in self.ids().collect::<Vec<_>>() {
            if !keep(id) {
                self.remove(id);
            }
        }
    }

    pub fn activate(&mut self, id: u32) {
        if let Some(s) = self.slots.iter_mut().find(|s| s.tabs.contains(&id)) {
            s.active = id;
        }
    }

    /// Moves `id` into its own window.
    pub fn float(&mut self, id: u32, rect: Rect) {
        self.remove(id);
        self.windows.push(Window { id, rect });
    }

    /// Changes the side; slots that no longer fit become tabs of the last one that does.
    pub fn set_side(&mut self, side: Side, area: Rect) {
        self.side = side;
        let room = self.room(area);
        if self.slots.len() > room {
            let rest = self.slots.split_off(room);
            if let Some(last) = self.slots.last_mut() {
                last.tabs.extend(rest.into_iter().flat_map(|s| s.tabs));
            }
        }
    }

    /// Splitter dragged to `pos`.
    pub fn resize(&mut self, pos: (f32, f32), area: Rect) {
        let t = match self.side {
            Side::Below => (area.y + area.h - pos.1) / area.h.max(1.0),
            Side::Beside => (area.x + area.w - pos.0) / area.w.max(1.0),
        };
        self.share = t.clamp(*SHARE.start(), *SHARE.end());
    }

    /// Handle between slot `i` and `i + 1` dragged to `pos`.
    pub fn resize_slots(&mut self, i: usize, pos: (f32, f32), g: &Geometry) {
        let (Some(a), Some(b)) = (g.slots.get(i), g.slots.get(i + 1)) else {
            return;
        };
        let (start, len, p) = match self.side {
            Side::Below => (a.x, a.w + b.w, pos.0),
            Side::Beside => (a.y, a.h + b.h, pos.1),
        };
        if len < 2.0 * MIN_DRAG || i + 1 >= self.slots.len() {
            return;
        }
        let t = (p - GAP / 2.0 - start).clamp(MIN_DRAG, len - MIN_DRAG) / len;
        let sum = self.slots[i].weight + self.slots[i + 1].weight;
        self.slots[i].weight = sum * t;
        self.slots[i + 1].weight = sum * (1.0 - t);
    }

    /// Where `id` goes when released at `pos`: over the views it docks, anywhere else it gets its
    /// own window. Without docked views the strip they would take counts as their place.
    pub fn hit(&self, id: u32, pos: (f32, f32), area: Rect) -> Drop {
        let window = Drop {
            target: Target::Window,
            preview: None,
            near: None,
        };
        let g = self.geometry(area);
        if self.slots.is_empty() {
            let strip = match self.side {
                Side::Below => area.part(Side::Beside, 0.75, 1.0),
                Side::Beside => area.part(Side::Below, 0.75, 1.0),
            };
            return if strip.contains(pos) {
                Drop {
                    target: Target::Slot(0),
                    preview: Some(strip),
                    near: None,
                }
            } else {
                window
            };
        }
        if !g.views.contains(pos) {
            return window;
        }
        let along = |r: &Rect| match self.side {
            Side::Below => (pos.0 - r.x) / r.w.max(1.0),
            Side::Beside => (pos.1 - r.y) / r.h.max(1.0),
        };
        // The first slot that does not end before the pointer (gaps belong to the next slot).
        let i = g
            .slots
            .iter()
            .position(|r| along(r) <= 1.0)
            .unwrap_or(g.slots.len() - 1);
        let (slot, rect) = (&self.slots[i], g.slots[i]);
        let own = slot.tabs.contains(&id);
        let stay = Drop {
            target: Target::Stay,
            preview: Some(rect),
            near: None,
        };
        let neighbour = if slot.active != id {
            Some(slot.active)
        } else {
            slot.tabs.iter().copied().find(|t| *t != id)
        };
        let Some(near) = neighbour else {
            return stay;
        };
        let t = along(&rect);
        if !(0.28..=0.72).contains(&t) {
            let after = t > 0.5;
            let half = if after { (0.5, 1.0) } else { (0.0, 0.5) };
            Drop {
                target: Target::Slot(i + usize::from(after)),
                preview: Some(rect.part(self.side, half.0, half.1)),
                near: Some((near, after)),
            }
        } else if own {
            stay
        } else {
            Drop {
                target: Target::Tab(i),
                preview: Some(rect),
                near: Some((near, false)),
            }
        }
    }

    /// Carries out a [`PlotArea::hit`] result; `window` is used for [`Target::Window`].
    pub fn apply(&mut self, id: u32, target: Target, window: Rect) {
        match target {
            Target::Stay => {}
            Target::Window => self.float(id, window),
            Target::Slot(i) => {
                let w = self.mean_weight();
                self.take(id);
                self.slots.insert(i.min(self.slots.len()), Slot::new(id, w));
                self.slots.retain(|s| !s.tabs.is_empty());
            }
            Target::Tab(i) => {
                self.take(id);
                if let Some(s) = self.slots.get_mut(i) {
                    s.tabs.push(id);
                    s.active = id;
                }
                self.slots.retain(|s| !s.tabs.is_empty());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect {
        x: 100.0,
        y: 50.0,
        w: 1000.0,
        h: 800.0,
    };

    fn tabs(p: &PlotArea) -> Vec<Vec<u32>> {
        p.slots.iter().map(|s| s.tabs.clone()).collect()
    }

    fn center(r: Rect) -> (f32, f32) {
        (r.x + r.w / 2.0, r.y + r.h / 2.0)
    }

    fn with(n: u32) -> PlotArea {
        let mut p = PlotArea::default();
        (1..=n).for_each(|i| p.add(i, AREA));
        p
    }

    #[test]
    fn views_never_take_the_image() {
        assert_eq!(PlotArea::default().geometry(AREA).image, AREA);
        for side in [Side::Below, Side::Beside] {
            let mut p = with(6);
            p.set_side(side, AREA);
            let g = p.geometry(AREA);
            let first = g.slots[0];
            match side {
                Side::Below => assert!(g.image.y + g.image.h + GAP <= first.y + 0.1),
                Side::Beside => assert!(g.image.x + g.image.w + GAP <= first.x + 0.1),
            }
            assert!(g.image.w > 300.0 && g.image.h > 300.0);
            let last = g.slots.last().unwrap();
            assert!((last.x + last.w - (AREA.x + AREA.w)).abs() < 0.1);
            assert!((last.y + last.h - (AREA.y + AREA.h)).abs() < 0.1);
        }
    }

    #[test]
    fn new_views_sit_beside_the_others_then_become_tabs() {
        // 1000 px hold two slots of at least 340 px.
        let p = with(4);
        assert_eq!(tabs(&p), [vec![1], vec![2, 3, 4]]);
        assert_eq!(p.slots[1].active, 4);
    }

    #[test]
    fn closing_frees_the_space() {
        let mut p = with(3);
        p.activate(2);
        p.remove(2);
        assert_eq!(p.slots[1].active, 3);
        p.remove(1);
        assert_eq!(tabs(&p), [vec![3]]);
        p.remove(3);
        assert_eq!(p.geometry(AREA).image, AREA);
    }

    #[test]
    fn drop_places() {
        let mut p = with(3); // [1] [2, 3]
        let g = p.geometry(AREA);
        let at = |r: Rect, t: f32| (r.x + r.w * t, r.y + r.h / 2.0);

        assert_eq!(p.hit(3, center(g.image), AREA).target, Target::Window);
        assert_eq!(p.hit(1, center(g.slots[0]), AREA).target, Target::Stay);
        assert_eq!(p.hit(1, at(g.slots[0], 0.9), AREA).target, Target::Stay);
        assert_eq!(p.hit(3, center(g.slots[1]), AREA).target, Target::Stay);
        let d = p.hit(3, center(g.slots[0]), AREA);
        assert_eq!((d.target, d.near), (Target::Tab(0), Some((1, false))));
        let d = p.hit(3, at(g.slots[1], 0.9), AREA);
        assert_eq!((d.target, d.near), (Target::Slot(2), Some((2, true))));

        p.apply(3, d.target, AREA);
        assert_eq!(tabs(&p), [vec![1], vec![2], vec![3]]);
        // Indices refer to the layout before the view was taken out.
        p.apply(1, Target::Slot(3), AREA);
        assert_eq!(tabs(&p), [vec![2], vec![3], vec![1]]);
        p.apply(2, Target::Tab(1), AREA);
        assert_eq!(tabs(&p), [vec![3, 2], vec![1]]);
    }

    #[test]
    fn windows_dock_again() {
        let mut p = with(1);
        p.apply(1, Target::Window, Rect::new(0.0, 0.0, 400.0, 300.0));
        assert!(p.slots.is_empty() && p.contains(1));
        assert_eq!(p.hit(1, (600.0, 200.0), AREA).target, Target::Window);
        let d = p.hit(1, (600.0, 840.0), AREA);
        assert_eq!(d.target, Target::Slot(0));
        p.apply(1, d.target, AREA);
        assert!(p.windows.is_empty());
        assert_eq!(tabs(&p), [vec![1]]);
    }

    #[test]
    fn changing_side_keeps_every_view() {
        let mut p = with(0);
        (1..=5).for_each(|i| p.add_slot(i));
        p.set_side(Side::Beside, AREA);
        assert_eq!(tabs(&p), [vec![1], vec![2], vec![3, 4, 5]]);
    }

    #[test]
    fn resizing_follows_the_pointer() {
        let mut p = with(2);
        p.resize((0.0, 450.0), AREA);
        let g = p.geometry(AREA);
        assert!((g.views.y - 450.0).abs() < GAP);
        p.resize_slots(0, (400.0, 0.0), &g);
        let g = p.geometry(AREA);
        assert!((center(g.gaps[0]).0 - 400.0).abs() < 1.0);
        p.resize_slots(0, (0.0, 0.0), &g);
        assert!((p.geometry(AREA).slots[0].w - MIN_DRAG).abs() < 1.0);
    }
}
