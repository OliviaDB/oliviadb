| protocol | operation | ops/s | p50 ms | p99 ms | p99.9 ms | server CPU µs/op | client CPU µs/op | errors |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| native protocol | get by key (a customer) | 159,464 (157,802 / 161,126) | 0.097 | 0.171 | 0.208 | 25.4 | 18.7 | 0 |
| native protocol | page (50 customers after one) | 112,691 (115,728 / 109,654) | 0.137 | 0.251 | 0.309 | 42.6 | 37.4 | 0 |
| native protocol | unique-index lookup (card number) | 126,634 (153,166 / 100,101) | 0.107 | 0.466 | 1.990 | 33.1 | 15.4 | 0 |
| native protocol | single write (an account), committed | 504 (864 / 145) | 60.889 | 146.383 | 200.423 | 430.8 | 57.4 | 0 |
| native protocol | small transaction (balance and a new transaction) | 482 (794 / 171) | 43.462 | 396.094 | 535.597 | 425.6 | 62.1 | 0 |
| MCP (tools/call on POST /mcp) | get by key (a customer) | 84,308 (84,645 / 83,971) | 0.179 | 0.374 | 0.601 | 97.9 | 30.4 | 0 |
| MCP (tools/call on POST /mcp) | page (50 customers after one) | 34,720 (33,836 / 35,604) | 0.433 | 0.861 | 1.484 | 214.6 | 145.4 | 0 |
| MCP (tools/call on POST /mcp) | unique-index lookup (card number) | 82,903 (82,128 / 83,677) | 0.184 | 0.355 | 0.492 | 101.1 | 32.8 | 0 |
| MCP (tools/call on POST /mcp) | agent state: write a document | 723 (714 / 731) | 19.958 | 66.577 | 106.611 | 350.5 | 97.0 | 0 |
| MCP (tools/call on POST /mcp) | agent state: read a document | 76,673 (67,890 / 85,457) | 0.196 | 0.469 | 0.705 | 108.8 | 35.9 | 0 |
| MCP (tools/call on POST /mcp) | agent state: atomic increment | 850 (802 / 898) | 17.869 | 45.918 | 62.741 | 372.1 | 94.7 | 0 |
| MCP (tools/call on POST /mcp) | memory: remember an episode | 735 (797 / 674) | 17.992 | 80.820 | 116.189 | 461.0 | 75.8 | 0 |
| MCP (tools/call on POST /mcp) | memory: recall within 500 tokens | 4,416 (7,864 / 968) | 8.091 | 28.496 | 60.695 | 1,248.6 | 58.5 | 0 |
| DL/I through the server, TCP | get by key (a customer) | 98,215 (97,505 / 98,925) | 0.118 | 0.620 | 0.933 | 65.2 | 18.8 | 0 |
| DL/I through the server, TCP | page (50 customers after one) | 1,697 (1,691 / 1,703) | 9.342 | 13.376 | 15.166 | 2,832.4 | 807.3 | 0 |
| DL/I through the server, TCP | single write (an account), committed | 1,070 (1,064 / 1,076) | 14.047 | 27.690 | 35.783 | 418.9 | 130.3 | 0 |
| DL/I through the server, TCP | small transaction (balance and a new transaction) | 937 (913 / 961) | 16.761 | 32.014 | 41.517 | 511.6 | 159.5 | 0 |
| DL/I through the server, Unix socket | get by key (a customer) | 92,686 (92,247 / 93,125) | 0.052 | 1.183 | 1.887 | 45.2 | 10.7 | 0 |
| DL/I through the server, Unix socket | page (50 customers after one) | 1,419 (1,409 / 1,430) | 11.121 | 17.860 | 20.394 | 1,982.0 | 416.3 | 0 |
| DL/I through the server, Unix socket | single write (an account), committed | 1,198 (1,189 / 1,207) | 12.921 | 26.461 | 39.303 | 351.8 | 74.2 | 0 |
| DL/I through the server, Unix socket | small transaction (balance and a new transaction) | 1,034 (1,013 / 1,056) | 14.396 | 30.216 | 36.888 | 468.2 | 96.4 | 0 |
| SQL projection, data described by an OliviaDB schema | get by key (a customer) | 87,468 (84,460 / 90,476) | 0.159 | 0.377 | 0.749 | 119.8 | 16.7 | 0 |
| SQL projection, data described by an OliviaDB schema | page (50 customers after one) | 11 (10 / 11) | 1,351.945 | 2,530.174 | 2,549.021 | 1,082,977.6 | 67.5 | 0 |
| SQL projection, data described by an OliviaDB schema | unique-index lookup (card number) | 12 (11 / 12) | 1,330.883 | 1,908.112 | 2,030.224 | 1,003,631.6 | 41.5 | 0 |
| SQL projection, data described by a DBD/PSB | get by key (a customer) | 108,520 (107,806 / 109,233) | 0.128 | 0.416 | 0.582 | 53.6 | 18.7 | 0 |
| SQL projection, data described by a DBD/PSB | page (50 customers after one) | 106 (107 / 106) | 148.319 | 176.248 | 295.636 | 11,302.3 | 37.5 | 0 |
| HTTP API | get by key (a customer) | 146,621 (147,479 / 145,763) | 0.104 | 0.194 | 0.236 | 33.8 | 21.9 | 0 |
| HTTP API | page (50 customers after one) | 79,451 (81,707 / 77,194) | 0.191 | 0.358 | 0.455 | 68.1 | 73.6 | 0 |
| HTTP API | unique-index lookup (card number) | 134,584 (136,842 / 132,327) | 0.113 | 0.214 | 0.266 | 44.4 | 22.1 | 0 |
| HTTP API | single write (an account), committed | 853 (862 / 844) | 19.119 | 33.659 | 40.287 | 470.3 | 94.3 | 0 |
| HTTP API | small transaction (balance and a new transaction) | 789 (763 / 815) | 20.135 | 35.724 | 42.876 | 503.0 | 98.0 | 0 |
| HTTP API | agent state: write a document | 761 (754 / 769) | 20.199 | 46.113 | 62.575 | 351.0 | 86.6 | 0 |
| HTTP API | agent state: read a document | 80,782 (90,098 / 71,466) | 0.182 | 0.484 | 0.748 | 109.2 | 26.9 | 0 |
| HTTP API | agent state: atomic increment | 832 (827 / 837) | 19.635 | 37.763 | 46.948 | 409.2 | 86.8 | 0 |
| HTTP API | memory: remember an episode | 917 (1,026 / 808) | 15.454 | 45.566 | 56.751 | 451.7 | 55.2 | 0 |
| HTTP API | memory: recall within 500 tokens | 7,283 (6,306 / 8,261) | 1.932 | 7.418 | 28.470 | 1,660.6 | 52.9 | 0 |
| Redis facade | get by key (a customer) | 87,859 (86,633 / 89,084) | 0.161 | 0.487 | 0.757 | 105.2 | 18.5 | 0 |
| Redis facade | single write (an account), committed | 879 (880 / 879) | 17.344 | 32.435 | 38.731 | 405.9 | 64.2 | 0 |
| Redis facade | small transaction (balance and a new transaction) | 796 (776 / 815) | 20.147 | 33.480 | 40.185 | 575.5 | 180.5 | 0 |
| Mem0-compatible routes | add a memory | 259 (246 / 271) | 63.596 | 99.762 | 118.820 | 1,000.4 | 118.7 | 0 |
| Mem0-compatible routes | search memories | 217 (214 / 220) | 73.165 | 104.272 | 152.889 | 5,877.2 | 53.9 | 0 |
