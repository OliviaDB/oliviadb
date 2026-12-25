# SPDX-License-Identifier: Apache-2.0
"""Release smoke: oliviadb-agent-framework from PyPI. The README's agent with the package
example's local stand-in chat client (no LLM): history kept per session and read by a new
agent object, long-term memory recalled into the instructions."""

from __future__ import annotations

import asyncio
import os
import uuid
from collections.abc import Mapping, Sequence
from typing import Any

from agent_framework import Agent, BaseChatClient, ChatResponse, Message
from oliviadb import OliviaDbClient
from oliviadb_agent_framework import OliviaDBHistoryProvider, OliviaDBMemoryProvider


class EchoMemoryClient(BaseChatClient):
    async def _get(self, messages: Sequence[Message], options: Mapping[str, Any]) -> ChatResponse:
        system = "\n".join([m.text for m in messages if m.role == "system" and m.text] + [str(options.get("instructions") or "")])
        # 0.7.0: what is recalled comes in a user message between <memory-data> markers, not in the instructions.
        recalled = [m for m in messages if "<memory-data>" in (m.text or "")]
        convo = [m for m in messages if m.role in ("user", "assistant") and m not in recalled]
        assert "[m" not in system, system
        remembered = [line for m in recalled for line in m.text.splitlines() if line.startswith("[m")]
        return ChatResponse(messages=[Message("assistant", [f"{len(convo)} messages; memory: {' | '.join(remembered) or 'none'}"])])

    def _inner_get_response(self, *, messages: Sequence[Message], stream: bool, options: Mapping[str, Any], **kwargs: Any):
        if stream:
            raise NotImplementedError
        return self._get(messages, options)


client = OliviaDbClient(os.environ["OLIVIADB_URL"], api_key=os.environ["OLIVIADB_KEY"], ca_file=os.environ["OLIVIADB_CA_FILE"])
root, thread = ["helpdesk", uuid.uuid4().hex], "t-" + uuid.uuid4().hex


def agent() -> Agent:
    return Agent(EchoMemoryClient(), "You are a helpdesk agent.", context_providers=[
        OliviaDBHistoryProvider(client, root=[*root, "history"]), OliviaDBMemoryProvider(client, thread=thread)])


async def main():
    a = agent()
    r1 = (await a.run("My printer model is LX-200.", session=a.create_session(session_id="ticket-1"))).text
    b = agent()
    r2 = (await b.run("Which printer do I have?", session=b.create_session(session_id="ticket-1"))).text
    assert r1.startswith("1 messages"), r1
    assert r2.startswith("3 messages") and "LX-200" in r2, r2


asyncio.run(main())
print("PASS py-agent-framework")
