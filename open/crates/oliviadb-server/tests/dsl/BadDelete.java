// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
// Must not compile: the teller profile does not delete customers.
import com.oliviadb.gen.bank.teller.BankDb;
import com.oliviadb.gen.bank.teller.Customer;

public class BadDelete {
    static void f(BankDb db) {
        db.delete(Customer.key("C1")).send();
    }
}
