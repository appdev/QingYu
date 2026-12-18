//! 数据表's data, below its engine (`table`): a base's tables, fields,
//! records and views (`model`), what each field type does with a value
//! (`field`), the fill handle's series (`fill`), the rows' order keys
//! (`order`), and the block a page holds (`TableRef`). No IO.

mod model;
pub mod field;
pub mod fill;
pub mod order;

pub use model::*;

pub use fdl_document::table::{DEFAULT_HEIGHT, TableRef};

/// A table or column name the file can carry as it is: not empty, not one of
/// our bookkeeping names (`_fields`, `id`), nothing SQLite reserves.
pub fn sqlite_name_ok(n: &str) -> bool {
    let l = n.to_ascii_lowercase();
    !n.trim().is_empty() && n.trim() == n && !n.starts_with('_') && !l.starts_with("sqlite_") && l != "id" && !n.contains('\0')
}

/// `Value::Number`: a finite number as a JSON number, NaN and the infinities as text.
pub(crate) mod number {
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(v: &f64, s: S) -> Result<S::Ok, S::Error> {
        if v.is_finite() { s.serialize_f64(*v) } else { s.serialize_str(if v.is_nan() { "NaN" } else if *v > 0. { "inf" } else { "-inf" }) }
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum N { F(f64), S(String) }
        Ok(match N::deserialize(d)? { N::F(f) => f, N::S(s) => match s.as_str() { "inf" => f64::INFINITY, "-inf" => f64::NEG_INFINITY, _ => f64::NAN } })
    }
}

