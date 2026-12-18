# SPDX-License-Identifier: Apache-2.0
"""Expected values are worked out from the bank schema and the grants of its profiles by hand."""

import datetime as dt
import re
from collections.abc import Iterator
from contextlib import contextmanager

import bank_admin_v2 as admin
import bank_kyc_agent_v2 as kyc
import bank_teller_v2 as teller

from oliviadb import v2


@contextmanager
def raises(kind: type[Exception], match: str) -> Iterator[None]:
    try:
        yield
    except kind as e:
        assert re.search(match, str(e)), f"{e} does not match {match}"
    else:
        raise AssertionError(f"{kind.__name__} was not raised")


# The admin code reads every field plain; a variant is a union of its cases.
node = {
    "type": "Customer",
    "key": {"id": "C1"},
    "fields": {"name": "Ada", "tax_id": "123-45-6789", "branch": "B1", "kind": "retail", "birth_date": "1990-02-03"},
}
c = admin.Customer.from_wire(node)
assert c.key.id == "C1"
assert c.tax_id == "123-45-6789"
assert isinstance(c.kind, admin.CustomerKindCaseRetail)
assert c.kind.birth_date == dt.date(1990, 2, 3)
# The corporate case needs its reg_no; the retail field is not read.
with raises(v2.V2Error, "reg_no: missing"):
    admin.Customer.from_wire(
        {
            "key": {"id": "C2"},
            "fields": {"name": "X", "tax_id": "t", "branch": "B1", "kind": "corporate", "birth_date": "1990-02-03"},
        }
    )
# The KYC code shows tax_id and name as display text only.
masked = {
    "type": "Customer",
    "key": {"id": "C1"},
    "fields": {"name": "A**", "tax_id": "tok_91", "branch": "B1", "kind": "retail", "birth_date": "1990-02-03"},
}
k = kyc.Customer.from_wire(masked)
assert k.tax_id.display() == "tok_91"
# The teller code has no tax_id member at all, and sees the kind but no case field.
t = teller.Customer.from_wire(node)
assert t.branch == "B1"
assert t.kind.case == "retail"
assert not hasattr(t, "tax_id")
with raises(v2.V2Error, "branch: missing"):
    teller.Customer.from_wire({"key": {"id": "C1"}, "fields": {"name": "x"}})
# A patch sets what the grant allows (`update Customer/{id}/Account/{n} fields(status)`).
assert teller.AccountPatch(status=v2.Set("closed")).to_fields() == {"status": "closed"}
# A required field cannot be cleared, before any send.
with raises(v2.V2Error, "cannot be cleared"):
    teller.AccountPatch(status=v2.CLEAR).to_fields()
# The insert grant of the teller is a note, with its text.
assert teller.NoteDraft(text="hello").to_fields() == {"text": "hello"}
# A typed find (#114): `lookup card_by_pan -> Customer` is the teller's; the KYC profile has no lookup
# and `txn_by_merchant` is async, so neither has a find.
f = teller.find_card_by_pan("4111")
assert (f.type_path, f.by, f.key) == ("Customer/Card", ("pan",), ("4111",))
a = f.answer(
    {
        "index": "card_by_pan",
        "results": [
            {"path": "Customer/C1/Card/1", "record": "Customer/C1", "root": node},
            {"path": "Customer/C2/Card/1", "record": "Customer/C2"},
        ],
    }
)
assert a.hits[0].root is not None and a.hits[0].root.branch == "B1"
assert a.hits[1].root is None and a.next is None
assert not hasattr(kyc, "find_card_by_pan") and not hasattr(admin, "find_txn_by_merchant")
assert hasattr(admin, "find_card_by_pan")
print("ok")
