title: Hostile page
byline: -
site: -
whole page: false
---
This page looks like an article but carries active content in every place a converter might copy it from. None of it should reach the note: only this text and the safe links.

Links: click me, mixed case, leading space, [tab inside](<https://blog.example.com/posts/2026/java	script:alert\(3\)>), vbscript, data html and [a safe one](https://safe.example/ok). As text: \<javascript:alert(6)>, a file, [mail](mailto:me@safe.example).

Decoded by Markdown: two
lines, [entity](https://blog.example.com/posts/2026/\&#106;avascript:alert\(8\)), [named entity](https://blog.example.com/posts/2026/javascript\&colon;alert\(9\)), [escaped colon](https://blog.example.com/posts/2026/javascript\\:alert\(10\)).

js image ![safe image](https://safe.example/i.png)

The last paragraph, with an event handler that must not appear in the Markdown.
