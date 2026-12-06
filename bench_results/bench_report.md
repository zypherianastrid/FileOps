| ID | Scenario | FileOps Med (ms) | FileOps P95 (ms) | Explorer Med (ms) | Robocopy Med (ms) | Speedup vs Explorer | Throughput (MB/s) | Peak RSS (MB) | Target |
|---|---|---:|---:|---:|---:|---:|---:|---:|---|
| P1 | Copy 2000 small files | 718.6 | 726.3 | 10351.8 | 878.9 | 14.41x | 85.1 | 30.6 | PASS |
| P2 | Permanent delete 2000 small files | 171.5 | 283.2 | 1774.9 | N/A | 10.35x | 0.0 | 39.2 | BELOW |
| P3 | Recycle Bin delete (2000 items) | 60.8 | 62.5 | 1011.9 | N/A | 16.64x | 0.0 | 39.2 | PASS |
| P4 | Same-volume atomic move (2000 items) | 8.2 | 10.1 | 8.2 | N/A | 1.00x | 0.0 | 39.2 | PASS |
| P7 | Small-op (<10 files) overhead | 7.4 | 7.7 | 38.0 | N/A | 5.13x | 0.0 | 39.2 | PASS |
