// SPDX-License-Identifier: Apache-2.0
// A server component reads OliviaDB; a server action writes it. Add your sign-in before you
// expose it: this page and the API accept everyone.
import { revalidatePath } from "next/cache";
import { createCustomer, listCustomers } from "../lib/shop.ts";

export const dynamic = "force-dynamic";

async function add(form: FormData) {
  "use server";
  await createCustomer(String(form.get("id")), String(form.get("name")), String(form.get("balance")));
  revalidatePath("/");
}

export default async function Home() {
  const customers = await listCustomers();
  return (
    <main>
      <h1>Customers</h1>
      <ul>
        {customers.map((c) => (
          <li key={c.id}>
            <a href={`/api/customers/${encodeURIComponent(c.id)}`}>{c.name}</a>: {c.balance}
          </li>
        ))}
      </ul>
      <form action={add}>
        <input name="id" placeholder="id" required maxLength={32} />
        <input name="name" placeholder="name" required maxLength={80} />
        <input name="balance" placeholder="100.00" required pattern="\d{1,10}(\.\d{1,2})?" />
        <button>Add customer</button>
      </form>
    </main>
  );
}
