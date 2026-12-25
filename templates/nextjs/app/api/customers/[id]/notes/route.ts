// SPDX-License-Identifier: Apache-2.0
import { fields, handle } from "../../../../../lib/http.ts";
import { addNote, searchNotes } from "../../../../../lib/shop.ts";

type Context = { params: Promise<{ id: string }> };

export function POST(request: Request, { params }: Context) {
  return handle(201, async () => addNote((await params).id, (await fields(request, "text")).text));
}

export function GET(request: Request, { params }: Context) {
  return handle(200, async () =>
    searchNotes((await params).id, new URL(request.url).searchParams.get("q") ?? ""),
  );
}
