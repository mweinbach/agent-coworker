//! Formulas: reading them, moving their references, and calculating them.

mod eval;
mod functions;
pub mod parse;
mod places;
mod recalc;
pub mod rewrite;
#[cfg(test)]
mod tests;
pub mod token;

pub use eval::compare;
pub use functions::{Criteria, is_supported};
pub use recalc::{
    Answer, ArrayNeed, BlockUses, Calculator, Kept, MAX_OLD, Outcome, Scope, array_need,
    now_serial, on_large_stack, recalculate,
};
