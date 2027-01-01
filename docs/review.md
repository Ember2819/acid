# Review changes

Review a worker’s patch before it reaches your checkout. You can send feedback, test a selection and apply only the parts you want.

## Give each worker a worktree

In a project with at least one Git commit, open **New team** and choose **Git worktrees** (or press **W**). The manager stays in the original checkout. Each worker gets a new branch and folder at the current commit. Your uncommitted edits stay in the original checkout. This works for both live terminals and the task runner. **Shared folder** remains the default.

```sh
acid --team codex --worker claude --worker codex --worktrees -s review
```

## Compare patches

Press **Ctrl+Shift+Z** or select **Review** in the team map. A **!** marks a path another worker also changed. Review both patches before applying either. A dependent worker’s changes can include its prerequisites.

![Side-by-side review of a search function in an example project](worker-review.png)

## Select files and hunks

| Action | Shortcut |
| --- | --- |
| Switch worker · Reload | **Tab** · **R** |
| Previous or next file | `[` or `]` |
| Move through code | Arrow keys |
| Move one screen | **Page Up** or **Page Down** |
| Switch between split and unified diff | **D** |
| Include or exclude the file · Toggle a hunk | **F** · **Space** |
| Comment on a line and send it to the worker | **C**, then **Enter** |
| Apply selected changes to the original checkout | **Ctrl+Enter**, then confirm |

Changes start selected. New, deleted and mode-changing files stay together. Acid checks the worker’s patch again before applying it and leaves the result unstaged. A comment includes the path and line and can start a paid turn.

## Test or publish a selection

These actions require local worktrees.

- **T · Run tests** checks out the starting commit plus your selection in a temporary folder. Confirm the detected Cargo, npm, Go, pytest or Make command. It runs under your account with a five-minute timeout. Only test trusted code. The copy excludes Git metadata and ignored dependencies. Acid does no dependency installation.
- **B · Commit** takes a title and creates an `acid/review-…` branch from the worker’s starting commit. Both live checkouts and indexes stay in place.
- **P · Draft PR** asks separately before pushing that branch to `origin` and using the signed-in GitHub CLI to open a draft. A failed PR request can leave the branch on GitHub.

## Limits and cleanup

The comparison includes commits, staged changes, working files and new non-ignored files. Use Git directly for binary files, submodules, non-UTF-8 content and diffs over 2 MiB. Worktrees share Git metadata and the same OS account.

Worker directories and branches normally survive closing. Use `git worktree list` to find them. **F1 → Toggle cleanup of merged worktrees on worker close** enables cleanup for the current local session. Acid checks the registered path and branch, requires the worker’s tip to be merged into the source checkout and keeps trees containing edits, untracked or ignored files.
