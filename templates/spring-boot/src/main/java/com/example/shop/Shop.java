// SPDX-License-Identifier: Apache-2.0
package com.example.shop;

import com.oliviadb.client.OliviaDbClient;
import com.oliviadb.client.dsl.Where;
import com.oliviadb.gen.shop.app.Customer;
import com.oliviadb.gen.shop.app.Order;
import com.oliviadb.spring.client.AggregateTemplate;
import java.math.BigDecimal;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;
import java.util.UUID;
import org.springframework.stereotype.Service;
import org.springframework.transaction.annotation.Transactional;

@Service
public class Shop {
    private final AggregateTemplate<?> aggregates;
    private final OliviaDbClient client;

    public Shop(AggregateTemplate<?> aggregates, OliviaDbClient client) {
        this.aggregates = aggregates;
        this.client = client;
    }

    public void create(Customer.New c) {
        aggregates.insert(Customer.all(), c);
    }

    /** The customer and its orders, one read. */
    public Customer read(String id) {
        return aggregates.tree(Customer.key(id));
    }

    /**
     * Take the money and record the order: both or neither. A balance below the total fails the
     * check when the transaction commits, and nothing is written.
     */
    @Transactional("aggregateTransactionManager")
    public void order(String id, Order.New order) {
        var customer = Customer.key(id);
        aggregates.check(customer, w -> w.balance(Where.Order.GE, order.total()));
        aggregates.update(customer, p -> p.addBalance(order.total().negate()));
        aggregates.insert(customer.orders(), order);
    }

    /** Agent memory: a note about the customer, indexed for search. */
    public void addNote(String id, String text) {
        aggregates.get(Customer.key(id));
        client.statePut(Map.of(
                "namespace", List.of("notes", id),
                "key", UUID.randomUUID().toString(),
                "value", Map.of("text", text),
                "index", List.of("text")));
    }

    public List<String> searchNotes(String id, String query) {
        var page = client.stateSearchPage(
                Map.of("namespace_prefix", List.of("notes", id), "query", query, "limit", 5));
        var out = new ArrayList<String>();
        page.path("items").forEach(i -> out.add(i.path("value").path("text").asText()));
        return out;
    }
}
