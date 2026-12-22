//! Notes and comments: their texts, the boxes that show them, and conversations.

use super::model::{Area, Comment, Remark, Sheet};
use super::package::Package;
use super::read_cells::unescape_text;
use super::xml::Element;

const MAX_NOTES: usize = 100_000;
const MAX_PEOPLE: usize = 10_000;
/// Replies to one comment.
const MAX_REPLIES: usize = 1_000;

pub fn read_comments(root: &Element, sheet: &mut Sheet) {
    let authors: Vec<String> = root
        .child("authors")
        .map(|a| a.all("author").map(Element::text).collect())
        .unwrap_or_default();
    let list = root.child("commentList").into_iter();
    for comment in list.flat_map(|l| l.all("comment")).take(MAX_NOTES) {
        let Some(area) = comment.attr("ref").and_then(|r| Area::parse(&r)) else {
            continue;
        };
        let author = comment
            .index("authorId")
            .and_then(|i| authors.get(i))
            .cloned();
        let mut text = String::new();
        if let Some(body) = comment.child("text") {
            for part in body.elements() {
                let run = if part.local() == "r" {
                    part.child("t")
                } else {
                    Some(part)
                };
                text.push_str(
                    &run.filter(|t| t.local() == "t")
                        .map(Element::text)
                        .unwrap_or_default(),
                );
            }
        }
        sheet.comments.push(Comment {
            row: area.top,
            col: area.left,
            // Threaded comments keep a note for older programs under a made-up author.
            author: author
                .filter(|a| !a.starts_with("tc={"))
                .unwrap_or_default(),
            text: unescape_text(text),
            ..Comment::default()
        });
    }
}

/// The cell that a box belongs to.
pub fn cell_of(shape: &Element) -> Option<(u32, u32)> {
    let data = shape.child("ClientData")?;
    let read = |name: &str| data.child(name)?.text().trim().parse().ok();
    Some((read("Row")?, read("Column")?))
}

/// One setting in the style of a box, such as its width.
pub fn style_of(shape: &Element, name: &str) -> Option<String> {
    let style = shape.attr("style")?;
    style.split(';').find_map(|part| {
        let (key, value) = part.split_once(':')?;
        (key.trim() == name).then(|| value.trim().to_owned())
    })
}

fn points(shape: &Element, name: &str) -> Option<f32> {
    let value = style_of(shape, name)?;
    let value: f32 = value.strip_suffix("pt")?.trim().parse().ok()?;
    value.is_finite().then_some(value.clamp(0.0, 100_000.0))
}

/// Which boxes stay open, and how large they are.
pub fn read_boxes(root: &Element, sheet: &mut Sheet) {
    let boxes: std::collections::HashMap<(u32, u32), &Element> = root
        .all("shape")
        .take(MAX_NOTES)
        .filter_map(|shape| Some((cell_of(shape)?, shape)))
        .collect();
    for comment in &mut sheet.comments {
        let Some(shape) = boxes.get(&(comment.row, comment.col)) else {
            continue;
        };
        comment.is_shown = style_of(shape, "visibility").is_none_or(|v| v != "hidden");
        comment.size = points(shape, "width").zip(points(shape, "height"));
    }
}

/// Puts the conversations to their cells.
pub fn read_talks(root: &Element, people: &[(String, String)], sheet: &mut Sheet) {
    let mut talks: Vec<(String, (u32, u32), Vec<Remark>)> = Vec::new();
    let mut places = std::collections::HashMap::new();
    for item in root.all("threadedComment").take(MAX_NOTES) {
        let person = item.attr("personId");
        let author = people.iter().find(|p| Some(&p.0) == person.as_ref());
        let remark = Remark {
            author: author.map(|p| p.1.clone()).unwrap_or_default(),
            text: item.child("text").map(Element::text).unwrap_or_default(),
            date: item.attr("dT").unwrap_or_default(),
            is_done: item.flag("done", false),
        };
        if let Some(parent) = item.attr("parentId") {
            let talk = places
                .get(&parent)
                .and_then(|at: &usize| talks.get_mut(*at));
            if let Some(talk) = talk.filter(|t| t.2.len() <= MAX_REPLIES) {
                talk.2.push(remark);
            }
            continue;
        }
        let Some(area) = item.attr("ref").and_then(|r| Area::parse(&r)) else {
            continue;
        };
        let id = item.attr("id").unwrap_or_default();
        places.insert(id.clone(), talks.len());
        talks.push((id, (area.top, area.left), vec![remark]));
    }
    let mut known: std::collections::HashMap<_, _> =
        talks.into_iter().map(|t| (t.1, t.2)).collect();
    for comment in &mut sheet.comments {
        if let Some(talk) = known.remove(&(comment.row, comment.col)) {
            comment.talk = talk;
        }
    }
}

/// The people of a workbook who comment, by their number in it.
pub fn read_people(
    package: &mut Package<'_>,
    workbook: &str,
) -> Result<Vec<(String, String)>, String> {
    let mut people = Vec::new();
    for link in package.relationships(workbook)? {
        if link.kind != "person" || link.external {
            continue;
        }
        if let Some(doc) = package.document(&link.target)? {
            let list = doc.root.all("person").take(MAX_PEOPLE);
            people.extend(
                list.filter_map(|p| {
                    Some((p.attr("id")?, p.attr("displayName").unwrap_or_default()))
                }),
            );
        }
    }
    Ok(people)
}
