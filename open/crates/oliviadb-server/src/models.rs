// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The built-in CPU models of the agent memory, switched on by the configuration's `models`
//! block (docs/models.md):
//!
//! ```json
//! "models": {"dir": "/models", "embedder": "bge-small-en-v1.5", "reranker": true,
//!            "guard": true, "masker": true}
//! ```
//!
//! * `dir`: where `tools/fetch-models.sh --server` put the weights (default `$OLIVIADB_MODELS`,
//!   else `~/.cache/oliviadb-models`); relative to the configuration file's directory.
//! * `embedder`: `bge-small-en-v1.5` (default; BAAI, MIT, 384 dimensions), `all-MiniLM-L6-v2`
//!   (Apache-2.0, 384 dimensions) or `lexical` (the built-in hashing embedder, no model).
//! * `reranker`: the cross-encoder ms-marco-MiniLM-L6-v2 (Apache-2.0) over the best 80 recall
//!   candidates (default true).
//! * `guard`: the prompt-injection classifier deberta-v3-base-prompt-injection-v2 (Apache-2.0)
//!   on episode text at write time (default true).
//! * `masker`: the personal-data detector (rules with checksums and dslim/bert-base-NER, MIT)
//!   as the masker of the personal-data sensitivity class (default true).
//!
//! `embedder` and `reranker` may instead be a model behind a network service, an object with a
//! `provider` (`openai` for an embedder that speaks the OpenAI embeddings API, `cohere` for a
//! reranker that speaks the Cohere rerank API: OpenAI, Cohere, a LiteLLM proxy in front of
//! Bedrock, Ollama ...); see `models_external.rs`. Such a model needs no download and no
//! `models` feature.
//!
//! Without the block the server uses the lexical embedder and no model: nothing to download,
//! nothing loaded. A block that asks for a model needs a build with the `models` feature (the
//! Docker image has it); without it the server refuses to start and says so. A model that does
//! not load (files missing, wrong checksum) stops the start with its file and the command that
//! fetches it.
//!
//! The recall index records its embedder and masker (spec memory-index.md, the marker): a store
//! written with another one is refused at start, naming `oliviadb-server memory-index reindex`.

use serde_json::Value;
use std::path::{Path, PathBuf};

/// The sentence embedder of the agent memory's recall index.
#[derive(Debug, Clone, PartialEq)]
pub enum EmbedderChoice {
    /// The built-in hashing embedder (no model; the default without a `models` block).
    Lexical,
    /// BAAI/bge-small-en-v1.5 (`dir/bge-small`).
    BgeSmall,
    /// sentence-transformers/all-MiniLM-L6-v2 (`dir/minilm`).
    MiniLm,
    /// A model behind a network service (`models_external.rs`).
    External(crate::models_external::ExternalModel),
}

impl EmbedderChoice {
    fn parse(s: &str) -> Result<EmbedderChoice, String> {
        match s {
            "lexical" => Ok(EmbedderChoice::Lexical),
            "bge-small-en-v1.5" => Ok(EmbedderChoice::BgeSmall),
            "all-MiniLM-L6-v2" => Ok(EmbedderChoice::MiniLm),
            o => Err(format!("models.embedder {o:?}: bge-small-en-v1.5, all-MiniLM-L6-v2 or lexical")),
        }
    }
}

/// The `models` block.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelsConfig {
    pub dir: PathBuf,
    pub embedder: EmbedderChoice,
    /// The built-in cross-encoder.
    pub reranker: bool,
    /// A reranker behind a network service (instead of the built-in one).
    pub external_reranker: Option<crate::models_external::ExternalModel>,
    pub guard: bool,
    pub masker: bool,
}

impl ModelsConfig {
    /// The block of a configuration (`base`: the configuration file's directory); `None`
    /// without one.
    pub fn parse(v: &Value, base: &Path) -> Result<Option<ModelsConfig>, String> {
        let m = match v {
            Value::Null => return Ok(None),
            Value::Object(m) => m,
            _ => return Err("models: an object (docs/models.md)".into()),
        };
        for k in m.keys() {
            if !["dir", "embedder", "reranker", "guard", "masker"].contains(&k.as_str()) {
                return Err(format!("models.{k}: not a setting (dir, embedder, reranker, guard, masker)"));
            }
        }
        let flag = |k: &str| -> Result<bool, String> {
            match &m.get(k) {
                None | Some(Value::Null) => Ok(true),
                Some(Value::Bool(b)) => Ok(*b),
                Some(_) => Err(format!("models.{k}: true or false")),
            }
        };
        let dir = match m.get("dir") {
            None | Some(Value::Null) => default_dir(),
            Some(Value::String(d)) if Path::new(d).is_absolute() => PathBuf::from(d),
            Some(Value::String(d)) => base.join(d),
            Some(_) => return Err("models.dir: a directory".into()),
        };
        let embedder = match m.get("embedder") {
            None | Some(Value::Null) => EmbedderChoice::BgeSmall,
            Some(Value::String(e)) => EmbedderChoice::parse(e)?,
            Some(Value::Object(o)) => EmbedderChoice::External(crate::models_external::ExternalModel::parse("embedder", o, base)?),
            Some(_) => return Err("models.embedder: a name, or an object with a provider (docs/models.md)".into()),
        };
        let (reranker, external_reranker) = match m.get("reranker") {
            Some(Value::Object(o)) => (false, Some(crate::models_external::ExternalModel::parse("reranker", o, base)?)),
            Some(Value::Bool(_)) | Some(Value::Null) | None => (flag("reranker")?, None),
            Some(_) => return Err("models.reranker: true, false, or an object with a provider (docs/models.md)".into()),
        };
        Ok(Some(ModelsConfig { dir, embedder, reranker, external_reranker, guard: flag("guard")?, masker: flag("masker")? }))
    }

    /// Whether the block asks for any model (an embedder other than `lexical`, or a switch on).
    pub fn wants_models(&self) -> bool {
        self.embedder != EmbedderChoice::Lexical || self.reranker || self.external_reranker.is_some() || self.guard || self.masker
    }

    /// Whether the block asks for a built-in model (weights in `dir`, the `models` feature).
    pub fn wants_builtin(&self) -> bool {
        matches!(self.embedder, EmbedderChoice::BgeSmall | EmbedderChoice::MiniLm) || self.reranker || self.guard || self.masker
    }

    /// One line for the start-up log: what is loaded.
    pub fn summary(&self) -> String {
        let e = match &self.embedder {
            EmbedderChoice::Lexical => "lexical".to_string(),
            EmbedderChoice::BgeSmall => "bge-small-en-v1.5".to_string(),
            EmbedderChoice::MiniLm => "all-MiniLM-L6-v2".to_string(),
            EmbedderChoice::External(x) => x.summary(),
        };
        let r = match &self.external_reranker {
            Some(x) => x.summary(),
            None => on(self.reranker).to_string(),
        };
        let from = if self.wants_builtin() { format!(" from {}", self.dir.display()) } else { String::new() };
        format!("models{from}: embedder {e}, reranker {r}, guard {}, masker {}", on(self.guard), on(self.masker))
    }
}

fn on(b: bool) -> &'static str {
    if b { "on" } else { "off" }
}

/// `$OLIVIADB_MODELS`, else `~/.cache/oliviadb-models` (as `tools/fetch-models.sh`).
pub fn default_dir() -> PathBuf {
    std::env::var_os("OLIVIADB_MODELS")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".cache/oliviadb-models"))
}

/// Puts the block's models into the agent memory's configuration: nothing without a block.
pub fn apply(models: Option<&ModelsConfig>, mc: &mut oliviadb_memory::Config) -> Result<(), String> {
    let Some(m) = models else { return Ok(()) };
    if m.wants_builtin() {
        load(m, mc)?;
    }
    external(m, mc)
}

/// The block's models behind a network service, after the built-in ones (`send_masked` uses
/// the built-in masker). The embedder is probed: an answer with another number of
/// dimensions, or a refusal (a wrong key or model), stops the start; a service that does not
/// answer now is logged, and requests that need it are refused as unavailable until it does.
fn external(m: &ModelsConfig, mc: &mut oliviadb_memory::Config) -> Result<(), String> {
    use crate::models_external::{CohereReranker, OpenAiEmbedder};
    use std::sync::Arc;
    if let EmbedderChoice::External(x) = &m.embedder {
        let e = OpenAiEmbedder::new(x, mc.masker.clone())?;
        match e.probe() {
            Ok(None) => {}
            Ok(Some(why)) => eprintln!(
                "oliviadb-server: models.embedder {} does not answer now ({why}); memory requests that need it are refused with 503 until it does",
                x.id()
            ),
            Err(why) => return Err(format!("models.embedder {}: {why}", x.id())),
        }
        mc.embedder = Arc::new(e);
    }
    if let Some(x) = &m.external_reranker {
        mc.reranker = Some(Arc::new(CohereReranker::new(x, mc.masker.clone())?));
    }
    Ok(())
}

#[cfg(not(feature = "models"))]
fn load(_: &ModelsConfig, _: &mut oliviadb_memory::Config) -> Result<(), String> {
    Err("the configuration's models block asks for built-in models, but this oliviadb-server was built without the `models` feature (cargo build --features oliviadb-server/models; the Docker image has it); remove the block, set every built-in switch off, or use models behind a service (docs/models.md)".into())
}

#[cfg(feature = "models")]
fn load(m: &ModelsConfig, mc: &mut oliviadb_memory::Config) -> Result<(), String> {
    use std::sync::Arc;
    let fail = |what: &str, e: oliviadb_models::ModelError| {
        format!(
            "models: {what} did not load from {}: {e} (fetch the weights with tools/fetch-models.sh --server {}, docs/models.md)",
            m.dir.display(),
            m.dir.display()
        )
    };
    match m.embedder {
        EmbedderChoice::Lexical | EmbedderChoice::External(_) => {}
        EmbedderChoice::BgeSmall => {
            mc.embedder = Arc::new(oliviadb_models::BgeEmbedder::load(&m.dir, "bge-small").map_err(|e| fail("the embedder bge-small-en-v1.5", e))?)
        }
        EmbedderChoice::MiniLm => mc.embedder = Arc::new(oliviadb_models::MiniLm::load(&m.dir).map_err(|e| fail("the embedder all-MiniLM-L6-v2", e))?),
    }
    if m.reranker {
        mc.reranker = Some(Arc::new(oliviadb_models::default_reranker(&m.dir).map_err(|e| fail("the reranker ms-marco-MiniLM-L6-v2", e))?));
    }
    if m.guard {
        mc.guard = Some(Arc::new(oliviadb_models::InjectionDetector::load(&m.dir).map_err(|e| fail("the injection guard", e))?));
    }
    if m.masker {
        mc.masker = Some(Arc::new(oliviadb_models::PiiDetector::load(&m.dir).map_err(|e| fail("the personal-data detector bert-base-NER", e))?));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_block_and_its_defaults() {
        let base = Path::new("/etc/oliviadb");
        assert_eq!(ModelsConfig::parse(&Value::Null, base).unwrap(), None);
        let m = ModelsConfig::parse(&json!({"dir": "models"}), base).unwrap().unwrap();
        assert_eq!(
            m,
            ModelsConfig { dir: base.join("models"), embedder: EmbedderChoice::BgeSmall, reranker: true, external_reranker: None, guard: true, masker: true }
        );
        let m = ModelsConfig::parse(&json!({"dir": "/m", "embedder": "lexical", "reranker": false, "guard": false, "masker": false}), base).unwrap().unwrap();
        assert!(!m.wants_models());
        assert_eq!(ModelsConfig::parse(&json!({"embedder": "all-MiniLM-L6-v2", "guard": false}), base).unwrap().unwrap().embedder, EmbedderChoice::MiniLm);
        for (bad, says) in [
            (json!({"embedder": "gpt"}), "models.embedder \"gpt\""),
            (json!({"rerank": true}), "models.rerank: not a setting"),
            (json!({"guard": "yes"}), "models.guard: true or false"),
            (json!("on"), "models: an object"),
        ] {
            let e = ModelsConfig::parse(&bad, base).unwrap_err();
            assert!(e.contains(says), "{e}");
        }
    }

    #[test]
    fn no_block_or_all_off_loads_nothing() {
        let mut mc = oliviadb_memory::Config::new("/tmp/x", [0; 32]);
        apply(None, &mut mc).unwrap();
        let off =
            ModelsConfig { dir: "/nowhere".into(), embedder: EmbedderChoice::Lexical, reranker: false, external_reranker: None, guard: false, masker: false };
        apply(Some(&off), &mut mc).unwrap();
        assert_eq!(mc.embedder.model_id(), oliviadb_memory::Config::new("/tmp/y", [0; 32]).embedder.model_id());
        assert!(mc.reranker.is_none() && mc.guard.is_none() && mc.masker.is_none());
    }

    /// A block asking for a model: without the feature the start is refused naming it; with
    /// the feature and no weights in `dir`, refused naming the fetch command.
    #[test]
    fn a_model_that_cannot_load_stops_the_start() {
        let mut mc = oliviadb_memory::Config::new("/tmp/x", [0; 32]);
        let m = ModelsConfig {
            dir: "/nonexistent-models".into(),
            embedder: EmbedderChoice::BgeSmall,
            reranker: false,
            external_reranker: None,
            guard: false,
            masker: false,
        };
        let e = apply(Some(&m), &mut mc).unwrap_err();
        if cfg!(feature = "models") {
            assert!(e.contains("fetch-models.sh --server /nonexistent-models"), "{e}");
        } else {
            assert!(e.contains("`models` feature"), "{e}");
        }
    }
}
