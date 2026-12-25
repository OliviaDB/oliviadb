// SPDX-License-Identifier: Apache-2.0
package com.example.shop;

import static org.assertj.core.api.Assertions.assertThat;

import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.util.UUID;
import org.junit.jupiter.api.Test;
import org.springframework.boot.test.context.SpringBootTest;
import org.springframework.boot.test.web.server.LocalServerPort;

/** Over HTTP against the application and the OliviaDB of compose.yaml. */
@SpringBootTest(webEnvironment = SpringBootTest.WebEnvironment.RANDOM_PORT)
class ShopTest {
    @LocalServerPort int port;
    final HttpClient http = HttpClient.newHttpClient();

    private HttpResponse<String> send(HttpRequest.Builder b) throws Exception {
        return http.send(b.build(), HttpResponse.BodyHandlers.ofString());
    }

    private HttpRequest.Builder at(String path) {
        return HttpRequest.newBuilder(URI.create("http://localhost:" + port + path));
    }

    private HttpResponse<String> post(String path, String json) throws Exception {
        return send(at(path)
                .header("content-type", "application/json")
                .POST(HttpRequest.BodyPublishers.ofString(json)));
    }

    private String customer(String balance) throws Exception {
        var id = UUID.randomUUID().toString().replace("-", "");
        var r = post("/customers", "{\"id\":\"%s\",\"name\":\"Ada Lovelace\",\"balance\":\"%s\"}".formatted(id, balance));
        assertThat(r.statusCode()).isEqualTo(201);
        return id;
    }

    @Test
    void anOrderTakesTheMoneyAndIsRecordedOrNeither() throws Exception {
        var id = customer("100.00");
        var orders = "/customers/" + id + "/orders";
        var order = "{\"number\":\"o-1\",\"item\":\"keyboard\",\"total\":\"30.00\"}";
        assertThat(post(orders, order).statusCode()).isEqualTo(201);
        assertThat(post(orders, "{\"number\":\"o-2\",\"item\":\"laptop\",\"total\":\"70.01\"}").statusCode())
                .isEqualTo(409);
        // the same order number again: refused, and the money is not taken twice
        assertThat(post(orders, order).statusCode()).isEqualTo(409);
        assertThat(send(at("/customers/" + id)).body())
                .contains("\"balance\":\"70.00\"")
                .contains("\"orders\":[" + order + "]");
    }

    @Test
    void notesAreSearchedPerCustomer() throws Exception {
        var a = customer("0.00");
        var b = customer("0.00");
        post("/customers/" + a + "/notes", "{\"text\":\"Prefers delivery on Fridays\"}");
        post("/customers/" + a + "/notes", "{\"text\":\"Allergic to latex\"}");
        assertThat(send(at("/customers/" + a + "/notes?q=delivery+day")).body())
                .startsWith("[\"Prefers delivery on Fridays\"");
        assertThat(send(at("/customers/" + b + "/notes?q=delivery+day")).body()).isEqualTo("[]");
    }

    @Test
    void unknownCustomer() throws Exception {
        assertThat(send(at("/customers/nobody")).statusCode()).isEqualTo(404);
    }
}
