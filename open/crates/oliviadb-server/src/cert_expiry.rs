// SPDX-License-Identifier: Apache-2.0
//! X.509 certificate expiry (`notAfter`) extraction from DER-encoded certificates.
//!
//! Parses only the outer `Certificate` -> `TBSCertificate` -> `validity.notAfter` field
//! defined in RFC 5280 §4.1.1 and §4.1.2.5 (<https://www.rfc-editor.org/rfc/rfc5280#section-4.1.2.5>):
//! - `UTCTime` (tag `0x17`, `YYMMDDHHMMSSZ`): `YY >= 50` maps to `1900 + YY`, `YY < 50` to `2000 + YY` (§4.1.2.5.1).
//! - `GeneralizedTime` (tag `0x18`, `YYYYMMDDHHMMSSZ`): 4-digit year (§4.1.2.5.2).

use rustls::pki_types::CertificateDer;

/// Parsed expiry times (Unix epoch seconds) of the presented TLS certificate chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CertExpiry {
    /// Expiry timestamp (`notAfter`) of the server's leaf certificate (`certs[0]`).
    pub leaf_secs: i64,
    /// Earliest expiry timestamp (`notAfter`) among the remaining certificates in the chain
    /// (`certs[1..]`), when the configured PEM chain contains more than one certificate.
    pub chain_next_secs: Option<i64>,
}

/// Extract leaf and next-chain expiry timestamps from a non-empty DER certificate chain.
pub fn parse_chain(certs: &[CertificateDer<'_>]) -> Result<CertExpiry, String> {
    let leaf = certs.first().ok_or_else(|| "certificate: empty chain".to_string())?;
    let leaf_secs = parse_not_after(leaf.as_ref())?;
    let mut chain_next_secs: Option<i64> = None;
    for cert in &certs[1..] {
        let exp = parse_not_after(cert.as_ref())?;
        chain_next_secs = Some(match chain_next_secs {
            Some(prev) => prev.min(exp),
            None => exp,
        });
    }
    Ok(CertExpiry { leaf_secs, chain_next_secs })
}

/// The names of `subjectAltName` (RFC 5280 4.2.1.6): DNS names and IP addresses.
fn alt_names(der: &[u8]) -> Result<Vec<String>, String> {
    let (_, cert, _) = read_tlv(der)?;
    let (_, mut tbs, _) = read_tlv(cert)?;
    while !tbs.is_empty() {
        let (tag, field, rest) = read_tlv(tbs)?;
        tbs = rest;
        if tag != 0xA3 {
            continue;
        }
        let (_, mut all, _) = read_tlv(field)?;
        while !all.is_empty() {
            let (_, ext, rest) = read_tlv(all)?;
            all = rest;
            let (_, oid, mut value) = read_tlv(ext)?;
            if oid != [0x55, 0x1d, 0x11] {
                continue;
            }
            // `critical BOOLEAN DEFAULT FALSE` may stand before the value.
            if value.first() == Some(&0x01) {
                value = read_tlv(value)?.2;
            }
            let (_, octets, _) = read_tlv(value)?;
            let (_, mut names, _) = read_tlv(octets)?;
            let mut out = vec![];
            while !names.is_empty() {
                let (tag, name, rest) = read_tlv(names)?;
                names = rest;
                match (tag, name.len()) {
                    (0x82, _) => out.push(String::from_utf8_lossy(name).to_ascii_lowercase()),
                    (0x87, 4) => out.extend(<[u8; 4]>::try_from(name).map(|a| std::net::Ipv4Addr::from(a).to_string())),
                    (0x87, 16) => out.extend(<[u8; 16]>::try_from(name).map(|a| std::net::Ipv6Addr::from(a).to_string())),
                    _ => {}
                }
            }
            return Ok(out);
        }
    }
    Ok(vec![])
}

/// The names the leaf certificate `old` was for that `new` is not for (a `*.` name of `new`
/// covers one label). The server does not know which name its clients use: a name that
/// disappears with a new certificate is what it can tell.
pub fn dropped_names(old: &[u8], new: &[u8]) -> Vec<String> {
    let (Ok(old), Ok(new)) = (alt_names(old), alt_names(new)) else { return vec![] };
    let covered = |name: &str| new.iter().any(|n| n == name || n.strip_prefix("*.").is_some_and(|d| name.split_once('.').is_some_and(|(_, rest)| rest == d)));
    old.into_iter().filter(|n| !covered(n)).collect()
}

fn read_tlv(input: &[u8]) -> Result<(u8, &[u8], &[u8]), String> {
    let &tag = input.first().ok_or("certificate DER: unexpected EOF")?;
    let &len_byte = input.get(1).ok_or("certificate DER: truncated length")?;
    let (len, hdr) = if len_byte & 0x80 == 0 {
        (len_byte as usize, 2)
    } else {
        let n = (len_byte & 0x7f) as usize;
        if n == 0 || n > 4 || input.len() < 2 + n {
            return Err("certificate DER: invalid length encoding".into());
        }
        let mut v = 0usize;
        for &b in &input[2..2 + n] {
            v = (v << 8) | (b as usize);
        }
        (v, 2 + n)
    };
    let end = hdr.checked_add(len).ok_or("certificate DER: length overflow")?;
    if input.len() < end {
        return Err("certificate DER: value truncated".into());
    }
    Ok((tag, &input[hdr..end], &input[end..]))
}

/// Extract `TBSCertificate.validity.notAfter` as Unix epoch seconds.
pub fn parse_not_after(der: &[u8]) -> Result<i64, String> {
    // Certificate ::= SEQUENCE { tbsCertificate, signatureAlgorithm, signatureValue }
    let (tag, cert_seq, _) = read_tlv(der)?;
    if tag != 0x30 {
        return Err("certificate DER: expected outer SEQUENCE".into());
    }
    // TBSCertificate ::= SEQUENCE { [0] version OPTIONAL, serialNumber, signature, issuer, validity, ... }
    let (tag, mut tbs, _) = read_tlv(cert_seq)?;
    if tag != 0x30 {
        return Err("certificate DER: expected TBSCertificate SEQUENCE".into());
    }
    // Optional explicit [0] version tag (0xA0).
    let (tag, _, rest) = read_tlv(tbs)?;
    if tag == 0xA0 {
        tbs = rest;
        // Now skip serialNumber.
        let (_, _, rest) = read_tlv(tbs)?;
        tbs = rest;
    } else {
        // v1 certificate: the first element was serialNumber itself.
        tbs = rest;
    }
    // Skip signature AlgorithmIdentifier.
    let (_, _, tbs) = read_tlv(tbs)?;
    // Skip issuer Name.
    let (_, _, tbs) = read_tlv(tbs)?;
    // Validity ::= SEQUENCE { notBefore Time, notAfter Time }
    let (tag, validity, _) = read_tlv(tbs)?;
    if tag != 0x30 {
        return Err("certificate DER: expected Validity SEQUENCE".into());
    }
    // Skip notBefore.
    let (_, _, rest) = read_tlv(validity)?;
    // Read notAfter.
    let (tag, val, _) = read_tlv(rest)?;
    parse_asn1_time(tag, val)
}

fn parse_digits(s: &[u8]) -> Result<i64, String> {
    let mut v = 0i64;
    for &b in s {
        if !b.is_ascii_digit() {
            return Err("certificate DER: non-digit in validity time".into());
        }
        v = v * 10 + i64::from(b - b'0');
    }
    Ok(v)
}

fn parse_asn1_time(tag: u8, bytes: &[u8]) -> Result<i64, String> {
    let (year, rest) = match tag {
        // RFC 5280 §4.1.2.5.1 UTCTime: YYMMDDHHMMSSZ
        0x17 => {
            if bytes.len() != 13 || bytes[12] != b'Z' {
                return Err("certificate DER: invalid UTCTime".into());
            }
            let yy = parse_digits(&bytes[0..2])?;
            let year = if yy >= 50 { 1900 + yy } else { 2000 + yy };
            (year, &bytes[2..12])
        }
        // RFC 5280 §4.1.2.5.2 GeneralizedTime: YYYYMMDDHHMMSSZ
        0x18 => {
            if bytes.len() != 15 || bytes[14] != b'Z' {
                return Err("certificate DER: invalid GeneralizedTime".into());
            }
            let year = parse_digits(&bytes[0..4])?;
            (year, &bytes[4..14])
        }
        _ => return Err(format!("certificate DER: unexpected Time tag 0x{tag:02x}")),
    };
    let month = parse_digits(&rest[0..2])?;
    let day = parse_digits(&rest[2..4])?;
    let hour = parse_digits(&rest[4..6])?;
    let minute = parse_digits(&rest[6..8])?;
    let second = parse_digits(&rest[8..10])?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return Err("certificate DER: out-of-range validity timestamp".into());
    }
    let days = days_from_civil(year, month, day);
    Ok(days * 86_400 + hour * 3_600 + minute * 60 + second)
}

/// Howard Hinnant's civil-to-days algorithm (days since 1970-01-01).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * m + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_utctime_and_generalized_time() {
        // 2030-06-15T12:30:45Z -> days_from_civil(2030, 6, 15) = 22080, * 86400 + 45045 = 1907757045
        assert_eq!(parse_asn1_time(0x17, b"300615123045Z").unwrap(), 1_907_757_045);
        // 2055-01-01T00:00:00Z -> GeneralizedTime
        assert_eq!(parse_asn1_time(0x18, b"20550101000000Z").unwrap(), 2_682_374_400);
        // 1970-01-01T00:00:00Z -> UTCTime YY=70 -> 1970
        assert_eq!(parse_asn1_time(0x17, b"700101000000Z").unwrap(), 0);
    }

    #[test]
    fn parses_rcgen_leaf_and_chain_expiry() {
        use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair, date_time_ymd};
        let ca_key = KeyPair::generate().unwrap();
        let mut ca_params = CertificateParams::new(vec!["Test CA".into()]).unwrap();
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        ca_params.not_before = date_time_ymd(2025, 1, 1);
        ca_params.not_after = date_time_ymd(2035, 1, 1);
        let ca_cert = ca_params.self_signed(&ca_key).unwrap();
        let issuer = Issuer::from_params(&ca_params, &ca_key);

        let leaf_key = KeyPair::generate().unwrap();
        let mut leaf_params = CertificateParams::new(vec!["localhost".into()]).unwrap();
        leaf_params.not_before = date_time_ymd(2025, 1, 1);
        leaf_params.not_after = date_time_ymd(2028, 7, 1);
        let leaf_cert = leaf_params.signed_by(&leaf_key, &issuer).unwrap();

        let single = parse_chain(&[leaf_cert.der().clone()]).unwrap();
        assert_eq!(single.leaf_secs, days_from_civil(2028, 7, 1) * 86_400);
        assert_eq!(single.chain_next_secs, None);

        let chain = parse_chain(&[leaf_cert.der().clone(), ca_cert.der().clone()]).unwrap();
        assert_eq!(chain.leaf_secs, days_from_civil(2028, 7, 1) * 86_400);
        assert_eq!(chain.chain_next_secs, Some(days_from_civil(2035, 1, 1) * 86_400));
    }
}

#[cfg(test)]
mod name_tests {
    fn cert(names: &[&str]) -> Vec<u8> {
        let names: Vec<String> = names.iter().map(|n| n.to_string()).collect();
        rcgen::generate_simple_self_signed(names).unwrap().cert.der().to_vec()
    }

    #[test]
    fn names_a_new_certificate_no_longer_has() {
        let old = cert(&["db.example.com", "localhost", "127.0.0.1"]);
        assert!(super::dropped_names(&old, &old).is_empty());
        assert_eq!(super::dropped_names(&old, &cert(&["localhost"])), ["db.example.com", "127.0.0.1"]);
        assert_eq!(super::dropped_names(&old, &cert(&["*.example.com", "localhost", "127.0.0.1"])), Vec::<String>::new());
        assert_eq!(super::dropped_names(&cert(&["a.b.example.com"]), &cert(&["*.example.com"])), ["a.b.example.com"]);
    }
}
