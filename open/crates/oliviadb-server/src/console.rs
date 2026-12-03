// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The read-only web console (`GET /console`): a static page and its script, served
//! without credentials because they hold no data. Everything the page shows it fetches
//! with the key the operator types in (kept in the tab's session storage only), through
//! the authenticated routes and their policies: `/v1/data/catalog`, `/v1/path` (trees,
//! segments decoded by their layouts, `as_of` a source time), `/v1/admin/stats` and
//! `/v1/admin/check` (admin profile). It only reads: no route it calls writes.

use crate::{Body, full};
use hyper::Response;

const INDEX: &str = include_str!("../console/index.html");
const APP_JS: &str = include_str!("../console/app.js");
const APP_CSS: &str = include_str!("../console/app.css");

/// The console's files, with a policy that lets the page load only its own script and
/// style and talk only to this server.
pub fn asset(path: &str) -> Response<Body> {
    let (ct, body) = match path {
        "/console/app.js" => ("text/javascript; charset=utf-8", APP_JS),
        "/console/app.css" => ("text/css; charset=utf-8", APP_CSS),
        _ => ("text/html; charset=utf-8", INDEX),
    };
    Response::builder()
        .status(200)
        .header("content-type", ct)
        .header("cache-control", "no-cache")
        .header("content-security-policy", "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self' data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'")
        .header("x-content-type-options", "nosniff")
        .header("referrer-policy", "no-referrer")
        .body(full(body))
        .unwrap()
}
