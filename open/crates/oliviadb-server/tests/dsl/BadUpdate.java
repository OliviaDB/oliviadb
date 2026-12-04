// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
// Must not compile: the teller profile updates an account's status only (no balance).
import com.oliviadb.gen.bank.teller.BankDb;
import com.oliviadb.gen.bank.teller.Customer;
import java.math.BigDecimal;

public class BadUpdate {
    static void f(BankDb db) {
        db.update(Customer.key("C1").account("A1"), a -> a.addBalance(BigDecimal.ONE));
    }
}
