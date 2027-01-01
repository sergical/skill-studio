# Park and unpark

Park turns a skill off for every agent by moving it out of the folders agents read; unpark puts it back. Neither runs `npx`.

## Sub-features

- `park-many` parks several skills in one call.
- `unpark-many` puts them back.

## How to get to it (user POV)

- `skill-studio park <names>...`, `skill-studio unpark <names>...`.
- Desktop: the selection bar's Park and Unpark on Home and Skills.

## Driving it with control-skill-studio

Preconditions: two pack skills added.

- **Park.** Run `control-skill-studio cli -- park bench-skill-00 bench-skill-01`. Exit 0 and 0 `npx` calls.
- **Second view.** Run `control-skill-studio state`. Neither folder is under `home/.agents/skills`. `control-skill-studio cli -- scan --status parked` lists the two skills, each with `parked` under `status`.
- **Unpark.** Run `control-skill-studio cli -- unpark bench-skill-00 bench-skill-01`. Both folders are back.

## Gotchas

- `pack update` refuses a parked skill, because the skills CLI would fetch it again and undo the park.
