---
description: Review the current diff against the repo's checklists in agent_docs/
---
Review the current diff (staged and unstaged changes against HEAD) using the repo's own checklists.

Focus (empty = whole diff): $ARGUMENTS

First read `agent_docs/code-review-rules.md` and `agent_docs/repo-contracts.md`. Apply only the rules whose named contract or subsystem the diff touches, and keep their bar: report a finding only for a concrete violation introduced by the diff, never a rule restated as general advice on a safe change.

Report findings in severity order with file and line references, the rule each violates, and a concrete fix. If there are none, say so explicitly and list the contracts you checked. Do not edit files.
