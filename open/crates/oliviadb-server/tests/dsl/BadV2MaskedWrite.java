// SPDX-License-Identifier: Apache-2.0
// Must not compile (OliviaDB/oliviadb#357): a masked value goes into neither a draft nor a patch.
import com.oliviadb.client.v2.Change;
import v2gen.admin.BankAdminV2;
import v2gen.kyc.BankKycAgentV2;

public class BadV2MaskedWrite {
    static Object draft(BankKycAgentV2.Customer c) {
        return new BankAdminV2.CustomerDraft("n", c.taxId(), "b", null);
    }

    static Object patch(BankKycAgentV2.Customer c) {
        return BankAdminV2.CustomerPatch.keepAll().withTaxId(Change.set(c.taxId()));
    }
}
