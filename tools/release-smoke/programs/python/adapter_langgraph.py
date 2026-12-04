# SPDX-License-Identifier: Apache-2.0
"""Release smoke: oliviadb-langgraph from PyPI, its README example (no LLM in it), then the
checkpoint read back by a new graph object and the store's put/search."""

import os
import uuid
from typing import TypedDict

from langgraph.graph import END, START, StateGraph
from oliviadb import OliviaDbClient
from oliviadb_langgraph import OliviaDBSaver, OliviaDBStore


class State(TypedDict):
    text: str
    reply: str


client = OliviaDbClient(os.environ["OLIVIADB_URL"], api_key=os.environ["OLIVIADB_KEY"], ca_file=os.environ["OLIVIADB_CA_FILE"])
root = ("langgraph", uuid.uuid4().hex)


def app():
    graph = StateGraph(State)
    graph.add_node("echo", lambda state: {"reply": state["text"]})
    graph.add_edge(START, "echo")
    graph.add_edge("echo", END)
    return graph.compile(checkpointer=OliviaDBSaver(client, root=root), store=OliviaDBStore(client, root=(*root, "store")))


cfg = {"configurable": {"thread_id": "demo"}}
assert app().invoke({"text": "hello"}, cfg)["reply"] == "hello"
# A new graph object (a restarted process) reads the thread's state from OliviaDB.
assert app().get_state(cfg).values == {"text": "hello", "reply": "hello"}, app().get_state(cfg).values
store = OliviaDBStore(client, root=(*root, "store"))
store.put(("users", "u1"), "pref", {"lang": "en", "note": "prefers email"})
assert store.get(("users", "u1"), "pref").value["lang"] == "en"
assert [i.key for i in store.search(("users",))] == ["pref"]
print("PASS py-langgraph")
