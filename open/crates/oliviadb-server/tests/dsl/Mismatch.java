// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
// Code generated from a bank.olv whose Account balance has another scale under the same field
// number (a change `schema plan` refuses) reads an account written under the schema the server
// serves: the two layouts conflict on that field, so SchemaMismatchException naming it and both
// types, never a guess. The same as mismatch.rs.
import com.oliviadb.client.NativeClient;
import com.oliviadb.client.OliviaDbClient;
import com.oliviadb.client.dsl.Db;
import com.oliviadb.client.dsl.SchemaMismatchException;
import com.oliviadb.gen.bankconflict.BankDb;
import com.oliviadb.gen.bankconflict.Customer;
import java.net.URI;
import java.util.List;

public class Mismatch {
    public static void main(String[] args) {
        String key = System.getenv("OLIVIADB_KEY");
        String[] hp = System.getenv("OLIVIADB_NATIVE_ADDR").split(":");
        try (NativeClient nat = NativeClient.connectTcp(hp[0], Integer.parseInt(hp[1]), "token", key)) {
            var http = new BankDb(OliviaDbClient.builder(URI.create(System.getenv("OLIVIADB_URL"))).apiKey(key).build());
            for (Db db : List.of(http, new BankDb(nat))) {
                try {
                    db.get(Customer.key("C1").account("A1")).send();
                    throw new AssertionError("expected SchemaMismatchException, the read succeeded");
                } catch (SchemaMismatchException e) {
                    for (String want : List.of("Customer/Account", "balance", "field 2", "decimal(18,2)", "decimal(18,3)")) {
                        if (!e.getMessage().contains(want)) {
                            throw new AssertionError(want + " not in " + e.getMessage());
                        }
                    }
                }
                // A type whose layout did not change reads as before.
                if (!db.get(Customer.key("C1")).send().name().equals("Ada Lovelace")) {
                    throw new AssertionError("C1");
                }
            }
        }
        System.out.println("dsl Mismatch.java: SchemaMismatchException naming the field over HTTP and the native protocol");
    }
}
