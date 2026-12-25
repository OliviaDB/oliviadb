// SPDX-License-Identifier: Apache-2.0
//! Whom an entry of `dli.views` and `dli.programs.grants` is for. An entry names a tenant and a
//! principal. An entry that names a principal only (the form before 0.6.11) is bound to one
//! tenant when the configuration names exactly one (every API key, and with a `jwt` block its
//! `default_tenant`), and grants nothing otherwise.

use crate::auth::{ApiKey, JwtConfig};
use std::cell::RefCell;
use std::collections::BTreeSet;

/// The tenant of the old-form entries and why, or why there is none.
pub(crate) fn bound_tenant(keys: &[ApiKey], jwt: Option<&JwtConfig>) -> Result<(String, &'static str), String> {
    let mut tenants: BTreeSet<&str> = keys.iter().map(|k| k.identity.tenant.as_str()).collect();
    if let Some(j) = jwt {
        let Some(t) = j.default_tenant.as_deref() else { return Err("jwt has no default_tenant (a token names its own tenant)".into()) };
        tenants.insert(t);
    }
    let by = if jwt.is_some() { "every API key and jwt.default_tenant name it" } else { "every API key names it" };
    match tenants.len() {
        1 => Ok((tenants.into_iter().next().unwrap_or_default().to_string(), by)),
        0 => Err("no API key names a tenant".into()),
        _ => {
            let what = if jwt.is_some() { "API keys and jwt.default_tenant name" } else { "API keys name" };
            Err(format!("{what} tenants {}", tenants.into_iter().collect::<Vec<_>>().join(" and ")))
        }
    }
}

thread_local! {
    static BOUND: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Set while a request that may reach the DL/I system is handled on this thread.
pub(crate) struct Scope(Option<String>);

impl Drop for Scope {
    fn drop(&mut self) {
        BOUND.set(self.0.take());
    }
}

/// Takes the tenant of the old-form entries from the identities in force now, for this request.
pub(crate) fn enter(app: &crate::App) -> Scope {
    let now = bound_tenant(&app.api_keys(), app.auth.jwt.as_ref()).ok().map(|(t, _)| t);
    Scope(BOUND.replace(now))
}

/// Whether the old-form entries are for `tenant`. Outside [`enter`] they are for nobody.
pub(crate) fn bound_is(tenant: &str) -> bool {
    BOUND.with_borrow(|b| b.as_deref() == Some(tenant))
}

/// One line for each old-form entry: what it is bound to or why it grants nothing, and the form
/// to write. `entry`: its name in the configuration, the principal and its value as JSON.
pub(crate) fn notices(bound: &Result<(String, &'static str), String>, entries: &[(&'static str, String, String)]) -> Vec<String> {
    entries
        .iter()
        .map(|(section, principal, value)| {
            let principal_json = serde_json::Value::from(principal.as_str());
            let (what, tenant) = match bound {
                Ok((t, why)) => (format!("bound to tenant {t}, because {why}"), t.as_str()),
                Err(why) => (format!("grants nothing, because {why}"), "TENANT"),
            };
            // The image and the chart write these entries from variables (docs/docker.md).
            let image = match bound {
                Err(_) if section.starts_with("dli.") => " (in the container image and the Helm chart: set OLIVIADB_DLI_TENANT)",
                _ => "",
            };
            let member = section.rsplit('.').next().unwrap_or(section);
            let tenant = serde_json::Value::from(tenant);
            format!("{section}.{principal} names no tenant: {what}; write \"{member}\": {{{tenant}: {{{principal_json}: {value}}}}}{image}")
        })
        .collect()
}
