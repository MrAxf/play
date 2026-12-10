//! Consultas sobre la biblioteca: sintaxis de campos + búsqueda difusa.

mod exec;
mod parse;

pub(crate) use exec::execute;
pub use parse::{Field, Filter, FilterOp, ParseError, Query, parse};
