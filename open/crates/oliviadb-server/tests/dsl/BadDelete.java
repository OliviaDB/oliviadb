// SPDX-License-Identifier: Apache-2.0
// Must not compile: the teller profile does not delete customers.
import com.oliviadb.gen.bank.teller.BankDb;
import com.oliviadb.gen.bank.teller.Customer;

public class BadDelete {
    static void f(BankDb db) {
        db.delete(Customer.key("C1")).send();
    }
}
