// SPDX-License-Identifier: Apache-2.0
// Must not compile: the teller's read has no tax_id (not in `fields(name, branch, kind)`).
import v2gen.teller.BankTellerV2;

public class BadV2Hidden {
    static Object f(BankTellerV2.Customer c) {
        return c.taxId();
    }
}
