// SPDX-License-Identifier: Apache-2.0
import com.oliviadb.dli.DliProgram;
import com.oliviadb.dli.OliviaDbSystem;
import com.oliviadb.dli.Pcb;
import com.oliviadb.dli.Runtime;
import com.oliviadb.dli.mapping.SegmentMapper;
import demo.carddemo.dbpautp0.Pautdtl1;
import demo.carddemo.dbpautp0.Pautsum0;
import demo.carddemo.psb.Pautbunl;
import java.lang.reflect.RecordComponent;
import java.math.BigDecimal;
import java.nio.file.Path;
import java.util.HexFormat;

/**
 * CardDemo's authorization database read with the records {@code oliviadb codegen java --target
 * plain} wrote from its DBDs, PSBs and copybooks. usage: Read STORE LIBRARY
 */
public final class Read {
    public static void main(String[] args) throws Exception {
        SegmentMapper<Pautsum0> summaries = SegmentMapper.of(Pautsum0.class, Runtime.ASCII_BE);
        SegmentMapper<Pautdtl1> details = SegmentMapper.of(Pautdtl1.class, Runtime.ASCII_BE);
        try (OliviaDbSystem system = OliviaDbSystem.open(Path.of(args[0])).loadLibrary(Path.of(args[1]));
                DliProgram program = system.schedule(Pautbunl.NAME, Runtime.ASCII_BE)) {
            Pcb pcb = program.pcb(1);
            byte[] io = new byte[200];
            // GN until the database ends (GB); the dependents follow their root.
            long account = 0;
            boolean valid = false;
            while (next(pcb, io)) {
                String segment = pcb.segmentName().strip();
                try {
                    if (segment.equals("PAUTSUM0")) {
                        Pautsum0 s = summaries.read(io);
                        account = s.paAcctId();
                        valid = true;
                        line(segment, account, s);
                    } else if (valid) {
                        line(segment, account, details.read(io));
                    }
                } catch (RuntimeException e) {
                    valid = false;
                    System.out.println("list: " + e.getClass().getSimpleName() + ": " + e.getMessage());
                }
            }
        }
    }

    private static boolean next(Pcb pcb, byte[] io) {
        String status = pcb.call("GN  ", io).code();
        if (status.equals("GB")) {
            return false;
        }
        if (!status.isBlank() && !status.equals("GA") && !status.equals("GK")) {
            throw new IllegalStateException("GN: status " + status);
        }
        return true;
    }

    private static void line(String segment, long account, Record record) throws ReflectiveOperationException {
        StringBuilder out = new StringBuilder(segment).append('|').append(account);
        for (RecordComponent c : record.getClass().getRecordComponents()) {
            var field = c.getAnnotation(com.oliviadb.dli.mapping.Field.class);
            if (field == null) {
                field = c.getAccessor().getAnnotation(com.oliviadb.dli.mapping.Field.class);
            }
            Object value = c.getAccessor().invoke(record);
            String text = value instanceof byte[] b
                    ? HexFormat.of().withUpperCase().formatHex(b)
                    : value instanceof BigDecimal d ? d.toPlainString() : String.valueOf(value);
            out.append('|').append(field.name()).append('=').append(text);
        }
        System.out.println(out);
    }
}
