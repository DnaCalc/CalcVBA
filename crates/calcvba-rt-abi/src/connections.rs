//! What the WithEvents variables of a session's objects are connected to.

use calcvba_runtime::object_ref::{ObjectRef, ObjectRefExt};
use calcvba_runtime::{Listener, Variant};
use std::collections::BTreeMap;

/// A WithEvents variable: the number of the object it belongs to in the upper half, the binding
/// that names the variable in its class in the lower.
pub fn variable_key(owner: &ObjectRef, binding: i32) -> i64 {
    (i64::from(owner.raw()) << 32) | i64::from(binding as u32)
}

/// The number of the object that a [`variable_key`] belongs to.
pub fn key_owner(key: i64) -> i32 {
    (key >> 32) as i32
}

struct Connection {
    listener: Listener,
    source: Variant,
    /// Its place in `by_source`.
    place: (usize, u64),
}

/// The connected variables. A connection holds its source, not its listener.
#[derive(Default)]
pub struct EventConnections {
    by_variable: BTreeMap<i64, Connection>,
    /// The variables by the identity of their source and in the order in which they were set,
    /// the order of their handlers.
    by_source: BTreeMap<(usize, u64), i64>,
    next: u64,
}

impl EventConnections {
    /// The source of a variable.
    pub fn source(&self, owner: &ObjectRef, binding: i32) -> Option<Variant> {
        let connection = self.by_variable.get(&variable_key(owner, binding))?;
        Some(connection.source.clone())
    }

    pub fn connect(&mut self, owner: &ObjectRef, binding: i32, source: Variant) {
        let key = variable_key(owner, binding);
        self.disconnect(key);
        let identity = source.as_object_ref().map_or(0, |it| it.is_identity());
        let place = (identity, self.next);
        self.next += 1;
        self.by_source.insert(place, key);
        let listener = Listener::new(owner);
        let connection = Connection {
            listener,
            source,
            place,
        };
        self.by_variable.insert(key, connection);
    }

    pub fn disconnect(&mut self, key: i64) {
        if let Some(connection) = self.by_variable.remove(&key) {
            self.by_source.remove(&connection.place);
        }
    }

    /// Disconnects every variable of an object.
    pub fn disconnect_owner(&mut self, owner: i32) {
        let first = i64::from(owner) << 32;
        let variables = self.by_variable.range(first..=first | 0xffff_ffff);
        let keys: Vec<i64> = variables.map(|(key, _)| *key).collect();
        for key in keys {
            self.disconnect(key);
        }
    }

    /// The listeners of a source with the binding of each, in the order of their handlers.
    pub fn listeners(&self, source: &ObjectRef) -> Vec<(ObjectRef, i32)> {
        let identity = source.is_identity();
        let variables = self.by_source.range((identity, 0)..=(identity, u64::MAX));
        variables
            .filter_map(|(_, key)| {
                let listener = self.by_variable.get(key)?.listener.object()?;
                Some((listener, *key as i32))
            })
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.by_variable.is_empty()
    }
}
