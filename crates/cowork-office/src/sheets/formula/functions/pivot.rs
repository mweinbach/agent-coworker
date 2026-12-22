//! Reading a value out of a pivot table.

use super::{Function, Kind, new};
use crate::sheets::formula::eval::{Operand, to_text};
use crate::sheets::model::{ErrorKind, Value};
use crate::sheets::pivot::find::value_cell;

pub const FUNCTIONS: &[Function] = &[new(
    "GETPIVOTDATA",
    2,
    254,
    Kind::Operands(|env, args| {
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
        let pivots = &env.book().sheets[place.sheet].pivots;
        let found = pivots
            .iter()
            .find(|p| p.frame().touches(place.area))
            .and_then(|p| value_cell(p, &value, &items));
        let (row, col) = found.ok_or(ErrorKind::Ref)?;
        Ok(match env.cell(place.sheet, row, col)? {
            // A group without data shows an empty cell.
            Value::Empty => 0.0.into(),
            value => value.into(),
        })
    }),
)];
