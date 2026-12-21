use std::ops::{Deref, DerefMut};

use serde::de::value::{Error, MapDeserializer, SeqDeserializer};
use serde::de::{self, DeserializeOwned, IntoDeserializer, Visitor};
use serde::forward_to_deserialize_any;

/// A mailbox handler argument that parses the parameters of its route's pattern into `T`.
///
/// As with a route's `Params`, `T` may be one value, a tuple in the pattern's order, or a struct
/// whose fields name the parameters. Each parameter parses into its type, such as `u64`:
///
/// ```
/// use laravel_mailbox::{InboundEmail, Params};
///
/// // For `mailbox.subject("Order {id}", order)`...
/// async fn order(email: InboundEmail, Params(id): Params<u64>) {
///     tracing::info!(id, attachments = email.attachments.len(), "An email about an order");
/// }
///
/// // For `mailbox.to("{user}+{tag}@example.com", tagged)`...
/// async fn tagged(email: InboundEmail, Params((user, tag)): Params<(String, String)>) {}
/// ```
///
/// A parameter that doesn't parse, such as `Order abc` for a `u64`, fails the handler.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Params<T>(pub T);

impl<T> Deref for Params<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T> DerefMut for Params<T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.0
    }
}

pub(crate) fn parse<T: DeserializeOwned>(params: &[(String, String)]) -> Result<T, Error> {
    T::deserialize(Parameters(params))
}

/// A route's parameters: a sequence, a map, or, when there's one, a single value.
struct Parameters<'a>(&'a [(String, String)]);

impl<'a> Parameters<'a> {
    fn single(&self) -> Result<Value<'a>, Error> {
        match self.0 {
            [(_, value)] => Ok(Value(value)),
            params => Err(de::Error::custom(format_args!(
                "the pattern has {} parameters, so take a tuple or a struct",
                params.len()
            ))),
        }
    }

    fn values(&self) -> SeqDeserializer<impl Iterator<Item = Value<'a>>, Error> {
        SeqDeserializer::new(self.0.iter().map(|(_, value)| Value(value)))
    }
}

macro_rules! single {
    ($($method:ident),*) => {
        $(fn $method<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
            self.single()?.$method(visitor)
        })*
    };
}

impl<'de> de::Deserializer<'de> for Parameters<'_> {
    type Error = Error;

    single!(
        deserialize_any,
        deserialize_bool,
        deserialize_i8,
        deserialize_i16,
        deserialize_i32,
        deserialize_i64,
        deserialize_i128,
        deserialize_u8,
        deserialize_u16,
        deserialize_u32,
        deserialize_u64,
        deserialize_u128,
        deserialize_f32,
        deserialize_f64,
        deserialize_char,
        deserialize_str,
        deserialize_string,
        deserialize_bytes,
        deserialize_byte_buf,
        deserialize_option,
        deserialize_identifier
    );

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        name: &'static str,
        variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        self.single()?.deserialize_enum(name, variants, visitor)
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Error> {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_seq(self.values())
    }

    fn deserialize_tuple<V: Visitor<'de>>(
        self,
        _len: usize,
        visitor: V,
    ) -> Result<V::Value, Error> {
        visitor.visit_seq(self.values())
    }

    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _len: usize,
        visitor: V,
    ) -> Result<V::Value, Error> {
        visitor.visit_seq(self.values())
    }

    fn deserialize_map<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        let pairs = self
            .0
            .iter()
            .map(|(name, value)| (name.as_str(), Value(value)));
        visitor.visit_map(MapDeserializer::new(pairs))
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        self.deserialize_map(visitor)
    }

    forward_to_deserialize_any! { unit unit_struct ignored_any }
}

/// One parameter's text, which parses into the type asked for.
struct Value<'a>(&'a str);

impl<'de> IntoDeserializer<'de, Error> for Value<'_> {
    type Deserializer = Self;

    fn into_deserializer(self) -> Self {
        self
    }
}

macro_rules! parse {
    ($($method:ident => $visit:ident),*) => {
        $(fn $method<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
            let value = self.0.parse().map_err(|error| {
                de::Error::custom(format_args!("`{}` doesn't parse: {error}", self.0))
            })?;
            visitor.$visit(value)
        })*
    };
}

impl<'de> de::Deserializer<'de> for Value<'_> {
    type Error = Error;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_str(self.0)
    }

    parse!(
        deserialize_bool => visit_bool, deserialize_char => visit_char,
        deserialize_i8 => visit_i8, deserialize_i16 => visit_i16, deserialize_i32 => visit_i32,
        deserialize_i64 => visit_i64, deserialize_i128 => visit_i128,
        deserialize_u8 => visit_u8, deserialize_u16 => visit_u16, deserialize_u32 => visit_u32,
        deserialize_u64 => visit_u64, deserialize_u128 => visit_u128,
        deserialize_f32 => visit_f32, deserialize_f64 => visit_f64
    );

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_some(self)
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Error> {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        visitor.visit_enum(self.0.into_deserializer())
    }

    forward_to_deserialize_any! {
        str string bytes byte_buf unit unit_struct seq tuple tuple_struct map struct identifier
        ignored_any
    }
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;

    use super::*;

    fn params(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[derive(Debug, PartialEq, Deserialize)]
    struct Tagged {
        user: String,
        tag: Option<u32>,
    }

    #[derive(Debug, PartialEq, Deserialize)]
    #[serde(rename_all = "lowercase")]
    enum Team {
        Sales,
        Support,
    }

    #[test]
    fn one_parameter_parses_into_its_type() {
        assert_eq!(parse::<u64>(&params(&[("id", "1042")])).unwrap(), 1042);
        assert_eq!(parse::<String>(&params(&[("user", "ada")])).unwrap(), "ada");
        assert_eq!(
            parse::<Team>(&params(&[("team", "sales")])).unwrap(),
            Team::Sales
        );
        assert_eq!(
            parse::<Option<Team>>(&params(&[("team", "support")])).unwrap(),
            Some(Team::Support)
        );
    }

    #[test]
    fn several_parameters_fill_a_tuple_or_a_struct() {
        let pairs = params(&[("user", "ada"), ("tag", "7")]);

        assert_eq!(
            parse::<(String, u32)>(&pairs).unwrap(),
            ("ada".to_owned(), 7)
        );
        assert_eq!(
            parse::<Tagged>(&pairs).unwrap(),
            Tagged {
                user: "ada".into(),
                tag: Some(7),
            }
        );
        assert_eq!(
            parse::<Vec<String>>(&pairs).unwrap(),
            ["ada".to_owned(), "7".to_owned()]
        );
    }

    #[test]
    fn a_parameter_that_does_not_fit_is_an_error() {
        let error = parse::<u64>(&params(&[("id", "abc")])).unwrap_err();
        assert!(error.to_string().contains("`abc` doesn't parse"), "{error}");

        let error = parse::<u64>(&params(&[("a", "1"), ("b", "2")])).unwrap_err();
        assert!(
            error.to_string().contains("take a tuple or a struct"),
            "{error}"
        );

        assert!(parse::<(String, String)>(&params(&[("a", "1")])).is_err());
    }
}
