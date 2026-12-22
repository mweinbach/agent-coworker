//! Settings for the whole deck: slide size, theme colors, and theme fonts.

use serde_json::{Value, json};

use super::shapes::emu_attr;
use super::{Args, Editor, to_emu};
use crate::render::Color;
use crate::slides::deck::shape_tree;
use crate::slides::theme::COLOR_SLOTS;
use crate::slides::xml::{Element, XmlDoc, snippet};

/// The names operations use for theme colors, with the theme's own.
const SLOTS: [(&str, &str); 6] = [
    ("text1", "dk1"),
    ("background1", "lt1"),
    ("text2", "dk2"),
    ("background2", "lt2"),
    ("hyperlink", "hlink"),
    ("followed_hyperlink", "folHlink"),
];

/// Scales the shapes at the top of a slide for a page of another size.
fn scale_shapes(tree: &mut Element, sx: f32, sy: f32, text: f32) {
    let even = sx.min(sy);
    for shape in tree.elements_mut() {
        let targets: Vec<&mut Element> = if shape.is("AlternateContent") {
            shape
                .elements_mut()
                .flat_map(|branch| branch.elements_mut())
                .collect()
        } else {
            vec![shape]
        };
        for shape in targets {
            if (text - 1.0).abs() > 0.001 {
                scale_text(shape, text);
            }
            // Pictures and drawings keep their proportions.
            let is_table = shape.find("tbl").is_some();
            let keeps =
                matches!(shape.local(), "pic" | "grpSp") || (shape.is("graphicFrame") && !is_table);
            if is_table {
                shape.walk_mut(&mut |e| {
                    let (name, by) = match e.local() {
                        "gridCol" => ("w", sx),
                        "tr" => ("h", sy),
                        _ => return,
                    };
                    let own = emu_attr(e, name);
                    e.set(name, to_emu(own * by));
                });
            }
            let xfrm = match shape.local() {
                "graphicFrame" => shape.child_mut("xfrm"),
                "grpSp" => shape.path_mut(&["grpSpPr", "xfrm"]),
                _ => shape.path_mut(&["spPr", "xfrm"]),
            };
            let Some(xfrm) = xfrm else { continue };
            let read = |e: &Element, name: &str, attr: &str| {
                e.child(name).map_or(0.0, |e| emu_attr(e, attr))
            };
            let (x, y) = (read(xfrm, "off", "x"), read(xfrm, "off", "y"));
            let (w, h) = (read(xfrm, "ext", "cx"), read(xfrm, "ext", "cy"));
            let (new_w, new_h) = if keeps {
                (w * even, h * even)
            } else {
                (w * sx, h * sy)
            };
            if let Some(off) = xfrm.child_mut("off") {
                off.set("x", to_emu(x * sx + (w * sx - new_w) / 2.0));
                off.set("y", to_emu(y * sy + (h * sy - new_h) / 2.0));
            }
            if let Some(ext) = xfrm.child_mut("ext") {
                ext.set("cx", to_emu(new_w));
                ext.set("cy", to_emu(new_h));
            }
        }
    }
}

fn scale_text(e: &mut Element, by: f32) {
    e.walk_mut(&mut |e| {
        if matches!(e.local(), "rPr" | "endParaRPr" | "defRPr")
            && let Some(size) = e.num("sz")
        {
            e.set("sz", format!("{:.0}", (size * by / 50.0).round() * 50.0));
        }
    });
}

impl Editor<'_> {
    pub(super) fn set_slide_size(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let (width, height) = match args.choice("size", &["16:9", "16:10", "4:3"])? {
            Some("16:9") => (960.0, 540.0),
            Some("16:10") => (960.0, 600.0),
            Some(_) => (720.0, 540.0),
            None => {
                let get = |key: &str| {
                    args.size(key)?
                        .filter(|v| (72.0..=4032.0).contains(v))
                        .ok_or_else(|| {
                            format!("Give 'size', or 'width' and 'height' from 72 to 4032 points ('{key}').")
                        })
                };
                (get("width")?, get("height")?)
            }
        };
        let scale = args.flag("scale_content")?.unwrap_or(true);
        let (old_w, old_h) = self.deck.size();
        let main = self.deck.main.clone();
        let size = self.root(&main)?.ensure(
            "p:sldSz",
            &[
                "sldMasterIdLst",
                "notesMasterIdLst",
                "handoutMasterIdLst",
                "sldIdLst",
            ],
        );
        size.set("cx", to_emu(width));
        size.set("cy", to_emu(height));
        size.unset("type");
        if scale {
            let (sx, sy) = (width / old_w, height / old_h);
            // Text changes size only when the page grows or shrinks in both directions.
            let text = if (sx < 0.999 && sy < 0.999) || (sx > 1.001 && sy > 1.001) {
                sx.min(sy)
            } else {
                1.0
            };
            let mut parts: Vec<String> = self.deck.slides()?.into_iter().map(|s| s.part).collect();
            parts.extend(self.deck.layouts().into_iter().map(|(part, _)| part));
            for rel in self.deck.package.rels(&main) {
                if rel.is("slideMaster") {
                    parts.push(rel.target);
                }
            }
            for part in parts {
                let root = self.root(&part)?;
                if let Some(tree) = root.path_mut(&["cSld", "spTree"]) {
                    scale_shapes(tree, sx, sy, text);
                }
                if text != 1.0
                    && let Some(styles) = root.child_mut("txStyles")
                {
                    scale_text(styles, text);
                }
            }
            for slide in self.deck.slides()? {
                let doc = self.deck.package.xml(&slide.part)?;
                if shape_tree(&doc).is_some() {
                    for (id, _) in super::shape_paths(&doc) {
                        self.refit.insert((slide.part.clone(), id));
                    }
                }
            }
        }
        Ok(json!({ "width": width, "height": height, "content_scaled": scale }))
    }

    fn theme_parts(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for rel in self.deck.package.rels(&self.deck.main) {
            if rel.is("slideMaster")
                && let Some(theme) = self.deck.package.related(&rel.target, "theme")
                && !out.contains(&theme)
            {
                out.push(theme);
            }
        }
        out
    }

    pub(super) fn set_theme_colors(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let colors = args
            .need("colors")?
            .as_object()
            .filter(|c| !c.is_empty())
            .ok_or("'colors' must be an object such as {\"accent1\": \"#2563EB\"}.")?;
        let mut wanted = Vec::new();
        for (name, value) in colors {
            let slot = SLOTS
                .iter()
                .find(|(word, _)| word == name)
                .map_or(name.as_str(), |(_, own)| own);
            if !COLOR_SLOTS.contains(&slot) {
                return Err(format!(
                    "There is no theme color '{name}'. Use text1, background1, text2, background2, accent1 to accent6, hyperlink, or followed_hyperlink."
                ));
            }
            let color = value
                .as_str()
                .filter(|v| v.trim_start_matches('#').len() == 6)
                .and_then(Color::from_hex)
                .ok_or_else(|| format!("'{name}' must be a color such as #2563EB."))?;
            wanted.push((slot, color));
        }
        let name = args.text("name")?;
        let themes = self.theme_parts();
        if themes.is_empty() {
            return Err("The deck has no theme.".into());
        }
        for part in themes {
            let scheme = self
                .theme_root(&part)?
                .path_mut(&["themeElements", "clrScheme"])
                .ok_or("The theme has no colors.")?;
            if let Some(name) = name {
                scheme.set("name", name);
            }
            for (slot, color) in &wanted {
                let at = COLOR_SLOTS.iter().position(|s| s == slot).unwrap_or(0);
                let own = scheme.ensure(&format!("a:{slot}"), &COLOR_SLOTS[..at]);
                own.children.clear();
                let hex = format!("{:02X}{:02X}{:02X}", color.r, color.g, color.b);
                own.push(Element::new("a:srgbClr").with(&[("val", &hex)]));
            }
        }
        let names: Vec<&String> = colors.keys().collect();
        Ok(json!({ "colors": names }))
    }

    fn theme_root(&mut self, part: &str) -> Result<&mut Element, String> {
        // A theme does not use the slide names, so nothing needs declaring besides "a".
        let doc: &mut XmlDoc = self.deck.package.edit(part)?;
        if doc.root.name.split(':').next() != Some("a") {
            return Err("The theme uses unusual XML names and cannot be edited.".into());
        }
        Ok(&mut doc.root)
    }

    pub(super) fn set_theme_fonts(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let fonts = [
            ("majorFont", args.text("heading")?),
            ("minorFont", args.text("body")?),
        ];
        if fonts.iter().all(|(_, font)| font.is_none()) {
            return Err("Give 'heading', 'body', or both.".into());
        }
        for part in self.theme_parts() {
            let scheme = self
                .theme_root(&part)?
                .path_mut(&["themeElements", "fontScheme"])
                .ok_or("The theme has no fonts.")?;
            for (name, font) in &fonts {
                let Some(font) = font.map(str::trim).filter(|f| !f.is_empty()) else {
                    continue;
                };
                let own = scheme.ensure(
                    &format!("a:{name}"),
                    if *name == "minorFont" {
                        &["majorFont"]
                    } else {
                        &[]
                    },
                );
                let latin = own.ensure("a:latin", &[]);
                latin.attrs.clear();
                latin.set("typeface", font);
                for script in ["ea", "cs"] {
                    if own.child(script).is_none() {
                        own.insert_after(
                            if script == "ea" {
                                &["latin"]
                            } else {
                                &["latin", "ea"]
                            },
                            snippet(&format!(r#"<a:{script} typeface=""/>"#))?,
                        );
                    }
                }
            }
        }
        for slide in self.deck.slides()? {
            let doc = self.deck.package.xml(&slide.part)?;
            for (id, _) in super::shape_paths(&doc) {
                self.refit.insert((slide.part.clone(), id));
            }
        }
        Ok(json!({ "heading": fonts[0].1, "body": fonts[1].1 }))
    }
}
