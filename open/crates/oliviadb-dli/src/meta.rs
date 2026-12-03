// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Version headers of stored segments (`spec/schema.md` 4.3): every version of a segment in
//! a store that keeps them carries the local number of the layout its writer used, in front
//! of the segment's data. DL/I calls never see it: the program's transactions strip it on
//! reads and add it on writes ([`MetaCodec`]), so I/O areas, key feedback and unloads in
//! the source's formats hold exactly the segment bytes.
//!
//! The writer's layout: the one set for the next call ([`crate::Program::set_write_layout`],
//! the Java mapping's), else the program's binding in the registry (the semantic catalog's
//! copybook), else the node type's default, else none.

use crate::store::Store;
use oliviadb_core::meta::{Meta, ValueCodec};
use oliviadb_core::pathkey::Comp;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};

/// The stores that keep version headers, by (store tree, namespace prefix): shared by the
/// system and every codec, so a store opened after a codec was made is still known to it.
pub(crate) type MetaStores = Arc<RwLock<HashMap<(usize, [u8; 2]), Arc<Store>>>>;

/// The value codec of one writer on one store tree.
pub struct MetaCodec {
    program: Option<String>,
    ix: usize,
    stores: MetaStores,
    /// Per namespace: per segment type, the layout this writer records (resolved when the
    /// codec was made; a store opened later records none).
    layouts: HashMap<[u8; 2], Vec<u32>>,
    /// The header for writes of one segment type (by name) during the next call.
    next: Mutex<Option<(String, Meta)>>,
}

impl MetaCodec {
    pub(crate) fn new(program: Option<String>, ix: usize, stores: MetaStores) -> MetaCodec {
        MetaCodec { program, ix, stores, layouts: HashMap::new(), next: Mutex::new(None) }
    }

    pub(crate) fn add(&mut self, store: &Store, layouts: Vec<u32>) {
        self.layouts.insert(store.prefix(), layouts);
    }

    pub fn program(&self) -> Option<&str> {
        self.program.as_deref()
    }

    /// The header the next call's writes of segment type `segment` get.
    pub(crate) fn set_next(&self, next: Option<(String, Meta)>) {
        *self.next.lock().unwrap() = next;
    }

    fn store(&self, key: &[u8]) -> Option<Arc<Store>> {
        let p: [u8; 2] = key.get(..2)?.try_into().ok()?;
        self.stores.read().unwrap().get(&(self.ix, p)).cloned()
    }
}

impl ValueCodec for MetaCodec {
    fn has_meta(&self, key: &[u8]) -> bool {
        self.store(key).is_some()
    }

    fn writer_meta(&self, key: &[u8]) -> Meta {
        let Some(st) = self.store(key) else { return Meta::default() };
        let mut comps: Vec<Comp> = Vec::with_capacity(4);
        if !st.split(key, &mut comps) {
            return Meta::default();
        }
        let Some(ty) = comps.last().map(|c| c.ty) else { return Meta::default() };
        if let Some((seg, m)) = self.next.lock().unwrap().as_ref()
            && *seg == st.dbd.segments[ty].name
        {
            return *m;
        }
        let layout = self.layouts.get(&st.prefix()).and_then(|l| l.get(ty)).copied().unwrap_or(0);
        Meta { layout, variant: None }
    }
}
