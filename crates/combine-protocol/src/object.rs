//! Object-only, closed decoding for the management messages. A positional array, an unknown
//! field and a field from another variant are all refused.

use std::{fmt, marker::PhantomData};

use serde::de::{value::MapAccessDeserializer, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};

/// Deserializes a tagged payload without buffering a tree of arbitrary JSON in serde's
/// internally tagged enum decoder. The first pass reads just the tag; the second decodes
/// only the declared fields and rejects fields from other variants.
macro_rules! tagged_object {
    (
        $(#[$meta:meta])*
        pub enum $name:ident {
            $($tag:literal => $variant:ident {
                $($(#[$field_meta:meta])* $field:ident: $ty:ty),* $(,)?
            }),* $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, ::serde::Serialize)]
        #[serde(tag = "type")]
        pub enum $name {
            $(#[serde(rename = $tag)] $variant { $($field: $ty),* }),*
        }

        impl<'de> ::serde::Deserialize<'de> for $name {
            fn deserialize<D: ::serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                #[derive(::serde::Deserialize)]
                struct Tag {
                    #[serde(rename = "type")]
                    kind: String,
                }

                let raw = Box::<::serde_json::value::RawValue>::deserialize(deserializer)?;
                if !raw.get().starts_with('{') {
                    return Err(<D::Error as ::serde::de::Error>::custom("expected a management object"));
                }
                let tag: Tag = serde_json::from_str(raw.get()).map_err(<D::Error as ::serde::de::Error>::custom)?;
                match tag.kind.as_str() {
                    $($tag => {
                        #[derive(::serde::Deserialize)]
                        #[serde(deny_unknown_fields)]
                        struct Fields {
                            #[serde(rename = "type")]
                            _tag: serde::de::IgnoredAny,
                            $($(#[$field_meta])* $field: $ty),*
                        }
                        let Fields { _tag: _, $($field),* } =
                            serde_json::from_str(raw.get()).map_err(<D::Error as ::serde::de::Error>::custom)?;
                        Ok(Self::$variant { $($field),* })
                    })*
                    other => Err(<D::Error as ::serde::de::Error>::unknown_variant(other, &[$($tag),*])),
                }
            }
        }
    };
}

/// Drive the ordinary closed-struct decoder with a map only, not Serde's positional form.
pub(crate) fn deserialize_object<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct Object<T>(PhantomData<T>);

    impl<'de, T: Deserialize<'de>> Visitor<'de> for Object<T> {
        type Value = T;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("an object")
        }

        fn visit_map<M: MapAccess<'de>>(self, map: M) -> Result<T, M::Error> {
            T::deserialize(MapAccessDeserializer::new(map))
        }
    }

    deserializer.deserialize_map(Object(PhantomData))
}

macro_rules! object_record {
    ($(#[$record:meta])* pub struct $name:ident { $($(#[$meta:meta])* pub $field:ident: $ty:ty),+ $(,)? }) => {
        $(#[$record])*
        #[derive(Debug, Clone, PartialEq, Eq, ::serde::Serialize)]
        pub struct $name {
            $(pub $field: $ty),+
        }

        impl<'de> ::serde::Deserialize<'de> for $name {
            fn deserialize<D: ::serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                #[derive(::serde::Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Fields {
                    $($(#[$meta])* $field: $ty),+
                }

                let Fields { $($field),+ } = $crate::object::deserialize_object(deserializer)?;
                Ok(Self { $($field),+ })
            }
        }
    };
}

pub(crate) use {object_record, tagged_object};
