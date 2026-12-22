//! Writes what a placeholder inherits into the shape itself, for copies that leave the layout.

use super::Editor;
use super::shapes::FILLS;
use super::words::{BULLETS, PARAGRAPH_ORDER, RUN_CHILDREN};
use crate::slides::deck::{Chain, Placeholder};
use crate::slides::xml::{Element, Node};

/// Settings of which an element has at most one.
const CHOICES: [&[&str]; 13] = [
    &["custGeom", "prstGeom"],
    &FILLS,
    &["prstDash", "custDash"],
    &["round", "bevel", "miter"],
    &["effectLst", "effectDag"],
    &["noAutofit", "normAutofit", "spAutoFit"],
    &["sp3d", "flatTx"],
    &BULLETS,
    &["buClrTx", "buClr"],
    &["buSzTx", "buSzPct", "buSzPts"],
    &["buFontTx", "buFont"],
    &["uLnTx", "uLn"],
    &["uFillTx", "uFill"],
];

/// The order the schema wants for the children of an element.
fn order(name: &str) -> &'static [&'static str] {
    match name {
        "spPr" => &[
            "xfrm",
            "custGeom",
            "prstGeom",
            "noFill",
            "solidFill",
            "gradFill",
            "blipFill",
            "pattFill",
            "grpFill",
            "ln",
            "effectLst",
            "effectDag",
            "scene3d",
            "sp3d",
        ],
        "ln" => &[
            "noFill",
            "solidFill",
            "gradFill",
            "pattFill",
            "prstDash",
            "custDash",
            "round",
            "bevel",
            "miter",
            "headEnd",
            "tailEnd",
        ],
        "bodyPr" => &[
            "prstTxWarp",
            "noAutofit",
            "normAutofit",
            "spAutoFit",
            "scene3d",
            "sp3d",
            "flatTx",
        ],
        "lstStyle" => &[
            "defPPr", "lvl1pPr", "lvl2pPr", "lvl3pPr", "lvl4pPr", "lvl5pPr", "lvl6pPr", "lvl7pPr",
            "lvl8pPr", "lvl9pPr",
        ],
        "defRPr" => &RUN_CHILDREN,
        _ => &PARAGRAPH_ORDER,
    }
}

/// Adds the settings of `parent` that `own` does not have.
fn inherit(own: &mut Element, parent: &Element, adopt: &mut impl FnMut(&mut Element)) {
    for (key, value) in &parent.attrs {
        if !own.attrs.iter().any(|(name, _)| name == key) {
            own.set(key, value.clone());
        }
    }
    for child in parent.elements() {
        let name = child.local();
        if let Some(same) = own.child_mut(name) {
            if matches!(name, "ln" | "defRPr" | "defPPr") || name.starts_with("lvl") {
                inherit(same, child, adopt);
            }
            continue;
        }
        let rivals = CHOICES.iter().find(|c| c.contains(&name));
        let is_set = rivals.is_some_and(|c| own.elements().any(|e| c.contains(&e.local())));
        let order = order(own.local());
        // What the schema puts last are extensions, which belong to their own element.
        let Some(at) = order.iter().position(|n| *n == name).filter(|_| !is_set) else {
            continue;
        };
        let mut child = child.clone();
        adopt(&mut child);
        own.insert_after(&order[..at], child);
    }
}

impl Editor<'_> {
    /// Makes a placeholder an ordinary shape that looks the same.
    pub(super) fn detach(&mut self, chain: &Chain, shape: &mut Element) {
        let Some(placeholder) = Placeholder::of(shape) else {
            return;
        };
        let role = shape
            .elements_mut()
            .find(|e| e.local().starts_with("nv"))
            .and_then(|e| e.child_mut("nvPr"));
        if let Some(role) = role {
            role.remove("ph");
        }
        if !matches!(shape.local(), "sp" | "pic") {
            return;
        }
        let package = &mut self.deck.package;
        // Pictures are named by links of the part they were in.
        let mut adopt = |owner: &str, e: &mut Element| {
            e.walk_mut(&mut |e| {
                for (key, value) in &mut e.attrs {
                    if key.starts_with("r:")
                        && let Some(rel) = package.rel(owner, value).filter(|r| !r.external)
                        && let Some(kind) = rel.kind.rsplit('/').next()
                        && let Ok(id) = package.relate(&chain.part, kind, &rel.target)
                    {
                        *value = id;
                    }
                }
            });
        };
        let parents = chain.parents_in(&placeholder);
        let properties = shape.ensure("p:spPr", &["nvSpPr", "nvPicPr", "blipFill"]);
        for (owner, parent) in &parents {
            if let Some(parent) = parent.child("spPr") {
                inherit(properties, parent, &mut |e| adopt(owner, e));
            }
        }
        if shape.child("style").is_none()
            && let Some(style) = parents.iter().find_map(|(_, p)| p.child("style"))
        {
            shape.insert_after(&["spPr"], style.clone());
        }
        let Some(body) = shape.child_mut("txBody") else {
            return;
        };
        body.ensure("a:bodyPr", &[]);
        body.ensure("a:lstStyle", &["bodyPr"]);
        for own in body.children.iter_mut().filter_map(|n| match n {
            Node::Element(e) if matches!(e.local(), "bodyPr" | "lstStyle") => Some(e),
            _ => None,
        }) {
            for (owner, parent) in &parents {
                let same = parent.child("txBody").and_then(|b| b.child(own.local()));
                if let Some(parent) = same {
                    inherit(own, parent, &mut |e| adopt(owner, e));
                }
            }
            if own.is("lstStyle")
                && let Some((owner, style)) = chain.text_style(&placeholder)
            {
                inherit(own, style, &mut |e| adopt(owner, e));
            }
        }
    }
}
