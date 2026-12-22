//! Reading a value out of a pivot table.

use super::{Function, Kind, new};
use crate::sheets::formula::eval::{Env, Operand, Place, Stop, to_text};
use crate::sheets::model::{ErrorKind, Value};
use crate::sheets::pivot::Pivot;
use crate::sheets::pivot::find::{cell_named, value_cell};

pub const FUNCTIONS: &[Function] = &[new(
    "GETPIVOTDATA",
    2,
    254,
    Kind::Operands(|env, args| {
        // The form of old versions: the pivot table first, and then everything in one text.
        if let (Operand::Area(place), 2) = (&args[0], args.len()) {
            let names = to_text(&env.single(&args[1])?)?;
            return shown(env, *place, |pivot| cell_named(pivot, &names));
        }
        let value = to_text(&env.single(&args[0])?)?;
        let place = match &args[1] {
            Operand::Area(place) => *place,
            _ => return Err(ErrorKind::Ref.into()),
        };
        if args.len() % 2 == 1 {
            return Err(ErrorKind::Ref.into());
        }
        let mut items = Vec::new();
        for pair in args[2..].as_chunks::<2>().0 {
            items.push((to_text(&env.single(&pair[0])?)?, env.single(&pair[1])?));
        }
        shown(env, place, |pivot| value_cell(pivot, &value, &items))
    }),
)];

/// What the pivot table at a place shows in one of its cells.
fn shown(
    env: &Env<'_>,
    place: Place,
    find: impl FnOnce(&Pivot) -> Option<(u32, u32)>,
) -> Result<Operand, Stop> {
    let mut pivots = env.book().sheets[place.sheet].pivots.iter();
    let pivot = pivots.find(|p| p.frame().touches(place.area));
    let (row, col) = pivot.and_then(|p| find(p)).ok_or(ErrorKind::Ref)?;
    Ok(match env.cell(place.sheet, row, col)? {
        // A group without data shows an empty cell.
        Value::Empty => 0.0.into(),
        value => value.into(),
    })
}
