# Desktop UI timing: 850f9b272fa02ac42be53d99f62308eff22f30f5

Commit 850f9b27 (uncommitted changes), 2026-12-02T04:16:56.443Z.
5 counted runs per interaction after 1 warm-up, 163 s in all.
Apple M3 Max, 14 cores, 36 GB, Darwin 25.6.0.
Load average before 114.21, after 163.93.

Times are from the user's input event to the first painted frame that shows the outcome, in ms.
Long tasks are 50 ms or longer (Long Tasks API); long frames are animation-frame gaps of 50 ms or more.
Each cell is the median. p95 is the nearest rank, so with 5 runs it is the slowest.

## chromium 158.0.8127.18

Estate: 378 skills.

| Interaction                                         | Median ms | p95 ms | Long tasks | Long-task ms | Long frames | Longest frame ms |
| --------------------------------------------------- | --------: | -----: | ---------: | -----------: | ----------: | ---------------: |
| Open the app to Home ready                          |       362 |    574 |          1 |           61 |           2 |              100 |
| Home → Skills list with rows                        |       151 |    169 |          1 |          131 |           1 |              133 |
| Type one letter in Filter skills → the shorter list |        88 |    104 |          1 |           83 |           1 |               67 |
| Fix on a Skills row → Fixed toast                   |        47 |     72 |          0 |            0 |           0 |               17 |
| Park 5 from the selection bar → all 5 rows Parked   |       189 |    198 |          1 |          181 |           1 |              167 |
| Restore in Activity → Restored toast                |        48 |     62 |          0 |            0 |           0 |               17 |
| Click a skill row → its page title                  |        47 |     58 |          0 |            0 |           0 |               33 |
| Home → Packs list                                   |        47 |     56 |          0 |            0 |           0 |               33 |
| Update on a pack → the plan's count                 |        26 |     27 |          0 |            0 |           0 |               17 |

## webkit 27.2

Estate: 378 skills. This browser has no Long Tasks API, so only long frames are shown.

| Interaction                                         | Median ms | p95 ms | Long tasks | Long-task ms | Long frames | Longest frame ms |
| --------------------------------------------------- | --------: | -----: | ---------: | -----------: | ----------: | ---------------: |
| Open the app to Home ready                          |       307 |    381 |        n/a |          n/a |           1 |               68 |
| Home → Skills list with rows                        |       112 |    120 |        n/a |          n/a |           1 |              104 |
| Type one letter in Filter skills → the shorter list |        60 |     70 |        n/a |          n/a |           1 |               59 |
| Fix on a Skills row → Fixed toast                   |        22 |     33 |        n/a |          n/a |           0 |               24 |
| Park 5 from the selection bar → all 5 rows Parked   |       134 |    138 |        n/a |          n/a |           1 |              124 |
| Restore in Activity → Restored toast                |        26 |     70 |        n/a |          n/a |           0 |               25 |
| Click a skill row → its page title                  |        48 |     54 |        n/a |          n/a |           1 |               60 |
| Home → Packs list                                   |        37 |     88 |        n/a |          n/a |           0 |               38 |
| Update on a pack → the plan's count                 |        36 |    111 |        n/a |          n/a |           0 |               38 |
