//! Fixtures for `blood/markdown`: the events that `pulldown-cmark` gives for Markdown. All of the
//! Markdown is made up here.

use std::fmt::Write as _;

use pulldown_cmark::{Alignment, CodeBlockKind, Event, LinkType, Options, Parser, Tag, TagEnd};

use super::expect_json;

/// A text on one line.
fn plain(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}

fn start_name(tag: &Tag) -> String {
    let link = |kind: LinkType, address: &str, title: &str| {
        format!("{kind:?} {} | {}", plain(address), plain(title))
    };
    match tag {
        Tag::Paragraph => "p".into(),
        Tag::Heading { level, .. } => format!("h{}", *level as u8),
        Tag::BlockQuote(_) => "quote".into(),
        Tag::CodeBlock(CodeBlockKind::Indented) => "code".into(),
        Tag::CodeBlock(CodeBlockKind::Fenced(info)) => format!("fence {}", plain(info)),
        Tag::HtmlBlock => "html".into(),
        Tag::List(None) => "list".into(),
        Tag::List(Some(first)) => format!("list {first}"),
        Tag::Item => "item".into(),
        Tag::Table(alignments) => alignments
            .iter()
            .map(|a| match a {
                Alignment::None => '-',
                Alignment::Left => '<',
                Alignment::Center => '^',
                Alignment::Right => '>',
            })
            .fold("table ".into(), |mut out, c| {
                out.push(c);
                out
            }),
        Tag::TableHead => "head".into(),
        Tag::TableRow => "row".into(),
        Tag::TableCell => "cell".into(),
        Tag::Emphasis => "em".into(),
        Tag::Strong => "strong".into(),
        Tag::Strikethrough => "strike".into(),
        Tag::Link {
            link_type,
            dest_url,
            title,
            ..
        } => format!("link {}", link(*link_type, dest_url, title)),
        Tag::Image {
            link_type,
            dest_url,
            title,
            ..
        } => format!("image {}", link(*link_type, dest_url, title)),
        other => panic!("{other:?} is not turned on"),
    }
}

fn end_name(tag: TagEnd) -> String {
    match tag {
        TagEnd::Paragraph => "p".into(),
        TagEnd::Heading(level) => format!("h{}", level as u8),
        TagEnd::BlockQuote(_) => "quote".into(),
        TagEnd::CodeBlock => "code".into(),
        TagEnd::HtmlBlock => "html".into(),
        TagEnd::List(is_ordered) => format!("list {is_ordered}"),
        TagEnd::Item => "item".into(),
        TagEnd::Table => "table".into(),
        TagEnd::TableHead => "head".into(),
        TagEnd::TableRow => "row".into(),
        TagEnd::TableCell => "cell".into(),
        TagEnd::Emphasis => "em".into(),
        TagEnd::Strong => "strong".into(),
        TagEnd::Strikethrough => "strike".into(),
        TagEnd::Link => "link".into(),
        TagEnd::Image => "image".into(),
        other => panic!("{other:?} is not turned on"),
    }
}

/// One line for each event, in a form that Blood can make too: text that comes in several events is
/// one, text with nothing in it is left out, and a block of HTML has one event for each line.
fn description(markdown: &str) -> String {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut out = String::new();
    let mut text = String::new();
    let mut is_html = false;
    for event in Parser::new_ext(markdown, options) {
        match &event {
            Event::Text(more) => {
                text.push_str(more);
                continue;
            }
            Event::Html(more) => {
                text.push_str(more);
                continue;
            }
            _ => {}
        }
        if is_html {
            for line in text.split_inclusive('\n') {
                _ = writeln!(out, "<{}", plain(line));
            }
        } else if !text.is_empty() {
            _ = writeln!(out, "\"{}", plain(&text));
        }
        text.clear();
        is_html = event == Event::Start(Tag::HtmlBlock);
        match event {
            Event::Start(tag) => _ = writeln!(out, "+{}", start_name(&tag)),
            Event::End(tag) => _ = writeln!(out, "-{}", end_name(tag)),
            Event::Code(code) => _ = writeln!(out, "`{}", plain(&code)),
            Event::InlineHtml(html) => _ = writeln!(out, "={}", plain(&html)),
            Event::SoftBreak => out.push_str("soft\n"),
            Event::HardBreak => out.push_str("hard\n"),
            Event::Rule => out.push_str("rule\n"),
            Event::TaskListMarker(is_done) => _ = writeln!(out, "task {is_done}"),
            other => panic!("{other:?} is not turned on"),
        }
    }
    out
}

/// Markdown for every rule, in groups.
const CASES: &[(&str, &[&str])] = &[
    (
        "paragraphs and line ends",
        &[
            "",
            "\n\n",
            "one",
            "one\ntwo\n\nthree\n",
            "  one\n     two\n",
            "one  \ntwo\\\nthree\\",
            "one   ",
            "one\\\n",
            "one\\\\\ntwo",
            "one\r\ntwo\rthree\r\n\r\nfour  \r\nfive\\\r\nsix",
            "\tcode\n  \tcode\n   \t  more\n",
            "\u{a0}one\u{a0}\n\u{3000}two",
            "a\u{b}\n\u{b}\nb",
            "a\n \u{c}\u{c}\n===",
            "one\u{0}two",
        ],
    ),
    (
        "headings",
        &[
            "# one\n## two\n### three\n#### four\n##### five\n###### six\n####### seven\n",
            "#one\n#\n# \n#\tone\n   # one\n    # code",
            "# one #\n## two ##   \n# three#\n# four \\#\n# five #\\##\n# ##\n### ###\n#  #  #\n",
            "# *one* #\n# `one` ##\n# one\t#\n# one\\\n# one \\\\\n# one  \n# <b>\n# [a](b) ##",
            "one\n===\ntwo\n-\nthree\nfour\n  ----  \n\n===\n",
            "one\n    ===\none\n= =\none\n--- -\n",
            "> one\n---\n> one\n===\n- one\n===\n- one\n  ===\n",
            "one\\\n===\none  \n===\n`one` \n---\n*one*\n---",
            "a\n\n# b\nc\n# d\n===",
            "# a\r\nb\r\n===\r\n# c",
        ],
    ),
    (
        "thematic breaks",
        &[
            "***\n---\n___\n",
            "+++\n===\n--\n**\n__\n",
            " ***\n  * * *\n   _  _  _  _ \n    ***\n",
            "one\n***\ntwo\n- - -\n",
            "- one\n- * * *\n- - -\n* * -\n- - - x\n",
            "*\t*\t*\t\n_ _ _ a\n*-*\n---a",
            "***",
            "--",
            "- - -\r\n* * *\r",
        ],
    ),
    (
        "indented code",
        &[
            "    one\n      two\n\n\n    three\n\n\nend",
            "    one\n  \n      \n    two\n    \n",
            "one\n    two\n\n    code\nthree",
            "- one\n\n      code\n\n     no code\n",
            "\tone\n \ttwo\n  \t\tthree\n\t\n\tfour",
            "    <a>\n    *b*\n    - c\n    &amp;\\*",
            ">\t\tone\n>  \ttwo\n>\tthree\n",
            "-\t\tone\n\n\t\ttwo\n",
            "    one\r\n    two\r\n\r\n    three\r\n",
            "    a\rb",
            "    a\rbc\r\n",
            "    one\n> two\n    three",
        ],
    ),
    (
        "fenced code",
        &[
            "```\none\n  two\n\n```\nend",
            "~~~ rust  extra \none\n~~~~\n",
            "````\n```\n~~~\n`````  \nend",
            "   ```\n  one\n    two\n     three\n   ```\n    ```\n",
            "```\none",
            "```",
            "```\n",
            "``\none\n``\n",
            "``` a`b\none\n```\n",
            "~~~ a`b ~~~\none\n~~~ c\n~~~\n",
            "``` a&amp;b\\*c&#32;\\d\none\n```",
            "one\n```\ntwo\n```\nthree",
            "> ```\n> one\n\ntwo\n> ```\nthree\n```\n",
            "- ```\n  one\n\n  two\n ```\n",
            "- ~~~\n\tone\n  \ttwo\n  ~~~",
            "```\r\none\r\n\r\n```\r\ntwo",
            "```x\ry\r\na\rb\r\n```\t\nc\n```",
            "  ```\n\tone\n \ttwo\n```\nend",
        ],
    ),
    (
        "HTML blocks",
        &[
            "<div>\n*one*\n</div>\n\n*two*\n",
            "one\n<div>\ntwo\n\n<b>\nthree\n</b>\n\nfour\n<b>\nfive",
            "<pre a>\n\none\n</pre> two\nthree",
            "<script>\n\nlet a = '</style>';\n\n</script>\nend",
            "<style\n>\n\np {}\n</STYLE>\n\n</style>end\nend",
            "<textarea>\n\n*a*\n\n</textarea>",
            "<!-- one\n\ntwo --> three\nfour",
            "<!-->\nfour\n<!-- a -->\nfive",
            "<?php\n\necho '>';\n\n?>\nend",
            "<!DOCTYPE html>\nend\n<!a\n\nb>\nend",
            "<![CDATA[\n\n*a*\n]]>\nend",
            "<del>*one*</del>\n<del>\n*one*\n</del>\n\n<a b='c' d=\"e\" f=g h>  \nx\n\n</a >\ny",
            "<a b=c\nd>\n\n<a+b>\n\n<a b='c'd>\n\n< a>\n\n<1>\n\n</a b>\n\n<b/>\nx",
            "  <div>\n    one\n      two\n\n    <div>",
            "> <div>\n> one\n\ntwo\n> <pre>\none",
            "- <div>\n- one\n-\t<div>\n\tone\n  \ttwo\n",
            "<table><tr>\n\n<h1/>\n\n<H6>\n\n<p1>\n\n</li\n\n<search \n\n<div/ >\n",
            "<div>\r\none\r\n\r\ntwo\r\n<!-- a\r\nb -->\r\n",
            "<div>\na\rb",
            "<div>\na\rbc\rd",
            "<prefix>\n\n<pre\n\n<pre/>\n\n<!1>\n\n<!\n\n<?",
            ">  <pre>\n>\t\tone\n>   two\n",
        ],
    ),
    (
        "quotes",
        &[
            "> one\n> two\n>three\n   > four\n    > five\n",
            "> one\ntwo\n===\n> three\n---\n",
            "> - one\ntwo\n> - three\n- four\n",
            ">     code\n    code\n> ```\none\n```\n",
            ">\n> \n>\t\n\n>\n> one\n>  \n> two\n\n> three",
            "> > > one\n> two\nthree\n> > four\n\n> > five\n>\n> six",
            "one\n> two\n> # three\nfour",
            ">>one\n> > > two\n>>\n> three",
            "> one\n\n> two\n\n\n>",
            ">\tone\n>\t\ttwo\n> \tthree",
        ],
    ),
    (
        "lists",
        &[
            "- one\n- two\n\n  more\n- three\n",
            "- one\n- two\n- three\n\nend",
            "- one\n\n- two\n",
            "- one\n+ two\n* three\n1. four\n2. five\n3) six\n",
            "7. one\n8. two\n1. three\n",
            "0. zero\n003. three\n123456789. nine\n1234567890. ten\n-1. minus",
            "one\n2. two\n1. three\n- four\none\n-\ntwo\n1.\nthree\n",
            "- one\n - two\n  - three\n   - four\n    - five\n",
            "- a\n  - b\n    - c\n\n      d\n  - e\n- f\n",
            "- a\n\n  - b\n  - c\n",
            "1.  one\n\n    two\n\n        code\n\n    > quote\n",
            "-    one\n\n     two\n-     code\n\n      two\n",
            "-\n  one\n-\n\n  two\n-\n- three\n*\n\n  four\n",
            "- one\n\n\n  two\n\n\n- three\n\n\n\n    code\n",
            "- one\ntwo\n  three\n    four\n\nfive\n",
            "- - - one\n1. - 2. two\n",
            "- # one\n- two\n  ---\n  three\n- > four\n  five\n- ```\n  six\n  ```\n",
            "-one\n1.one\n1 one\n-\tone\n-\t\tone\n1.\tone\n",
            "- [a]: /b\n- one\n\n  [c]: /d\n- two\n",
            "* a\n  > b\n  >\n* c\n",
            "- a\n  > b\n\n  c\n- d\n",
            "- a\n- b\n\n\n- c\n<!-- -->\n- d",
            "1. a\n  2. b\n    3. c\n\n1. a\n\n  2. b\n\n    3. c\n",
            "-\n\n-\n\n- a\n\n-   \n   b\n",
            "- a\n -\t b\n\n\t  c\n",
            "- a\r\n- b\r\n\r\n  c\r\n",
            "10) a\n    b\n   c\n\n   d\n\n    e\n",
            "- a\n\n\n\n- b\n  - c\n\n\n  - d\n\ne",
        ],
    ),
    (
        "tasks",
        &[
            "- [ ] one\n- [x] two\n- [X] three\n- [y] four\n- [] five\n- [ ]six\n",
            "1. [x] one\n\n2. [ ] two\n\n   more\n",
            "- [ ]\n- [x]  \n- [ ] \n  one\n",
            "-   [ ]   one\n-     [ ] code\n[ ] two\n",
            "- [\t] one\n- [ ]\tone\n- [ ] [x] one\n- [ ] - one\n- [ ] # one\n",
            "- [x] *one*\n  two\n  - [ ] three\n> [x] four\n- one [x]\n",
            "- [x] one | two\n  --- | ---\n- [ ](a)\n- [x]: b\n",
            "- [ ]\n  ===\n- [ ] a\n  ===",
        ],
    ),
    (
        "definitions of links",
        &[
            "[a]: /b\n\n[a] [A] [ a ] [b]",
            "[a]:\n/b\n'c\nd' \n[a]",
            "[a]: </b c> \"d\\\"e\"\n[a]",
            "[a]: <>\n[a]\n\n[b]:\n\n[b]\n\n[c]: <d\n[c]",
            "[a]: /b 'c' d\n[a]\n\n[b]: /b\n'c' d\n[b]",
            "[a]: /first\n[a]: /second\n[a]",
            "one\n[a]: /b\n\n[a]",
            "[a]: /b\none\n[a]\n===\n[b]: /c\n===\n[b]",
            "# [a]\n[a]: /b\n> [c]: /d\n\n[c]\n",
            "[a]: /b \"c\n\nd\"\n\n[a]",
            "[a b]: /c\n[ a\n  b ]\n[a\tb][A  B]",
            "[\n a\n]: /c\n\n[a]",
            "[a\\]]: /c\n[a\\]] [a]] [\\a]: x",
            "[a]: /b(c(d)) (e)\n[a]\n\n[f]: /b(c\n[f]\n\n[g]: /h (i(j)\n[g]",
            "[straße]: /a\n[STRASSE] [Straẞe] [ﬁ]\n\n[FI]: /b\n[ΑΓΩ]: /φου\n\n[αγω] [İ] [i̇]\n\n[i̇]: /c",
            "[a]: /b&amp;c\\*d\\e \"&copy;\\\"\"\n[a]",
            "> [a]: /b\nc [a]\n\n> [d]:\n/e\n\n[d]\n\n> [f]: /g\n> \"h\ni\"\n\n[f]",
            "- [a]:\n  /b\n  \"c\n  d\"\n- [a]\n",
            "[a]: /b\n    \"c\"\n[a]\n\n   [d]:   /e   \n[d]\n    [f]: /g",
            "[a]:/b\"c\"\n[a]\n\n[d]: /e\"f\"\n[d]\n\n[g]: <h>\"i\"\n[g] [g]:",
            "[]: /a\n[ ]: /a\n[a]:: b\n[a] : b\n[a]",
            "[a]: b\n- c\n\n[a]: b 'c\n- d'\n\n[e]:\n- f\n\n[a] [e]",
            "[a]: b\n\"c\n===\nd\"\n\n[a]\n\n[e]: f\n===\n",
            "[a]: b \"c\"\r\n[d]:\r\n  e\r\n'f\r\ng'\r\n\r\n[a] [d]",
            "[a]: b\n[c]: d \"e\n[f]: g\n\n[a] [c] [f]",
            "[a]: b\n| c |\n|---|\n| [a] |\n",
            "[a]: b \"\"\n[a]: c\n[d]: e '\\\nf'\n[a] [d]",
        ],
    ),
    (
        "links and pictures",
        &[
            "[a](b) [a](b \"c\") [a](b 'c') [a](b (c)) [a](<b c>) [a]() [a](<>) [](b)",
            "[a] (b) [a](b c) [a](b \"c\" d) [a](b \"c\"d) [a](<b>c) [a](<b\nc>) [a](b\nc)",
            "[a](\n  b\n  \"c\nd\"\n) [a]( b )",
            "[a](b(c)d) [a](b(c) [a](b)c) [a](\\(b\\)) [a](b\\)c) [a](b\\c&amp;d%20)",
            "[a](b \"c\\\"d&quot;e\") [a](b \"c\\\nd\") [a](b (c(d)) [a](b 'c\"d')",
            "[a [b](c) d](e) [a ![b](c) d](e) ![a [b](c) d](e) [a *b [c](d)* e](f)",
            "[*a*](b) *[a*](b) [a `b](c)` [a <b c=\"](d)\"> [a<http://b?](c)>",
            "[a][b] [a][B] [b][] [b] [b] [] [a][] [a] [a][c] [c][b] [b](d [b](\n\n[b]: /x 'y'",
            "[a][b][c] [b][c][a] [a][b][c][d]\n\n[c]: /c\n\n[b]: /b\n",
            "[a [b] c][d] [b [d]] ![b] ![a][b] ![b][] \\![b] !\\[b] ![b\\]\n\n[b]: /b\n[d]: /d",
            "[a][b\nc] [b\n  c] [ b   c ] [b c]()\n\n[b c]: /b",
            "[[a]] [[a]](b) [[[a]](b)](c) [![a](b)][a] [a](b)[c](d)[a]\n\n[a]: /a",
            "![a](b) ![*a* `b`\nc](d 'e') ![](a) ! [a](b) !![a](b)",
            "[a]\\[b] \\[a](b) [a\\](b) [a]\\(b)",
            "> [a](b\n> \"c\n> d\") [e\n> f](g) [h\ni](\nj)",
            "- [a](\n  b\n  'c\n    d')\n- [e\n  f][g\n  h]\n\n[g h]: i",
            "[a](b\r\n\"c\r\nd\") [e](\rf)",
            "[a](b\\\nc) [a](b  \n\"c\") [a](b \"c  \nd\")",
            "[a](((((b))))) [a](javascript:b) [a](#b) [a](?b=c&d=e#f)",
            "[a](b)(c) [a][b](c) [b]: d\n\n[b]: e",
            "[a]([b](c)) [a](b\t\"c\"\t) [a](\tb) [a](b\u{a0}\"c\")",
            "[][a] [a][][] []()[a]\n\n[a]: b",
            "[a*b](c)*d* **[a**b](c)** ~~[a~~](b)~~",
        ],
    ),
    (
        "autolinks and HTML in text",
        &[
            "<http://a.b?c=d&e=f*g*> <a+b-c.d:> <MAILTO:A@B.C> <a:b c> <http://a\\[> <m:abc>",
            "<a@b.c> <a.b+c@d-e.f.g> <a\\+@b.c> <a@-b.c> <a@b-.c> <a@b> <a@b..c> <@b> <a@b_c>",
            "<> < http://a.b> <a.b.c> <http://a.b <b> <ab:c<d>",
            "a <b> </b> <b/> <b c=\"d\" e='f'\n  g=h i = j k:l.m-n_o /> x",
            "a <33> <__> <b *c*> <b c=\"d'> <b c='d\"> <b c='d'e='f'> < b> </b c> <b/ > <b c =>",
            "a <!-- *b* --> <!--> c --> <!---> c --> <!-- b -- c --> <!-- b\nc --> <!-b->",
            "a <?b *c* ?> <?> ?> <? b",
            "a <!B *c*> <!b\n*c*> <!*b*> <!b",
            "a <![CDATA[>&<]]> <![CDATA[*b*]> <![CDATA[a]b]]> <![CDATA[ x",
            "> a <b\n> c='d\n> e'> f <!-- g\n> h -->\n",
            "- a <b\n  c=\"d\n    e\"\n  f> <g\nh>\n",
            "a <b c=d*e*> <b c=d`e> `<b c=\"`\"> <b c=\"`\">`",
            "a <b\r\nc='d\r\ne'> f\\<b> <\\b> <b c=\"\\\">",
            "a </b\n> <b\n\n> <b",
            "<aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa:b> <aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa:b> <a:b>",
            "<a@aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa> <a@aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa>",
        ],
    ),
    (
        "code spans",
        &[
            "`a` `` b ` c `` ` `` ` `  d  ` ` ` `  ` ` e` `\u{a0}f\u{a0}`",
            "`a\nb` `a  \n  b` ``\na\n`` `a\\`b` `&amp;<b>*c*`",
            "``` a `` b` `` c ` d ``",
            "\\`a` \\``a` \\``a`` `a\\`` ``a\\`b` \\\\`a`",
            "*a `b* c` [a`](b)` `[c](d)` `<e`>`",
            "`a ``b`` c` ` ``d`` `",
            "> `a\n> b` `c\nd`\n",
            "- `a\n  b\n    c`\n",
            "`a\r\nb`",
            "`a\n\nb`",
            "` a` `a ` ` a ` `\ta ` `  a `",
        ],
    ),
    (
        "emphasis",
        &[
            "*a* _a_ **a** __a__ ***a*** ___a___ ****a**** *****a*****",
            "* a* *a * a*b*c a_b_c a__b__c a**b**c _a_b _(a)_b *(*a*) *(*a)",
            "*a **b** c* **a *b* c** *a **b c* **a *b c** ***a** b* ***a* b**",
            "*a*b*c* **a*b**c* *a**b*c** _a__b_c__ *a_b*c_ **a__b**c__",
            "*a \\* b\\** __\\_a__ *\\** **\\***",
            "*a**b**c* *a***b***c* a***b***c a******b*********c",
            "**a* b *c** *a**b** ***a****b* **a***b***c**",
            "*a\nb* *a\n\nb* **a\n*b*\nc**",
            "\"*a*\" *\"a\"* a*\"b\"* a_\"b\"_ -_(a)_- *a*, _a_. «*a*» *«a»*",
            "*a\u{a0}* *\u{a0}a* €*a*€ *€a€* é*a*é _é_é 𐄀_a_ ️_a_",
            "** a** **a ** __ a__ ** ** * * *** ***",
            "foo-_(bar)_ _foo_bar_baz_ __foo_ _foo__ *foo** **foo*",
            "*[a*](b) **<b>** *a `*` b* _<http://a_b>_ *<b c=\"*\">",
            "**a **b** c** *a *b* c* _a _b_ c_ __a, __b__, c__",
            "***a **b** c*** ****a*b*c**d *a*b**c***d****e",
            "*a _b* c_ **a _b** c_ *a~~b*c~~",
            "a**?** b**!**c **\"a\"**b *a*\u{301}b*c*",
        ],
    ),
    (
        "strikethrough",
        &[
            "~~a~~ ~a~ ~~~a~~~ a ~~~a~~~ ~~a~ ~a~~ a~~b~~c a~b~c",
            "~~ a~~ ~~a ~~ ~~a\nb~~ ~~a\n\nb~~ \\~~a~~ ~~a\\~~",
            "~~*a*~~ *~~a~~* ~~*a~~* **~~a~~** ~*a*~ ~~~~a~~~~",
            "~~a ~b~ c~~ ~a ~~b~~ c~ ~~a ~~b~~ c~~ ~a~~b~~c~",
            "~~a~b~~ ~a~~b~ \\~~a~ ~~\\~a~~ ~~a~~~",
        ],
    ),
    (
        "escapes and entities",
        &[
            "\\!\\\"\\#\\$\\%\\&\\'\\(\\)\\*\\+\\,\\-\\.\\/\\:\\;\\<\\=\\>\\?\\@\\[\\\\\\]\\^\\_\\`\\{\\|\\}\\~",
            "\\a\\ \\1\\é\\\t\\→ \\*a* \\# b\n\\- c\n\\1. d\n1\\. e\n\\> f\n\\```",
            "&nbsp;&amp;&copy;&AElig;&Dcaron;&HilbertSpace;&ClockwiseContourIntegral;&ngE;&zwnj;&zwj;",
            "&#35;&#1234;&#992;&#0;&#x22;&#XD06;&#xcab;&#xD800;&#x110000;&#1114112;&#9999999;",
            "&nbsp &x; &#; &#x; &#12345678; &#abc; &#xabcdef0; &hi?; &AMP; &amp &Amp;",
            "&#42;a&#42; &#91;a](b) a&#10;b &lt;b&gt; &#9;c&#32;",
            "&; & &\n&amp;amp; &quot;*a*&quot; *&nbsp;a*",
            "&fjlig;&acE;&bne;&NotEqualTilde;&zigrarr;&sup1;&frac34;&there4;&b.eta;",
        ],
    ),
    (
        "tables",
        &[
            "| a | b |\n|---|---|\n| c | d |\n",
            "a | b\n--|--\nc | d\ne\nf | g | h\n\nend",
            "| a | b | c | d |\n|:--|:-:|--:|---|\n| 1 | 2 | 3 | 4 |\n",
            "| a |\n|---|\n| b\nc |\n|\n| d |",
            "| a\n|---\n| b\n",
            "a |\n---|\nb |\n",
            "| a | b |\n|---|\n| c | d |\n",
            "| a | b |\n|---|---|---|\n",
            "a | b\n- | -\nc | d\n",
            "| a |\n| - - |\n\n| a |\n| : |\n\n| a |\n|| - |\n\n| a |\n| = |\n",
            "| a \\| b | `c \\| d` | *e \\| f* |\n|---|---|---|\n| \\\\| | \\\\\\| | [x\\|y](z\\|w \"u\\|v\") |\n",
            "| `a | b` |\n|---|---|\n| [c | d](e) | **f | g** |\n| <h | i> |\n",
            "| a | b |\n|---|---|\n| | |\n|  |\n|||\n| c || d\n",
            "one\n| a |\n|---|\n| b |\n",
            "one\na | b\n--|--\nc | d\n",
            "one\ntwo | three\n| a | b |\n|---|---|\n| c | d |\nfour\n> five\n",
            "> | a |\n> |---|\n> | b |\nc\n\n> a | b\n--|--\n",
            "- | a |\n  |---|\n  | b |\n- | c |\n  |---|\n\n  | d |\n",
            "| a |\n|---|\n| b |\n# c\n| a |\n|---|\n- d\n| a |\n|---|\n2. e\n",
            "| a |\n|---|\n| b |\n    | c |\n\n    | d |\n",
            "| a |\n|---|\n```\n| b |\n```\n| a |\n|---|\n<div>\n",
            "| *a | b* |\n|---|---|\n| ~~c~~ | \\*d* |\n| e&amp;f | <b>g</b> |\n| http://h | <http://i> |\n",
            "  | a |\n   | - |\n  | b |\n\n | a |\n    | - |\n",
            "| a |\t\n|---|\n|\tb\t|\n\n| a |\n|\t-\t|\n",
            "| a |\r\n|---|\r\n| b |\r\n\r\nc\r\n",
            "[a] | b\n--|--\n[a] | [c\\|d]\n[x][c\\|d] | ![c\\|d][]\n\n[a]: /1\n[c|d]: /2\n",
            "a | b\\\n--|--\na | b  \n--|--\nc | d\\\n",
            "|\n|-|\n\n| |\n|-|\n| |\n\n||\n|-|\n",
            "| a |\n|---|\n| `b` | c |\n| \\` | d ` |\n| \\\\` | e |\n",
            "|a|b|\n|:-:-:|-:-|\n|c|\n\na|:\n-|:\n",
            "| a | [b](c \"d | e\") |\n|---|---|---|\n| * f | _g_ h_ |\n| **i** |** j|\n",
            "\\| a | b\n--|--|\n\\| c | d\n\n\\\\| a | b\n--|--|--\n",
            "| a |\n|---|\n\n| a |\n|---|",
            "| é*b* | «*c*» |\n|---|---|\n|*d*|_e_|\n",
        ],
    ),
    (
        "all together",
        &[
            "# Plan\n\nA *short* text with `code`, a [link](https://example.com \"Site\") and\na line.\n\n1. First\n   - [x] done\n   - [ ] open\n2. Second\n\n   ```rust\n   fn main() {}\n   ```\n\n| Name | Count |\n|:-----|------:|\n| One  | 1     |\n| Two  | **2** |\n\n> A quote\n> with ~~old~~ new text.\n\n---\n\n![Picture](a.png)\n",
            "> 1. > - a\n>    >   b\n>    > - c\n> 2. d\n\n- > ```\n  > e\n  > ```\n  > f\n",
        ],
    ),
];

/// What random texts are put together from.
#[rustfmt::skip]
const PARTS: &[&str] = &[
    "a", "b", "é", " ", " ", " ", "  ", "    ", "\t", "\n", "\n", "\n", "\n", "\n\n", "\r\n", "\r",
    "*", "*", "**", "***", "_", "__", "~", "~~", "`", "`", "``", "```\n", "\n```", "~~~", "#", "# ",
    "## ", "\n# ", " #", ">", "> ", "\n> ", ">\t", "\n>> ", "-", "- ", "\n- ", "\n  - ", "-\t",
    "---", "\n---\n", "\n===\n", "=", "+ ", "\n* ", "1. ", "\n1. ", "\n2) ", "12", ".", ")", "(",
    "[", "[", "]", "]", "](", "](a)", "[a]", "[b]", "][", "[]", "![", "!", "\n[a]: /x\n",
    "\n[b]: <y z> 'c'\n", "\n[a", "]: ", "[ ] ", "[x] ", "\"", "'", "<", ">", "<b>", "</b>", "<b ",
    "/>", " c=\"", " d='", "<div>", "\n<div>\n", "\n<pre>", "</pre>", "<!--", "-->", "<?", "?>",
    "<!X", "<![CDATA[", "]]>", "<http://a.b>", "<a@b.c>", "http://", ":", "&", "&amp;", "&#42;",
    "&#x;", "&ngE;", ";", "\\", "\\", "\\*", "\\\n", "  \n", "|", "|", "| a | b |\n|---|---|\n",
    "\n| a |\n|:-:|\n| ", "\n|--|--|\n", "\na|b\n-|-\n", " | ", "\\|", "\\\\|", "\u{a0}", "\u{3000}",
    "«", "€", "\u{b}", "\0", "ß", "\u{1F600}",
];

struct Random(u64);

impl Random {
    fn next(&mut self, count: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % count as u64) as usize
    }

    fn text(&mut self) -> String {
        let count = 1 + self.next(24);
        (0..count).map(|_| PARTS[self.next(PARTS.len())]).collect()
    }
}

/// Whether Blood reads a text as something else on purpose, or may do so.
fn is_different(text: &str) -> bool {
    text.contains("]\\[") || text.contains("\\\\|") && text.contains("](")
}

fn hashed(hash: u64, text: &str) -> u64 {
    let mut out = hash;
    for b in text.bytes().chain([0xff]) {
        out = (out ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
    }
    out
}

/// A hash for each group of texts.
fn hashes(seed: u64, groups: usize, group: usize) -> Vec<String> {
    let mut random = Random(seed);
    (0..groups)
        .map(|_| {
            let hash = (0..group).fold(0xcbf2_9ce4_8422_2325, |hash, _| {
                let text = random.text();
                if is_different(&text) {
                    hash
                } else {
                    hashed(hash, &description(&text))
                }
            });
            format!("{hash:016x}")
        })
        .collect()
}

#[test]
fn cases() {
    let groups: Vec<_> = CASES
        .iter()
        .map(|(name, texts)| {
            let texts: Vec<_> = texts
                .iter()
                .map(|text| serde_json::json!({ "markdown": text, "events": description(text) }))
                .collect();
            serde_json::json!({ "name": name, "texts": texts })
        })
        .collect();
    expect_json("markdown", "cases.json", &serde_json::json!(groups));
}

#[test]
fn random_texts() {
    const SEED: u64 = 0x9e37_79b9_7f4a_7c15;
    const GROUP: usize = 100;
    let fixture = serde_json::json!({
        "seed": format!("{SEED:016x}"),
        "group": GROUP,
        "parts": PARTS,
        "hashes": hashes(SEED, 100, GROUP),
    });
    expect_json("markdown", "random.json", &fixture);
}
