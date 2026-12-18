// SPDX-License-Identifier: Apache-2.0
// Run by tests/sql_native.rs with `java -cp postgresql.jar PgjdbcMeta.java URL USER PASSWORD`:
// the DatabaseMetaData calls a BI tool makes on connect, printed one row per line, columns
// joined with `|` (JDBC API: java.sql.DatabaseMetaData getSchemas, getTables, getColumns,
// getPrimaryKeys, getIndexInfo, getImportedKeys, getTypeInfo, getBestRowIdentifier, getFunctions, getProcedures, getTablePrivileges, getColumnPrivileges).
import java.sql.*;

public class PgjdbcMeta {
    static void dump(String name, ResultSet r) throws SQLException {
        ResultSetMetaData m = r.getMetaData();
        int n = m.getColumnCount();
        System.out.println("== " + name);
        while (r.next()) {
            StringBuilder s = new StringBuilder();
            for (int i = 1; i <= n; i++) s.append(r.getString(i)).append(i < n ? "|" : "");
            System.out.println(s);
        }
    }

    public static void main(String[] a) throws Exception {
        try (Connection c = DriverManager.getConnection(a[0], a[1], a[2])) {
            DatabaseMetaData md = c.getMetaData();
            dump("schemas", md.getSchemas());
            dump("indexes", md.getIndexInfo(null, "customer", "account", false, false));
            dump("unique indexes", md.getIndexInfo(null, "customer", "account", true, false));
            dump("primary keys", md.getPrimaryKeys(null, "customer", "account"));
            dump("imported keys", md.getImportedKeys(null, "customer", "account"));
            // DBeaver and other JDBC tools call these on connect and when a result grid is opened
            // for editing (java.sql.DatabaseMetaData getTypeInfo, getBestRowIdentifier).
            dump("type info", md.getTypeInfo());
            dump("best row identifier", md.getBestRowIdentifier(null, "customer", "account", DatabaseMetaData.bestRowTransaction, true));
            // The calls of OliviaDB/oliviadb#278: functions, procedures and privileges (getFunctions,
            // getProcedures, getTablePrivileges, getColumnPrivileges).
            dump("functions", md.getFunctions(null, null, "%"));
            dump("procedures", md.getProcedures(null, null, "%"));
            dump("table privileges", md.getTablePrivileges(null, "customer", "%"));
            dump("column privileges", md.getColumnPrivileges(null, "customer", "account", "%"));
        }
    }
}
