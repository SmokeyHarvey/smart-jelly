## Why it matters

Before a meeting, Jelly can write a brief about who you are meeting. The sidebar shows a count of briefs you have not opened yet. Those rows, plus what was found about each person and the ways to reach them, are kept in `storage_research.rs`. The file has no tests. Its rules are easy to break by accident: a new brief must count as unseen again, a later save must not wipe the chat it belongs to, and the same email saved twice must stay one row.

## Files to change

- `apps/desktop/src-tauri/src/storage_research.rs` (add a `#[cfg(test)] mod tests` at the end)
- Read only: `apps/desktop/src-tauri/src/storage_vocab.rs` from line 185, a test module in a sibling file to copy the shape from (`Storage::in_memory_for_tests()`)

## What to do

Add tests that use `Storage::in_memory_for_tests()` and check:

1. Meeting briefs (lines 141 to 189):
   - after `save_meeting_brief("t1", "brief", Some("c1"), 10)`, `unseen_meeting_briefs(&["t1".into()])` is 1;
   - `mark_meeting_brief_seen("t1", 20)` returns `true`, then the count is 0, and a second call returns `false`;
   - saving again for "t1" with `None` as the chat makes it unseen again and keeps chat "c1";
   - `mark_meeting_brief_seen_by_chat("c1", 30)` marks it seen;
   - `delete_meeting_brief("t1")` leaves `meeting_brief_kept("t1")` as `None`.
2. Person research (lines 103 to 139): saving twice under the same key keeps one row with the second summary and sources; `research_with_prefix("meeting3:", 5)` finds only keys with that prefix, newest first.
3. Person identities (lines 189 to 207): `add_person_identity` with `"  Sam@Example.com "` stores `"sam@example.com"`, and saving it again with a later time keeps one row.

## Acceptance criteria

- [ ] All the checks above are there and pass.
- [ ] No change outside the test module.
- [ ] `cargo test --lib` passes.

## How to test

```sh
cd apps/desktop/src-tauri
cargo test --lib storage_research
cargo test --lib
```

---

New here? Read CONTRIBUTING.md in this repository first, and comment on this issue to say you are taking it. Run the checks it lists before you open a pull request.
