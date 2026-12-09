// SPDX-License-Identifier: Apache-2.0
// Must not compile: the teller profile reads a customer's own fields, not its tree.
import com.oliviadb.gen.bank.teller.BankDb;
import com.oliviadb.gen.bank.teller.Customer;

public class BadTree {
    static void f(BankDb db) {
        db.get(Customer.key("C1")).tree().send();
    }
}
