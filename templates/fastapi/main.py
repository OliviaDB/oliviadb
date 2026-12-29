# SPDX-License-Identifier: Apache-2.0
"""A small shop on OliviaDB: typed records, one transaction, and notes an agent can search."""

import os
import uuid
from decimal import Decimal
from typing import Annotated

from fastapi import FastAPI, HTTPException, Request
from fastapi.responses import JSONResponse
from oliviadb import OliviaDbClient, OliviaDbError
from oliviadb.v2 import Cmp, Db
from pydantic import BaseModel, Field

from shop_app_v2 import (
    Customer,
    CustomerCond,
    CustomerDraft,
    CustomerKey,
    CustomerPatch,
    CustomerSubtree,
    OrderDraft,
    OrderKey,
)

client = OliviaDbClient(
    os.environ["OLIVIADB_URL"],
    api_key=os.environ["OLIVIADB_API_KEY"],
    ca_file=os.environ.get("OLIVIADB_CA_FILE"),
)
db = Db(client)
app = FastAPI(title="Shop")

Id = Annotated[str, Field(min_length=1, max_length=32)]
Money = Annotated[Decimal, Field(ge=0, max_digits=12, decimal_places=2)]


class NewCustomer(BaseModel):
    id: Id
    name: str
    balance: Money


class NewOrder(BaseModel):
    number: Annotated[str, Field(min_length=1, max_length=36)]
    item: str
    total: Money


class NewNote(BaseModel):
    text: Annotated[str, Field(min_length=1)]


@app.exception_handler(OliviaDbError)
def oliviadb_error(_: Request, e: OliviaDbError) -> JSONResponse:
    # 404 no such record, 409 it exists already, 422 a value over its limit.
    status = e.status if e.status in (404, 409, 422) else 502
    return JSONResponse({"detail": e.detail}, status_code=status)


@app.post("/customers", status_code=201)
def create_customer(c: NewCustomer) -> None:
    db.insert(CustomerDraft(name=c.name, balance=c.balance), CustomerKey(id=c.id))


@app.get("/customers/{customer_id}")
def read_customer(customer_id: str) -> dict[str, object]:
    tree = db.get_tree(CustomerSubtree, CustomerKey(id=customer_id)).value  # one read, one state
    c = tree.node
    orders = [{"number": o.key.number, "item": o.item, "total": str(o.total)} for o in tree.orders]
    return {"id": c.key.id, "name": c.name, "balance": str(c.balance), "orders": orders}


@app.post("/customers/{customer_id}/orders", status_code=201)
def place_order(customer_id: str, o: NewOrder) -> None:
    """Take the money and record the order: both or neither."""
    customer = CustomerKey(id=customer_id)

    def take(t):
        t.check(customer, where=CustomerCond(balance=Cmp(ge=o.total)))
        t.update(CustomerPatch(add_balance=-o.total), customer)
        t.insert(OrderDraft(item=o.item, total=o.total), customer, OrderKey(number=o.number))

    try:
        db.run_txn(take)
    except OliviaDbError as e:
        if e.status == 412:  # the check failed: nothing was written
            raise HTTPException(409, "insufficient balance") from e
        raise


@app.post("/customers/{customer_id}/notes", status_code=201)
def add_note(customer_id: str, note: NewNote) -> None:
    """Agent memory: a note about the customer, indexed for search."""
    db.get(Customer, CustomerKey(id=customer_id))  # 404 without the customer
    client.state_put(["notes", customer_id], uuid.uuid4().hex, {"text": note.text}, index=["text"])


@app.get("/customers/{customer_id}/notes")
def search_notes(customer_id: str, q: str) -> list[str]:
    return [i["value"]["text"] for i in client.state_search(["notes", customer_id], q, limit=5)]
