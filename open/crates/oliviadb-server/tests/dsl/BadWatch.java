// SPDX-License-Identifier: Apache-2.0
// Must not compile: a batch of the change stream is an HTTP request; over the native protocol a
// watch streams (rows.watch(..).stream()), so `send()` is not a method of it.
import com.oliviadb.gen.bank.kyc.Customer;
import com.oliviadb.gen.bank.kyc.BankNativeDb;

public class BadWatch {
    static void f(BankNativeDb rows) {
        rows.watch(Customer.any().accounts()).send();
    }
}
