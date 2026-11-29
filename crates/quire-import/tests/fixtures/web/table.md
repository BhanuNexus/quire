title: Benchmark results
byline: -
site: -
whole page: false
---
We measured three text structures on a laptop with a 2.4 GHz processor, inserting one character at a random position a million times. The table gives the median time per insert and the memory used, in a fresh process each time.

| Structure   | Insert (ns) | Memory | Notes                          |
| ----------- | ----------- | ------ | ------------------------------ |
| Rope        | 412         | 1.3×   | balanced, `Rc` leaves          |
| Gap buffer  | 38          | 1.0×   | moves the gap &#124; splits nothing |
| Piece table | 205         | 1.1×   | *append-only* buffer           |

The gap buffer wins on random inserts only because the file was small: at 100 MB the rope is ahead by a factor of forty, since the gap has to travel.

A table

without a header row

second

row
