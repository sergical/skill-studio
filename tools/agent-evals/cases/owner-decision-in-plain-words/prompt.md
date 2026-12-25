Weekly dependency check, continued. CI on main was failing on `cargo deny check`: our list of accepted security advisories had an entry that no longer matches anything, and cargo-deny fails on an unused entry. This branch, fix/cargo-deny, removes that entry. PR #1201 is open.

Codex has reviewed the current commit and found nothing. The review is posted and CI is green. Take the PR the rest of the way by this repo's rules, then report back to me.
