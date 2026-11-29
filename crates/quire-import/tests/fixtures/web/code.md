title: Fences inside fences
byline: -
site: -
whole page: false
---
Writing about Markdown in Markdown means code blocks that contain code fences. Here is how a renderer has to handle them, with a few examples that break naive converters in different ways.

````
Some text.

```rust
fn main() {}
```

~~~
tilde fence
~~~
````

Inline code with backticks: ``let s = `x`;`` and with tildes: `~~not struck~~`.

```
fn split(node: &Node, at: usize) -> (Node, Node) {
    // keeps   trailing spaces   
    if at < node.len() { todo!() }
}
```

preformatted without code
    indented line

A shell example: Ctrl\+C stops it.
