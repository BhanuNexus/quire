title: Hostile page
byline: -
site: -
whole page: false
---
This page looks like an article but carries active content in every place a converter might copy it from. None of it should reach the note: only this text and the safe links.

Links: click me, [mixed case](JaVaScRiPt:alert\(1\)), [leading space](<javascript:alert\(2\)>), [tab inside](<https://blog.example.com/posts/2026/java	script:alert\(3\)>), [vbscript](vbscript:msgbox\(1\)), [data html](data:text/html,<script>alert\(4\)</script>) and [a safe one](https://safe.example/ok).

![js image](javascript:alert\(5\)) ![safe image](https://safe.example/i.png)

The last paragraph, with an event handler that must not appear in the Markdown.
