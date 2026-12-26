//! The values a number field takes, and the numbers MCP calls give, which can
//! be read only against them.

use std::ops::RangeInclusive;

use rmcp::schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::de::DeserializeOwned;
use serde_json::{Number, Value};

/// A number field: its name in an MCP refusal and the values it takes. The
/// field's widget, a drag that sets it, the MCP check and the tool's schema
/// all read the one constant.
#[derive(Clone)]
pub struct Limit<T> {
    pub name: &'static str,
    pub range: RangeInclusive<T>,
}

/// Each number of a tool's arguments, sealed: only a [`Limit`] opens it, or
/// [`free`](Self::free) with the reason no limit is needed.
#[derive(Clone, Debug)]
pub struct Given<T> {
    sent: Number,
    /// `None` for a number `T` cannot hold.
    value: Option<T>,
}

impl<T> Limit<T> {
    pub const fn new(name: &'static str, range: RangeInclusive<T>) -> Self {
        Self { name, range }
    }
}

impl<T: Copy + PartialOrd + serde::Serialize> Limit<T> {
    /// The number a call gives for this field.
    pub fn check(&self, given: &Given<T>) -> Result<T, String> {
        match given.value {
            Some(v) if self.range.contains(&v) => Ok(v),
            _ => Err(self.refusal(given)),
        }
    }

    /// [`check`](Self::check) for an argument that can be left out.
    pub fn check_opt(&self, given: &Option<Given<T>>) -> Result<Option<T>, String> {
        given.as_ref().map(|g| self.check(g)).transpose()
    }

    /// [`check_opt`](Self::check_opt) for a field a file or a project can set
    /// outside its range: the value it holds now is taken, being no change.
    pub fn check_change(&self, given: &Option<Given<T>>, now: T) -> Result<Option<T>, String> {
        match given {
            Some(g) if g.value == Some(now) => Ok(g.value),
            _ => self.check_opt(given),
        }
    }

    /// The limits in the schema of a tool's argument, where a client sees them:
    /// `#[schemars(transform = LIMIT.schema())]`.
    pub fn schema(self) -> impl FnMut(&mut Schema) {
        move |schema| {
            schema.insert("minimum".to_owned(), serde_json::json!(self.range.start()));
            if !self.open_ended() {
                schema.insert("maximum".to_owned(), serde_json::json!(self.range.end()));
            }
        }
    }

    /// Whether any number from the range's start on is taken.
    fn open_ended(&self) -> bool {
        text(self.range.end()) == text(&f64::MAX)
    }

    fn refusal(&self, given: &Given<T>) -> String {
        let (lo, hi) = (text(self.range.start()), text(self.range.end()));
        let (name, sent) = (self.name, text(&given.sent));
        if given.value.is_none() {
            format!("{name} {} is not a whole number in {lo}..={hi}", given.sent)
        } else if self.open_ended() {
            format!("{name} {sent} must be at least {lo}")
        } else {
            format!("{name} {sent} outside {lo}..={hi}")
        }
    }
}

/// `v` as JSON writes it, a whole number without its ".0".
fn text(v: &impl serde::Serialize) -> String {
    let s = serde_json::json!(v).to_string();
    s.strip_suffix(".0").map_or(s.clone(), str::to_owned)
}

impl Given<f64> {
    /// The number as it came, for a field that takes any; `_why` it does.
    pub fn free(&self, _why: &'static str) -> f64 {
        self.value.expect("an f64 holds any JSON number")
    }
}

impl Given<usize> {
    /// The index of one of the `n` loaded `what`s.
    pub fn index(&self, what: &str, n: usize) -> Result<usize, String> {
        self.value.filter(|&i| i < n).ok_or_else(|| {
            let i = text(&self.sent);
            format!("{what} index {i} out of range ({n} {what}(s) loaded)")
        })
    }
}

/// [`Given::index`] for each of a list.
pub fn indices(given: &[Given<usize>], what: &str, n: usize) -> Result<Vec<usize>, String> {
    given.iter().map(|i| i.index(what, n)).collect()
}

/// [`Given::free`] for an argument that can be left out.
pub fn free(given: &Option<Given<f64>>, why: &'static str) -> Option<f64> {
    given.as_ref().map(|g| g.free(why))
}

impl<'de, T: DeserializeOwned> serde::Deserialize<'de> for Given<T> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let sent = Number::deserialize(d)?;
        let value = T::deserialize(Value::Number(sent.clone())).ok();
        Ok(Self { sent, value })
    }
}

impl<T: JsonSchema> JsonSchema for Given<T> {
    fn inline_schema() -> bool {
        T::inline_schema()
    }

    fn schema_name() -> std::borrow::Cow<'static, str> {
        T::schema_name()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        T::json_schema(generator)
    }
}

#[cfg(test)]
impl<T: serde::Serialize + DeserializeOwned> From<T> for Given<T> {
    fn from(v: T) -> Self {
        serde_json::from_value(serde_json::json!(v)).expect("a finite number")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whatever number JSON writes is read, so that the refusal is the
    /// field's own and names it; JSON has no infinity to read.
    #[test]
    fn a_number_opens_only_within_its_limit() {
        const COUNT: Limit<usize> = Limit::new("count", 1..=3);
        const STEP: Limit<f64> = Limit::new("step", 1e-6..=f64::MAX);
        let count = |json| COUNT.check(&serde_json::from_str(json).unwrap());
        assert_eq!((count("1"), count("3")), (Ok(1), Ok(3)));
        for json in ["0", "4", "18446744073709551615"] {
            assert_eq!(count(json), Err(format!("count {json} outside 1..=3")));
        }
        for json in ["-1", "2.5", "2.0", "1e+300"] {
            let want = format!("count {json} is not a whole number in 1..=3");
            assert_eq!(count(json), Err(want));
        }
        let step = |json| STEP.check(&serde_json::from_str(json).unwrap());
        assert_eq!(step("5"), Ok(5.0));
        assert_eq!(step("0"), Err("step 0 must be at least 1e-6".to_owned()));
        assert!(serde_json::from_str::<Given<f64>>("1e999").is_err());
        assert!(serde_json::from_str::<Given<f64>>("\"5\"").is_err());
    }

    /// A value a file set outside the limit, sent back as the call showed it,
    /// is no change.
    #[test]
    fn a_value_sent_back_is_the_one_held() {
        const KMAX: Limit<f64> = Limit::new("kmax", 0.0..=100.0);
        for i in 0..200 {
            let held = 12658.0 + 0.37 / 7.0 * f64::from(i);
            let sent = serde_json::from_str(&serde_json::to_string(&held).unwrap()).unwrap();
            assert_eq!(KMAX.check_change(&Some(sent), held), Ok(Some(held)));
        }
    }
}
