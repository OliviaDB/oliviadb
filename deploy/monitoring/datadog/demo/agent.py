# SPDX-License-Identifier: Apache-2.0
"""A small support agent whose data live in OliviaDB, traced with OpenTelemetry. The "model" is a
script, so no API key of a model provider is needed. Each turn is one trace: the application's
span, then the server's spans of every request, down to the storage.

A turn uses the three ways an agent reaches the database: an MCP tool (recall), the native
protocol (the customer's record) and the LangGraph store (what it learnt about the user).

    . "$DEMO/env.sh" && python agent.py
"""

from __future__ import annotations

import functools
import json
import os
import ssl
import urllib.request
from typing import Any, TypedDict

from langgraph.graph import END, START, StateGraph
from langgraph.store.base import BaseStore
from oliviadb import OliviaDbClient, otel_traceparent
from oliviadb.native import NativeClient
from oliviadb_langgraph import OliviaDBStore
from opentelemetry import trace
from opentelemetry.exporter.otlp.proto.http.trace_exporter import OTLPSpanExporter
from opentelemetry.sdk.resources import Resource
from opentelemetry.sdk.trace import TracerProvider
from opentelemetry.sdk.trace.export import BatchSpanProcessor

MCP_VERSION = "2026-07-28"


class State(TypedDict):
    said: str
    reply: str


def tracing(service: str) -> TracerProvider:
    provider = TracerProvider(resource=Resource.create({"service.name": service}))
    provider.add_span_processor(BatchSpanProcessor(OTLPSpanExporter()))
    trace.set_tracer_provider(provider)
    return provider


def client() -> OliviaDbClient:
    # `otel_traceparent` hands the current span to the server with each request.
    return OliviaDbClient(
        os.environ["OLIVIADB_SERVER_URL"],
        api_key=os.environ["OLIVIADB_API_KEY"],
        ca_file=os.environ["OLIVIADB_CA"],
        traceparent=otel_traceparent,
    )


def native() -> NativeClient:
    db = NativeClient.connect_tls(
        "localhost", int(os.environ["OLIVIADB_NATIVE_PORT"]), "token", os.environ["OLIVIADB_API_KEY"],
        ca_file=os.environ["OLIVIADB_CA"],
    )
    return db.observe(traceparent=otel_traceparent)


@functools.cache
def trust() -> ssl.SSLContext:
    return ssl.create_default_context(cafile=os.environ["OLIVIADB_CA"])


def http(method: str, path: str, body: Any = None, headers: dict[str, str] | None = None, key: str | None = None) -> Any:
    """One HTTPS request with the current trace context."""
    sent = {"Authorization": "Bearer " + (key or os.environ["OLIVIADB_API_KEY"]), **(headers or {})}
    if traceparent := otel_traceparent():
        sent["traceparent"] = traceparent
    if body is not None:
        sent["Content-Type"] = "application/json"
    request = urllib.request.Request(
        os.environ["OLIVIADB_SERVER_URL"] + path, None if body is None else json.dumps(body).encode(), sent, method=method
    )
    with urllib.request.urlopen(request, context=trust()) as answer:
        return json.load(answer)


def mcp(tool: str, arguments: dict[str, Any]) -> Any:
    meta = {"io.modelcontextprotocol/protocolVersion": MCP_VERSION}
    message = {"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"_meta": meta, "name": tool, "arguments": arguments}}
    headers = {"mcp-protocol-version": MCP_VERSION, "mcp-method": "tools/call", "mcp-name": tool}
    return http("POST", "/mcp", message, headers)["result"]


def agent(db: OliviaDbClient, records: NativeClient):
    def turn(state: State, *, store: BaseStore) -> State:
        text = state["said"]
        mcp("memory_recall", {"query": text, "budget": 500})
        if text.lower().startswith("i live in "):
            city = text[10:].strip(". ")
            store.put(("users", "u1"), "city", {"city": city})
            records.write("PATCH", "Customer/u1", {"fields": {"city": city}})
            mcp("memory_remember", {"thread": "u1", "text": text, "step_id": "city"})
            return {"said": text, "reply": "Noted."}
        record = records.get("Customer/u1", {"tree": "true"})
        records.write("POST", "Customer/u1/Ticket/T1", {"fields": {"subject": text}}, idempotency_key="T1")
        city = record.to_json(False)["fields"].get("city")
        return {"said": text, "reply": f"You live in {city}." if city else "I don't know yet."}

    graph = StateGraph(State)
    graph.add_node("turn", turn)
    graph.add_edge(START, "turn")
    graph.add_edge("turn", END)
    return graph.compile(store=OliviaDBStore(db, root=["demo"]))


def main() -> None:
    db, records = client(), native()
    app = agent(db, records)
    # Before the first traced turn: the customer exists and the connections are open, as they
    # would be in a running application.
    records.write("POST", "Customer/u1", {"fields": {"city": "?"}}, idempotency_key="u1")
    db.state_get(["demo"], "none")
    provider = tracing("support-agent")
    tracer = trace.get_tracer("demo")
    for said in ["I live in Lisbon.", "Where do I live?"]:
        with tracer.start_as_current_span("agent turn") as span:
            print(said, "->", app.invoke({"said": said, "reply": ""})["reply"])
            print("  trace id", format(span.get_span_context().trace_id, "032x"))
    provider.shutdown()


if __name__ == "__main__":
    main()
