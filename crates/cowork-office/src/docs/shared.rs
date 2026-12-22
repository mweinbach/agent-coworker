//! Lists and names that a document shares with its earlier versions, so that keeping a version for
//! undo takes little time and memory.

use std::collections::HashMap;
use std::ops::{Index, IndexMut};
use std::sync::Arc;

use super::xml::NodeId;

/// Items that are copied together when one of them changes.
const PIECE: usize = 128;

/// A list in pieces. A copy shares the pieces that are the same in both.
#[derive(Debug, Clone)]
pub struct Shared<T>(Vec<Arc<Vec<T>>>);

impl<T> Default for Shared<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<T: Clone> Shared<T> {
    pub fn len(&self) -> usize {
        let last = self.0.last().map_or(0, |p| p.len());
        self.0.len().saturating_sub(1) * PIECE + last
    }

    pub fn push(&mut self, item: T) {
        match self.0.last_mut().filter(|p| p.len() < PIECE) {
            Some(piece) => Arc::make_mut(piece).push(item),
            None => {
                let mut piece = Vec::with_capacity(PIECE);
                piece.push(item);
                self.0.push(Arc::new(piece));
            }
        }
    }

    /// How many items this list holds that the other one does not share.
    pub fn not_shared_with(&self, other: &Self) -> usize {
        let pieces = self.0.iter().enumerate();
        pieces
            .filter(|(i, piece)| other.0.get(*i).is_none_or(|o| !Arc::ptr_eq(o, piece)))
            .map(|(_, piece)| piece.len())
            .sum()
    }

    /// The places where the items differ, or where only one of the lists has any.
    pub fn differences(&self, other: &Self) -> Vec<usize>
    where
        T: PartialEq,
    {
        let mut out = Vec::new();
        for index in 0..self.0.len().max(other.0.len()) {
            let (a, b) = (self.0.get(index), other.0.get(index));
            if let (Some(a), Some(b)) = (a, b)
                && Arc::ptr_eq(a, b)
            {
                continue;
            }
            let list = |piece: Option<&Arc<Vec<T>>>| piece.map_or(0, |p| p.len());
            let differs = |i: &usize| a.and_then(|a| a.get(*i)) != b.and_then(|b| b.get(*i));
            let places = (0..list(a).max(list(b))).filter(differs);
            out.extend(places.map(|i| index * PIECE + i));
        }
        out
    }
}

impl<T> Index<usize> for Shared<T> {
    type Output = T;

    fn index(&self, index: usize) -> &T {
        &self.0[index / PIECE][index % PIECE]
    }
}

impl<T: Clone> IndexMut<usize> for Shared<T> {
    fn index_mut(&mut self, index: usize) -> &mut T {
        &mut Arc::make_mut(&mut self.0[index / PIECE])[index % PIECE]
    }
}

/// Paragraph ids, which have eight hexadecimal digits, and their paragraphs.
#[derive(Debug, Clone, Default)]
pub struct Ids(Arc<Names>);

#[derive(Debug, Clone, Default)]
struct Names {
    ids: HashMap<NodeId, u32>,
    nodes: HashMap<u32, NodeId>,
}

fn number(id: &str) -> Option<u32> {
    (id.len() == 8)
        .then(|| u32::from_str_radix(id, 16).ok())
        .flatten()
}

impl Ids {
    pub fn get(&self, node: NodeId) -> Option<String> {
        self.0.ids.get(&node).map(|id| format!("{id:08X}"))
    }

    pub fn contains(&self, node: NodeId) -> bool {
        self.0.ids.contains_key(&node)
    }

    pub fn insert(&mut self, node: NodeId, id: &str) {
        if let Some(id) = number(id) {
            let names = Arc::make_mut(&mut self.0);
            names.ids.insert(node, id);
            names.nodes.insert(id, node);
        }
    }

    /// The paragraph with this id that `is_there`. One that was taken out can have the same id.
    pub fn find(&self, id: &str, is_there: impl Fn(NodeId) -> bool) -> Option<NodeId> {
        let id = number(id)?;
        let newest = self.0.nodes.get(&id).copied()?;
        if is_there(newest) {
            return Some(newest);
        }
        let mut all = self.0.ids.iter();
        all.find(|(node, own)| **own == id && is_there(**node))
            .map(|(node, _)| *node)
    }

    pub fn iter(&self) -> impl Iterator<Item = (NodeId, String)> {
        let ids = self.0.ids.iter();
        ids.map(|(node, id)| (*node, format!("{id:08X}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_changed_copy_shares_all_but_the_piece_that_changed() {
        let mut old = Shared::default();
        for i in 0..1000 {
            old.push(i);
        }
        assert_eq!(old.len(), 1000);
        let mut new = old.clone();
        new[500] = -1;
        new[501] = 501;
        new.push(1000);
        assert_eq!((old[500], new[500], new[1000]), (500, -1, 1000));
        let shared = old.0.iter().zip(&new.0).filter(|(a, b)| Arc::ptr_eq(a, b));
        assert_eq!(shared.count(), old.0.len() - 2);
        assert_eq!(new.differences(&old), [500, 1000]);
        assert_eq!(old.differences(&new), [500, 1000]);
        assert!(new.differences(&new.clone()).is_empty());
        assert_eq!(new.not_shared_with(&old), PIECE + 1000 % PIECE + 1);
    }
}
