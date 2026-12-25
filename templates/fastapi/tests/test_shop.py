# SPDX-License-Identifier: Apache-2.0
"""Against the server of compose.yaml (./check.sh of the templates, or see ../README.md)."""

import uuid

from fastapi.testclient import TestClient

from main import app

api = TestClient(app)


def new_customer(balance: str) -> str:
    cid = uuid.uuid4().hex
    r = api.post("/customers", json={"id": cid, "name": "Ada Lovelace", "balance": balance})
    assert r.status_code == 201, r.text
    return cid


def test_order_takes_the_money_and_records_the_order_or_neither() -> None:
    cid = new_customer("100.00")
    order = {"number": "o-1", "item": "keyboard", "total": "30.00"}
    assert api.post(f"/customers/{cid}/orders", json=order).status_code == 201
    too_much = {"number": "o-2", "item": "laptop", "total": "70.01"}
    assert api.post(f"/customers/{cid}/orders", json=too_much).status_code == 409
    # the same order number again: refused, and the money is not taken twice
    assert api.post(f"/customers/{cid}/orders", json=order).status_code == 409
    got = api.get(f"/customers/{cid}").json()
    assert got["balance"] == "70.00"
    assert got["orders"] == [order]


def test_notes_are_searched_per_customer() -> None:
    a, b = new_customer("0.00"), new_customer("0.00")
    api.post(f"/customers/{a}/notes", json={"text": "Prefers delivery on Fridays"})
    api.post(f"/customers/{a}/notes", json={"text": "Allergic to latex"})
    found = api.get(f"/customers/{a}/notes", params={"q": "delivery day"}).json()
    assert found[0] == "Prefers delivery on Fridays"
    assert api.get(f"/customers/{b}/notes", params={"q": "delivery day"}).json() == []


def test_unknown_customer() -> None:
    assert api.get("/customers/nobody").status_code == 404
    assert api.post("/customers/nobody/notes", json={"text": "x"}).status_code == 404
