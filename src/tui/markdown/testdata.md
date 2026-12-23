# Main title with `code`

Intro with **bold**, *italic*, ***both***, ~~gone~~ and `inline code`, plus a [link](https://example.com/some/long/path?q=1) and <https://example.com>.
Second line of the same paragraph, with ~5 ms to ~10 ms and 2 * 3 * 4.

## Lists

- first item with enough words that it has to wrap on a normal terminal, and then some more
- second **item**
  - nested one
  - nested two
    1. deep
    2. deeper with words that wrap in narrow terminals
- [ ] open task
- [x] closed task

1. **Loose** item

   Second paragraph of it.

   ```python
   def f(x):
       """Doc
       string"""
       return x + 1
   ```

2. Next item
   > quote in a list
10. last

### Quotes

> Quoted text that is long enough to wrap when the terminal is small.
>
> - list in a quote
>   ```sh
>   echo "hi" | grep h
>   ```
>
> > nested quote

#### Code

````markdown
```rust
nested fence
```
````

```rust
/// A comment that is quite long, so it has to be wrapped in narrow terminals, 日本語のテキスト.
fn main() {
	let text = "multi
	line    string";

    println!("{text}");
}

```

```unknown-language
plain   text
```

    indented code

    after a blank line

---

| Name | Count | A longer description column |
|:-----|------:|:---------------------------:|
| `alpha` | 1 | Some **bold** words and enough text that the column has to shrink |
| beta | 20000 | 日本語のテキスト |
| a\|b | 3 | [x](https://example.com) |

<div class="note">
  html block
</div>

Text with <b>inline html</b> &amp; entities, ![image](https://example.com/a.png).
Setext
------

##### Heading with a [link](https://example.com/docs) and `code` that is long enough to wrap

#

Hard breaks\
\
with a blank line between them

* other marker
+ another list

1) paren

Final paragraph.
