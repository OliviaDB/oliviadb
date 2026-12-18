# Design note: one record in several hierarchies (issue 243)

Status: the pattern below is built from existing pieces and documented in
[multiple-hierarchies.md](../multiple-hierarchies.md). The `placement` keyword (generated reverse index) is built;
the inline read (`include`) is built (a read-time join under the caller's grants).

## What exists

The mainframe DL/I model does this with logical relationships: a logical child segment in the
second hierarchy points at the physical parent, with its own twin order. In the native schema the
same shape is a child that holds a `ref` to an aggregate stored once:

* the order among siblings is the child's key (`birth_order`, `seq`); it is independent per hierarchy;
* a reference index (`index X on Family/Child(person)`) finds every placement of a record;
* `on delete restrict | cascade | keep` governs deleting the referenced record, `on erase cascade`
  governs erasing a data subject, `rows ... via` carries a row rule through the reference.

## What is missing

1. **Inline reads.** A read of `Family/f1/Child` returns the person's key; a client makes a second
   read for the name. A DL/I logical child returns the concatenated physical parent's fields
   (destination parent concatenated key and data).
2. **The reverse view.** "The hierarchies of this person" is a lookup per index, one index per
   hierarchy; there is no schema-level declaration that names the relationship and generates the
   index.
3. **Referential rules between siblings.** A relationship such as "a person is placed at most once in
   a family" is a `unique` index over the child's `person` today, written by hand.

## Recommendation

Add one declaration, a *placement*, as sugar over what exists, so that nothing new is stored:

```text
child Child [birth_order: int32] unique placement of Person on delete restrict {
  ...
}
```

It would (a) add the `ref` field `person`, (b) add the reverse index, (c) let a read ask for the
person's fields inline (`?include=person`, on get and list, reading the referenced node under the
caller's grants and rows rules, as `rows via` already does), and (d) generate the typed client
accessor. Inline reads must stay a read-time join: copying the person into each child would break
the one-write update this feature is for.

Open question for the owner before building (c): whether the join is part of the stored-record
read path (cost: one more read per child) or a client-side helper of the typed clients (cost: a
round trip per page). The server-side form needs the grant of the referenced aggregate to be
checked per child, which `rows via` already does for the row rule.

## Built in this step

The documentation of the pattern with a tested schema, and the test
`open/crates/oliviadb-server/tests/hierarchies.rs` that fixes its behaviour (the order, the lookups,
`restrict`).
