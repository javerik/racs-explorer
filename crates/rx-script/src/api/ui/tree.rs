//! The widget tree scripts describe and the GUI draws, and the patches between two versions of it.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::value::HostValue;

/// Limits that keep a window cheap enough to draw every frame.
const MAX_NODES: usize = 2000;
const MAX_TEXT: usize = 256 << 10;
const MAX_POINTS: usize = 100_000;

pub type Props = BTreeMap<String, HostValue>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Window,
    Panel,
    Vertical,
    Horizontal,
    Grid,
    Group,
    Collapsing,
    Scroll,
    Tabs,
    Label,
    Button,
    Checkbox,
    Slider,
    DragValue,
    TextEdit,
    Combo,
    Radio,
    Progress,
    Separator,
    Image,
    Plot,
    Table,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Ty {
    Bool,
    Number,
    Text,
    Texts,
    Bytes,
    /// `left`, `right`, `bottom` or `float`
    Side,
    /// Lists of cells
    Rows,
    /// `{name=, x={…}, y={…}}`; `x` is optional
    Series,
}

/// What a widget kind accepts.
pub struct Spec {
    pub kind: Kind,
    pub name: &'static str,
    pub doc: &'static str,
    pub container: bool,
    /// Handlers are called `on_<event>`.
    pub events: &'static [&'static str],
    props: &'static [(&'static str, Ty)],
}

const COMMON: &[(&str, Ty)] = &[
    ("enabled", Ty::Bool),
    ("visible", Ty::Bool),
    ("tooltip", Ty::Text),
];

const fn container(
    kind: Kind,
    name: &'static str,
    props: &'static [(&'static str, Ty)],
    events: &'static [&'static str],
    doc: &'static str,
) -> Spec {
    Spec {
        kind,
        name,
        doc,
        container: true,
        events,
        props,
    }
}

const fn widget(
    kind: Kind,
    name: &'static str,
    props: &'static [(&'static str, Ty)],
    events: &'static [&'static str],
    doc: &'static str,
) -> Spec {
    Spec {
        container: false,
        ..container(kind, name, props, events, doc)
    }
}

const NUMBER: &[(&str, Ty)] = &[
    ("text", Ty::Text),
    ("value", Ty::Number),
    ("min", Ty::Number),
    ("max", Ty::Number),
    ("step", Ty::Number),
    ("integer", Ty::Bool),
];
const CHOICE: &[(&str, Ty)] = &[
    ("text", Ty::Text),
    ("value", Ty::Text),
    ("options", Ty::Texts),
];

pub const SPECS: &[Spec] = &[
    container(
        Kind::Window,
        "window",
        &[
            ("title", Ty::Text),
            ("width", Ty::Number),
            ("height", Ty::Number),
        ],
        &["close"],
        "Opens a floating window. `width` and `height` are its first size.",
    ),
    container(
        Kind::Panel,
        "panel",
        &[
            ("title", Ty::Text),
            ("side", Ty::Side),
            ("width", Ty::Number),
            ("height", Ty::Number),
        ],
        &["close"],
        "Opens a panel at `side` `left`, `right` (default) or `bottom` of the main window, or `float`.",
    ),
    container(Kind::Vertical, "vertical", &[], &[], "Children below each other."),
    container(Kind::Horizontal, "horizontal", &[], &[], "Children next to each other."),
    container(
        Kind::Grid,
        "grid",
        &[("columns", Ty::Number)],
        &[],
        "Children in rows of `columns` (default 2).",
    ),
    container(Kind::Group, "group", &[("title", Ty::Text)], &[], "Children in a frame."),
    container(
        Kind::Collapsing,
        "collapsing",
        &[("title", Ty::Text), ("open", Ty::Bool)],
        &[],
        "Children below a header that folds them. `open` is the first state.",
    ),
    container(
        Kind::Scroll,
        "scroll",
        &[("height", Ty::Number)],
        &[],
        "Scrolls its children if they are higher than `height` (default 200).",
    ),
    container(
        Kind::Tabs,
        "tabs",
        &[("options", Ty::Texts), ("value", Ty::Text)],
        &["change"],
        "One child per tab; `options` are the tab titles, `value` is the selected one.",
    ),
    widget(Kind::Label, "label", &[("text", Ty::Text)], &[], "Text."),
    widget(Kind::Button, "button", &[("text", Ty::Text)], &["click"], "Button."),
    widget(
        Kind::Checkbox,
        "checkbox",
        &[("text", Ty::Text), ("value", Ty::Bool)],
        &["change"],
        "Check box.",
    ),
    widget(
        Kind::Slider,
        "slider",
        NUMBER,
        &["change"],
        "Slider from `min` (default 0) to `max` (default 1; 100 with `integer`).",
    ),
    widget(
        Kind::DragValue,
        "drag_value",
        NUMBER,
        &["change"],
        "Number to drag or type.",
    ),
    widget(
        Kind::TextEdit,
        "text_edit",
        &[
            ("value", Ty::Text),
            ("hint", Ty::Text),
            ("multiline", Ty::Bool),
        ],
        &["change", "submit"],
        "Text input. Enter submits a single-line one.",
    ),
    widget(Kind::Combo, "combo", CHOICE, &["change"], "Drop-down list of `options`."),
    widget(Kind::Radio, "radio", CHOICE, &["change"], "One radio button per option."),
    widget(
        Kind::Progress,
        "progress",
        &[("value", Ty::Number), ("text", Ty::Text)],
        &[],
        "Progress bar; `value` from 0 to 1.",
    ),
    widget(Kind::Separator, "separator", &[], &[], "Line."),
    widget(
        Kind::Image,
        "image",
        &[
            ("png", Ty::Bytes),
            ("width", Ty::Number),
            ("height", Ty::Number),
        ],
        &[],
        "Image from the bytes of a PNG file.",
    ),
    widget(
        Kind::Plot,
        "plot",
        &[("series", Ty::Series), ("height", Ty::Number)],
        &[],
        "Line plot of `series = {{name=, x={…}, y={…}}, …}`; without `x` the points are numbered.",
    ),
    widget(
        Kind::Table,
        "table",
        &[
            ("columns", Ty::Texts),
            ("rows", Ty::Rows),
            ("height", Ty::Number),
        ],
        &[],
        "Table with the titles `columns` and `rows = {{cell, …}, …}`.",
    ),
];

impl Kind {
    pub fn spec(self) -> &'static Spec {
        let spec = SPECS.iter().find(|spec| spec.kind == self);
        spec.expect("every kind has a spec")
    }

    pub fn from_name(name: &str) -> Option<Self> {
        SPECS.iter().find(|s| s.name == name).map(|s| s.kind)
    }

    /// Windows and panels: the roots of trees.
    pub fn is_root(self) -> bool {
        matches!(self, Self::Window | Self::Panel)
    }

    /// Checks a property and brings it into the form the GUI expects.
    pub fn check(self, name: &str, value: HostValue) -> Result<HostValue, String> {
        let spec = self.spec();
        let ty = spec.props.iter().chain(COMMON).find(|(n, _)| *n == name);
        let Some((_, ty)) = ty else {
            return Err(format!("{} has no property '{name}'", spec.name));
        };
        convert(*ty, value).map_err(|expected| format!("{}.{name} must be {expected}", spec.name))
    }
}

fn convert(ty: Ty, value: HostValue) -> Result<HostValue, &'static str> {
    Ok(match (ty, value) {
        (Ty::Bool, v @ HostValue::Bool(_)) => v,
        (Ty::Number, v) if number(&v).is_some() => v,
        (Ty::Number, _) => return Err("a finite number"),
        (Ty::Text, HostValue::Str(text)) if text.len() > MAX_TEXT => {
            return Err("at most 256 KiB of text")
        }
        (Ty::Text, v @ HostValue::Str(_)) => v,
        (Ty::Text, HostValue::Int(v)) => v.to_string().into(),
        (Ty::Text, HostValue::Float(v)) => v.to_string().into(),
        (Ty::Texts, HostValue::List(items)) => {
            let items = items.into_iter().map(|item| convert(Ty::Text, item));
            let items: Result<Vec<_>, _> = items.collect();
            items.map_err(|_| "a list of texts")?.into()
        }
        (Ty::Bytes, v @ HostValue::Bytes(_)) => v,
        (Ty::Side, HostValue::Str(side))
            if ["left", "right", "bottom", "float"].contains(&side.as_str()) =>
        {
            side.into()
        }
        (Ty::Rows, HostValue::List(rows)) => {
            let mut out = Vec::with_capacity(rows.len());
            for row in rows {
                let HostValue::List(cells) = row else {
                    return Err("a list of lists");
                };
                let cells = cells.into_iter().map(|cell| match cell {
                    HostValue::Bool(v) => Ok(v.to_string().into()),
                    cell => convert(Ty::Text, cell),
                });
                let cells: Result<Vec<_>, _> = cells.collect();
                out.push(cells.map_err(|_| "a list of lists of texts")?.into());
            }
            HostValue::List(out)
        }
        (Ty::Series, HostValue::List(series)) => {
            let mut points = 0;
            for one in &series {
                let HostValue::Map(one) = one else {
                    return Err("a list of {name=, x=, y=}");
                };
                let Some(HostValue::List(y)) = one.get("y") else {
                    return Err("a list of series with the numbers y = {…}");
                };
                match one.get("x") {
                    None => {}
                    Some(HostValue::List(x)) if x.len() == y.len() => {}
                    _ => return Err("a list of series with as many x as y values"),
                }
                points += y.len();
            }
            if points > MAX_POINTS {
                return Err("at most 100000 points");
            }
            HostValue::List(series)
        }
        (Ty::Bool, _) => return Err("a boolean"),
        (Ty::Text, _) => return Err("text"),
        (Ty::Texts, _) => return Err("a list of texts"),
        (Ty::Bytes, _) => return Err("the bytes of a PNG file"),
        (Ty::Side, _) => return Err("left, right, bottom or float"),
        (Ty::Rows, _) => return Err("a list of lists"),
        (Ty::Series, _) => return Err("a list of {name=, x=, y=}"),
    })
}

fn number(value: &HostValue) -> Option<f64> {
    match value {
        HostValue::Int(v) => Some(*v as f64),
        HostValue::Float(v) => v.is_finite().then_some(*v),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiNode {
    /// Unique within the tree.
    pub id: String,
    pub kind: Kind,
    #[serde(default)]
    pub props: Props,
    #[serde(default)]
    pub children: Vec<UiNode>,
}

impl UiNode {
    pub fn flag(&self, name: &str, default: bool) -> bool {
        match self.props.get(name) {
            Some(HostValue::Bool(v)) => *v,
            _ => default,
        }
    }

    pub fn number(&self, name: &str) -> Option<f64> {
        self.props.get(name).and_then(number)
    }

    pub fn text(&self, name: &str) -> &str {
        match self.props.get(name) {
            Some(HostValue::Str(v)) => v,
            _ => "",
        }
    }

    pub fn list(&self, name: &str) -> &[HostValue] {
        match self.props.get(name) {
            Some(HostValue::List(v)) => v,
            _ => &[],
        }
    }

    /// The lines of a `plot`: name and points.
    pub fn series(&self) -> impl Iterator<Item = (&str, Vec<[f64; 2]>)> {
        self.list("series").iter().filter_map(|series| {
            let HostValue::Map(series) = series else {
                return None;
            };
            let name = match series.get("name") {
                Some(HostValue::Str(name)) => name,
                _ => "",
            };
            let Some(HostValue::List(y)) = series.get("y") else {
                return None;
            };
            let x = match series.get("x") {
                Some(HostValue::List(x)) => Some(x),
                _ => None,
            };
            let point = |(i, y): (usize, &HostValue)| {
                let x = match x {
                    Some(x) => number(x.get(i)?)?,
                    None => (i + 1) as f64,
                };
                Some([x, number(y)?])
            };
            Some((name, y.iter().enumerate().filter_map(point).collect()))
        })
    }

    pub fn find(&self, id: &str) -> Option<&UiNode> {
        if self.id == id {
            return Some(self);
        }
        self.children.iter().find_map(|child| child.find(id))
    }

    pub fn find_mut(&mut self, id: &str) -> Option<&mut UiNode> {
        if self.id == id {
            return Some(self);
        }
        self.children.iter_mut().find_map(|c| c.find_mut(id))
    }

    /// Calls `f` for this node and everything below it.
    pub fn walk<'a>(&'a self, f: &mut impl FnMut(&'a UiNode)) {
        f(self);
        self.children.iter().for_each(|child| child.walk(f));
    }

    /// Ids must be unique and the tree small enough to draw.
    pub fn validate(&self) -> Result<(), String> {
        let (mut ids, mut twice, mut count) = (HashSet::new(), None, 0);
        self.walk(&mut |node| {
            count += 1;
            if !ids.insert(node.id.as_str()) {
                twice = Some(&node.id);
            }
        });
        match twice {
            Some(id) => Err(format!("the id '{id}' is used twice")),
            None if count > MAX_NODES => Err(format!("more than {MAX_NODES} widgets")),
            None => Ok(()),
        }
    }
}

/// One change of a tree.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiPatch {
    /// Sets properties; `Nil` removes one.
    Props { id: String, props: Props },
    /// The new list of children of a node.
    Children { id: String, children: Vec<UiChild> },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiChild {
    /// A child the node has already.
    Keep(String),
    New(UiNode),
}

/// The patches that turn `old` into `new`, which has the same id and kind. Nodes are the same if id,
/// kind and parent are. An input that `new` gives no `value` keeps the one it has.
pub fn diff(old: &UiNode, new: &UiNode) -> Vec<UiPatch> {
    let mut patches = Vec::new();
    diff_node(old, new, &mut patches);
    patches
}

fn diff_node(old: &UiNode, new: &UiNode, out: &mut Vec<UiPatch>) {
    let changed = |(name, value): &(&String, &HostValue)| old.props.get(*name) != Some(*value);
    let set = new.props.iter().filter(changed);
    let mut props: Props = set.map(|(k, v)| (k.clone(), v.clone())).collect();
    for name in old.props.keys() {
        if name != "value" && !new.props.contains_key(name) {
            props.insert(name.clone(), HostValue::Nil);
        }
    }
    if !props.is_empty() {
        let id = new.id.clone();
        out.push(UiPatch::Props { id, props });
    }

    let known: HashMap<_, _> = old.children.iter().map(|c| ((&c.id, c.kind), c)).collect();
    let key = |c: &UiNode| (c.id.clone(), c.kind);
    if !old
        .children
        .iter()
        .map(key)
        .eq(new.children.iter().map(key))
    {
        let child = |c: &UiNode| match known.contains_key(&(&c.id, c.kind)) {
            true => UiChild::Keep(c.id.clone()),
            false => UiChild::New(c.clone()),
        };
        out.push(UiPatch::Children {
            id: new.id.clone(),
            children: new.children.iter().map(child).collect(),
        });
    }
    for child in &new.children {
        if let Some(old) = known.get(&(&child.id, child.kind)) {
            diff_node(old, child, out);
        }
    }
}

/// Applies a patch; one for a node that does not exist has no effect.
pub fn apply(root: &mut UiNode, patch: UiPatch) {
    match patch {
        UiPatch::Props { id, props } => {
            let Some(node) = root.find_mut(&id) else {
                return;
            };
            for (name, value) in props {
                match value {
                    HostValue::Nil => node.props.remove(&name),
                    value => node.props.insert(name, value),
                };
            }
        }
        UiPatch::Children { id, children } => {
            let Some(node) = root.find_mut(&id) else {
                return;
            };
            let old = std::mem::take(&mut node.children);
            let mut old: HashMap<_, _> = old.into_iter().map(|c| (c.id.clone(), c)).collect();
            let children = children.into_iter().filter_map(|child| match child {
                UiChild::Keep(id) => old.remove(&id),
                UiChild::New(node) => Some(node),
            });
            node.children = children.collect();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(kind: Kind, id: &str, props: &[(&str, HostValue)], children: Vec<UiNode>) -> UiNode {
        UiNode {
            id: id.into(),
            kind,
            props: props
                .iter()
                .map(|(k, v)| (k.to_string(), v.clone()))
                .collect(),
            children,
        }
    }

    fn label(id: &str, text: &str) -> UiNode {
        node(Kind::Label, id, &[("text", text.into())], vec![])
    }

    fn window(children: Vec<UiNode>) -> UiNode {
        node(Kind::Window, "w", &[], children)
    }

    /// Diffs, applies, compares; returns the patches.
    fn round_trip(old: &UiNode, new: &UiNode) -> Vec<UiPatch> {
        let patches = diff(old, new);
        let mut tree = old.clone();
        patches.iter().for_each(|p| apply(&mut tree, p.clone()));
        assert_eq!(&tree, new);
        patches
    }

    #[test]
    fn equal_trees_have_no_patches() {
        let tree = window(vec![label("a", "1")]);
        assert_eq!(round_trip(&tree, &tree), []);
    }

    #[test]
    fn only_changed_properties_are_sent() {
        let mut old = label("a", "1");
        old.props.insert("tooltip".into(), "tip".into());
        old.props.insert("enabled".into(), true.into());
        let mut new = label("a", "2");
        new.props.insert("enabled".into(), true.into());
        let patches = round_trip(&window(vec![old]), &window(vec![new]));
        let props = Props::from([
            ("text".into(), "2".into()),
            ("tooltip".into(), HostValue::Nil),
        ]);
        let id = "a".into();
        assert_eq!(patches, [UiPatch::Props { id, props }]);
    }

    #[test]
    fn children_are_inserted_removed_and_reordered() {
        let old = window(vec![label("a", "1"), label("b", "2"), label("c", "3")]);
        let new = window(vec![label("c", "3"), label("d", "4"), label("a", "x")]);
        let patches = round_trip(&old, &new);
        let children = vec![
            UiChild::Keep("c".into()),
            UiChild::New(label("d", "4")),
            UiChild::Keep("a".into()),
        ];
        let id = "w".into();
        assert_eq!(patches[0], UiPatch::Children { id, children });
        assert_eq!(patches.len(), 2, "{patches:?}");
    }

    #[test]
    fn another_kind_or_parent_is_a_new_node() {
        let old = window(vec![label("a", "1"), node(Kind::Group, "g", &[], vec![])]);
        let button = node(Kind::Button, "a", &[], vec![]);
        round_trip(&old, &window(vec![button]));
        let moved = node(Kind::Group, "g", &[], vec![label("a", "1")]);
        round_trip(&old, &window(vec![moved.clone()]));
        round_trip(&window(vec![moved]), &old);
    }

    #[test]
    fn inputs_keep_a_value_that_is_not_given() {
        let slider = |value: Option<f64>| {
            let mut slider = node(Kind::Slider, "s", &[], vec![]);
            let value = value.map(|v| ("value".to_string(), v.into()));
            slider.props.extend(value);
            window(vec![slider])
        };
        let old = slider(Some(7.0));
        assert_eq!(diff(&old, &slider(None)), []);
        assert_eq!(round_trip(&old, &slider(Some(5.0))).len(), 1);
    }

    #[test]
    fn properties_are_checked() {
        assert_eq!(Kind::Label.check("text", 5.into()), Ok("5".into()));
        for (kind, name, value, message) in [
            (Kind::Label, "txt", "".into(), "label has no property 'txt'"),
            (Kind::Slider, "min", f64::NAN.into(), "a finite number"),
            (Kind::Panel, "side", "top".into(), "left, right"),
            (Kind::Combo, "options", "a".into(), "a list of texts"),
            (Kind::Image, "png", "a".into(), "PNG"),
        ] {
            let error = kind.check(name, value).unwrap_err();
            assert!(error.contains(message), "{error}");
        }
    }

    #[test]
    fn ids_must_be_unique() {
        let error = window(vec![label("a", ""), label("a", "")]).validate();
        assert!(error.unwrap_err().contains("'a' is used twice"));
    }

    #[test]
    fn trees_and_patches_serialize() {
        let old = window(vec![label("a", "1")]);
        let json = serde_json::to_string(&old).unwrap();
        assert_eq!(serde_json::from_str::<UiNode>(&json).unwrap(), old);
        let patches = diff(&old, &window(vec![label("b", "1")]));
        let json = serde_json::to_string(&patches).unwrap();
        assert_eq!(
            serde_json::from_str::<Vec<UiPatch>>(&json).unwrap(),
            patches
        );
    }

    #[test]
    fn every_kind_has_a_spec() {
        for spec in SPECS {
            assert_eq!(Kind::from_name(spec.name), Some(spec.kind));
            assert_eq!(serde_json::to_value(spec.kind).unwrap(), spec.name);
        }
        assert_eq!(SPECS.len(), Kind::Table as usize + 1);
    }
}
