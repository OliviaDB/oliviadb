// SPDX-License-Identifier: Apache-2.0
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

#[cfg(test)]
mod tests {
    use super::*;
    use oliviadb_core::{Options, sim::SimVfs};

    fn system() -> System {
        System::open(SimVfs::new(5), "ds", Options::tiny()).unwrap()
    }

    /// A DD never set names the data set of its own name; a set DD names what it was set to
    /// (or a dummy); clearing forgets every setting (between job steps).
    #[test]
    fn clearing_the_dds_returns_them_to_their_own_names() {
        let mut sys = system();
        assert_eq!(sys.dd_dataset("IN"), Some("IN".to_string()));
        sys.set_dd("IN", Some("PROD.IN"));
        sys.set_dd("OUT", None);
        assert_eq!(sys.dd_dataset("IN"), Some("PROD.IN".to_string()));
        assert_eq!(sys.dd_dataset("OUT"), None);
        sys.clear_dds();
        assert_eq!(sys.dd_dataset("IN"), Some("IN".to_string()));
        assert_eq!(sys.dd_dataset("OUT"), Some("OUT".to_string()));
    }

    /// Replacing a data set's records leaves exactly the new ones, and touches no other data
    /// set: the records to remove are those of its own namespace only.
    #[test]
    fn replacing_records_removes_the_old_ones_of_that_data_set_only() {
        let mut sys = system();
        let rec = |s: &str| s.as_bytes().to_vec();
        sys.put_dataset("A", &[rec("a1"), rec("a2"), rec("a3")]).unwrap();
        sys.put_dataset("B", &[rec("b1"), rec("b2")]).unwrap();
        sys.put_dataset("C", &[rec("c1")]).unwrap();
        sys.put_dataset("A", &[rec("x1")]).unwrap();
        assert_eq!(sys.dataset("A").unwrap(), vec![rec("x1")]);
        assert_eq!(sys.dataset("B").unwrap(), vec![rec("b1"), rec("b2")]);
        assert_eq!(sys.dataset("C").unwrap(), vec![rec("c1")]);
        sys.put_dataset("B", &[]).unwrap();
        assert!(sys.dataset("B").unwrap().is_empty());
        assert_eq!(sys.dataset("C").unwrap(), vec![rec("c1")]);
    }
}
