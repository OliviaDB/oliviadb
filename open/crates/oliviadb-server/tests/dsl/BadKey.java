// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
// Must not compile: a customer's key is a string.
import com.oliviadb.gen.bank.Customer;

public class BadKey {
    static Object p = Customer.key(42);
}
