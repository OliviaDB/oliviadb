// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The protocols of `bench/protocols` beside HTTP and the native protocol: the Redis facade
//! (RESP2 over TLS, `--redis ADDR`), and MCP as JSON-RPC `tools/call` requests on `POST /mcp`
//! (the HTTP transport of the server; headers as `oliviadb-server/src/mcp.rs` checks them).

use serde_json::{Value, json};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

/// MCP's protocol revision the server serves (`oliviadb_mcp::PROTOCOL`).
pub const MCP_PROTOCOL: &str = "2026-07-28";

/// The body and headers of one `tools/call` request.
pub fn mcp_call(id: u64, name: &str, args: Value) -> (Value, Vec<(&'static str, String)>) {
    let body = json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
                      "params": {"name": name, "arguments": args, "_meta": {"io.modelcontextprotocol/protocolVersion": MCP_PROTOCOL}}});
    let headers = vec![("mcp-protocol-version", MCP_PROTOCOL.to_string()), ("mcp-method", "tools/call".to_string()), ("mcp-name", name.to_string())];
    (body, headers)
}

/// The tool's result, or the error of the JSON-RPC answer or of the tool.
pub fn mcp_result(v: Value) -> Result<Value, String> {
    if let Some(e) = v.get("error") {
        return Err(format!("MCP error: {e}"));
    }
    let r = v.get("result").cloned().ok_or_else(|| format!("MCP answer without a result: {v}"))?;
    if r["isError"] == json!(true) {
        return Err(format!("MCP tool error: {r}"));
    }
    Ok(r)
}

type Tls = tokio_rustls::client::TlsStream<crate::wire::Counted<tokio::net::TcpStream>>;

/// A RESP2 connection to the Redis facade, authenticated with the API key.
pub struct Resp {
    r: BufReader<tokio::io::ReadHalf<Tls>>,
    w: tokio::io::WriteHalf<Tls>,
}

/// A RESP reply as far as the benchmark needs it (the values show in error messages).
#[allow(dead_code)]
#[derive(Debug)]
pub enum Reply {
    Ok(String),
    Err(String),
    Int(i64),
    Bulk(Option<Vec<u8>>),
    Array(Option<Vec<Reply>>),
}

impl Resp {
    pub async fn connect(addr: &str, key: &str, tls: Arc<rustls::ClientConfig>) -> Result<Resp, String> {
        let s = tokio::net::TcpStream::connect(addr).await.map_err(|e| format!("connect {addr}: {e}"))?;
        s.set_nodelay(true).ok();
        let name = rustls::pki_types::ServerName::try_from("localhost").unwrap();
        let s = tokio_rustls::TlsConnector::from(tls).connect(name, crate::wire::Counted(s)).await.map_err(|e| format!("TLS {addr}: {e}"))?;
        let (r, w) = tokio::io::split(s);
        let mut c = Resp { r: BufReader::new(r), w };
        match c.cmd(&[b"AUTH", key.as_bytes()]).await? {
            Reply::Ok(_) => Ok(c),
            o => Err(format!("AUTH: {o:?}")),
        }
    }

    /// One command and its reply.
    pub async fn cmd(&mut self, args: &[&[u8]]) -> Result<Reply, String> {
        let mut b = format!("*{}\r\n", args.len()).into_bytes();
        for a in args {
            b.extend_from_slice(format!("${}\r\n", a.len()).as_bytes());
            b.extend_from_slice(a);
            b.extend_from_slice(b"\r\n");
        }
        self.w.write_all(&b).await.map_err(|e| e.to_string())?;
        self.read().await
    }

    fn read(&mut self) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Reply, String>> + Send + '_>> {
        Box::pin(async move {
            let mut line = String::new();
            if self.r.read_line(&mut line).await.map_err(|e| e.to_string())? == 0 {
                return Err("the Redis facade closed the connection".into());
            }
            let line = line.trim_end_matches(['\r', '\n']);
            let (t, rest) = line.split_at(1);
            let n = || rest.parse::<i64>().map_err(|_| format!("a malformed reply {line:?}"));
            Ok(match t {
                "+" => Reply::Ok(rest.to_string()),
                "-" => Reply::Err(rest.to_string()),
                ":" => Reply::Int(n()?),
                "$" if n()? < 0 => Reply::Bulk(None),
                "$" => {
                    let mut b = vec![0u8; n()? as usize + 2];
                    self.r.read_exact(&mut b).await.map_err(|e| e.to_string())?;
                    b.truncate(b.len() - 2);
                    Reply::Bulk(Some(b))
                }
                "*" if n()? < 0 => Reply::Array(None),
                "*" => {
                    let mut v = vec![];
                    for _ in 0..n()? {
                        v.push(self.read().await?);
                    }
                    Reply::Array(Some(v))
                }
                _ => return Err(format!("a reply of type {t:?}")),
            })
        })
    }
}
