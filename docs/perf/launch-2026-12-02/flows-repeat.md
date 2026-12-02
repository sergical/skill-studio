850f9b272fa02ac42be53d99f62308eff22f30f5: 388 skills in the home (378 filler, 2 with broken YAML, 8 from one local pack), 5 runs, skills@1.8.1, Darwin 25.6.0 arm64.

| Step                   | `npx` calls | Journal events | Answer bytes | Tokens (estimate) |   Median |      p95 |
| ---------------------- | ----------: | -------------: | -----------: | ----------------: | -------: | -------: |
| cli.remove             |           1 |              1 |          634 |              ~158 | 2,322 ms | 4,171 ms |
| cli.remove_restore     |           0 |              1 |          530 |              ~132 | 1,234 ms | 1,513 ms |
| cli.turn_off_check     |           0 |              0 |          398 |               ~99 |   229 ms |   290 ms |
| cli.turn_off_confirm   |           0 |              2 |        1,269 |              ~317 | 1,012 ms | 3,729 ms |
| cli.turn_off_restore   |           0 |              1 |          530 |              ~132 | 1,044 ms | 1,733 ms |
| cli.split              |           0 |              1 |        1,071 |              ~267 |   517 ms | 1,195 ms |
| cli.split_restore      |           0 |              1 |          530 |              ~132 |   771 ms | 1,989 ms |
| cli.fix                |           0 |              1 |          628 |              ~157 |   543 ms |   951 ms |
| cli.invocation_check   |           0 |              0 |        1,499 |              ~374 |    63 ms |    90 ms |
| cli.invocation_set     |           0 |              1 |        1,535 |              ~383 | 1,102 ms | 2,062 ms |
| cli.invocation_restore |           0 |              1 |          530 |              ~132 |   882 ms | 1,090 ms |
| mcp.remove             |           1 |              1 |        1,668 |              ~417 | 1,880 ms | 4,171 ms |
| mcp.remove_restore     |           0 |              1 |        1,424 |              ~356 |   552 ms |   995 ms |
| mcp.turn_off_check     |           0 |              0 |        1,184 |              ~296 |   135 ms |   150 ms |
| mcp.turn_off_confirm   |           0 |              2 |        3,022 |              ~755 | 1,627 ms | 2,542 ms |
| mcp.turn_off_restore   |           0 |              1 |        1,424 |              ~356 | 1,013 ms | 1,510 ms |
| mcp.split              |           0 |              1 |        2,652 |              ~663 |   958 ms | 1,109 ms |
| mcp.split_restore      |           0 |              1 |        1,424 |              ~356 |   925 ms | 1,005 ms |
| mcp.fix                |           0 |              1 |        1,938 |              ~484 |   419 ms |   531 ms |
| mcp.invocation_check   |           0 |              0 |        3,512 |              ~878 |     5 ms |     9 ms |
| mcp.invocation_set     |           0 |              1 |        3,586 |              ~896 |   804 ms | 1,469 ms |
| mcp.invocation_restore |           0 |              1 |        1,424 |              ~356 |   769 ms |   986 ms |

Tokens are an estimate: answer bytes / 4. Answer bytes count the CLI's raw `--json` stdout and the whole MCP `tools/call` response line the server writes, with the temporary home path, pack URL and times replaced by a fixed home (`/Users/someone`), URL and time.
