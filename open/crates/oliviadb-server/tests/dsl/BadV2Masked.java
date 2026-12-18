// SPDX-License-Identifier: Apache-2.0
// Must not compile: a masked value is never a value of the plain type.
import v2gen.kyc.BankKycAgentV2;

public class BadV2Masked {
    static String f(BankKycAgentV2.Customer c) {
        return c.taxId();
    }
}
