// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The version header of a stored value (`spec/schema.md` 4.3): which layout its writer
//! used, and the REDEFINES variant the writer knew. It is a prefix of the stored value,
//! outside the node's data:
//!
//! ```text
//! stored value = meta  data
//! meta         = flags:varint  [layout:varint]  [variant:varint]
//! flags        : bit 0 layout present, bit 1 variant present, other bits 0
//! ```
//!
//! Which values carry it is decided per namespace by the layer that owns them (a
//! [`ValueCodec`] on the transaction): readers through that layer get the data only.

use crate::codec::{get_varint, put_varint};

/// What the header of one stored version says (layout 0: none recorded).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Meta {
    pub layout: u32,
    pub variant: Option<u32>,
}

impl Meta {
    pub fn encode(&self, out: &mut Vec<u8>) {
        let flags = (self.layout != 0) as u64 | ((self.variant.is_some() as u64) << 1);
        put_varint(out, flags);
        if self.layout != 0 {
            put_varint(out, self.layout as u64);
        }
        if let Some(v) = self.variant {
            put_varint(out, v as u64);
        }
    }

    /// The header at the start of a stored value and its length; `None` when it is not
    /// one (unknown flags, truncated, a number out of range).
    pub fn decode(stored: &[u8]) -> Option<(Meta, usize)> {
        let mut p = 0;
        let flags = get_varint(stored, &mut p).ok()?;
        if flags > 3 {
            return None;
        }
        let mut m = Meta::default();
        if flags & 1 != 0 {
            m.layout = u32::try_from(get_varint(stored, &mut p).ok()?).ok().filter(|&n| n != 0)?;
        }
        if flags & 2 != 0 {
            m.variant = Some(u32::try_from(get_varint(stored, &mut p).ok()?).ok()?);
        }
        Some((m, p))
    }

    /// `data` with this header in front.
    pub fn wrap(&self, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len() + 3);
        self.encode(&mut out);
        out.extend_from_slice(data);
        out
    }
}

/// Decides, per key, whether stored values carry a header: a transaction with a codec
/// strips it on every read and adds it on every write of such keys.
pub trait ValueCodec: Send + Sync {
    /// Whether values under this key carry a header.
    fn has_meta(&self, key: &[u8]) -> bool;
    /// The header a value written under this key gets now.
    fn writer_meta(&self, key: &[u8]) -> Meta;
}

/// The data of a stored value under a key with a header (the value itself when the header
/// does not decode: such a value was not written through a codec).
pub fn data(stored: &[u8]) -> &[u8] {
    match Meta::decode(stored) {
        Some((_, n)) => &stored[n..],
        None => stored,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_bytes() {
        // spec/schema.md 4.3: flags 0 is one byte; a layout below 128 one more; a variant one more.
        assert_eq!(Meta::default().wrap(b"x"), [0, b'x']);
        assert_eq!(Meta { layout: 5, variant: None }.wrap(b""), [1, 5]);
        assert_eq!(Meta { layout: 200, variant: Some(2) }.wrap(b""), [3, 0xC8, 0x01, 2]);
        assert_eq!(Meta { layout: 0, variant: Some(1) }.wrap(b""), [2, 1]);
        for m in [Meta::default(), Meta { layout: 300, variant: Some(0) }, Meta { layout: 1, variant: None }] {
            let w = m.wrap(b"data");
            let (d, n) = Meta::decode(&w).unwrap();
            assert_eq!((d, &w[n..]), (m, &b"data"[..]));
        }
        assert!(Meta::decode(&[4]).is_none());
        assert!(Meta::decode(&[1]).is_none());
        assert!(Meta::decode(&[1, 0]).is_none(), "layout 0 is written as no layout");
    }
}
