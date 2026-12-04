# SPDX-License-Identifier: Apache-2.0
"""Release smoke: oliviadb-llamaindex from PyPI, its README example (no LLM in it), then the
chat history read back through a new store object."""

import asyncio
import os
import uuid

from llama_index.core.base.llms.types import ChatMessage
from llama_index.core.memory import Memory
from oliviadb import OliviaDbClient
from oliviadb_llamaindex import OliviaDBChatStore, OliviaDBMemoryBlock

client = OliviaDbClient(os.environ["OLIVIADB_URL"], api_key=os.environ["OLIVIADB_KEY"], ca_file=os.environ["OLIVIADB_CA_FILE"])
root = ("llamaindex", uuid.uuid4().hex)


async def main():
    memory = Memory.from_defaults(
        session_id="user-1",
        chat_store=OliviaDBChatStore(client, root=root),
        memory_blocks=[OliviaDBMemoryBlock(client=client, thread="assistant-" + root[1])],
    )
    await memory.aput(ChatMessage(role="user", content="I play the cello on Sundays."))
    got = await memory.aget()
    assert any("cello" in str(m.content) for m in got), got
    again = Memory.from_defaults(session_id="user-1", chat_store=OliviaDBChatStore(client, root=root))
    assert any("cello" in str(m.content) for m in await again.aget()), "history not read back"


asyncio.run(main())
print("PASS py-llamaindex")
