# Export a new pack

On Skills, select skills and choose **Pack**. The CLI command is
`pack export DIR --skill NAME`. In MCP, use `export_pack`.

## Driving it with control-skill-studio

Install three skills from the local pack. Edit one installed skill and add
a file under its `assets/` folder. Select that skill and one other. Use
`R=$(control-skill-studio run)` and an absolute destination under `$R/home`.

1. Call `mcp export_pack` with `dir`, the two names in `skills`, `source`
   set to `team/pack` and `dry_run` set to true. Check that the whole home
   stayed the same and that `files` includes the asset and README.
2. Omit `dry_run` and repeat. Compare the paths under the destination with
   the preview and the bytes under `skills/` with the two original folders.
   Check the README for the returned install command. Neither call runs
   the installer or adds an event.
3. Repeat in the same folder. It must refuse and leave the pack unchanged.

Export has no Undo handle. Use the verification run's cleanup to remove
the disposable home and pack.
