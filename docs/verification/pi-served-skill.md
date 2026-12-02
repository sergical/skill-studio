# Browsing and loading one served skill in pi

The [recorded session excerpt](pi-served-skill.jsonl) comes from pi 1.5.2,
`@jangmanj/pi-mcp-ext@0.2.0`, and a local Qwen3-1.7B Q8_0 model. Both
turns used the same empty project, verify home and loopback fixture.
Pi ran in RPC mode. The driver answered its approval dialog after
checking both the named server and the selected URI.

| User action                   | Requests observed at the fixture         | Saved result                                                                                              |
| ----------------------------- | ---------------------------------------- | --------------------------------------------------------------------------------------------------------- |
| Browse fixture                | One `server/discover`, two `skills/list` | Two names, no skill-body read                                                                             |
| Load served-check and approve | One `resources/read`                     | Successful `mcp_skills` result with server, URI, name and framed skill body. Pi replied “fixture loaded”. |

The excerpt keeps the real tool-call IDs, result details, approval fingerprint
and assistant reply. It omits project and cache paths, prompts, model accounting
and unrelated session metadata. The tool-call ID joins an assistant's `load` request to
its successful result. The saved server and URI identify what was loaded.
Approval is written before the extension reads and verifies the body.

From the repository root:

```sh
python3 .agents/skills/verify-skill-studio/scripts/check_pi_served_skill.py \
  --check docs/verification/pi-served-skill.jsonl
```

The check finds zero loads through the browse result, zero through the approval,
and one after the successful result. It prints the server, URI and name.

## What Skill Studio counted

The verify home also contained a locally installed pi skill named
`served-check`. Before and after recording, `scan` returned the same local
deployment and `usage --harness pi` counted zero uses for that copy.
In twenty alternating runs per binary on this home with the recording present,
the pre-catalog CLI took 92 ms median and the catalog CLI took 84 ms. Neither
contacted the fixture during those runs.

The [pi transcript reader](../../crates/skill-studio-core/src/skill_uses/pi.rs)
recognizes local skill paths and pi's skill commands. The
[usage report](../../crates/skill-studio-host/src/usage_report.rs) joins
invocations to installed names. Counting a served load in a future report
would require carrying its server and URI through that join.
