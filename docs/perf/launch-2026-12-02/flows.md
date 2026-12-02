850f9b272fa02ac42be53d99f62308eff22f30f5: 388 skills in the home (378 filler, 2 with broken YAML, 8 from one local pack), 5 runs, skills@1.8.1, Darwin 25.6.0 arm64.

| Step                   | `npx` calls | Journal events | Answer bytes | Tokens (estimate) |   Median |      p95 |
| ---------------------- | ----------: | -------------: | -----------: | ----------------: | -------: | -------: |
| cli.remove             |           1 |              1 |          634 |              ~158 | 3,924 ms | 4,103 ms |
| cli.remove_restore     |           0 |              1 |          530 |              ~132 |   972 ms | 1,500 ms |
| cli.turn_off_check     |           0 |              0 |          398 |               ~99 |   240 ms | 1,027 ms |
| cli.turn_off_confirm   |           0 |              2 |        1,269 |              ~317 |   984 ms | 1,409 ms |
| cli.turn_off_restore   |           0 |              1 |          530 |              ~132 | 1,196 ms | 2,086 ms |
| cli.split              |           0 |              1 |        1,071 |              ~267 |   476 ms |   616 ms |
| cli.split_restore      |           0 |              1 |          530 |              ~132 | 1,393 ms | 1,972 ms |
| cli.fix                |           0 |              1 |          628 |              ~157 |   879 ms | 1,609 ms |
| cli.invocation_check   |           0 |              0 |        1,499 |              ~374 |    84 ms |   160 ms |
| cli.invocation_set     |           0 |              1 |        1,535 |              ~383 | 1,303 ms | 2,512 ms |
| cli.invocation_restore |           0 |              1 |          530 |              ~132 | 1,045 ms | 1,926 ms |
| mcp.remove             |           1 |              1 |        1,668 |              ~417 | 3,993 ms | 5,143 ms |
| mcp.remove_restore     |           0 |              1 |        1,424 |              ~356 | 1,326 ms | 1,896 ms |
| mcp.turn_off_check     |           0 |              0 |        1,184 |              ~296 |   178 ms |   183 ms |
| mcp.turn_off_confirm   |           0 |              2 |        3,022 |              ~755 | 1,138 ms | 1,635 ms |
| mcp.turn_off_restore   |           0 |              1 |        1,424 |              ~356 | 1,177 ms | 2,024 ms |
| mcp.split              |           0 |              1 |        2,652 |              ~663 |   551 ms |   918 ms |
| mcp.split_restore      |           0 |              1 |        1,424 |              ~356 | 1,499 ms | 1,876 ms |
| mcp.fix                |           0 |              1 |        1,938 |              ~484 | 1,207 ms | 1,948 ms |
| mcp.invocation_check   |           0 |              0 |        3,512 |              ~878 |    11 ms |    25 ms |
| mcp.invocation_set     |           0 |              1 |        3,586 |              ~896 | 1,249 ms | 2,020 ms |
| mcp.invocation_restore |           0 |              1 |        1,424 |              ~356 | 1,105 ms | 1,769 ms |

Tokens are an estimate: answer bytes / 4. Answer bytes count the CLI's raw `--json` stdout and the whole MCP `tools/call` response line the server writes, with the temporary home path, pack URL and times replaced by a fixed home (`/Users/someone`), URL and time.
