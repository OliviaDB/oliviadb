-- SPDX-License-Identifier: Apache-2.0
-- The reference adapter's tables (bench/dli-jdbc/README.md): one table per segment type,
-- each carrying its parents' keys; the primary key is the hierarchic path, so every GU and
-- every keyset read in hierarchic order is an index range. Keys compare bytewise (C
-- collation), as DL/I compares sequence fields.
DROP TABLE IF EXISTS txn, account, customer CASCADE;
CREATE TABLE customer (custno text COLLATE "C" PRIMARY KEY, data bytea NOT NULL);
CREATE TABLE account (custno text COLLATE "C" NOT NULL REFERENCES customer ON DELETE CASCADE,
  acctno text COLLATE "C" NOT NULL, data bytea NOT NULL, PRIMARY KEY (custno, acctno));
CREATE TABLE txn (custno text COLLATE "C" NOT NULL, acctno text COLLATE "C" NOT NULL,
  txnno text COLLATE "C" NOT NULL, data bytea NOT NULL, PRIMARY KEY (custno, acctno, txnno),
  FOREIGN KEY (custno, acctno) REFERENCES account ON DELETE CASCADE);
