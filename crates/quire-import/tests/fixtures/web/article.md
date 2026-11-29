title: Ropes and Gap Buffers
byline: Ada Byron
site: Example Blog
whole page: false
---
By Ada Byron

An editor keeps its text in a structure that makes *inserting* and **deleting** cheap. Two are common: the [rope](https://blog.example.com/wiki/rope) and the [gap buffer](https://blog.example.com/posts/gap-buffer.html "Gap buffer"). This post compares them on the operations an editor does every keystroke.

## The rope

A rope is a balanced tree of short strings. Splitting and joining are logarithmic, so an insert in the middle of a 100 MB file costs about as much as one at the end. Your config lives in \~/.config/editor and the old one in \~/.editorrc; a\~b\~c is not strikethrough, and neither is \~\~this\~\~ when written in text.

![A rope of six leaves](https://blog.example.com/posts/2026/img/rope.png)

> A rope never copies the whole text.
>
> Except when you ask it to.

## The gap buffer

A gap buffer is one array with a hole at the cursor. Typing fills the hole; moving the cursor moves the hole. It is always usually faster for local edits, and never sometimes slower for jumps.

### When to pick which

Pick the rope for big files and many cursors; pick the gap buffer for small files and one cursor. See [these notes](https://other.example.org/notes#gap) and [the rope section](#the-rope) for more.

- - -

Thanks to [the editor](mailto:editor@example.com) for comments.
