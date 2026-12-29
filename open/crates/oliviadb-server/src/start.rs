// SPDX-License-Identifier: Apache-2.0
//! What a parsed configuration does to a server, for every binary that serves one from a
//! [`Config`] (`oliviadb-server` and the Enterprise servers). A binary that copies settings by
//! hand drifts: a setting read and not applied is a protection the operator believes in and does
//! not have. A new setting of the server goes here.

use crate::config::Config;
use crate::{AccessProfiles, App};
use oliviadb_memory::Config as MemConfig;
use oliviadb_memory::crypto::KeyStore;

/// The file an orderly stop leaves in the data directory (OliviaDB/oliviadb#296): it tells the
/// next start that the write-ahead log it replays comes from a stop the server chose, not from
/// kill -9 or a power cut.
fn clean_marker(dir: &std::path::Path) -> std::path::PathBuf {
    dir.join("clean-shutdown")
}

/// Take the marker away, and make that durable: one that came back after a power cut would
/// call the next unclean stop an orderly one. `false` when there was none.
pub fn take_clean_marker(dir: &std::path::Path) -> bool {
    if std::fs::remove_file(clean_marker(dir)).is_err() {
        return false;
    }
    let synced = dir.to_str().map(|d| oliviadb_core::vfs::Vfs::sync_dir(&oliviadb_core::vfs::OsVfs, d));
    if let Some(Err(e)) = synced {
        crate::elog!("oliviadb-server: cannot sync {} after removing the clean-shutdown marker: {e}", dir.display());
    }
    true
}

/// What the orderly-stop marker holds: the version that stopped and the time (Unix ms), so the
/// next start can tell that something else changed the directory since (#296). Written by the
/// signal-driven stop, which exists on Unix only, and by a refused start.
pub fn clean_marker_text(trees: &serde_json::Value) -> String {
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    format!("{{\"version\":\"{}\",\"stopped_unix_ms\":{ms},\"trees\":{trees}}}\n", env!("CARGO_PKG_VERSION"))
}

/// The configuration's settings of the agent memory: compression, caches, recall index, models
/// and matching.
pub fn memory_settings(cfg: &Config, mc: &mut MemConfig) -> Result<(), String> {
    cfg.table_compression()?;
    mc.cache_bytes = cfg.cache_bytes;
    mc.node = cfg.process_node();
    if let Some(b) = cfg.recall_index_bytes {
        mc.index_budget_bytes = b;
    }
    crate::models::apply(cfg.models.as_ref(), mc)?;
    cfg.memory_matching.apply(mc);
    Ok(())
}

/// The agent memory's configuration of a server configuration whose memory is in `cfg.dir`:
/// the directory, the master key, the upgrade guard and [`memory_settings`].
pub fn memory_config(cfg: &Config) -> Result<MemConfig, String> {
    // The data directory holds the master key: created 0700 whatever the umask.
    if let Some(w) = oliviadb_core::vfs::open_to_others(&cfg.dir) {
        crate::elog!("oliviadb-server: WARNING: {w}");
    }
    oliviadb_memory::crypto::private_dir(&cfg.dir).map_err(|e| e.to_string())?;
    let master = KeyStore::master_from_file(&cfg.dir.join("master.key")).map_err(|e| format!("master key: {e}"))?;
    let mut mc = MemConfig::new(cfg.dir.join("memory"), master);
    // A directory of an earlier version is upgraded only when the operator asked for it; the
    // backup that is the way back is made before the mark is raised, or the start fails with
    // the mark untouched (docs/upgrade-0.5.md).
    oliviadb_ops::upgrade::require_asked(&cfg.dir, cfg.upgrade_format)?;
    oliviadb_ops::upgrade::prepare(&cfg.dir, cfg.upgrade_backup.as_deref(), cfg.upgrade_without_backup, &mut |l| crate::elog!("oliviadb-server: {l}"))?;
    mc.allow_format_upgrade = true;
    memory_settings(cfg, &mut mc)?;
    Ok(mc)
}

/// The settings of the server's `App`, apart from its listeners: limits, what MCP offers, the
/// proposals, the audit log and how it fails, and the access profiles (`access`: from
/// [`Config::access_profiles`], which carries `txn_limits` and `cross_txn`). `master` is the key
/// the digest of redacted proposal text is derived from.
pub fn configure(mut app: App, cfg: &Config, access: Option<AccessProfiles>, master: Option<&[u8; 32]>) -> Result<App, String> {
    app.core.set_watch_limits(cfg.watch_limits.clone());
    app.core.set_confirm_base(&format!("{}/v1/admin/confirmations/", cfg.public_url));
    if cfg.stream_limits.max_per_principal > cfg.stream_limits.max_total {
        crate::elog!(
            "oliviadb-server: warning: stream_limits: max_per_principal ({}) is above max_total ({}); the per-principal limit can never be reached",
            cfg.stream_limits.max_per_principal,
            cfg.stream_limits.max_total
        );
    }
    app.streams = cfg.stream_limits.clone();
    app.watch_interval = cfg.change_interval;
    app.http = cfg.http_limits.clone();
    app.mcp_data = cfg.mcp_data;
    app.mcp_tools = cfg.mcp_tools.clone();
    app.mcp_data_off = cfg.mcp_data_off.iter().cloned().collect();
    app.proposals = cfg.proposals;
    app.audit_proposal_redacted = cfg.audit_proposal_redacted;
    if cfg.audit_proposal_redacted {
        // The digest key of redacted proposal text: derived from the master key, so it is stable
        // across restarts and is not in the audit log (OliviaDB/oliviadb#598).
        let master = master.ok_or("audit_proposal_text: redacted needs the master key")?;
        app.audit_digest_key = oliviadb_memory::crypto::hmac(master, b"oliviadb audit proposal text digest");
    }
    app.memory_query = cfg.memory_query.clone();
    app.mcp_origin = crate::mcp::origin_from_public_url(&cfg.public_url);
    if let Some(p) = &cfg.audit_log {
        app = match p.as_os_str() == "stdout" {
            true => app.with_audit(Box::new(std::io::stdout())),
            false => app.with_audit_file(p).map_err(|e| format!("{}: {e}", p.display()))?,
        }
        .with_audit_fail_closed(cfg.audit_fail_closed);
    } else if cfg.audit_fail_closed {
        return Err("audit_fail: closed needs an audit_log".into());
    }
    if let Some(ap) = access {
        for w in ap.warnings() {
            crate::elog!("oliviadb-server: warning: schema: {w} (served as it is; `oliviadb schema check` refuses this in a new schema)");
        }
        app = app.with_profiles(ap);
    }
    Ok(app)
}
