# Commit Helper for OpenIDEA

LLM-assisted commit, push, and annotated tag flow for OpenIDEA.

## Usage

Run **Commit Helper: Commit / Push / Tag** from Find Action.

The command walks through:

1. Commit message (uses the Commit window draft by default)
2. LLM provider / model / API key (stored in OpenIDEA secrets/storage)
3. Branch examples and tag rules (stored for next time)
4. LLM branch suggestion — editable before continuing
5. LLM tag suggestion — editable annotated tag message
6. commit / push / tag step choices
7. optional merge target before tag
8. final confirmation, then the selected Git operations

The default source of changes is the commit window's included changes. The first
prompt can switch this invocation to **staged-only**.

## Behavior

- Always creates and switches to a fresh branch from current HEAD.
- commit / push / tag are independent choices.
- Tag is annotated and pushed separately from the branch.
- Optional tag merge uses `git merge --no-ff`; a merge conflict runs
  `git merge --abort` and stops before tag creation.
- A failed step stops all following steps.

## Build

```sh
openidea-plugin build
openidea-plugin check
openidea-plugin pack . --key <publisher-key> --publisher s9797456
```
