//! Conditions, error checks, and functions that take functions.

use super::{ANY, Function, Kind, new, operands, scalar, visit_values, whole_at};
use crate::sheets::formula::eval::{
    Array, Env, Lambda, Operand, Res, Stop, compare, to_bool, to_number,
};
use crate::sheets::formula::parse::Expr;
use crate::sheets::model::{ErrorKind, Value};

const fn lazy(name: &'static str, min: usize, max: usize, run: super::LazyFn) -> Function {
    new(name, min, max, Kind::Lazy(run))
}

const fn check(name: &'static str, min: usize, max: usize, run: super::ScalarFn) -> Function {
    new(name, min, max, Kind::Check(run))
}

pub const FUNCTIONS: &[Function] = &[
    lazy("IF", 2, 3, |env, args| {
        let condition = env.evaluate(&args[0])?;
        let otherwise = args.get(2);
        if !is_array(env, &condition) {
            let pick = match env.single(&condition).and_then(|v| to_bool(&v))? {
                true => Some(&args[1]),
                false => otherwise,
            };
            return match pick {
                None => Ok(Value::Bool(false).into()),
                Some(Expr::Missing) => Ok(0.0.into()),
                Some(expr) => env.evaluate(expr),
            };
        }
        let yes = env.evaluate(&args[1])?;
        let no = match otherwise {
            Some(expr) => env.evaluate(expr)?,
            None => Value::Bool(false).into(),
        };
        env.with_arrays().map(&[condition, yes, no], |v| {
            Ok(v[if to_bool(&v[0])? { 1 } else { 2 }].clone())
        })
    }),
    lazy("IFS", 2, ANY, |env, args| {
        for pair in args.chunks(2) {
            let [condition, value] = pair else {
                return Err(ErrorKind::Na.into());
            };
            let condition = env.evaluate(condition)?;
            if is_array(env, &condition) {
                return Err(Stop::Unsupported("IFS on whole areas".into()));
            }
            if to_bool(&env.single(&condition)?)? {
                return env.evaluate(value);
            }
        }
        Err(ErrorKind::Na.into())
    }),
    lazy("IFERROR", 2, 2, |env, args| on_error(env, args, |_| true)),
    lazy("IFNA", 2, 2, |env, args| {
        on_error(env, args, |e| e == ErrorKind::Na)
    }),
    lazy("SWITCH", 3, ANY, |env, args| {
        let value = env.single(&env.evaluate(&args[0])?)?;
        if let Value::Error(e) = value {
            return Err(e.into());
        }
        let mut pairs = args[1..].chunks_exact(2);
        for pair in &mut pairs {
            let candidate = env.single(&env.evaluate(&pair[0])?)?;
            if same_type(&value, &candidate) && compare(&value, &candidate).is_eq() {
                return env.evaluate(&pair[1]);
            }
        }
        match pairs.remainder() {
            [default] => env.evaluate(default),
            _ => Err(ErrorKind::Na.into()),
        }
    }),
    lazy("CHOOSE", 2, ANY, |env, args| {
        let index = env.evaluate(&args[0])?;
        if is_array(env, &index) {
            return Err(Stop::Unsupported("CHOOSE with several positions".into()));
        }
        let index = to_number(&env.single(&index)?)?.trunc();
        if index < 1.0 || index >= args.len() as f64 {
            return Err(ErrorKind::Value.into());
        }
        env.evaluate(&args[index as usize])
    }),
    operands("AND", 1, ANY, |env, args| {
        all_of(env, args, |list| list.iter().all(|v| *v))
    }),
    operands("OR", 1, ANY, |env, args| {
        all_of(env, args, |list| list.contains(&true))
    }),
    operands("XOR", 1, ANY, |env, args| {
        all_of(env, args, |list| {
            list.iter().filter(|v| **v).count() % 2 == 1
        })
    }),
    scalar("NOT", 1, 1, |_, v| Ok(Value::Bool(!to_bool(&v[0])?))),
    scalar("TRUE", 0, 0, |_, _| Ok(Value::Bool(true))),
    scalar("FALSE", 0, 0, |_, _| Ok(Value::Bool(false))),
    check("ISERROR", 1, 1, |_, v| {
        Ok(Value::Bool(matches!(v[0], Value::Error(_))))
    }),
    check("ISERR", 1, 1, |_, v| {
        Ok(Value::Bool(
            matches!(v[0], Value::Error(e) if e != ErrorKind::Na),
        ))
    }),
    check("ISNA", 1, 1, |_, v| {
        Ok(Value::Bool(v[0] == Value::Error(ErrorKind::Na)))
    }),
    check("ISNUMBER", 1, 1, |_, v| {
        Ok(Value::Bool(matches!(v[0], Value::Number(_))))
    }),
    check("ISTEXT", 1, 1, |_, v| {
        Ok(Value::Bool(matches!(v[0], Value::Text(_))))
    }),
    check("ISNONTEXT", 1, 1, |_, v| {
        Ok(Value::Bool(!matches!(v[0], Value::Text(_))))
    }),
    check("ISLOGICAL", 1, 1, |_, v| {
        Ok(Value::Bool(matches!(v[0], Value::Bool(_))))
    }),
    check("ISBLANK", 1, 1, |_, v| Ok(Value::Bool(v[0].is_empty()))),
    scalar("ISEVEN", 1, 1, |_, v| {
        Ok(Value::Bool(whole_at(v, 0, 0.0)? % 2 == 0))
    }),
    scalar("ISODD", 1, 1, |_, v| {
        Ok(Value::Bool(whole_at(v, 0, 0.0)? % 2 != 0))
    }),
    operands("ISREF", 1, 1, |_, args| {
        Ok(Value::Bool(matches!(args[0], Operand::Area(_) | Operand::Union(_))).into())
    }),
    scalar("NA", 0, 0, |_, _| Err(ErrorKind::Na.into())),
    check("ERROR.TYPE", 1, 1, |_, v| {
        let Value::Error(error) = v[0] else {
            return Err(ErrorKind::Na.into());
        };
        Ok(Value::Number(match error {
            ErrorKind::Null => 1.0,
            ErrorKind::Div0 => 2.0,
            ErrorKind::Value => 3.0,
            ErrorKind::Ref => 4.0,
            ErrorKind::Name => 5.0,
            ErrorKind::Num => 6.0,
            ErrorKind::Na => 7.0,
            ErrorKind::GettingData => 8.0,
            ErrorKind::Spill => 9.0,
            ErrorKind::Calc => 14.0,
        }))
    }),
    operands("TYPE", 1, 1, |env, args| {
        let many = match &args[0] {
            Operand::Array(_) => true,
            Operand::Area(place) => place.area.cells() > 1,
            _ => false,
        };
        if many {
            return Ok(64.0.into());
        }
        Ok(match env.single(&args[0])? {
            Value::Empty | Value::Number(_) => 1.0,
            Value::Text(_) => 2.0,
            Value::Bool(_) => 4.0,
            Value::Error(_) => 16.0,
        }
        .into())
    }),
    lazy("LET", 3, ANY, |env, args| {
        if args.len() % 2 == 0 {
            return Err(ErrorKind::Value.into());
        }
        let mut env = env.clone();
        for pair in args.chunks_exact(2) {
            let value = env.evaluate(&pair[1])?;
            env = env.with_variable(variable(&pair[0])?, value);
        }
        env.evaluate(&args[args.len() - 1])
    }),
    lazy("LAMBDA", 1, ANY, |env, args| {
        let (body, params) = args.split_last().ok_or(ErrorKind::Value)?;
        let params = params
            .iter()
            .map(|p| variable(p).map(str::to_owned))
            .collect::<Res<Vec<_>>>()?;
        Ok(env.lambda(params, body.clone()))
    }),
    operands("MAP", 2, ANY, |env, args| {
        let (lambda, arrays) = split_lambda(args)?;
        let arrays = arrays
            .iter()
            .map(|a| env.array(a))
            .collect::<Res<Vec<_>>>()?;
        let rows = arrays.iter().map(|a| a.rows).max().unwrap_or(1);
        let cols = arrays.iter().map(|a| a.cols).max().unwrap_or(1);
        fill(env, rows, cols, |r, c| {
            let values = arrays.iter().map(|a| a.stretched(r, c).into()).collect();
            env.apply(lambda, values)
        })
    }),
    operands("REDUCE", 3, 3, |env, args| {
        let (lambda, _) = split_lambda(args)?;
        let mut total = args[0].clone();
        for value in &env.array(&args[1])?.data {
            total = env.apply(lambda, vec![total, value.clone().into()])?;
        }
        Ok(total)
    }),
    operands("SCAN", 3, 3, |env, args| {
        let (lambda, _) = split_lambda(args)?;
        let values = env.array(&args[1])?;
        let mut total = args[0].clone();
        fill(env, values.rows, values.cols, |r, c| {
            total = env.apply(lambda, vec![total.clone(), values.get(r, c).clone().into()])?;
            Ok(total.clone())
        })
    }),
    operands("BYROW", 2, 2, |env, args| {
        let (lambda, _) = split_lambda(args)?;
        let values = env.array(&args[0])?;
        fill(env, values.rows, 1, |r, _| {
            let row = Array::new(1, values.cols, values.row(r).to_vec());
            env.apply(lambda, vec![row.into()])
        })
    }),
    operands("BYCOL", 2, 2, |env, args| {
        let (lambda, _) = split_lambda(args)?;
        let values = env.array(&args[0])?;
        fill(env, 1, values.cols, |_, c| {
            let col = (0..values.rows).map(|r| values.get(r, c).clone()).collect();
            env.apply(lambda, vec![Array::new(values.rows, 1, col).into()])
        })
    }),
    operands("MAKEARRAY", 3, 3, |env, args| {
        let (lambda, _) = split_lambda(args)?;
        let rows = super::number_of(env, args, 0, 1.0)?;
        let cols = super::number_of(env, args, 1, 1.0)?;
        if !(1.0..=1e6).contains(&rows) || !(1.0..=1e6).contains(&cols) {
            return Err(ErrorKind::Value.into());
        }
        fill(env, rows as u32, cols as u32, |r, c| {
            env.apply(
                lambda,
                vec![f64::from(r + 1).into(), f64::from(c + 1).into()],
            )
        })
    }),
];

/// Builds an array from calls that each give one value.
fn fill(env: &Env<'_>, rows: u32, cols: u32, mut call: impl FnMut(u32, u32) -> Res) -> Res {
    let mut failed = None;
    let array = Array::build(rows, cols, |r, c| {
        if failed.is_some() {
            return Value::Empty;
        }
        call(r, c)
            .and_then(|o| env.single(&o))
            .unwrap_or_else(|stop| match stop {
                Stop::Error(e) => Value::Error(e),
                stop => {
                    failed = Some(stop);
                    Value::Empty
                }
            })
    })?;
    match failed {
        Some(stop) => Err(stop),
        None => Ok(array.into()),
    }
}

fn split_lambda(args: &[Operand]) -> Res<(&Lambda, &[Operand])> {
    match args.split_last() {
        Some((Operand::Lambda(lambda), rest)) => Ok((lambda, rest)),
        _ => Err(ErrorKind::Value.into()),
    }
}

fn variable(expr: &Expr) -> Res<&str> {
    match expr {
        Expr::Name(None, name) => Ok(name),
        _ => Err(ErrorKind::Name.into()),
    }
}

fn is_array(env: &Env<'_>, operand: &Operand) -> bool {
    match operand {
        Operand::Array(_) => true,
        Operand::Area(place) => env.arrays && place.area.cells() > 1,
        _ => false,
    }
}

fn same_type(a: &Value, b: &Value) -> bool {
    std::mem::discriminant(a) == std::mem::discriminant(b) || a.is_empty() || b.is_empty()
}

fn on_error(env: &Env<'_>, args: &[Expr], caught: fn(ErrorKind) -> bool) -> Res {
    let value = env.evaluate(&args[0])?;
    let is_caught = |v: &Value| matches!(v, Value::Error(e) if caught(*e));
    if is_array(env, &value) {
        let other = env.evaluate(&args[1])?;
        return env.map(&[value, other], |v| {
            Ok(v[usize::from(is_caught(&v[0]))].clone())
        });
    }
    let single = match env.single(&value) {
        Err(Stop::Error(e)) => Value::Error(e),
        result => result?,
    };
    if is_caught(&single) {
        return match env.evaluate(&args[1])? {
            Operand::Missing => Ok(0.0.into()),
            other => Ok(other),
        };
    }
    Ok(match (value, single) {
        (Operand::Missing, _) | (_, Value::Empty) => 0.0.into(),
        (value, _) => value,
    })
}

fn all_of(env: &Env<'_>, args: &[Operand], result: fn(&[bool]) -> bool) -> Res {
    let mut list = Vec::new();
    for arg in args {
        visit_values(env, arg, |value, typed| {
            match value {
                Value::Error(e) => return Err((*e).into()),
                Value::Text(_) | Value::Empty if !typed => {}
                value => list.push(to_bool(value)?),
            }
            Ok(())
        })?;
    }
    if list.is_empty() {
        return Err(ErrorKind::Value.into());
    }
    Ok(Value::Bool(result(&list)).into())
}
