// SPDX-License-Identifier: Apache-2.0
//! OTLP SDK setup. The request paths never export synchronously.

use crate::Observe;
use opentelemetry_otlp::{MetricExporter, Protocol, SpanExporter, WithExportConfig, WithTonicConfig};
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::trace::{Sampler, SdkTracerProvider};
use std::time::Duration;

pub use opentelemetry::KeyValue;
pub use opentelemetry::metrics::{AsyncInstrument, Histogram, MeterProvider};
pub use opentelemetry_sdk::metrics::SdkMeterProvider;

#[derive(Clone, Copy)]
pub enum Transport {
    Grpc,
    Http,
}

pub struct Config {
    pub transport: Option<Transport>,
    /// A base endpoint, i.e. no `/v1/traces` or `/v1/metrics`. None uses the exporter
    /// environment (including per-signal endpoints) and its defaults.
    pub endpoint: Option<String>,
    pub ratio: f64,
    pub metrics: bool,
    pub slow: Option<Duration>,
    pub dli_log: bool,
    pub trace_health: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self { transport: None, endpoint: None, ratio: 1.0, metrics: true, slow: None, dli_log: false, trace_health: false }
    }
}

impl Config {
    pub fn from_env() -> Result<Self, String> {
        fn setting(name: &str) -> Result<Option<String>, String> {
            match std::env::var(name) {
                Ok(value) => Ok(Some(value)),
                Err(std::env::VarError::NotPresent) => Ok(None),
                Err(_) => Err(format!("{name} must be UTF-8")),
            }
        }
        fn flag(name: &str, default: bool) -> Result<bool, String> {
            match setting(name)?.as_deref() {
                None => Ok(default),
                Some("1") => Ok(true),
                Some("0") => Ok(false),
                _ => Err(format!("{name} must be 0 or 1")),
            }
        }
        let transport = match setting("OLIVIADB_OTLP")?.as_deref() {
            None | Some("off") => None,
            Some("grpc") => Some(Transport::Grpc),
            Some("http/protobuf") => Some(Transport::Http),
            _ => return Err("OLIVIADB_OTLP must be off, grpc or http/protobuf".into()),
        };
        let ratio = setting("OLIVIADB_TRACE_RATIO")?.map_or(Ok(1.0), |s| s.parse().map_err(|_| "OLIVIADB_TRACE_RATIO must be a number in [0, 1]"))?;
        let slow = setting("OLIVIADB_SLOW_REQUEST_MS")?
            .map(|s| s.parse().map(Duration::from_millis).map_err(|_| "OLIVIADB_SLOW_REQUEST_MS must be an unsigned integer"))
            .transpose()?;
        Ok(Self {
            transport,
            endpoint: None,
            ratio,
            slow,
            metrics: flag("OLIVIADB_OTLP_METRICS", true)?,
            dli_log: flag("OLIVIADB_DLI_TRACE", false)?,
            trace_health: flag("OLIVIADB_TRACE_HEALTH", false)?,
        })
    }
}

/// One set of providers per process / server. The tonic channel needs a live Tokio
/// runtime even when called by the SDK's own background worker threads.
pub struct Otlp {
    pub observe: Observe,
    pub meter_provider: Option<SdkMeterProvider>,
    tracer_provider: Option<SdkTracerProvider>,
    runtime: Option<tokio::runtime::Runtime>,
}

impl Otlp {
    pub fn start(cfg: &Config, default_service: &str) -> Result<Self, String> {
        if !(0.0..=1.0).contains(&cfg.ratio) {
            return Err("OLIVIADB_TRACE_RATIO must be a number in [0, 1]".into());
        }
        let mut this = Self {
            observe: Observe::new(None, cfg.slow, cfg.dli_log).with_trace_health(cfg.trace_health),
            meter_provider: None,
            tracer_provider: None,
            runtime: None,
        };
        let Some(transport) = cfg.transport else { return Ok(this) };
        if cfg.ratio == 0.0 && !cfg.metrics {
            return Ok(this);
        }
        if matches!(transport, Transport::Grpc) {
            this.runtime = Some(
                tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(1)
                    .thread_name("oliviadb-otlp")
                    .enable_all()
                    .build()
                    .map_err(|_| "cannot start the OTLP runtime")?,
            );
        }
        let entered = this.runtime.as_ref().map(|rt| rt.enter());
        use opentelemetry_sdk::resource::{EnvResourceDetector, ResourceDetector};
        let detected = EnvResourceDetector::new().detect();
        let name = std::env::var("OTEL_SERVICE_NAME")
            .ok()
            .filter(|s| !s.is_empty())
            .map(Into::into)
            .or_else(|| detected.get(&opentelemetry::Key::new("service.name")))
            .unwrap_or_else(|| default_service.to_owned().into());
        let resource = Resource::builder().with_attribute(KeyValue::new("service.version", env!("CARGO_PKG_VERSION"))).with_service_name(name).build();
        if cfg.ratio > 0.0 {
            let exp = match transport {
                Transport::Grpc => grpc(SpanExporter::builder().with_tonic(), cfg, "TRACES").build(),
                Transport::Http => {
                    configured(SpanExporter::builder().with_http().with_protocol(Protocol::HttpBinary), http_endpoint(cfg, "traces").as_deref()).build()
                }
            }
            .map_err(|_| "cannot configure the OTLP trace exporter (check endpoint and transport)")?;
            let sampler = Sampler::ParentBased(Box::new(Sampler::TraceIdRatioBased(cfg.ratio)));
            let provider = SdkTracerProvider::builder().with_sampler(sampler).with_resource(resource.clone()).with_batch_exporter(exp).build();
            this.observe = Observe::new(Some(&provider), cfg.slow, cfg.dli_log).with_trace_health(cfg.trace_health);
            this.tracer_provider = Some(provider);
        }
        if cfg.metrics {
            let exp = match transport {
                Transport::Grpc => grpc(MetricExporter::builder().with_tonic(), cfg, "METRICS").build(),
                Transport::Http => {
                    configured(MetricExporter::builder().with_http().with_protocol(Protocol::HttpBinary), http_endpoint(cfg, "metrics").as_deref()).build()
                }
            }
            .map_err(|_| "cannot configure the OTLP metric exporter (check endpoint and transport)")?;
            this.meter_provider = Some(SdkMeterProvider::builder().with_resource(resource).with_periodic_exporter(exp).build());
        }
        drop(entered);
        Ok(this)
    }

    pub fn flush(&self) -> Result<(), String> {
        if let Some(p) = &self.tracer_provider {
            p.force_flush().map_err(|_| "could not flush OTLP traces")?;
        }
        if let Some(p) = &self.meter_provider {
            p.force_flush().map_err(|_| "could not flush OTLP metrics")?;
        }
        Ok(())
    }
}

fn configured<B: WithExportConfig>(b: B, endpoint: Option<&str>) -> B {
    match endpoint {
        Some(endpoint) => b.with_endpoint(endpoint),
        None => b,
    }
}

fn grpc<B: WithExportConfig + WithTonicConfig>(b: B, cfg: &Config, signal: &str) -> B {
    let endpoint = cfg
        .endpoint
        .clone()
        .or_else(|| std::env::var(format!("OTEL_EXPORTER_OTLP_{signal}_ENDPOINT")).ok().filter(|s| !s.is_empty()))
        .or_else(|| std::env::var("OTEL_EXPORTER_OTLP_ENDPOINT").ok().filter(|s| !s.is_empty()));
    let b = configured(b, cfg.endpoint.as_deref());
    // The SDK handles the URL and metadata. Tonic needs trust roots enabled
    // explicitly for an HTTPS collector (not for a plaintext loopback receiver).
    if endpoint.is_some_and(|url| url.starts_with("https://")) { b.with_tls_config(tonic::transport::ClientTlsConfig::new().with_native_roots()) } else { b }
}

fn http_endpoint(cfg: &Config, signal: &str) -> Option<String> {
    cfg.endpoint.as_ref().map(|p| format!("{}/v1/{signal}", p.trim_end_matches('/')))
}

impl Drop for Otlp {
    fn drop(&mut self) {
        if let Some(p) = self.tracer_provider.take() {
            let _ = p.shutdown();
        }
        if let Some(p) = self.meter_provider.take() {
            let _ = p.shutdown();
        }
        if let Some(rt) = self.runtime.take() {
            rt.shutdown_background();
        }
    }
}
