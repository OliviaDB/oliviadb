// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Sequential data sets for GSAM and HSAM databases. A data set is a numbered sequence of
//! records kept in the system's default store (one namespace per data set name). The host
//! decides which data set a program's DD name refers to ([`System::set_dd`]); a DD set to
//! `None` is a dummy (reads see no records, writes are discarded).

use crate::system::{Result, System};
use oliviadb_core::Txn;

/// How a data set's records were last given by the host or written by a program: as
/// fixed-length records of one length (each cut or padded to it), or each with its own
/// length. A GSAM database with variable- or undefined-length records (RECFM=V, VB, U) needs
/// its own lengths: given as fixed-length records they are padded and lose them, so the
/// combination is refused (an input data set given fixed-length to such a PCB, or such a PCB's
/// output read back as fixed-length records).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    Fixed(usize),
    Variable,
}

/// Key of record `n` of the data set in namespace `ns`.
pub fn record_key(ns: u16, n: u64) -> Vec<u8> {
    let mut k = ns.to_be_bytes().to_vec();
    k.extend_from_slice(&n.to_be_bytes());
    k
}

impl System {
    /// What DD name `dd` refers to for programs scheduled from now on: a data set name, or
    /// `None` for a dummy. A DD never set refers to the data set of the same name.
    pub fn set_dd(&mut self, dd: &str, dataset: Option<&str>) {
        self.dds.insert(dd.to_string(), dataset.map(String::from));
    }

    /// Forget every DD setting (between job steps).
    pub fn clear_dds(&mut self) {
        self.dds.clear();
    }

    /// The data set a DD refers to (`None`: dummy).
    pub fn dd_dataset(&self, dd: &str) -> Option<String> {
        match self.dds.get(dd) {
            Some(d) => d.clone(),
            None => Some(dd.to_string()),
        }
    }

    /// The namespace of a data set (assigned on first use).
    pub fn dataset_ns(&mut self, name: &str) -> Result<u16> {
        self.catalog_namespace(0, &format!("ds:{name}"), 0)
    }

    /// Replace a data set's records with fixed-length records of `reclen` bytes each (the
    /// C ABI's `oliviadb_dataset_write`).
    pub fn put_dataset_fixed(&mut self, name: &str, records: &[Vec<u8>], reclen: usize) -> Result<()> {
        self.put_dataset(name, records)?;
        self.ds_form.insert(name.to_string(), Form::Fixed(reclen));
        Ok(())
    }

    /// How a data set's records were last given or written; `None`: not known.
    pub fn dataset_form(&self, name: &str) -> Option<Form> {
        self.ds_form.get(name).copied()
    }

    /// Replace a data set's records, each with its own length (a host loading a sequential
    /// input file).
    pub fn put_dataset(&mut self, name: &str, records: &[Vec<u8>]) -> Result<()> {
        self.ds_form.insert(name.to_string(), Form::Variable);
        let ns = self.dataset_ns(name)?;
        let mut t = Txn::latest();
        for k in self.dataset_keys(ns)? {
            t.delete(&k);
        }
        for (n, r) in records.iter().enumerate() {
            t.put(&record_key(ns, n as u64), r);
        }
        t.commit(&mut self.db)?;
        Ok(())
    }

    /// A data set's records, in order.
    pub fn dataset(&mut self, name: &str) -> Result<Vec<Vec<u8>>> {
        let ns = self.dataset_ns(name)?;
        let mut out = vec![];
        let mut it = self.db.iter(u64::MAX);
        let pre = ns.to_be_bytes();
        it.seek(&pre)?;
        while it.valid() && it.key().starts_with(&pre) {
            out.push(it.value().to_vec());
            it.next()?;
        }
        Ok(out)
    }

    /// A data set's records to be given as fixed-length records of `reclen` bytes (the C
    /// ABI's `oliviadb_dataset_read`). Records that keep their own lengths (written by a GSAM
    /// PCB with RECFM=V, VB or U) would be padded or cut and lose them: refused when any
    /// differs from `reclen`.
    pub fn dataset_fixed(&mut self, name: &str, reclen: usize) -> Result<Vec<Vec<u8>>> {
        let recs = self.dataset(name)?;
        if self.dataset_form(name) == Some(Form::Variable) && recs.iter().any(|r| r.len() != reclen) {
            return Err(crate::system::Error::Invalid(format!(
                "data set {name}: its records keep their own lengths (GSAM RECFM=V, VB or U), which fixed-length records of {reclen} bytes would lose; read them with oliviadb_dataset_read_v"
            )));
        }
        Ok(recs)
    }

    fn dataset_keys(&self, ns: u16) -> Result<Vec<Vec<u8>>> {
        let mut out = vec![];
        let mut it = self.db.iter(u64::MAX);
        let pre = ns.to_be_bytes();
        it.seek(&pre)?;
        while it.valid() && it.key().starts_with(&pre) {
            out.push(it.key().to_vec());
            it.next()?;
        }
        Ok(out)
    }
}
