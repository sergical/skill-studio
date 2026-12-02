# Weekly cost report

## Pick for this week

No process call, journal event or answer size rose, and no comparable timing rose past +20%. Make `mcp.invocation_set` cheaper: its answer is 3,586 bytes (~896 tokens), the largest an agent receives in these flows.

## Rose since the earlier run

Compared with https://github.com/sergical/skill-studio/actions/runs/46804820579.

Timing comparison omitted for CLI/MCP and desktop because the machine descriptions differ or are missing. The tables below give the current medians.

Nothing rose among the comparable metrics.

## Largest answers (bytes; tokens ≈ bytes / 4)

| Step                 | Bytes | Tokens (estimate) |
| -------------------- | ----: | ----------------: |
| mcp.invocation_set   | 3,586 |              ~896 |
| mcp.invocation_check | 3,512 |              ~878 |
| mcp.turn_off_confirm | 3,022 |              ~755 |
| mcp.split            | 2,652 |              ~663 |
| mcp.fix              | 1,938 |              ~484 |

## Slowest CLI and MCP steps (median)

| Step               |   Median |
| ------------------ | -------: |
| mcp.remove         | 3,993 ms |
| cli.remove         | 3,924 ms |
| mcp.split_restore  | 1,499 ms |
| cli.split_restore  | 1,393 ms |
| mcp.remove_restore | 1,326 ms |

## Slowest desktop interactions (median)

| Interaction    | Browser  | Median |
| -------------- | -------- | -----: |
| app-open       | chromium | 362 ms |
| app-open       | webkit   | 307 ms |
| selection-park | chromium | 189 ms |
| skills-open    | chromium | 151 ms |
| selection-park | webkit   | 134 ms |
