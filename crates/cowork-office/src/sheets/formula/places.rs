//! Many areas at once, and whether another one meets any of them.
//!
//! A change can touch a million cells that are not next to each other, and each formula asks for the
//! cells it names.

use crate::sheets::model::Area;

/// Areas under one that is around them all.
const GROUP: usize = 16;

/// Some areas on each sheet.
pub struct Places {
    sheets: Vec<Levels>,
}

/// The areas from the top down, then those around each group of them, up to a single group.
#[derive(Default)]
struct Levels(Vec<Vec<Area>>);

impl Places {
    /// Places on sheets past `sheets` are left out.
    pub fn new(places: &[(usize, Area)], sheets: usize) -> Self {
        let mut own = vec![Vec::new(); sheets];
        for (sheet, area) in places {
            if let Some(own) = own.get_mut(*sheet) {
                own.push(*area);
            }
        }
        Self {
            sheets: own.into_iter().map(Levels::new).collect(),
        }
    }

    pub fn meet(&self, sheet: usize, area: Area) -> bool {
        self.sheets.get(sheet).is_some_and(|own| own.meet(area))
    }
}

impl Levels {
    fn new(mut areas: Vec<Area>) -> Self {
        areas.sort_unstable_by_key(|a| (a.top, a.left));
        let mut levels = vec![areas];
        while let Some(last) = levels.last().filter(|l| l.len() > GROUP) {
            let groups = last.chunks(GROUP);
            let around = groups.filter_map(|g| g.iter().copied().reduce(Area::union));
            levels.push(around.collect());
        }
        Self(levels)
    }

    fn meet(&self, area: Area) -> bool {
        let top = self.0.len() - 1;
        self.meet_in(top, 0, area)
    }

    fn meet_in(&self, level: usize, group: usize, area: Area) -> bool {
        let areas = self.0[level].iter().enumerate();
        let mut own = areas.skip(group * GROUP).take(GROUP);
        own.any(|(at, a)| {
            a.intersect(area).is_some() && (level == 0 || self.meet_in(level - 1, at, area))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn areas_meet_the_same_ones_as_when_each_is_compared() {
        let mut seed = 5u32;
        let mut next = |limit: u32| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 12) % limit
        };
        let mut area = |size: u32| {
            let (row, col) = (next(3000), next(40));
            Area::new((row, col), (row + next(size), col + next(3)))
        };
        for count in [0, 1, 16, 17, 900] {
            let own: Vec<(usize, Area)> = (0..count).map(|i| (i % 2, area(9))).collect();
            let places = Places::new(&own, 2);
            for _ in 0..500 {
                let asked = area(30);
                for sheet in 0..3 {
                    let mut all = own.iter();
                    let meets = all.any(|(s, a)| *s == sheet && a.intersect(asked).is_some());
                    assert_eq!(places.meet(sheet, asked), meets);
                }
            }
        }
    }
}
