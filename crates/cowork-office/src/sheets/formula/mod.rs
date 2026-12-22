//! Formulas: reading them, moving their references, and calculating them.

mod eval;
mod functions;
pub mod parse;
mod places;
mod recalc;
pub mod rewrite;
pub mod table_refs;
#[cfg(test)]
mod tests;
pub mod token;

pub use eval::{compare, text_to_number};
pub use functions::{Criteria, is_supported};
pub use recalc::{
    Answer, ArrayNeed, BlockUses, Calculator, Kept, MAX_OLD, Outcome, Scope, array_need,
    cells_used, now_serial, on_large_stack, recalculate,
};
