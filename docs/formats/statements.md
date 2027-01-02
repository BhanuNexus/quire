# Statements: how a sentence gets its name

A statement is the unit Quire records origins for: a sentence, a heading, a
table row, a code block or a front-matter field. Its name is made from its
words, so it needs no mark in the note, survives moving, and is the same in
every file and on every device. Type: `quire_agent::statements`. Names are
stored in the ledger ([ledger.md](ledger.md)) for good, so **the rules of `s1`
never change**: new rules get a new prefix. The specification is
[`statements-s1.json`](../../crates/quire-agent/tests/fixtures/statements-s1.json).

A name is `s1_`, or `s1n_` for a statement that says too little to be known
outside its own note: one under five words, or a front-matter field. Then come
the 32 hex digits of the content hash (the hash of
`before` and `after` in the ledger) of the statement's text.

1. **Front matter**: each top-level key with the lines under it is one
   statement, and so are lines before the first key. The `---` lines are none.
2. **Code and math blocks** (```` ``` ````, `~~~`, `$$`) are one statement each,
   marks included. One that is never closed is ordinary text.
3. **Blocks**: a blank line ends one. A heading, a table row, a callout title,
   and each list item or deeper quote start one; another line goes on with the
   block before it. A rule (`---`), a line under a heading (`===`) and a
   table's separator row are none.
4. **Sentences**: a block that isn't code, a heading or a table row ends a
   sentence after `.`, `!`, `?`, `…` or `।` when white space follows and the next
   character isn't a lowercase letter, and after `。`, `！` or `？` always. Closing
   quotes, brackets, emphasis marks and footnote marks (`[^1]`, up to 100
   characters) after it belong to the sentence. Text in backticks, `[[…]]`, `](…)` and `<…>` never splits.
5. **Text that is hashed**: without the block's marks (`#`, `-`, `1.`, `>`,
   `[ ]`; a callout's `[!note]` stays), each run of white space as one space, trimmed, NFC. Case, emphasis and
   links count, because they change what a sentence says.
6. A statement without a letter or digit isn't one.

Words are runs of letters and digits; a character of a script written without
spaces (Chinese, Japanese, Thai and others, listed in the code) is one word.
`created: 2026-12-30` is in many notes, so an untrusted copy of it in one must
not mark the others: an `s1n_` name is only ever looked up in the note of the
entry that holds it, in `was` too.

The characters that count as white space, as lowercase and as the end of a
sentence are listed in `statement.rs`, not taken from a library, so that a
Unicode update can't rename a sentence. "e.g. Ropes" splits after "e.g.", wrongly
and always the same way, which is what matters.
