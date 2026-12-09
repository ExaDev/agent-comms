//! Insertion-ordered string-keyed map supporting both [`trilean_json_shape::Shape`] and [`serde::Serialize`].

use std::ops::{Deref, DerefMut};

use serde::ser::{Serialize, SerializeMap, Serializer};
use trilean_json_shape::{Class, Issues, Map, Path, Registry, Shape, ShapeDef, Value};

/// Insertion-ordered string-keyed record matching JSON objects while supporting both `Shape` and `Serialize`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrderedMap<T>(pub Vec<(String, T)>);

impl<T> Default for OrderedMap<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<T> From<Vec<(String, T)>> for OrderedMap<T> {
    fn from(entries: Vec<(String, T)>) -> Self {
        Self(entries)
    }
}

impl<T> OrderedMap<T> {
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&T> {
        self.0.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    pub fn set(&mut self, key: impl Into<String>, value: T) {
        let key = key.into();
        if let Some((_, slot)) = self.0.iter_mut().find(|(k, _)| *k == key) {
            *slot = value;
        } else {
            self.0.push((key, value));
        }
    }
}

impl<T> Deref for OrderedMap<T> {
    type Target = Vec<(String, T)>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<T> DerefMut for OrderedMap<T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl<T: Serialize> Serialize for OrderedMap<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (key, value) in &self.0 {
            map.serialize_entry(key, value)?;
        }
        map.end()
    }
}

impl<T: Shape> Shape for OrderedMap<T> {
    const CLASS: Class = <Map<T> as Shape>::CLASS;
    const CATCH_ALL: bool = <Map<T> as Shape>::CATCH_ALL;

    fn catch_all_shape() -> Option<ShapeDef> {
        <Map<T> as Shape>::catch_all_shape()
    }

    fn build_rest(value: &Value, path: &mut Path, known: &[&str]) -> Result<Self, Issues> {
        <Map<T> as Shape>::build_rest(value, path, known).map(|m| Self(m.0))
    }

    fn reference() -> ShapeDef {
        <Map<T> as Shape>::reference()
    }

    fn register(registry: &mut Registry) {
        <Map<T> as Shape>::register(registry);
    }

    fn build(value: &Value, path: &mut Path) -> Result<Self, Issues> {
        <Map<T> as Shape>::build(value, path).map(|m| Self(m.0))
    }
}
