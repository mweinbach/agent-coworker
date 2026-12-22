//! What the tests of all older formats share.

use crate::sheets::package::Package;
use crate::sheets::xml::Element;

/// The contents of a record while it grows.
#[derive(Default, Clone)]
pub struct Data(pub Vec<u8>);

impl Data {
    pub fn u8(mut self, values: &[u8]) -> Self {
        self.0.extend(values);
        self
    }

    pub fn u16(mut self, values: &[u16]) -> Self {
        self.0.extend(values.iter().flat_map(|v| v.to_le_bytes()));
        self
    }

    pub fn u32(mut self, values: &[u32]) -> Self {
        self.0.extend(values.iter().flat_map(|v| v.to_le_bytes()));
        self
    }

    pub fn f64(mut self, values: &[f64]) -> Self {
        self.0.extend(values.iter().flat_map(|v| v.to_le_bytes()));
        self
    }
}

pub fn data() -> Data {
    Data::default()
}

pub fn part_of(file: &[u8], name: &str) -> Element {
    let mut package = Package::open(file).unwrap();
    package.document(name).unwrap().expect(name).root
}

/// The first element with a name anywhere inside.
pub fn find(e: &Element, name: &str) -> Element {
    let mut found = None;
    e.walk(&mut |e| {
        if found.is_none() && e.name == name {
            found = Some(e.clone());
        }
    });
    found.unwrap_or_else(|| panic!("no {name}"))
}

pub fn count(e: &Element, name: &str) -> usize {
    let mut count = 0;
    e.walk(&mut |e| count += usize::from(e.name == name));
    count
}

/// Numbers that look random and are the same each time.
pub fn noise(seed: u64) -> impl FnMut(usize) -> usize {
    let mut state = seed | 1;
    move |limit| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % limit.max(1) as u64) as usize
    }
}
