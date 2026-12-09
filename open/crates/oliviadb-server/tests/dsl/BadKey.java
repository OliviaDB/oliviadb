// SPDX-License-Identifier: Apache-2.0
// Must not compile: a customer's key is a string.
import com.oliviadb.gen.bank.Customer;

public class BadKey {
    static Object p = Customer.key(42);
}
