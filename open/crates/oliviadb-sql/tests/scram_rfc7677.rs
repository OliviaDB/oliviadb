// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! SCRAM-SHA-256 against the published test vector of RFC 7677 section 3 (user "user",
//! password "pencil"): the password is the RFC's, not a credential of this project.

use oliviadb_sql::wire::{Scram, Verifier, unb64};

#[test]
fn scram_exchange_of_rfc_7677() {
    // RFC 7677 section 3: user "user", password "pencil".
    let salt = unb64("W22ZaJ0SNY7soEsUEjb6gQ==").unwrap();
    let v = Verifier::from_password("pencil", &salt, 4096);
    let s = Scram::start(v.clone(), "n,,n=user,r=rOprNGfwEbeRWgbNEkqO", "%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0").unwrap();
    assert_eq!(s.server_first(), "r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,s=W22ZaJ0SNY7soEsUEjb6gQ==,i=4096");
    let fin = s.finish("c=biws,r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,p=dHzbZapWIk4jUhN+Ute9ytag9zjfMHgsqmmiz7AndVQ=").unwrap();
    assert_eq!(fin, "v=6rriTRBi23WpRR/wtup+mMhUZUn/dB5nLTJRsjl95G4=");
    assert!(s.finish("c=biws,r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,p=AHzbZapWIk4jUhN+Ute9ytag9zjfMHgsqmmiz7AndVQ=").is_err());
    assert_eq!(Verifier::parse(&v.text()), Some(v));
}
