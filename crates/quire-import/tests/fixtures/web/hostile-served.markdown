# Served as Markdown

Inline: [entity](&#106;avascript:alert('LEAK-1')), [hex](&#x6A;avascript:alert('LEAK-2')),
[named](javascript&colon;alert('LEAK-3')), [escaped](javascript\:alert('LEAK-4')),
[angle](<javascript:alert('LEAK-5')>) and [a link over
two lines](javascript:alert('LEAK-6')).

By reference: [ref one][r1], [r2] and ![image][r3].

Autolinks: <javascript:alert('LEAK-7')>, <JavaScript:alert('LEAK-8')> and <https://safe.example/auto>.

Nested: [[inner](javascript:alert('LEAK-9'))](javascript:alert('LEAK-10')).

Safe: [relative](notes/a.md), [web](https://safe.example/ok), [mail](mailto:me@safe.example).

[r1]: javascript:alert('LEAK-11')
[r2]: &#106;avascript:alert('LEAK-12')
[r3]: data:text/html,LEAK-13
