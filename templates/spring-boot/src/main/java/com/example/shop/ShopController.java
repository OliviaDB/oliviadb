// SPDX-License-Identifier: Apache-2.0
package com.example.shop;

import com.oliviadb.client.OliviaDbException;
import com.oliviadb.gen.shop.app.Customer;
import com.oliviadb.gen.shop.app.Order;
import java.math.BigDecimal;
import java.util.List;
import java.util.Map;
import org.springframework.http.HttpStatus;
import org.springframework.http.ResponseEntity;
import org.springframework.web.bind.annotation.ExceptionHandler;
import org.springframework.web.bind.annotation.GetMapping;
import org.springframework.web.bind.annotation.PathVariable;
import org.springframework.web.bind.annotation.PostMapping;
import org.springframework.web.bind.annotation.RequestBody;
import org.springframework.web.bind.annotation.RequestMapping;
import org.springframework.web.bind.annotation.RequestParam;
import org.springframework.web.bind.annotation.ResponseStatus;
import org.springframework.web.bind.annotation.RestController;
import org.springframework.web.server.ResponseStatusException;

/** Add your sign-in (Spring Security) before you expose this: it accepts everyone. */
@RestController
@RequestMapping("/customers")
public class ShopController {
    private final Shop shop;

    public ShopController(Shop shop) {
        this.shop = shop;
    }

    record Line(String number, String item, String total) {}

    record View(String id, String name, String balance, List<Line> orders) {}

    record Note(String text) {}

    @PostMapping
    @ResponseStatus(HttpStatus.CREATED)
    void create(@RequestBody Customer.New c) {
        require(c.id() != null && !c.id().isEmpty() && c.name() != null, "id and name are required");
        require(c.balance() != null && c.balance().signum() >= 0, "balance must not be negative");
        shop.create(c);
    }

    @GetMapping("/{id}")
    View read(@PathVariable String id) {
        var c = shop.read(id);
        var orders = c.orders().stream()
                .map(o -> new Line(o.number(), o.item(), o.total().toPlainString()))
                .toList();
        return new View(c.id(), c.name(), c.balance().toPlainString(), orders);
    }

    @PostMapping("/{id}/orders")
    @ResponseStatus(HttpStatus.CREATED)
    void order(@PathVariable String id, @RequestBody Line o) {
        require(o.number() != null && !o.number().isEmpty() && o.item() != null, "number and item are required");
        require(o.total() != null && new BigDecimal(o.total()).signum() >= 0, "total must not be negative");
        shop.order(id, new Order.New(o.number(), o.item(), new BigDecimal(o.total())));
    }

    @PostMapping("/{id}/notes")
    @ResponseStatus(HttpStatus.CREATED)
    void addNote(@PathVariable String id, @RequestBody Note note) {
        require(note.text() != null && !note.text().isEmpty(), "text is required");
        shop.addNote(id, note.text());
    }

    @GetMapping("/{id}/notes")
    List<String> notes(@PathVariable String id, @RequestParam String q) {
        return shop.searchNotes(id, q);
    }

    private static void require(boolean ok, String message) {
        if (!ok) {
            throw new ResponseStatusException(HttpStatus.BAD_REQUEST, message);
        }
    }

    /** 404 no such record, 409 it exists already or the balance is too low, 422 over a limit. */
    @ExceptionHandler(OliviaDbException.class)
    ResponseEntity<Map<String, String>> refused(OliviaDbException e) {
        var status = switch (e.status()) {
            case 404, 409, 422 -> e.status();
            case 412 -> 409; // the balance check failed: nothing was written
            default -> 502;
        };
        return ResponseEntity.status(status).body(Map.of("detail", String.valueOf(e.getMessage())));
    }
}
