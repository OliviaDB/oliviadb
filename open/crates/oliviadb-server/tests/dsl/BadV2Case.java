// SPDX-License-Identifier: Apache-2.0
// Must not compile: the fields of the corporate case are not those of the retail case.
import v2gen.admin.BankAdminV2;

public class BadV2Case {
    static Object f(BankAdminV2.CustomerKindCase.Retail r) {
        return r.regNo();
    }
}
