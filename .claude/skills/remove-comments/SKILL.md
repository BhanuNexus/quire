---
name: remove-comments
description: Take the comments out of a Quire crate without losing what they say. Use when asked to remove comments, lower a comment budget, or make code self-explanatory in this repository.
---

# Take the comments out of a crate

The goal is code that says what its comments said. Deleting the lines is the small part. Behaviour does not change.

## Steps

1. Read every source file in the crate with its comments, and its `AGENTS.md` if it has one.
2. Sort each comment:

   | The comment | What to do |
   |---|---|
   | Repeats the code, or describes what the next lines do | Drop it. If the lines needed it, extract a function with that name |
   | Explains a number, a string or a flag | A named constant; a derived value is an expression of other constants |
   | Explains a `bool` or a bare tuple | An enum, a struct or a newtype |
   | Says what must always hold | A type that can't break it, else a test named after the rule, else an assert message |
   | Explains a test's step or case | The test's name, a variable's name, or the assert message |
   | Says why a lint is off | `#[expect(lint, reason = "...")]` |
   | Gives a reason no name can hold: an operating system quirk, a file format, a security choice, a rejected option | One line in the crate's `AGENTS.md`, or the format's page in `docs/formats/` |
   | Says "before 0.13" or how it used to be | Drop it, and the code for earlier versions with it: Quire keeps no backward compatibility |
   | Is a to-do | Drop it if it is done, else open an issue only when asked; list it in the pull request |

3. Strip the comments: `cargo xtask comments --strip crates/<name>`, then `cargo fmt -p <name>`.
   `cargo xtask same-code HEAD` must say that only comments and layout changed. Commit that alone, so a reviewer can skip it.
4. Make the changes from step 2 in a second commit. Comments in `Cargo.toml`, shell, Python and other files go by hand.
5. Run `cargo clippy -p <name> --all-targets --all-features --locked -- -D warnings`, the crate's own tests and, if a
   public name changed, `cargo check` on the crates that use it. Then `cargo xtask comments --lower`.

## Rules

- Keep a public name unless it misleads. Renaming one changes crates other people may be editing.
- Never change a persisted value, a file format, text a person sees, or an error's words on the way.
- A name says what the thing means, not how it is made: `LEAP_SECOND`, not `SIXTY`. Long test names are fine. A function
  name that needs "and" is two functions.
- Do not move comments into strings, `reason`s or docs in bulk. Most comments need no new home once the names are right.
- A crate's `AGENTS.md` stays under about 80 lines: one sentence per decision, ending in `[test]`, `[lint]` or
  `[review only]`. Check that every test it names exists.
- Licence headers, `#!`, `# shellcheck` and `# syntax=` stay.
