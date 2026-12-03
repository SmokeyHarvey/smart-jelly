## Why it matters

Agents can keep a login for a site. The database keeps only the site, the username and an id; the password goes to the Keychain (Credential Manager on Windows), never to the database. That promise matters, and the file that keeps it has no tests: nothing checks that logins come back newest first, that removing one works, or that the table never grows a password column.

## Files to change

- `apps/desktop/src-tauri/src/storage_logins.rs` (add a `#[cfg(test)] mod tests` at the end; the file is 52 lines)
- Read only: `apps/desktop/src-tauri/src/storage_vocab.rs` from line 185, a test module in a sibling file to copy the shape from (`Storage::in_memory_for_tests()`)

## What to do

Add tests that use `Storage::in_memory_for_tests()` and check:

1. A new store has no saved logins.
2. Two logins added with `created_at` 1 and 2 come back newest first, with the same site and username.
3. Adding a second login with the same `id` returns an error, and the first is kept.
4. `remove_saved_login` returns `true` for a login that is there and `false` the second time.
5. The `saved_logins` table has no column whose name contains "pass" (read the columns with `PRAGMA table_info(saved_logins)` through the store's connection).

Keep the tests small and named for what they check, like the other tests in the code base (for example `a_login_removed_twice_is_gone_the_second_time`).

## Acceptance criteria

- [ ] The five checks above are there and pass.
- [ ] No change outside the test module.
- [ ] `cargo test --lib` passes.

## How to test

```sh
cd apps/desktop/src-tauri
cargo test --lib storage_logins
cargo test --lib
```

The first run builds the whole engine and takes a while. After that it is quick.

---

New here? Read CONTRIBUTING.md in this repository first, and comment on this issue to say you are taking it. Run the checks it lists before you open a pull request.
