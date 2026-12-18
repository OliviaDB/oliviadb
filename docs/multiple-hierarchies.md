# One record in several hierarchies

A person can be a child in a family tree and a manager in a company tree. An aggregate is one
tree, so the record is stored once, as an aggregate of its own, and each hierarchy holds a
small child that refers to it. The child carries what belongs to that hierarchy: its place among
its siblings (the last part of its key) and anything that is true only there (a role).

<!-- test: schema-hierarchies/hier.olv -->
```text
schema hier version 1

aggregate Person {
  key id: string(8)
  1 name: string(40)
}

aggregate Family {
  key id: string(8)
  1 surname: string(40)
  child Child [birth_order: int32] unique {
    1 person: ref Person on delete restrict placement
  }
}

aggregate Company {
  key id: string(8)
  1 title: string(40)
  child Report [seq: int32] unique {
    1 person: ref Person on delete restrict placement
    2 role: string(20)
  }
}


profile app for service "app" {
  insert Person
  delete Person/{id}
  get Person/{id}
  insert Family
  insert Family/{id}/Child
  delete Family/{id}/Child/{birth_order}
  get Family/{id}/**
  insert Company
  insert Company/{id}/Report
  get Company/{id}/**
  lookup Family_Child_person -> Family
  lookup Company_Report_person -> Company
}
```

The word `placement` on a `ref` field of a child type says that this child **places** the referenced
record in this hierarchy. The schema then adds the reverse index that finds every place the record is
used, named from the type path and the field (`Family/Child`, `person` gives `Family_Child_person`), the
index you would have written by hand: `index Family_Child_person on Family/Child(person)`. `oliviadb schema
fmt` writes it out, so the formatted file has the index and no `placement`. `placement` is refused on a field that is not a `ref`, on a field of an aggregate itself, and
when an index of that name is declared as well.

What this gives, and what it does not:

* **Stored once.** An update of the person's name is one write; both trees show it.
* **Its own order in each hierarchy.** A listing of `Family/f1/Child` returns the children in the
  order of `birth_order`; `Company/c1/Report` has its own `seq`. The two orders do not depend on
  each other.
* **Both hierarchies are found from the person.** The indexes over the `person` field answer
  "where is this person placed": `GET /v1/lookup/Family_Child_person?key=ann` and
  `GET /v1/lookup/Company_Report_person?key=ann`.
* **Delete and update rules.** `on delete restrict` refuses to delete a person who is still placed
  in a hierarchy (409, naming the child); `on delete cascade` would remove the placements with the
  person. Erasing a data subject follows the placements only with
  [`on erase cascade`](schema-language.md#rows-that-follow-a-ref).
* **Reads return the reference, or the person with `include`.** A child holds the person's key.
  `GET /v1/aggregates/Family/f1/Child?include=person` (also on one node) adds to each node an
  `included` member, `{"person": {...}}`, the person read as the caller's own `GET Person/{id}`: the
  profile's grants, masks and row rules of `Person` apply, so a caller that may not read the person
  gets `{"person": {"error": {...}}}` there (never a null), and the child itself is still returned.
  `include` names one `ref` field that starts at the target aggregate; a tree, a count, an
  ancestors read and a relative `ref` (`../X`) are refused with 422. Copying the person's fields
  into the child is not offered: it would make an update of the person several writes.

Tests: `open/crates/oliviadb-server/tests/hierarchies.rs`.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add a Company aggregate to schema/app.olv in which a Person
    (already an aggregate) is placed as a Report with its own sequence number, with an index to
    find every placement of a person, and run oliviadb schema check.
    ```
