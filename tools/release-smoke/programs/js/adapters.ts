// SPDX-License-Identifier: Apache-2.0
// Release smoke: @olivia-db/ai-sdk and @olivia-db/mastra as published, against a running
// server. No LLM: the AI SDK's own MockLanguageModelV4 (package `ai`, `ai/test`) plays the
// model and calls the adapter's tools; Mastra's Memory is driven directly, as the package's
// example does. Expected: what the adapters' READMEs promise (a remembered fact is recalled,
// a chat saved is loaded back, a thread's messages are recalled).
import { randomUUID } from "node:crypto";
import { OliviaDbClient } from "@olivia-db/client";
import { loadChat, oliviaDbMemoryTools, saveChat, deleteChat, withOliviaDbMemory } from "@olivia-db/ai-sdk";
import { OliviaDBMemoryStorage } from "@olivia-db/mastra";
import { MastraCompositeStore } from "@mastra/core/storage";
import { Memory } from "@mastra/memory";
import { generateText, stepCountIs } from "ai";
import { MockLanguageModelV4 } from "ai/test";

function check(cond: boolean, what: string): void {
  if (!cond) {
    console.log(`FAIL js-adapters: ${what}`);
    process.exit(1);
  }
  console.log(`ok   js-adapters: ${what}`);
}

const client = new OliviaDbClient({ baseUrl: process.env.OLIVIADB_URL!, apiKey: process.env.OLIVIADB_KEY });
const usage = {
  inputTokens: { total: 1, noCache: 1, cacheRead: 0, cacheWrite: 0 },
  outputTokens: { total: 1, text: 1, reasoning: 0 },
};
type Content = Parameters<typeof JSON.stringify>[0];
const reply = (content: Content[], unified: "stop" | "tool-calls" = "stop") => ({
  content, finishReason: { unified, raw: unified }, usage, warnings: [],
});

// ai-sdk: the model calls rememberFact, then (another thread) recallMemory.
const who = `Ana${randomUUID().slice(0, 8)}`;
const thread = `t-${randomUUID()}`;
const writer = new MockLanguageModelV4({
  doGenerate: [
    reply([{ type: "tool-call", toolCallId: "c1", toolName: "rememberFact",
      input: JSON.stringify({ text: `${who} lives in Porto.`, entity: who, attr: "city", value: "Porto" }) }], "tool-calls"),
    reply([{ type: "text", text: "Noted." }]),
  ] as never,
});
const r1 = await generateText({ model: writer, tools: oliviaDbMemoryTools({ client, thread }), stopWhen: stepCountIs(3), prompt: "I live in Porto." });
check(r1.text === "Noted.", "ai-sdk: rememberFact tool call");
let seen = "";
const reader = new MockLanguageModelV4({
  doGenerate: (async (opts: { prompt: { role: string; content: unknown[] }[] }) => {
    const results = opts.prompt.filter((m) => m.role === "tool").flatMap((m) => m.content);
    if (results.length === 0)
      return reply([{ type: "tool-call", toolCallId: "c2", toolName: "recallMemory", input: JSON.stringify({ query: `Where does ${who} live?` }) }], "tool-calls");
    seen = JSON.stringify(results);
    return reply([{ type: "text", text: "Porto." }]);
  }) as never,
});
await generateText({ model: reader, tools: oliviaDbMemoryTools({ client, thread: `t-${randomUUID()}`, threadOnly: false }), stopWhen: stepCountIs(3), prompt: `Where does ${who} live?` });
check(seen.includes("Porto"), "ai-sdk: recallMemory tool returns the fact");

// ai-sdk: the middleware recalls an earlier exchange into the system prompt.
const prompts: string[] = [];
const model = new MockLanguageModelV4({
  doGenerate: (async (opts: { prompt: unknown }) => {
    prompts.push(JSON.stringify(opts.prompt));
    return reply([{ type: "text", text: "ok" }]);
  }) as never,
});
const t2 = `t-${randomUUID()}`;
await generateText({ model: withOliviaDbMemory(model, { client, thread: t2 }), prompt: `My order number is 7781-${who}.` });
await generateText({ model: withOliviaDbMemory(model, { client, thread: t2 }), prompt: "What is my order number?" });
check(prompts.length === 2 && prompts[1]!.includes(`7781-${who}`), "ai-sdk: withOliviaDbMemory recalls the earlier exchange");

// ai-sdk: chat persistence.
const chat = `chat-${randomUUID()}`;
await saveChat(client, chat, [{ id: "m1", role: "user", parts: [{ type: "text", text: "hi" }] }]);
const back = await loadChat<{ id: string }>(client, chat);
check(back.length === 1 && back[0]!.id === "m1", "ai-sdk: saveChat/loadChat");
await deleteChat(client, chat);
check((await loadChat(client, chat)).length === 0, "ai-sdk: deleteChat");

// mastra: the package's example, Memory on OliviaDB storage.
const storage = new MastraCompositeStore({ id: "oliviadb", domains: { memory: new OliviaDBMemoryStorage(client, ["smoke", randomUUID()]) } });
const mem = new Memory({ storage, options: { lastMessages: 10 } });
const th = await mem.createThread({ resourceId: "user-1", title: "Support" });
await mem.saveMessages({ messages: [{ id: "m1", threadId: th.id, resourceId: "user-1", role: "user", createdAt: new Date(),
  content: { format: 2, parts: [{ type: "text", text: "My order 1234 is late." }] } }] });
const { messages } = await mem.recall({ threadId: th.id });
const texts = messages.map((x) => x.content.parts.map((p) => (p.type === "text" ? p.text : "")).join(""));
check(texts.length === 1 && texts[0] === "My order 1234 is late.", `mastra: Memory saveMessages/recall ${JSON.stringify(texts)}`);
const again = new Memory({ storage: new MastraCompositeStore({ id: "oliviadb", domains: { memory: new OliviaDBMemoryStorage(client, ["smoke-other", randomUUID()]) } }) });
check((await again.getThreadById({ threadId: th.id })) === null, "mastra: another root does not see the thread");
console.log("PASS js-adapters");
