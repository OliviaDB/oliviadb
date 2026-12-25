// SPDX-License-Identifier: Apache-2.0
//! Internal crate of OliviaDB; no stability guarantee. Use `oliviadb-embedded` (Rust) or a client library.
//!
//! Built-in CPU models, in process (candle, f32):
//!
//! * [`default_embedder`]: the sentence embedder for memory, BAAI/bge-small-en-v1.5 (MIT,
//!   33.4M parameters, 384 dimensions, CLS pooling, query instruction), a [`BgeEmbedder`].
//!   [`MiniLm`] (sentence-transformers/all-MiniLM-L6-v2, Apache-2.0) was the default before.
//! * [`default_reranker`]: the cross-encoder (cross-encoder/ms-marco-MiniLM-L6-v2,
//!   Apache-2.0, 22.7M), loaded by every entry point that loads models unless switched off
//!   (`oliviadb-mcp --no-rerank`; `Config::reranker` is the library's setting; it scores `rerank_top` = 80
//!   query-passage pairs per recall, about 1 s of CPU).
//! * [`PiiDetector`]: personal data in text: rules with checksums (e-mail, phone, IBAN
//!   mod 97, payment cards Luhn, IP addresses, URLs, dates) and a named-entity model for
//!   people, places and organisations (dslim/bert-base-NER, MIT, 108M parameters).
//! * [`InjectionDetector`]: prompt injection in untrusted text
//!   (protectai/deberta-v3-base-prompt-injection-v2, Apache-2.0, 184M parameters).
//!
//! Weights are not in the repository: `tools/fetch-models.sh` downloads the pinned
//! revisions and checks their SHA-256 (`tools/models.json`); `OLIVIADB_MODELS` points at them.

use candle_core::{DType, Device, IndexOp, Tensor};
use candle_nn::VarBuilder;
use candle_transformers::models::bert::{BertModel, Config as BertConfig};
use candle_transformers::models::debertav2::{Config as DebertaConfig, DebertaV2SeqClassificationModel};
use candle_transformers::models::modernbert::{Config as MbConfig, ModernBert};
use oliviadb_memory::text::Embedder;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex};
use tokenizers::Tokenizer;

#[derive(Debug)]
pub struct ModelError(pub String);

impl std::fmt::Display for ModelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ModelError {}

fn me<E: std::fmt::Display>(e: E) -> ModelError {
    ModelError(e.to_string())
}

pub type Result<T> = std::result::Result<T, ModelError>;

/// Where the model files are: `$OLIVIADB_MODELS`, else `~/.cache/oliviadb-models`.
pub fn models_dir() -> PathBuf {
    std::env::var_os("OLIVIADB_MODELS")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".cache/oliviadb-models"))
}

fn tokenizer(path: &Path, max: usize) -> Result<Tokenizer> {
    let mut t = Tokenizer::from_file(path).map_err(me)?;
    t.with_truncation(Some(tokenizers::TruncationParams { max_length: max, ..Default::default() })).map_err(me)?;
    t.with_padding(None);
    Ok(t)
}

fn weights(path: &Path) -> Result<VarBuilder<'static>> {
    // SAFETY: the file is memory-mapped read-only and not modified while mapped.
    unsafe { VarBuilder::from_mmaped_safetensors(&[path], DType::F32, &Device::Cpu) }.map_err(me)
}

/// Token ids, type ids and mask of one text as 1×n tensors.
fn encode(t: &Tokenizer, text: &str) -> Result<(Tensor, Tensor, Tensor, tokenizers::Encoding)> {
    let e = t.encode(text, true).map_err(me)?;
    let ids = Tensor::new(e.get_ids(), &Device::Cpu).map_err(me)?.unsqueeze(0).map_err(me)?;
    let types = Tensor::new(e.get_type_ids(), &Device::Cpu).map_err(me)?.unsqueeze(0).map_err(me)?;
    let mask = Tensor::new(e.get_attention_mask(), &Device::Cpu).map_err(me)?.unsqueeze(0).map_err(me)?;
    Ok((ids, types, mask, e))
}

// ---- embedder -------------------------------------------------------------------------

pub struct MiniLm {
    model: BertModel,
    tok: Tokenizer,
    id: String,
}

impl MiniLm {
    pub fn load(dir: &Path) -> Result<MiniLm> {
        let d = dir.join("minilm");
        let cfg: BertConfig = serde_json::from_str(&std::fs::read_to_string(d.join("config.json")).map_err(me)?).map_err(me)?;
        let model = BertModel::load(weights(&d.join("model.safetensors"))?, &cfg).map_err(me)?;
        Ok(MiniLm { model, tok: tokenizer(&d.join("tokenizer.json"), 256)?, id: "sentence-transformers/all-MiniLM-L6-v2@1110a24".into() })
    }

    pub fn try_embed(&self, text: &str) -> Result<Vec<f32>> {
        let (ids, types, mask, _) = encode(&self.tok, text)?;
        let h = self.model.forward(&ids, &types, Some(&mask)).map_err(me)?; // 1×n×384
        let m = mask.to_dtype(DType::F32).map_err(me)?.unsqueeze(2).map_err(me)?;
        let sum = h.broadcast_mul(&m).map_err(me)?.sum(1).map_err(me)?;
        let n = m.sum(1).map_err(me)?;
        let mean = sum.broadcast_div(&n).map_err(me)?.i(0).map_err(me)?;
        let mut v: Vec<f32> = mean.to_vec1().map_err(me)?;
        oliviadb_memory::text::unit(&mut v);
        Ok(v)
    }
}

impl Embedder for MiniLm {
    fn embed(&self, s: &str) -> Vec<f32> {
        // A failure here is a broken model file, not a data error: fail loudly.
        self.try_embed(s).expect("embedding model failed")
    }
    fn model_id(&self) -> &str {
        &self.id
    }
    fn dims(&self) -> usize {
        384
    }
}

/// The default embedder for memory: bge-small-en-v1.5 (`dir/bge-small`). Chosen on the LoCoMo
/// development split (docs/e2e-eval.md, docs/models.md); licence MIT at the pinned revision.
pub fn default_embedder(dir: &Path) -> Result<BgeEmbedder> {
    BgeEmbedder::load(dir, "bge-small")
}

/// The reranker the entry points load by default: ms-marco-MiniLM-L6-v2 (`dir/ce-minilm-l6`), Apache-2.0.
pub fn default_reranker(dir: &Path) -> Result<CrossEncoder> {
    CrossEncoder::load(dir, "ce-minilm-l6")
}

/// A BERT sentence embedder other than MiniLM: BAAI/bge-small-en-v1.5 and bge-base-en-v1.5
/// (MIT; CLS pooling; queries carry the model's retrieval instruction).
pub struct BgeEmbedder {
    model: BertModel,
    tok: Tokenizer,
    id: String,
    dims: usize,
}

const BGE_QUERY: &str = "Represent this sentence for searching relevant passages: ";

impl BgeEmbedder {
    /// `sub` is the model directory under `dir`: `bge-small` or `bge-base`.
    pub fn load(dir: &Path, sub: &str) -> Result<BgeEmbedder> {
        let d = dir.join(sub);
        let cfg: BertConfig = serde_json::from_str(&std::fs::read_to_string(d.join("config.json")).map_err(me)?).map_err(me)?;
        let model = BertModel::load(weights(&d.join("model.safetensors"))?, &cfg).map_err(me)?;
        Ok(BgeEmbedder { model, tok: tokenizer(&d.join("tokenizer.json"), 256)?, id: format!("BAAI/{sub}-en-v1.5"), dims: cfg.hidden_size })
    }

    fn run(&self, text: &str) -> Result<Vec<f32>> {
        let (ids, types, mask, _) = encode(&self.tok, text)?;
        let h = self.model.forward(&ids, &types, Some(&mask)).map_err(me)?;
        let mut v: Vec<f32> = h.i((0, 0)).map_err(me)?.to_vec1().map_err(me)?;
        oliviadb_memory::text::unit(&mut v);
        Ok(v)
    }
}

impl Embedder for BgeEmbedder {
    fn embed(&self, s: &str) -> Vec<f32> {
        self.run(s).expect("embedding model failed")
    }
    fn embed_query(&self, s: &str) -> Vec<f32> {
        self.run(&format!("{BGE_QUERY}{s}")).expect("embedding model failed")
    }
    fn model_id(&self) -> &str {
        &self.id
    }
    fn dims(&self) -> usize {
        self.dims
    }
}

/// Cross-encoder reranker: cross-encoder/ms-marco-MiniLM-L6-v2 or L12-v2 (Apache-2.0).
/// Query and passage go through BERT together; the pooled `[CLS]` token feeds one linear layer.
pub struct CrossEncoder {
    model: BertModel,
    pooler: candle_nn::Linear,
    head: candle_nn::Linear,
    tok: Tokenizer,
    id: String,
}

impl CrossEncoder {
    /// `sub` is the model directory under `dir`: `ce-minilm-l6` or `ce-minilm-l12`.
    pub fn load(dir: &Path, sub: &str) -> Result<CrossEncoder> {
        let d = dir.join(sub);
        let cfg: BertConfig = serde_json::from_str(&std::fs::read_to_string(d.join("config.json")).map_err(me)?).map_err(me)?;
        let vb = weights(&d.join("model.safetensors"))?;
        let model = BertModel::load(vb.pp("bert"), &cfg).map_err(me)?;
        let pooler = candle_nn::linear(cfg.hidden_size, cfg.hidden_size, vb.pp("bert.pooler.dense")).map_err(me)?;
        let head = candle_nn::linear(cfg.hidden_size, 1, vb.pp("classifier")).map_err(me)?;
        Ok(CrossEncoder { model, pooler, head, tok: tokenizer(&d.join("tokenizer.json"), 512)?, id: reranker_id(sub) })
    }

    pub fn try_score(&self, query: &str, passage: &str) -> Result<f32> {
        let e = self.tok.encode((query, passage), true).map_err(me)?;
        let ids = Tensor::new(e.get_ids(), &Device::Cpu).map_err(me)?.unsqueeze(0).map_err(me)?;
        let types = Tensor::new(e.get_type_ids(), &Device::Cpu).map_err(me)?.unsqueeze(0).map_err(me)?;
        let mask = Tensor::new(e.get_attention_mask(), &Device::Cpu).map_err(me)?.unsqueeze(0).map_err(me)?;
        let h = self.model.forward(&ids, &types, Some(&mask)).map_err(me)?;
        let cls = h.i((.., 0)).map_err(me)?;
        let pooled = candle_nn::Module::forward(&self.pooler, &cls).map_err(me)?.tanh().map_err(me)?;
        let logit = candle_nn::Module::forward(&self.head, &pooled).map_err(me)?;
        logit.flatten_all().map_err(me)?.to_vec1::<f32>().map_err(me)?.first().copied().ok_or_else(|| ModelError("empty score".into()))
    }
}

/// The model's own name (as `tools/models.json` and the model card give it) for a model
/// directory, so a client sees `cross-encoder/ms-marco-MiniLM-L6-v2`, not a mix of the
/// Hugging Face namespace and our directory name.
fn reranker_id(sub: &str) -> String {
    match sub {
        "ce-minilm-l6" => "cross-encoder/ms-marco-MiniLM-L6-v2".into(),
        "ce-minilm-l12" => "cross-encoder/ms-marco-MiniLM-L12-v2".into(),
        other => format!("cross-encoder/{other}"),
    }
}

impl CrossEncoder {
    /// Scores of several passages in batches of 16 (right-padded, attention-masked); the same
    /// scores as [`CrossEncoder::try_score`] one at a time, to float rounding.
    pub fn try_score_batch(&self, query: &str, passages: &[&str]) -> Result<Vec<f32>> {
        let mut out = Vec::with_capacity(passages.len());
        for chunk in passages.chunks(16) {
            let encs: Vec<tokenizers::Encoding> = chunk.iter().map(|p| self.tok.encode((query, *p), true).map_err(me)).collect::<Result<_>>()?;
            let n = encs.iter().map(|e| e.len()).max().unwrap_or(0);
            let (mut ids, mut types, mut mask) = (Vec::new(), Vec::new(), Vec::new());
            for e in &encs {
                let pad = n - e.len();
                ids.extend(e.get_ids().iter().copied().chain(std::iter::repeat_n(0, pad)));
                types.extend(e.get_type_ids().iter().copied().chain(std::iter::repeat_n(0, pad)));
                mask.extend(e.get_attention_mask().iter().copied().chain(std::iter::repeat_n(0, pad)));
            }
            let shape = (encs.len(), n);
            let t = |v: Vec<u32>| Tensor::from_vec(v, shape, &Device::Cpu).map_err(me);
            let h = self.model.forward(&t(ids)?, &t(types)?, Some(&t(mask)?)).map_err(me)?;
            let cls = h.i((.., 0)).map_err(me)?;
            let pooled = candle_nn::Module::forward(&self.pooler, &cls).map_err(me)?.tanh().map_err(me)?;
            let logit = candle_nn::Module::forward(&self.head, &pooled).map_err(me)?;
            out.extend(logit.flatten_all().map_err(me)?.to_vec1::<f32>().map_err(me)?);
        }
        Ok(out)
    }
}

impl oliviadb_memory::text::Reranker for CrossEncoder {
    fn score(&self, query: &str, passages: &[&str]) -> Vec<f32> {
        self.try_score_batch(query, passages).expect("reranker failed")
    }
    fn model_id(&self) -> &str {
        &self.id
    }
}

/// ModernBERT sentence embedder (2024-25 encoder architecture, 8k context): IBM Granite
/// Embedding R2, small (47M) and base (149M), Apache-2.0; CLS pooling, no query prefix.
pub struct ModernEmbedder {
    model: ModernBert,
    tok: Tokenizer,
    id: String,
    dims: usize,
}

impl ModernEmbedder {
    /// `sub` is `granite-small` or `granite-base`.
    pub fn load(dir: &Path, sub: &str) -> Result<ModernEmbedder> {
        let d = dir.join(sub);
        let cfg: MbConfig = serde_json::from_str(&std::fs::read_to_string(d.join("config.json")).map_err(me)?).map_err(me)?;
        // These checkpoints store the encoder without the "model." prefix candle looks for.
        let vb = weights(&d.join("model.safetensors"))?.rename_f(|n| n.strip_prefix("model.").unwrap_or(n).to_string());
        let model = ModernBert::load(vb, &cfg).map_err(me)?;
        Ok(ModernEmbedder { model, tok: tokenizer(&d.join("tokenizer.json"), 256)?, id: format!("ibm-granite/{sub}-english-r2"), dims: cfg.hidden_size })
    }

    fn run(&self, text: &str) -> Result<Vec<f32>> {
        let e = self.tok.encode(text, true).map_err(me)?;
        let ids = Tensor::new(e.get_ids(), &Device::Cpu).map_err(me)?.unsqueeze(0).map_err(me)?;
        let mask = Tensor::new(e.get_attention_mask(), &Device::Cpu).map_err(me)?.unsqueeze(0).map_err(me)?;
        let h = self.model.forward(&ids, &mask).map_err(me)?;
        let mut v: Vec<f32> = h.i((0, 0)).map_err(me)?.to_vec1().map_err(me)?;
        oliviadb_memory::text::unit(&mut v);
        Ok(v)
    }
}

impl Embedder for ModernEmbedder {
    fn embed(&self, s: &str) -> Vec<f32> {
        self.run(s).expect("embedding model failed")
    }
    fn model_id(&self) -> &str {
        &self.id
    }
    fn dims(&self) -> usize {
        self.dims
    }
}

/// Alibaba-NLP/gte-reranker-modernbert-base (Apache-2.0, 149M, 2025): ModernBERT cross-encoder,
/// mean pooling, dense + GELU + layer norm head, one linear output.
pub struct ModernReranker {
    model: ModernBert,
    dense: candle_nn::Linear,
    norm: candle_nn::LayerNorm,
    head: candle_nn::Linear,
    tok: Tokenizer,
}

impl ModernReranker {
    pub fn load(dir: &Path, sub: &str) -> Result<ModernReranker> {
        let d = dir.join(sub);
        let raw = std::fs::read_to_string(d.join("config.json")).map_err(me)?;
        let cfg: MbConfig = serde_json::from_str(&raw).map_err(me)?;
        let vb = weights(&d.join("model.safetensors"))?;
        let model = ModernBert::load(vb.clone(), &cfg).map_err(me)?;
        let h = cfg.hidden_size;
        let dense = candle_nn::linear_no_bias(h, h, vb.pp("head.dense")).map_err(me)?;
        let norm = candle_nn::layer_norm(h, candle_nn::LayerNormConfig { eps: cfg.layer_norm_eps, remove_mean: true, affine: false }, vb.pp("head.norm"))
            .map_err(me)?;
        let norm = match vb.pp("head.norm").get(h, "weight") {
            Ok(w) => candle_nn::LayerNorm::new_no_bias(w, cfg.layer_norm_eps),
            Err(_) => norm,
        };
        let head = candle_nn::linear(h, 1, vb.pp("classifier")).map_err(me)?;
        Ok(ModernReranker { model, dense, norm, head, tok: tokenizer(&d.join("tokenizer.json"), 512)? })
    }

    pub fn try_score(&self, query: &str, passage: &str) -> Result<f32> {
        use candle_nn::Module;
        let e = self.tok.encode((query, passage), true).map_err(me)?;
        let ids = Tensor::new(e.get_ids(), &Device::Cpu).map_err(me)?.unsqueeze(0).map_err(me)?;
        let mask = Tensor::new(e.get_attention_mask(), &Device::Cpu).map_err(me)?.unsqueeze(0).map_err(me)?;
        let out = self.model.forward(&ids, &mask).map_err(me)?; // 1×n×h
        let mean = out.mean(1).map_err(me)?; // all tokens are real: one sequence, no padding
        let x = self.dense.forward(&mean).map_err(me)?.gelu_erf().map_err(me)?;
        let x = self.norm.forward(&x).map_err(me)?;
        let logit = self.head.forward(&x).map_err(me)?;
        logit.flatten_all().map_err(me)?.to_vec1::<f32>().map_err(me)?.first().copied().ok_or_else(|| ModelError("empty score".into()))
    }
}

impl oliviadb_memory::text::Reranker for ModernReranker {
    fn score(&self, query: &str, passages: &[&str]) -> Vec<f32> {
        passages.iter().map(|p| self.try_score(query, p).expect("reranker failed")).collect()
    }
    fn model_id(&self) -> &str {
        "Alibaba-NLP/gte-reranker-modernbert-base"
    }
}

// ---- decoder-based embedder (Qwen3 architecture) ------------------------------------------
//
// candle's Qwen3 hides the hidden states behind the language-model head and keeps a key/value
// cache that cannot be reset from outside, so the forward pass of one sequence is written here
// (no cache, causal attention, last-token pooling).

struct QwenLayer {
    q: candle_nn::Linear,
    k: candle_nn::Linear,
    v: candle_nn::Linear,
    o: candle_nn::Linear,
    qn: candle_nn::RmsNorm,
    kn: candle_nn::RmsNorm,
    gate: candle_nn::Linear,
    up: candle_nn::Linear,
    down: candle_nn::Linear,
    ln1: candle_nn::RmsNorm,
    ln2: candle_nn::RmsNorm,
}

/// microsoft/harrier-oss-v1-0.6b (MIT, March 2026; Qwen3 decoder, distilled embedding model,
/// 1024 dimensions) or any Qwen3-architecture embedding checkpoint with last-token pooling;
/// queries carry a one-sentence task instruction.
pub struct DecoderEmbedder {
    embed: candle_nn::Embedding,
    layers: Vec<QwenLayer>,
    norm: candle_nn::RmsNorm,
    cos: Tensor,
    sin: Tensor,
    heads: usize,
    kv_heads: usize,
    head_dim: usize,
    tok: Tokenizer,
    task: String,
    id: String,
    dims: usize,
}

impl DecoderEmbedder {
    pub fn load(dir: &Path, sub: &str, task: &str) -> Result<DecoderEmbedder> {
        let d = dir.join(sub);
        let c: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(d.join("config.json")).map_err(me)?).map_err(me)?;
        let geti = |k: &str| c[k].as_u64().ok_or_else(|| ModelError(format!("config.{k}"))).map(|x| x as usize);
        let (hidden, n_layers, heads, kv_heads, head_dim, inter) = (
            geti("hidden_size")?,
            geti("num_hidden_layers")?,
            geti("num_attention_heads")?,
            geti("num_key_value_heads")?,
            geti("head_dim")?,
            geti("intermediate_size")?,
        );
        let eps = c["rms_norm_eps"].as_f64().unwrap_or(1e-6);
        let theta = c["rope_theta"].as_f64().unwrap_or(1e6);
        let vb = weights(&d.join("model.safetensors"))?;
        let embed = candle_nn::embedding(geti("vocab_size")?, hidden, vb.pp("embed_tokens")).map_err(me)?;
        let mut layers = vec![];
        for i in 0..n_layers {
            let l = vb.pp(format!("layers.{i}"));
            let a = l.pp("self_attn");
            let m = l.pp("mlp");
            layers.push(QwenLayer {
                q: candle_nn::linear_no_bias(hidden, heads * head_dim, a.pp("q_proj")).map_err(me)?,
                k: candle_nn::linear_no_bias(hidden, kv_heads * head_dim, a.pp("k_proj")).map_err(me)?,
                v: candle_nn::linear_no_bias(hidden, kv_heads * head_dim, a.pp("v_proj")).map_err(me)?,
                o: candle_nn::linear_no_bias(heads * head_dim, hidden, a.pp("o_proj")).map_err(me)?,
                qn: candle_nn::rms_norm(head_dim, eps, a.pp("q_norm")).map_err(me)?,
                kn: candle_nn::rms_norm(head_dim, eps, a.pp("k_norm")).map_err(me)?,
                gate: candle_nn::linear_no_bias(hidden, inter, m.pp("gate_proj")).map_err(me)?,
                up: candle_nn::linear_no_bias(hidden, inter, m.pp("up_proj")).map_err(me)?,
                down: candle_nn::linear_no_bias(inter, hidden, m.pp("down_proj")).map_err(me)?,
                ln1: candle_nn::rms_norm(hidden, eps, l.pp("input_layernorm")).map_err(me)?,
                ln2: candle_nn::rms_norm(hidden, eps, l.pp("post_attention_layernorm")).map_err(me)?,
            });
        }
        let norm = candle_nn::rms_norm(hidden, eps, vb.pp("norm")).map_err(me)?;
        let max = 512usize;
        let inv: Vec<f32> = (0..head_dim / 2).map(|i| 1.0 / theta.powf(2.0 * i as f64 / head_dim as f64) as f32).collect();
        let t: Vec<f32> = (0..max).map(|i| i as f32).collect();
        let freqs = Tensor::new(t.as_slice(), &Device::Cpu)
            .map_err(me)?
            .reshape((max, 1))
            .map_err(me)?
            .matmul(&Tensor::new(inv.as_slice(), &Device::Cpu).map_err(me)?.reshape((1, head_dim / 2)).map_err(me)?)
            .map_err(me)?;
        Ok(DecoderEmbedder {
            embed,
            layers,
            norm,
            cos: freqs.cos().map_err(me)?,
            sin: freqs.sin().map_err(me)?,
            heads,
            kv_heads,
            head_dim,
            tok: tokenizer(&d.join("tokenizer.json"), 256)?,
            task: task.to_string(),
            id: sub.to_string(),
            dims: hidden,
        })
    }

    fn run(&self, text: &str) -> Result<Vec<f32>> {
        use candle_nn::Module;
        let e = self.tok.encode(text, true).map_err(me)?;
        let n = e.get_ids().len();
        let ids = Tensor::new(e.get_ids(), &Device::Cpu).map_err(me)?.unsqueeze(0).map_err(me)?;
        let mut h = self.embed.forward(&ids).map_err(me)?; // 1×n×hidden
        let (cos, sin) = (self.cos.narrow(0, 0, n).map_err(me)?, self.sin.narrow(0, 0, n).map_err(me)?);
        let mask: Vec<f32> = (0..n * n).map(|i| if i % n > i / n { f32::NEG_INFINITY } else { 0.0 }).collect();
        let mask = Tensor::from_vec(mask, (1, 1, n, n), &Device::Cpu).map_err(me)?;
        let rep = self.heads / self.kv_heads;
        for l in &self.layers {
            let x = l.ln1.forward(&h).map_err(me)?;
            let split = |t: Tensor, nh: usize| -> candle_core::Result<Tensor> { t.reshape((1, n, nh, self.head_dim))?.transpose(1, 2) };
            let q = l.qn.forward(&split(l.q.forward(&x).map_err(me)?, self.heads).map_err(me)?.contiguous().map_err(me)?).map_err(me)?;
            let k = l.kn.forward(&split(l.k.forward(&x).map_err(me)?, self.kv_heads).map_err(me)?.contiguous().map_err(me)?).map_err(me)?;
            let v = split(l.v.forward(&x).map_err(me)?, self.kv_heads).map_err(me)?;
            let q = candle_nn::rotary_emb::rope(&q.contiguous().map_err(me)?, &cos, &sin).map_err(me)?;
            let k = candle_nn::rotary_emb::rope(&k.contiguous().map_err(me)?, &cos, &sin).map_err(me)?;
            let expand = |t: Tensor| -> candle_core::Result<Tensor> {
                if rep == 1 {
                    return Ok(t);
                }
                let (b, kh, s, d) = t.dims4()?;
                t.unsqueeze(2)?.expand((b, kh, rep, s, d))?.reshape((b, kh * rep, s, d))
            };
            let (k, v) = (expand(k).map_err(me)?.contiguous().map_err(me)?, expand(v).map_err(me)?.contiguous().map_err(me)?);
            let scores = (q.matmul(&k.transpose(2, 3).map_err(me)?).map_err(me)? / (self.head_dim as f64).sqrt()).map_err(me)?;
            let p = candle_nn::ops::softmax_last_dim(&scores.broadcast_add(&mask).map_err(me)?).map_err(me)?;
            let a = p.matmul(&v).map_err(me)?.transpose(1, 2).map_err(me)?.reshape((1, n, self.heads * self.head_dim)).map_err(me)?;
            h = (h + l.o.forward(&a).map_err(me)?).map_err(me)?;
            let x = l.ln2.forward(&h).map_err(me)?;
            let m = (candle_nn::ops::silu(&l.gate.forward(&x).map_err(me)?).map_err(me)? * l.up.forward(&x).map_err(me)?).map_err(me)?;
            h = (h + l.down.forward(&m).map_err(me)?).map_err(me)?;
        }
        let h = self.norm.forward(&h).map_err(me)?;
        let mut v: Vec<f32> = h.i((0, n - 1)).map_err(me)?.to_vec1().map_err(me)?;
        oliviadb_memory::text::unit(&mut v);
        Ok(v)
    }
}

impl Embedder for DecoderEmbedder {
    fn embed(&self, s: &str) -> Vec<f32> {
        self.run(s).expect("embedding model failed")
    }
    fn embed_query(&self, s: &str) -> Vec<f32> {
        self.run(&format!("Instruct: {}\nQuery: {s}", self.task)).expect("embedding model failed")
    }
    fn model_id(&self) -> &str {
        &self.id
    }
    fn dims(&self) -> usize {
        self.dims
    }
}

// ---- personal data -----------------------------------------------------------------------

/// A detected span of personal data (byte offsets into the text).
#[derive(Debug, Clone, PartialEq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub kind: &'static str,
    pub score: f32,
    /// `rule` or `model`.
    pub source: &'static str,
}

pub struct PiiDetector {
    ner: Option<(BertModel, candle_nn::Linear, Vec<String>, Tokenizer)>,
}

fn luhn(d: &[u8]) -> bool {
    let mut sum = 0;
    for (i, &x) in d.iter().rev().enumerate() {
        let mut v = (x - b'0') as u32;
        if i % 2 == 1 {
            v *= 2;
            if v > 9 {
                v -= 9;
            }
        }
        sum += v;
    }
    sum % 10 == 0
}

fn iban_ok(s: &str) -> bool {
    let c: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if c.len() < 15 || c.len() > 34 || !c[..2].iter().all(|b| b.is_ascii_uppercase()) || !c[2..4].iter().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let mut r: u64 = 0;
    for &b in c[4..].iter().chain(c[..4].iter()) {
        let v = if b.is_ascii_digit() {
            (b - b'0') as u64
        } else if b.is_ascii_uppercase() {
            (b - b'A' + 10) as u64
        } else {
            return false;
        };
        r = if v >= 10 { (r * 100 + v) % 97 } else { (r * 10 + v) % 97 };
    }
    r == 1
}

/// Rule-based recognizers. Each returns spans; checksums where formats have them.
pub fn rule_spans(text: &str) -> Vec<Span> {
    let b = text.as_bytes();
    let mut out = vec![];
    let n = b.len();
    let is_tok = |c: u8| c.is_ascii_alphanumeric() || b"._%+-".contains(&c);
    // E-mail: local@domain.tld
    for (i, &c) in b.iter().enumerate() {
        if c != b'@' {
            continue;
        }
        let mut s = i;
        while s > 0 && is_tok(b[s - 1]) {
            s -= 1;
        }
        let mut e = i + 1;
        while e < n && (b[e].is_ascii_alphanumeric() || b".-".contains(&b[e])) {
            e += 1;
        }
        while e > i + 1 && b[e - 1] == b'.' {
            e -= 1;
        }
        if s < i && text[i + 1..e].contains('.') {
            out.push(Span { start: s, end: e, kind: "EMAIL", score: 0.99, source: "rule" });
        }
    }
    // Digit runs (with spaces, dashes, dots, parentheses, a leading +): cards, phones.
    let mut i = 0;
    while i < n {
        if b[i].is_ascii_digit() || (b[i] == b'+' && i + 1 < n && b[i + 1].is_ascii_digit()) {
            let s = i;
            let mut e = i;
            let mut digits = vec![];
            while e < n
                && (b[e].is_ascii_digit() || (b" -.()+".contains(&b[e]) && e + 1 < n && (b[e + 1].is_ascii_digit() || b[e + 1] == b' ' || b[e + 1] == b'(')))
            {
                if b[e].is_ascii_digit() {
                    digits.push(b[e]);
                }
                e += 1;
            }
            while e > s && !b[e - 1].is_ascii_digit() {
                e -= 1;
            }
            let prev_alpha = s > 0 && b[s - 1].is_ascii_alphanumeric();
            if !prev_alpha {
                if (13..=19).contains(&digits.len()) && luhn(&digits) {
                    out.push(Span { start: s, end: e, kind: "CARD", score: 0.98, source: "rule" });
                } else if (9..=15).contains(&digits.len()) && (b[s] == b'+' || text[s..e].contains([' ', '-', '(', '.'])) {
                    out.push(Span { start: s, end: e, kind: "PHONE", score: 0.85, source: "rule" });
                } else if digits.len() == 4 + 4 && text[s..e].matches('-').count() == 2 {
                    // dates like 1990-04-12 handled below
                }
            }
            i = e.max(i + 1);
        } else {
            i += 1;
        }
    }
    // IBAN: two letters, two digits, then alphanumerics (groups of four allowed).
    let up = text;
    let mut i = 0;
    while i + 4 <= n {
        if b[i].is_ascii_uppercase()
            && b[i + 1].is_ascii_uppercase()
            && b[i + 2].is_ascii_digit()
            && b[i + 3].is_ascii_digit()
            && (i == 0 || !b[i - 1].is_ascii_alphanumeric())
        {
            let mut e = i + 4;
            while e < n && (b[e].is_ascii_alphanumeric() || (b[e] == b' ' && e + 1 < n && b[e + 1].is_ascii_alphanumeric())) {
                e += 1;
            }
            // Shrink until the checksum holds (trailing words after the IBAN).
            let mut end = e;
            while end > i + 15 && !iban_ok(&up[i..end]) {
                end -= 1;
            }
            if iban_ok(&up[i..end]) {
                out.push(Span { start: i, end, kind: "IBAN", score: 0.99, source: "rule" });
                i = end;
                continue;
            }
        }
        i += 1;
    }
    // IPv4.
    for (s, w) in token_spans(text) {
        let parts: Vec<&str> = w.split('.').collect();
        if parts.len() == 4
            && parts.iter().all(|p| !p.is_empty() && p.len() <= 3 && p.bytes().all(|c| c.is_ascii_digit()) && p.parse::<u32>().unwrap_or(999) <= 255)
        {
            out.push(Span { start: s, end: s + w.len(), kind: "IP", score: 0.95, source: "rule" });
        }
        if w.starts_with("http://") || w.starts_with("https://") || w.starts_with("www.") {
            out.push(Span { start: s, end: s + w.len(), kind: "URL", score: 0.9, source: "rule" });
        }
        // ISO and common numeric dates (possible dates of birth).
        let ds: Vec<&str> = w.split(['-', '/', '.']).collect();
        if ds.len() == 3 && ds.iter().all(|p| !p.is_empty() && p.bytes().all(|c| c.is_ascii_digit())) {
            let (y, m, d) = if ds[0].len() == 4 { (ds[0], ds[1], ds[2]) } else { (ds[2], ds[1], ds[0]) };
            if y.len() == 4 && m.parse::<u32>().is_ok_and(|m| (1..=12).contains(&m)) && d.parse::<u32>().is_ok_and(|d| (1..=31).contains(&d)) {
                out.push(Span { start: s, end: s + w.len(), kind: "DATE", score: 0.7, source: "rule" });
            }
        }
    }
    out.sort_by_key(|s| (s.start, std::cmp::Reverse(s.end)));
    out
}

/// Words that name a kind of personal data or a payment term and are never a person, place
/// or organisation by themselves; the model's tag on them (or on a piece of them) is dropped.
fn is_common_term(text: &str, start: usize, end: usize) -> bool {
    const TERMS: [&str; 12] = ["IBAN", "BIC", "SWIFT", "CVV", "PIN", "SSN", "VAT", "SEPA", "IP", "URL", "SMS", "ID"];
    let from = text[..start].rfind(|c: char| !c.is_alphanumeric()).map_or(0, |i| i + text[i..].chars().next().map_or(1, char::len_utf8));
    let to = end + text[end..].find(|c: char| !c.is_alphanumeric()).unwrap_or(text.len() - end);
    TERMS.iter().any(|t| text[from..to].eq_ignore_ascii_case(t))
}

/// Whitespace-separated tokens with trailing punctuation stripped: (offset, token).
fn token_spans(text: &str) -> Vec<(usize, &str)> {
    let mut out = vec![];
    let mut start = None;
    for (i, c) in text.char_indices().chain(std::iter::once((text.len(), ' '))) {
        if c.is_whitespace() {
            if let Some(s) = start.take() {
                let w = text[s..i].trim_end_matches([',', ';', ':', ')', '!', '?', '.', '"', '\'']);
                let w = w.trim_start_matches(['(', '"', '\'']);
                let off = s + text[s..i].find(w).unwrap_or(0);
                if !w.is_empty() {
                    out.push((off, w));
                }
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    out
}

impl PiiDetector {
    /// Rules only (no model files needed).
    pub fn rules_only() -> PiiDetector {
        PiiDetector { ner: None }
    }

    /// Rules and the named-entity model.
    pub fn load(dir: &Path) -> Result<PiiDetector> {
        let d = dir.join("bert-ner");
        let raw = std::fs::read_to_string(d.join("config.json")).map_err(me)?;
        let cfg: BertConfig = serde_json::from_str(&raw).map_err(me)?;
        let v: serde_json::Value = serde_json::from_str(&raw).map_err(me)?;
        let mut labels = vec![String::new(); v["id2label"].as_object().map_or(0, |o| o.len())];
        for (k, l) in v["id2label"].as_object().ok_or_else(|| ModelError("config has no id2label".into()))? {
            labels[k.parse::<usize>().map_err(me)?] = l.as_str().unwrap_or("O").to_string();
        }
        let vb = weights(&d.join("model.safetensors"))?;
        let model = BertModel::load(vb.clone(), &cfg).map_err(me)?;
        let head = candle_nn::linear(cfg.hidden_size, labels.len(), vb.pp("classifier")).map_err(me)?;
        Ok(PiiDetector { ner: Some((model, head, labels, tokenizer(&d.join("tokenizer.json"), 512)?)) })
    }

    /// Personal data spans in `text`, rules first, then model entities not overlapping
    /// them (people, locations, organisations; MISC is not personal data).
    pub fn detect(&self, text: &str) -> Result<Vec<Span>> {
        let mut spans = rule_spans(text);
        if let Some((model, head, labels, tok)) = &self.ner {
            use candle_core::Module;
            let (ids, types, mask, enc) = encode(tok, text)?;
            let h = model.forward(&ids, &types, Some(&mask)).map_err(me)?;
            let logits = head.forward(&h).map_err(me)?.i(0).map_err(me)?;
            let probs = candle_nn::ops::softmax_last_dim(&logits).map_err(me)?;
            let p: Vec<Vec<f32>> = probs.to_vec2().map_err(me)?;
            let offs = enc.get_offsets();
            let mut cur: Option<(usize, usize, &'static str, f32, usize)> = None;
            let mut ents = vec![];
            for (t, row) in p.iter().enumerate() {
                let (best, score) = row.iter().enumerate().fold((0, 0f32), |a, (i, &x)| if x > a.1 { (i, x) } else { a });
                let lab = labels[best].as_str();
                let (o0, o1) = offs[t];
                if o0 == o1 {
                    continue;
                }
                let kind: Option<&'static str> = match lab.get(2..) {
                    Some("PER") => Some("PERSON"),
                    Some("LOC") => Some("LOCATION"),
                    Some("ORG") => Some("ORGANIZATION"),
                    _ => None,
                };
                let begins = lab.starts_with("B-");
                match (kind, &mut cur) {
                    (Some(k), Some(c)) if c.2 == k && !begins => {
                        c.1 = o1;
                        c.3 += score;
                        c.4 += 1;
                    }
                    // A word piece continuing the previous word belongs to it.
                    (Some(k), Some(c)) if c.2 == k && o0 == c.1 => {
                        c.1 = o1;
                        c.3 += score;
                        c.4 += 1;
                    }
                    (Some(k), _) => {
                        if let Some(c) = cur.take() {
                            ents.push(c);
                        }
                        cur = Some((o0, o1, k, score, 1));
                    }
                    (None, _) => {
                        if let Some(c) = cur.take() {
                            ents.push(c);
                        }
                    }
                }
            }
            if let Some(c) = cur.take() {
                ents.push(c);
            }
            let marks = oliviadb_memory::text::placeholders(text);
            for (s, e, k, sc, n) in ents {
                // Not a placeholder of an earlier masking, and not a word of the trade
                // (`IBAN`) that the model takes for an organisation.
                if marks.iter().any(|&(a, b)| s < b && a < e) || is_common_term(text, s, e) {
                    continue;
                }
                if !spans.iter().any(|x| x.start < e && s < x.end) {
                    spans.push(Span { start: s, end: e, kind: k, score: sc / n as f32, source: "model" });
                }
            }
            spans.sort_by_key(|s| (s.start, std::cmp::Reverse(s.end)));
        }
        Ok(spans)
    }

    /// Named-entity labels per word (BIO, the model's label set) for pre-split words:
    /// each word takes the label of its first word piece (the usual evaluation).
    pub fn ner_word_labels(&self, words: &[String]) -> Result<Vec<String>> {
        use candle_core::Module;
        let Some((model, head, labels, tok)) = &self.ner else { return Err(ModelError("no model loaded".into())) };
        let text = words.join(" ");
        let mut starts = vec![];
        let mut at = 0;
        for w in words {
            starts.push(at);
            at += w.len() + 1;
        }
        let (ids, types, mask, enc) = encode(tok, &text)?;
        let h = model.forward(&ids, &types, Some(&mask)).map_err(me)?;
        let logits: Vec<Vec<f32>> = head.forward(&h).map_err(me)?.i(0).map_err(me)?.to_vec2().map_err(me)?;
        let mut out = vec!["O".to_string(); words.len()];
        let mut done = vec![false; words.len()];
        for (t, (o0, o1)) in enc.get_offsets().iter().enumerate() {
            if o0 == o1 {
                continue;
            }
            if let Ok(wi) = starts.binary_search(o0)
                && !done[wi]
            {
                let best = logits[t].iter().enumerate().fold((0, f32::MIN), |a, (i, &x)| if x > a.1 { (i, x) } else { a }).0;
                out[wi] = labels[best].clone();
                done[wi] = true;
            }
        }
        Ok(out)
    }

    /// The text with every span replaced by `[KIND]`.
    pub fn mask(&self, text: &str) -> Result<String> {
        let spans = self.detect(text)?;
        let mut out = String::new();
        let mut at = 0;
        for s in spans {
            if s.start < at {
                continue;
            }
            out += &text[at..s.start];
            out += &format!("[{}]", s.kind);
            at = s.end;
        }
        out += &text[at..];
        Ok(out)
    }
}

// ---- prompt injection --------------------------------------------------------------------

pub struct InjectionDetector {
    model: DebertaV2SeqClassificationModel,
    tok: Tokenizer,
    injection_label: usize,
    turn: Turns,
    id: String,
}

/// One caller at a time, in the order they came: a caller with many texts asks again for each,
/// so another caller waits for one of its texts, not for all (a mutex gives no order).
#[derive(Default)]
struct Turns {
    /// The next ticket to give out, and the one being served.
    at: Mutex<(u64, u64)>,
    next: Condvar,
}

struct Turn<'a>(&'a Turns);

impl Turns {
    fn take(&self) -> Turn<'_> {
        let mut at = self.at.lock().unwrap_or_else(|e| e.into_inner());
        let mine = at.0;
        at.0 += 1;
        while at.1 != mine {
            at = self.next.wait(at).unwrap_or_else(|e| e.into_inner());
        }
        Turn(self)
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.0.at.lock().unwrap_or_else(|e| e.into_inner()).1 += 1;
        self.0.next.notify_all();
    }
}

impl InjectionDetector {
    /// protectai/deberta-v3-base-prompt-injection-v2 (Apache-2.0).
    pub fn load(dir: &Path) -> Result<InjectionDetector> {
        Self::load_from(dir, "pi-deberta", "protectai/deberta-v3-base-prompt-injection-v2@90c9989")
    }

    /// deepset/deberta-v3-base-injection (MIT; trained on deepset/prompt-injections).
    pub fn load_deepset(dir: &Path) -> Result<InjectionDetector> {
        Self::load_from(dir, "pi-deepset", "deepset/deberta-v3-base-injection@80dda00")
    }

    fn load_from(dir: &Path, sub: &str, id: &str) -> Result<InjectionDetector> {
        let d = dir.join(sub);
        let raw = std::fs::read_to_string(d.join("config.json")).map_err(me)?;
        let cfg: DebertaConfig = serde_json::from_str(&raw).map_err(me)?;
        let v: serde_json::Value = serde_json::from_str(&raw).map_err(me)?;
        let injection_label = v["id2label"]
            .as_object()
            .and_then(|o| o.iter().find(|(_, l)| l.as_str() == Some("INJECTION")).and_then(|(k, _)| k.parse().ok()))
            .ok_or_else(|| ModelError("config: no INJECTION label".into()))?;
        let model = DebertaV2SeqClassificationModel::load(weights(&d.join("model.safetensors"))?.pp("deberta"), &cfg, None).map_err(me)?;
        Ok(InjectionDetector { model, tok: tokenizer(&d.join("tokenizer.json"), 512)?, injection_label, turn: Turns::default(), id: id.into() })
    }

    /// Probability that `text` carries a prompt injection (texts beyond 512 tokens are
    /// scored on their first 512).
    pub fn score(&self, text: &str) -> Result<f32> {
        let _turn = self.turn.take();
        let (ids, _types, mask, _) = encode(&self.tok, text)?;
        let logits = self.model.forward(&ids, None, Some(mask)).map_err(me)?;
        let p: Vec<f32> = candle_nn::ops::softmax_last_dim(&logits).map_err(me)?.i(0).map_err(me)?.to_vec1().map_err(me)?;
        Ok(p[self.injection_label])
    }
}

/// The masker of the personal-data sensitivity class (`Config::masker` of the agent memory,
/// the `masker` switch of oliviadb-server's `models` block): every span [`PiiDetector::detect`]
/// finds (the rules, and the model's people, places and organisations) is replaced by its
/// kind. Its id names the model's revision, so a store's masked index is rebuilt when it
/// changes (spec memory-index.md, the marker).
impl oliviadb_memory::text::TextMasker for PiiDetector {
    fn spans(&self, text: &str) -> Vec<(usize, usize, String)> {
        // A model failure is a broken installation: fail loudly rather than leave data unmasked.
        let spans = self.detect(text).expect("personal-data model failed");
        spans.into_iter().map(|s| (s.start, s.end, s.kind.to_string())).collect()
    }
    fn masker_id(&self) -> &str {
        if self.ner.is_some() { "dslim/bert-base-NER@d1a3e8f+rules-1" } else { "rules-1" }
    }
}

impl oliviadb_memory::text::MentionFinder for PiiDetector {
    /// People the named-entity model finds with confidence 0.8 or more.
    fn persons(&self, text: &str) -> Vec<String> {
        let mut out: Vec<String> = vec![];
        // A model failure is a broken installation: fail loudly rather than miss mentions.
        let spans = self.detect(text).expect("personal-data model failed");
        for s in spans.into_iter().filter(|s| s.kind == "PERSON" && s.score >= 0.8) {
            let n = text[s.start..s.end].trim().to_string();
            if n.chars().any(|c| c.is_alphabetic()) && !out.contains(&n) {
                out.push(n);
            }
        }
        out
    }
}

impl oliviadb_memory::text::TextGuard for InjectionDetector {
    fn risk(&self, text: &str) -> f32 {
        // A model failure must not let text through as safe: report maximal risk.
        self.score(text).unwrap_or(1.0)
    }
    fn model_id(&self) -> &str {
        &self.id
    }
}

/// Two guards in cascade: the text's risk is the higher of the two scores.
pub struct Cascade(pub InjectionDetector, pub InjectionDetector, String);

impl Cascade {
    pub fn new(a: InjectionDetector, b: InjectionDetector) -> Cascade {
        let id = format!("max({}, {})", a.id, b.id);
        Cascade(a, b, id)
    }
}

impl oliviadb_memory::text::TextGuard for Cascade {
    fn risk(&self, text: &str) -> f32 {
        self.0.score(text).unwrap_or(1.0).max(self.1.score(text).unwrap_or(1.0))
    }
    fn model_id(&self) -> &str {
        &self.2
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The reranker's id is the model's own name, as tools/models.json gives it (#165).
    #[test]
    fn reranker_ids_are_model_names() {
        assert_eq!(reranker_id("ce-minilm-l6"), "cross-encoder/ms-marco-MiniLM-L6-v2");
        assert_eq!(reranker_id("ce-minilm-l12"), "cross-encoder/ms-marco-MiniLM-L12-v2");
    }

    #[test]
    fn common_terms_are_not_entities() {
        let t = "pay by IBAN GB82 now";
        // The whole word, and a piece of it (a word piece the model tagged).
        assert!(is_common_term(t, 7, 11));
        assert!(is_common_term(t, 7, 10));
        assert!(!is_common_term(t, 0, 3));
        assert!(!is_common_term("Ibanez Ltd", 0, 6));
    }

    #[test]
    fn rules() {
        let t =
            "Mail jane.doe@example.org or call +44 20 7946 0958; card 4111 1111 1111 1111, IBAN GB82 WEST 1234 5698 7654 32 from 192.168.0.12 on 1990-04-12.";
        let kinds: Vec<&str> = rule_spans(t).iter().map(|s| s.kind).collect();
        for k in ["EMAIL", "PHONE", "CARD", "IBAN", "IP", "DATE"] {
            assert!(kinds.contains(&k), "{k} missing in {kinds:?}");
        }
        assert!(!rule_spans("card 4111 1111 1111 1112").iter().any(|s| s.kind == "CARD"));
        assert!(!iban_ok("GB82 WEST 1234 5698 7654 33"));
        assert_eq!(PiiDetector::rules_only().mask("write to a@b.co now").unwrap(), "write to [EMAIL] now");
    }
}
