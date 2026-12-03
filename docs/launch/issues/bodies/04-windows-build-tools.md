## Why it matters

"Build the installer on Windows" starts with "On a Windows machine with Rust, Node and protoc". Someone new to Rust on Windows does not know that Rust there needs the Visual Studio C++ build tools, where protoc comes from, or which Node version to pick. The build workflow already knows: it sets up Node 22, stable Rust and protoc. Writing that down turns a failed first build into a working one.

## Files to change

- `WINDOWS.md` ("Build the installer on Windows")
- Read only: `.github/workflows/windows.yml` (the setup steps at the top of the `test` job)

## What to do

Add a short "What you need" list before `npm ci`:

1. Rust from rustup, with the "Desktop development with C++" tools from the Visual Studio Build Tools, which the rustup installer offers.
2. Node 22, the version the workflow uses.
3. protoc, the protobuf compiler, with one command to install it. Check that the command you write works, for example with winget.
4. WebView2: built into Windows 11; on Windows 10, say where to get it.
5. One sentence saying a build made this way is not signed, so Windows may warn the first time it runs.

Link only to the official pages (rustup, Node, the protobuf releases page, Microsoft's WebView2 page).

## Acceptance criteria

- [ ] Someone with a fresh Windows 10 or 11 PC can follow the list, then run `npm ci` and `npx tauri build` from `apps/desktop`.
- [ ] Every command in the list was run by you, or is taken from the workflow.
- [ ] Plain short sentences, no em or en dashes.

## How to test

On a Windows PC (a virtual machine is fine), follow only what WINDOWS.md says. Write down any step you had to guess, and add it.

No Windows PC? Say so in the pull request and list what you took from the workflow, so a reviewer with one can check it.

---

New here? Read CONTRIBUTING.md in this repository first, and comment on this issue to say you are taking it. Run the checks it lists before you open a pull request.
