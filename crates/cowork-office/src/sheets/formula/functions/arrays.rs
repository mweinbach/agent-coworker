//! Functions that give back whole areas: filtering, sorting, and reshaping.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::rc::Rc;

use super::{ANY, Function, Kind, is_missing, new, number_of};
use crate::sheets::formula::eval::{
    Array, Env, LookupKey, MAX_ARRAY_CELLS, Operand, Res, Stop, compare, number, to_bool,
};
use crate::sheets::model::{ErrorKind, Value};

const fn arrays(name: &'static str, min: usize, max: usize, run: super::OperandFn) -> Function {
    new(name, min, max, Kind::Arrays(run))
}

pub const FUNCTIONS: &[Function] = &[
    arrays("FILTER", 2, 3, |env, args| {
        let source = env.array(&args[0])?;
        let keep = env.array(&args[1])?;
        let by_row = keep.cols == 1 && keep.rows == source.rows;
        if !by_row && !(keep.rows == 1 && keep.cols == source.cols) {
            return Err(ErrorKind::Value.into());
        }
        let mut kept = Vec::new();
        for (i, value) in keep.data.iter().enumerate() {
            if to_bool(value)? {
                kept.push(i as u32);
            }
        }
        if kept.is_empty() {
            return match args.get(2) {
                None | Some(Operand::Missing) => Err(ErrorKind::Calc.into()),
                Some(other) => Ok(other.clone()),
            };
        }
        pick(&source, &kept, by_row)
    }),
    arrays("SORT", 1, 4, |env, args| {
        let source = env.array(&args[0])?;
        let by_col = !is_missing(args, 3) && to_bool(&env.single(&args[3])?)?;
        let size = if by_col { source.rows } else { source.cols };
        let mut keys = Vec::new();
        let columns = if is_missing(args, 1) {
            Rc::new(Array::single(Value::Number(1.0)))
        } else {
            env.array(&args[1])?
        };
        let orders = if is_missing(args, 2) {
            Rc::new(Array::single(Value::Number(1.0)))
        } else {
            env.array(&args[2])?
        };
        for (i, column) in columns.data.iter().enumerate() {
            let column = column.as_number().ok_or(ErrorKind::Value)?;
            if column < 1.0 || column > f64::from(size) {
                return Err(ErrorKind::Value.into());
            }
            let order = orders
                .data
                .get(i)
                .or(orders.data.last())
                .and_then(Value::as_number);
            let column = column as u32 - 1;
            let values = if by_col {
                source.row(column).to_vec()
            } else {
                (0..source.rows)
                    .map(|r| source.get(r, column).clone())
                    .collect()
            };
            keys.push((values, order == Some(-1.0)));
        }
        let count = if by_col { source.cols } else { source.rows };
        pick(&source, &sorted_order(count, &keys), !by_col)
    }),
    arrays("SORTBY", 2, ANY, |env, args| {
        let source = env.array(&args[0])?;
        let mut keys = Vec::new();
        let first = env.array(&args[1])?;
        // Every key has to sort the same way as the first.
        let by_row = first.cols == 1 && first.rows == source.rows;
        let size = if by_row {
            (source.rows, 1)
        } else {
            (1, source.cols)
        };
        for pair in args[1..].chunks(2) {
            let by = env.array(&pair[0])?;
            if (by.rows, by.cols) != size {
                return Err(ErrorKind::Value.into());
            }
            let descending = number_of(env, pair, 1, 1.0)? < 0.0;
            keys.push((by.data.clone(), descending));
        }
        let count = if by_row { source.rows } else { source.cols };
        pick(&source, &sorted_order(count, &keys), by_row)
    }),
    arrays("UNIQUE", 1, 3, |env, args| {
        let source = env.array(&args[0])?;
        let by_col = !is_missing(args, 1) && to_bool(&env.single(&args[1])?)?;
        let once = !is_missing(args, 2) && to_bool(&env.single(&args[2])?)?;
        let count = if by_col { source.cols } else { source.rows };
        // Each kind of error is a value of its own, and so is an empty cell.
        let part = |value: &Value| {
            LookupKey::of(value).ok_or(match value {
                Value::Error(error) => error.as_str(),
                _ => "",
            })
        };
        let key = |i: u32| -> Vec<Result<LookupKey, &str>> {
            if by_col {
                (0..source.rows).map(|r| part(source.get(r, i))).collect()
            } else {
                source.row(i).iter().map(part).collect()
            }
        };
        let keys: Vec<_> = (0..count).map(key).collect();
        let mut seen = HashSet::new();
        let mut repeated = HashSet::new();
        for key in &keys {
            if !seen.insert(key) {
                repeated.insert(key);
            }
        }
        let mut seen = HashSet::new();
        let kept: Vec<u32> = (0..count)
            .filter(|&i| {
                let key = &keys[i as usize];
                if once {
                    !repeated.contains(key)
                } else {
                    seen.insert(key)
                }
            })
            .collect();
        if kept.is_empty() {
            return Err(ErrorKind::Calc.into());
        }
        pick(&source, &kept, !by_col)
    }),
    arrays("SEQUENCE", 1, 4, |env, args| {
        let rows = number_of(env, args, 0, 1.0)?.trunc();
        let cols = number_of(env, args, 1, 1.0)?.trunc();
        let start = number_of(env, args, 2, 1.0)?;
        let step = number_of(env, args, 3, 1.0)?;
        if rows < 1.0 || cols < 1.0 || rows * cols > MAX_ARRAY_CELLS as f64 {
            return Err(ErrorKind::Calc.into());
        }
        let cols = cols as u32;
        Ok(Array::build(rows as u32, cols, |r, c| {
            number(start + step * (f64::from(r) * f64::from(cols) + f64::from(c)))
        })?
        .into())
    }),
    arrays("TAKE", 2, 3, |env, args| cut(env, args, true)),
    arrays("DROP", 2, 3, |env, args| cut(env, args, false)),
    arrays("CHOOSEROWS", 2, ANY, |env, args| choose(env, args, true)),
    arrays("CHOOSECOLS", 2, ANY, |env, args| choose(env, args, false)),
    arrays("VSTACK", 1, ANY, |env, args| {
        let parts = args.iter().map(|a| env.array(a)).collect::<Res<Vec<_>>>()?;
        let cols = parts.iter().map(|p| p.cols).max().unwrap_or(1);
        let rows = parts.iter().map(|p| u64::from(p.rows)).sum::<u64>();
        if rows * u64::from(cols) > MAX_ARRAY_CELLS {
            return Err(Stop::TooMuchWork);
        }
        let mut data = Vec::new();
        for part in &parts {
            for r in 0..part.rows {
                data.extend_from_slice(part.row(r));
                data.extend((part.cols..cols).map(|_| Value::Error(ErrorKind::Na)));
            }
        }
        Ok(Array::new(rows as u32, cols, data).into())
    }),
    arrays("HSTACK", 1, ANY, |env, args| {
        let parts = args.iter().map(|a| env.array(a)).collect::<Res<Vec<_>>>()?;
        let rows = parts.iter().map(|p| p.rows).max().unwrap_or(1);
        let cols = parts.iter().map(|p| u64::from(p.cols)).sum::<u64>();
        if cols * u64::from(rows) > MAX_ARRAY_CELLS {
            return Err(Stop::TooMuchWork);
        }
        let mut data = Vec::new();
        for r in 0..rows {
            for part in &parts {
                if r < part.rows {
                    data.extend_from_slice(part.row(r));
                } else {
                    data.extend((0..part.cols).map(|_| Value::Error(ErrorKind::Na)));
                }
            }
        }
        Ok(Array::new(rows, cols as u32, data).into())
    }),
    arrays("TOCOL", 1, 3, |env, args| {
        let values = flatten(env, args)?;
        Ok(Array::new(values.len() as u32, 1, values).into())
    }),
    arrays("TOROW", 1, 3, |env, args| {
        let values = flatten(env, args)?;
        Ok(Array::new(1, values.len() as u32, values).into())
    }),
    arrays("WRAPROWS", 2, 3, |env, args| wrap(env, args, true)),
    arrays("WRAPCOLS", 2, 3, |env, args| wrap(env, args, false)),
    arrays("EXPAND", 2, 4, |env, args| {
        let source = env.array(&args[0])?;
        let rows = number_of(env, args, 1, f64::from(source.rows))?;
        let cols = number_of(env, args, 2, f64::from(source.cols))?;
        if rows < f64::from(source.rows) || cols < f64::from(source.cols) || rows * cols > 1e6 {
            return Err(ErrorKind::Value.into());
        }
        let pad = padding(env, args, 3)?;
        Ok(Array::build(rows as u32, cols as u32, |r, c| {
            if r < source.rows && c < source.cols {
                source.get(r, c).clone()
            } else {
                pad.clone()
            }
        })?
        .into())
    }),
];

fn padding(env: &Env<'_>, args: &[Operand], index: usize) -> Res<Value> {
    if is_missing(args, index) {
        return Ok(Value::Error(ErrorKind::Na));
    }
    env.single(&args[index])
}

/// Rows or columns of an array, in the given order.
fn pick(source: &Array, kept: &[u32], by_row: bool) -> Res {
    let count = kept.len() as u32;
    Ok(if by_row {
        Array::build(count, source.cols, |r, c| {
            source.get(kept[r as usize], c).clone()
        })?
    } else {
        Array::build(source.rows, count, |r, c| {
            source.get(r, kept[c as usize]).clone()
        })?
    }
    .into())
}

fn sorted_order(count: u32, keys: &[(Vec<Value>, bool)]) -> Vec<u32> {
    let mut order: Vec<u32> = (0..count).collect();
    order.sort_by(|&a, &b| {
        for (values, descending) in keys {
            let (a, b) = (&values[a as usize], &values[b as usize]);
            // Empty cells stay at the end in both directions.
            let result = match (a.is_empty(), b.is_empty()) {
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                _ if *descending => compare(b, a),
                _ => compare(a, b),
            };
            if result.is_ne() {
                return result;
            }
        }
        Ordering::Equal
    });
    order
}

fn cut(env: &Env<'_>, args: &[Operand], take: bool) -> Res {
    let source = env.array(&args[0])?;
    let span = |index: usize, size: u32| -> Res<(u32, u32)> {
        if is_missing(args, index) {
            return Ok((0, size));
        }
        let n = number_of(env, args, index, 0.0)?.trunc();
        let count = n.abs().min(f64::from(size)) as u32;
        let from_start = n >= 0.0;
        let (first, last) = match (take, from_start) {
            (true, true) => (0, count),
            (true, false) => (size - count, size),
            (false, true) => (count, size),
            (false, false) => (0, size - count),
        };
        if first >= last {
            return Err(ErrorKind::Calc.into());
        }
        Ok((first, last))
    };
    let rows = span(1, source.rows)?;
    let cols = span(2, source.cols)?;
    Ok(Array::build(rows.1 - rows.0, cols.1 - cols.0, |r, c| {
        source.get(rows.0 + r, cols.0 + c).clone()
    })?
    .into())
}

fn choose(env: &Env<'_>, args: &[Operand], by_row: bool) -> Res {
    let source = env.array(&args[0])?;
    let size = f64::from(if by_row { source.rows } else { source.cols });
    let mut kept = Vec::new();
    for arg in &args[1..] {
        for value in &env.array(arg)?.data {
            let n = value.as_number().ok_or(ErrorKind::Value)?.trunc();
            if n == 0.0 || n.abs() > size {
                return Err(ErrorKind::Value.into());
            }
            kept.push(if n > 0.0 { n - 1.0 } else { size + n } as u32);
        }
    }
    pick(&source, &kept, by_row)
}

fn flatten(env: &Env<'_>, args: &[Operand]) -> Res<Vec<Value>> {
    let source = env.array(&args[0])?;
    let ignore = number_of(env, args, 1, 0.0)? as i64;
    let by_column = !is_missing(args, 2) && to_bool(&env.single(&args[2])?)?;
    let keeps = |v: &&Value| {
        !(matches!(ignore, 1 | 3) && v.is_empty()
            || matches!(ignore, 2 | 3) && matches!(v, Value::Error(_)))
    };
    let values: Vec<Value> = if by_column {
        (0..source.cols)
            .flat_map(|c| (0..source.rows).map(move |r| (r, c)))
            .map(|(r, c)| source.get(r, c))
            .filter(keeps)
            .cloned()
            .collect()
    } else {
        source.data.iter().filter(keeps).cloned().collect()
    };
    if values.is_empty() {
        return Err(ErrorKind::Calc.into());
    }
    Ok(values)
}

fn wrap(env: &Env<'_>, args: &[Operand], by_row: bool) -> Res {
    let source = env.array(&args[0])?;
    let size = number_of(env, args, 1, 1.0)?.trunc();
    if size < 1.0 || (source.rows > 1 && source.cols > 1) {
        return Err(ErrorKind::Value.into());
    }
    let pad = padding(env, args, 2)?;
    let count = source.data.len() as u32;
    let size = size.min(f64::from(count)) as u32;
    let lines = count.div_ceil(size);
    let at = |i: u32| source.data.get(i as usize).unwrap_or(&pad).clone();
    Ok(if by_row {
        Array::build(lines, size, |r, c| at(r * size + c))?
    } else {
        Array::build(size, lines, |r, c| at(c * size + r))?
    }
    .into())
}
