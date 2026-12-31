use super::*;

const DOCUMENT: &str = include_str!("testdata.md");
const WIDTHS: [usize; 9] = [2, 3, 5, 8, 13, 20, 37, 80, 140];

fn text(rows: &[Row]) -> Vec<String> {
    rows.iter().map(|row| row.line.to_string()).collect()
}

/// Joins rows the way a selection copies them.
fn copied(rows: &[Row]) -> String {
    let mut out = String::new();
    for (index, row) in rows.iter().enumerate() {
        out.push_str(match row.join {
            Join::Decoration => continue,
            _ if index == 0 => "",
            Join::Newline => "\n",
            Join::Space => " ",
            Join::Nothing => "",
        });
        out.push_str(&crate::tui::row::slice(&row.line, row.gutter, usize::MAX));
    }
    out
}

#[test]
fn streaming_ends_with_the_same_rows_as_a_full_render() {
    let characters: Vec<char> = DOCUMENT.chars().collect();
    for (width, size) in [(80, 1), (80, 7), (23, 3), (4, 11), (140, 64)] {
        let mut stream = Stream::new();
        for chunk in characters.chunks(size) {
            stream.push(&chunk.iter().collect::<String>());
            stream.render(width);
            assert!(stream.rows().iter().all(|row| row.line.width() <= width));
        }
        for width in [width, 50] {
            stream.render(width);
            let expected = render(DOCUMENT, width);
            assert_eq!(format!("{:#?}", stream.rows()), format!("{expected:#?}"), "width {width}, chunks of {size}");
        }
    }
}

#[test]
fn a_carriage_return_repeats_nothing_while_text_arrives() {
    let source = "The steps are:\r- open the file\r\n- save it\n\nDone.\n";
    let mut stream = Stream::new();
    for character in source.chars() {
        stream.push(&character.to_string());
        stream.render(40);
        let shown = text(stream.rows()).join("\n");
        assert!(shown.matches("The steps are:").count() <= 1, "{shown}");
    }
    stream.render(40);
    assert_eq!(text(stream.rows()), text(&render(source, 40)));
}

#[test]
fn code_that_is_rendered_again_keeps_the_right_colors() {
    let list = "1. One\n   ```sh\n   echo \"a\n   b\"\n   ```\n\
                2. Two\n   ```rust\n   let a = 1; /* one\n   two */ let b = 2;\n   ```\n\n";
    let end = "> ```py\n> \"\"\"doc\n> string\"\"\"\n> ```\n\n\
               ```c\nint a;\n```\n\n- ```go\n  var a int\n  ```\n\n[1]: http://a.b\n\n```js\nlet c;\n```\n";
    let source = format!("{list}{end}");
    let mut stream = Stream::new();
    for (index, character) in source.char_indices() {
        stream.push(&character.to_string());
        let mut fresh = Stream::new();
        fresh.push(&source[..=index]);
        stream.render(40);
        fresh.render(40);
        assert_eq!(format!("{:?}", stream.rows()), format!("{:?}", fresh.rows()), "{:?}", &source[..=index]);
    }
    stream.render(40);
    assert_eq!(format!("{:?}", stream.rows()), format!("{:?}", render(&source, 40)));
}

#[test]
fn rows_fit_the_width() {
    for width in WIDTHS {
        for row in render(DOCUMENT, width) {
            assert!(row.line.width() <= width, "width {width}: {:?}", row.line.to_string());
        }
    }
}

#[test]
fn copied_code_is_exact() {
    let code = "fn main() {\n    let total    = first_value + second_value;   // sum\n\n    println!(\"{total}\");\n}";
    for source in [format!("```rust\n{code}\n```"), format!("> ```rust\n{}\n> ```", code.replace('\n', "\n> ").replacen("fn", "> fn", 1))] {
        for width in [9, 16, 30, 100] {
            assert_eq!(copied(&render(&source, width)), code, "width {width}");
        }
    }
}

#[test]
fn copied_lists_keep_their_structure() {
    let source = "1. one two three four\n   - five six seven eight\n     - nine\n2. ten";
    let expected = "1. one two three four\n   • five six seven eight\n     • nine\n2. ten";
    assert_eq!(copied(&render(source, 16)), expected);
}

#[test]
fn wide_tables_shrink_and_narrow_ones_become_lists() {
    let source = "| id | text |\n|---:|---|\n| 7 | some words that need more than one row |\n| 12 | short |";
    assert_eq!(
        text(&render(source, 24)),
        ["id  text", "────────────────────────", " 7  some words that need", "    more than one row", "12  short"]
    );
    assert_eq!(text(&render("| name | text |\n|---|---|\n| a | b |", 8)), ["name: a", "text: b"]);
    assert_eq!(text(&render("|  | text |\n|---|---|\n| name | a |\n|  | b |", 8)), ["name", "text: a", "", "text: b"]);
    assert_eq!(text(&render("|  |  |\n|---|---|\n| first | second |\n|  |  |\n| a | b |", 8)), ["first", "second", "", "a", "b"]);
}

#[test]
fn a_word_in_a_table_stays_whole_while_columns_are_free() {
    let row = |cells: [&str; 11]| format!("| {} |\n", cells.join(" | "));
    let because = (
        ["id", "because", "second", "third", "value", "fourth", "name", "fifth", "sixth", "last", "seven"],
        ["1", "three four", "a b c d e", "x y z w v", "one two", "a b c d e", "one two", "a b c d", "three four", "a b c", "one two"],
    );
    let duration = (
        ["last", "duration", "first", "a", "value", "a", "name", "and", "two", "the", "third"],
        [
            "two an one third",
            "last",
            "name",
            "and for the two",
            "two first a",
            "third field value",
            "last second",
            "one",
            "last",
            "two one",
            "last and",
        ],
    );
    for (word, (head, body)) in [("because", because), ("duration", duration)] {
        let rows = text(&render(&format!("{}{}{}", row(head), row(["---"; 11]), row(body)), 86));
        assert!(rows[0].contains(word), "{rows:#?}");
        let divider = rows.iter().find(|row| row.starts_with('─')).unwrap();
        assert_eq!(divider.chars().count(), 86, "{rows:#?}");
    }
}

#[test]
fn table_columns_are_as_wide_as_their_text() {
    // The parser splits an emoji at `*` and at each entity. Some pairs of Arabic letters count as one column, but are drawn in two.
    for (cell, width) in [("*\u{fe0f}\u{20e3}", 2), ("&#x26a0;&#xfe0f;", 2), ("\u{627}\u{644}\u{627}\u{633}\u{645}", 5)] {
        for alignment in [":--", ":-:", "--:"] {
            let rows = render(&format!("| {cell} | b |\n|{alignment}|---|\n| x | y |"), 40);
            let column = |text: &str| crate::tui::row::width(text.split(['b', 'y']).next().unwrap_or_default());
            assert_eq!(
                text(&rows).iter().map(|row| column(row)).collect::<Vec<_>>(),
                [width + 2, width + 3, width + 2],
                "{cell} {alignment}"
            );
        }
    }
}

#[test]
fn endless_nesting_is_drawn() {
    for marker in [">", "- ", "1. "] {
        let source = format!("{}text", marker.repeat(20_000));
        let mut stream = Stream::new();
        stream.push(&source);
        stream.render(80);
        for rows in [&render(&source, 80), stream.rows()] {
            assert!(text(rows).concat().ends_with("text"), "{marker:?}");
        }
    }

    let items: String = (0..60).map(|level| format!("{}- item\n", "  ".repeat(level))).collect();
    assert_eq!(render(&items, 200).len(), 60);
}

#[test]
fn headings_are_shown_without_number_signs() {
    let rows = render("# One `two`\n#\n### [three](http://a.b) four five\n- #\n", 16);
    assert_eq!(text(&rows), ["One two", "", "three", "(http://a.b)", "four five", "", "•"]);
    let modifiers = |row: usize| rows[row].line.spans.iter().map(|span| span.style.add_modifier).collect::<Vec<_>>();
    assert_eq!(modifiers(0), [Modifier::BOLD | Modifier::ITALIC | Modifier::UNDERLINED; 2]);
    assert_eq!(modifiers(4), [Modifier::BOLD]);
    assert!(render("#", 16).is_empty());
}

#[test]
fn hard_breaks_keep_the_blank_line_between_them() {
    assert_eq!(text(&render("one\\\n\\\ntwo", 16)), ["one", "", "two"]);
}

#[test]
fn unfinished_markers_are_never_shown() {
    let shown = |source: &str| {
        let mut stream = Stream::new();
        stream.push(source);
        stream.render(80);
        text(stream.rows()).join("\n")
    };
    for (source, expected) in [
        ("a **bold", "a bold"),
        ("a **bold*", "a bold"),
        ("a **", "a"),
        ("a **bold and *both", "a bold and both"),
        ("a `co", "a co"),
        ("a ~~gone", "a gone"),
        ("see [the lab", "see the lab"),
        ("see [the **lab](http://exa", "see the **lab"),
        ("see [the docs](http://exa", "see the docs"),
        ("an _ital", "an ital"),
        ("a __bold_", "a bold"),
        ("_one_ and two", "one and two"),
        ("a_name and b_", "a_name and b_"),
        ("2 * 3 and items[0", "2 * 3 and items[0"),
        ("5*3 = 15 and 2**8", "5*3 = 15 and 2**8"),
        ("**5*3 = 15", "5*3 = 15"),
        ("(a+b)*c = 15", "(a+b)*c = 15"),
        ("π*r² = 15", "π*r² = 15"),
        ("`rows`*`cols` and 20%*150 = 30", "rows*cols and 20%*150 = 30"),
        ("so |a|*|b| = 15", "so |a|*|b| = 15"),
        ("x₁*w = 15", "x₁*w = 15"),
        ("the optimum $x^*$ is", "the optimum $x^*$ is"),
        ("SELECT COUNT(*) FROM", "SELECT COUNT(*) FROM"),
        ("stop—*now", "stop—now"),
        ("l'**API", "l'API"),
        ("ال**API", "الAPI"),
        ("ภาษา**Py", "ภาษาPy"),
        ("$\\mathbf{x}_i$, |x|_2 or /_app", "$\\mathbf{x}_i$, |x|_2 or /_app"),
        ("C**sharp**—not Java", "Csharp—not Java"),
        ("这是**重要", "这是重要"),
        ("text\n-", "text"),
        ("text\n->", "text\n->"),
        ("> text\n> 1", "│ text"),
        ("> ```\n> code\n> ``", "│   code"),
        ("text\n\n| a | b |\n|--", "text"),
        ("|x| is short.\n|y", "|x| is short.\n|y"),
        ("| a | b |\n|---|---|\n| 1 | 2 |\n| 3 ", "a  b\n────\n1  2"),
        ("- | a | b |\n  |---|---|\n  | 1 | 2 |\n  | 3 ", "• a  b\n  ────\n  1  2"),
        ("a | b\n---|---\n| 1 | 2 |\n| 3 | 4 |\n|", "a  b\n────\n1  2\n3  4"),
        ("- one\n- [ ", "• one\n•"),
        ("text\n\n```ru", "text"),
        ("```rust\nlet a = 1;\n``", "  let a = 1;"),
    ] {
        assert_eq!(shown(source), expected, "{source:?}");
    }

    for paragraph in [
        "|x| is the size of x and its distance from zero on the number line, and |y|",
        "|a| is the absolute value of a, |b| is the absolute value of b, and |a + b| is that of the sum, so |a + b| ≤ |a| + |b|",
    ] {
        for more in ["", "\n|"] {
            assert_eq!(shown(&format!("{paragraph}{more}")).replace('\n', " "), paragraph);
        }
    }
    let padding = " ".repeat(50);
    assert_eq!(shown(&format!("| name {padding}| text {padding}|")), "");
}
