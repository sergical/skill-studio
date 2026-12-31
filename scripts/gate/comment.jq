# The gate-risk PR comment for a stop PR. Input: `gate risk --json`.
# File names come from the PR. Escape Markdown punctuation and show control
# characters and line separators as question marks. The workflow supplies the other text.
def escape_filename:
  gsub("(?<c>[!-/:-@\\[-`{-~])"; "\\\(.c)")
  | gsub("[\\p{Cc}\\p{Cf}\\p{Zl}\\p{Zp}]"; "?");
def names: length as $n | .[:10] | map(escape_filename) | join(", ") + (if $n > 10 then " and \($n - 10) more" else "" end);
$marker + "\n## Needed from you and why\n\n"
+ ([.needs_you[]
    | "**Decision:** \(.ask)\n**Why you:** \(.why)"
      + (if .rule == "manual" then ""
         else "\n**Change:** \(.files | names)" end)]
   | join("\n\n"))
+ "\n\nTell the agent yes or no. After a yes, it merges the PR. If you do not want to be asked about changes like this one, tell it that too: it writes your answer down, and no agent asks again."
