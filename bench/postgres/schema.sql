-- SPDX-License-Identifier: Apache-2.0
-- The benchmark's PostgreSQL schema (docs/benchmarks.md "OliviaDB and PostgreSQL"):
-- normalized, foreign keys, the indexes the queries need, nothing else.
CREATE TABLE customer (
  id      varchar(12) PRIMARY KEY,
  name    varchar(80) NOT NULL,
  branch  varchar(4)  NOT NULL
);
CREATE TABLE account (
  customer_id varchar(12) NOT NULL REFERENCES customer(id),
  number      varchar(20) NOT NULL,
  currency    char(3)     NOT NULL,
  balance     numeric(18,2) NOT NULL,
  PRIMARY KEY (customer_id, number)
);
CREATE TABLE txn (
  customer_id varchar(12) NOT NULL,
  number      varchar(20) NOT NULL,
  posted      timestamptz NOT NULL,
  seq         integer     NOT NULL,
  amount      numeric(18,2) NOT NULL,
  merchant    varchar(15) NOT NULL,
  note        varchar(40) NOT NULL,
  PRIMARY KEY (customer_id, number, posted, seq),
  FOREIGN KEY (customer_id, number) REFERENCES account(customer_id, number)
);
CREATE TABLE card (
  customer_id varchar(12) NOT NULL REFERENCES customer(id),
  pan         varchar(19) NOT NULL UNIQUE,
  number      varchar(20) NOT NULL,
  PRIMARY KEY (customer_id, pan),
  FOREIGN KEY (customer_id, number) REFERENCES account(customer_id, number)
);
-- Concurrent counters (OliviaDB: agent-state documents updated with state_update).
CREATE TABLE counter (
  name  varchar(40) PRIMARY KEY,
  n     bigint NOT NULL
);
-- Agent memory, as a relational application would keep it: episodes with full-text
-- search, facts by entity (OliviaDB: REMEMBER and RECALL).
CREATE TABLE episode (
  id      bigserial PRIMARY KEY,
  thread  varchar(40) NOT NULL,
  step_id varchar(40) NOT NULL UNIQUE,
  at      timestamptz NOT NULL DEFAULT now(),
  text    text NOT NULL,
  tsv     tsvector GENERATED ALWAYS AS (to_tsvector('english', text)) STORED
);
CREATE INDEX episode_tsv ON episode USING gin (tsv);
CREATE TABLE fact (
  id         bigserial PRIMARY KEY,
  episode_id bigint NOT NULL REFERENCES episode(id),
  entity     varchar(40) NOT NULL,
  attr       varchar(40) NOT NULL,
  value      varchar(80) NOT NULL
);
CREATE INDEX fact_entity ON fact (entity, attr);
-- Change data capture: logical decoding (test_decoding, built in).
SELECT pg_create_logical_replication_slot('bench', 'test_decoding');
