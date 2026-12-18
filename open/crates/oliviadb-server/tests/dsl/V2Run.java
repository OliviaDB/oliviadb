// SPDX-License-Identifier: Apache-2.0
// Expected values are worked out from the bank schema and the grants of its profiles by hand.
import com.fasterxml.jackson.databind.ObjectMapper;
import com.oliviadb.client.v2.Change;
import com.oliviadb.client.v2.WireException;
import java.time.LocalDate;
import v2gen.admin.BankAdminV2;
import v2gen.kyc.BankKycAgentV2;
import v2gen.teller.BankTellerV2;

public class V2Run {
    static void check(boolean b, String what) {
        if (!b) {
            throw new AssertionError(what);
        }
    }

    public static void main(String[] args) throws Exception {
        var m = new ObjectMapper();
        // The admin code reads every field plain; a variant is a sealed interface of its cases.
        var node = m.readTree(
                "{\"type\":\"Customer\",\"key\":{\"id\":\"C1\"},\"fields\":{\"name\":\"Ada\",\"tax_id\":\"123-45-6789\",\"branch\":\"B1\",\"kind\":\"retail\",\"birth_date\":\"1990-02-03\"}}");
        var c = BankAdminV2.Customer.fromWire(node);
        check(c.key().id().equals("C1"), "key");
        check(c.taxId().equals("123-45-6789"), "tax id");
        if (c.kind() instanceof BankAdminV2.CustomerKindCase.Retail r) {
            check(r.birthDate().equals(LocalDate.of(1990, 2, 3)), "birth date");
        } else {
            throw new AssertionError("a retail customer decodes to the retail case");
        }
        // The corporate case needs its reg_no; the retail field is not read.
        try {
            BankAdminV2.Customer.fromWire(m.readTree(
                    "{\"key\":{\"id\":\"C2\"},\"fields\":{\"name\":\"X\",\"tax_id\":\"t\",\"branch\":\"B1\",\"kind\":\"corporate\",\"birth_date\":\"1990-02-03\"}}"));
            throw new AssertionError("reg_no is required");
        } catch (WireException e) {
            check(e.getMessage().contains("reg_no: missing"), e.getMessage());
        }
        // The KYC code shows tax_id as display text only.
        var k = BankKycAgentV2.Customer.fromWire(m.readTree(
                "{\"key\":{\"id\":\"C1\"},\"fields\":{\"name\":\"A**\",\"tax_id\":\"tok_91\",\"branch\":\"B1\",\"kind\":\"retail\",\"birth_date\":\"1990-02-03\"}}"));
        check(k.taxId().display().equals("tok_91"), "masked");
        // The teller code has no tax_id member at all, and sees the kind but no case field.
        var t = BankTellerV2.Customer.fromWire(node);
        check(t.branch().equals("B1"), "branch");
        check(t.kind() instanceof BankTellerV2.CustomerKindCase.Retail, "teller kind");
        try {
            BankTellerV2.Customer.fromWire(m.readTree("{\"key\":{\"id\":\"C1\"},\"fields\":{\"name\":\"x\"}}"));
            throw new AssertionError("branch is required");
        } catch (WireException e) {
            check(e.getMessage().contains("branch: missing"), e.getMessage());
        }
        // A patch sets what the grant allows (`update Customer/{id}/Account/{n} fields(status)`).
        var p = BankTellerV2.AccountPatch.keepAll().withStatus(Change.set(BankTellerV2.AccountStatus.CLOSED));
        check(p.toFields().toString().equals("{\"status\":\"closed\"}"), p.toFields().toString());
        // A required field cannot be cleared, before any send.
        try {
            BankTellerV2.AccountPatch.keepAll().withStatus(Change.clear()).toFields();
            throw new AssertionError("status is required");
        } catch (WireException e) {
            check(e.getMessage().contains("cannot be cleared"), e.getMessage());
        }
        // The insert grant of the teller is a note, with its text.
        check(new BankTellerV2.NoteDraft("hello").toFields().toString().equals("{\"text\":\"hello\"}"), "note draft");
        // A typed find (#114): `lookup card_by_pan -> Customer` is the teller's.
        var f = BankTellerV2.findCardByPan("4111");
        check(f.typePath().equals("Customer/Card") && f.by().equals(java.util.List.of("pan")) && f.key().equals(java.util.List.of("4111")), "find question");
        var ans = f.answer(m.readTree("{\"index\":\"card_by_pan\",\"results\":[{\"path\":\"Customer/C1/Card/1\",\"record\":\"Customer/C1\",\"root\":"
                + node + "},{\"path\":\"Customer/C2/Card/1\",\"record\":\"Customer/C2\"}]}"));
        check(ans.hits().get(0).root().branch().equals("B1") && ans.hits().get(1).root() == null && ans.next() == null, "find answer");
        check(BankAdminV2.findCardByPan("5").typePath().equals("Customer/Card"), "admin find");
        System.out.println("ok");
    }
}
