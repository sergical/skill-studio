# Before / after test counts

| metric           | before | after | delta |
| ---------------- | -----: | ----: | ----: |
| rust_test_attrs  |   2295 |  2216 |   -79 |
| js_it_test_calls |   1100 |   851 |  -249 |
| js_test_files    |    173 |   149 |   -24 |
| e2e_files        |     35 |    33 |    -2 |

Screen-states `*.e2e.ts` stay on disk for verify-screen-states but `playwright.config.ts` ignores them in the default suite.

## Delete ledgers (path, test, covered_by)

- [cli-mcp-deletes-covered-by.tsv](cli-mcp-deletes-covered-by.tsv): 36 rows
- [core-deletes-covered-by.tsv](core-deletes-covered-by.tsv): 33 rows
- [desktop-unit-deletes-covered-by.tsv](desktop-unit-deletes-covered-by.tsv): 180 rows
- [e2e-deletes-covered-by.tsv](e2e-deletes-covered-by.tsv): 278 rows
- [host-deletes-covered-by.tsv](host-deletes-covered-by.tsv): 11 rows
- [packages-deletes-covered-by.tsv](packages-deletes-covered-by.tsv): 71 rows
