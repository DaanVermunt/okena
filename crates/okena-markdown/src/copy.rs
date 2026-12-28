//! A selection as text to paste elsewhere: with the list markers and the space
//! between blocks that [`MarkdownDocument::plain_text`] leaves out.

use super::MarkdownDocument;
use super::types::Node;

/// One line of [`MarkdownDocument::plain_text`].
struct Line {
    /// Its length in characters, without the newline.
    len: usize,
    /// What stands before it on screen: the indent and the list marker.
    before: String,
    /// It starts a block of its own.
    block: bool,
}

impl MarkdownDocument {
    /// The characters `start..end` of `plain_text`, laid out to paste.
    pub fn copy_text(&self, start: usize, end: usize) -> String {
        let mut lines = Vec::new();
        for node in &self.nodes {
            let first = lines.len();
            push_lines(node, "", "", &mut lines);
            if let Some(line) = lines.get_mut(first) {
                line.block = true;
            }
        }
        let text: Vec<char> = self.plain_text.chars().collect();
        let end = end.min(text.len());
        let mut out = String::new();
        let mut at = 0;
        let mut any = false;
        for line in lines {
            let (from, to) = (start.max(at), end.min(at + line.len));
            if from <= to && at < end {
                if any {
                    out.push_str(if line.block { "\n\n" } else { "\n" });
                }
                any = true;
                if from == at && line.len > 0 {
                    out.push_str(&line.before);
                }
                out.extend(&text[from..to]);
            }
            at += line.len + 1;
        }
        out
    }
}

/// Add the lines of `node`, in the order and lengths of `plain_text`. `first`
/// goes before its first line, `rest` before the others.
fn push_lines(node: &Node, first: &str, rest: &str, out: &mut Vec<Line>) {
    match node {
        Node::List { ordered, start, items } => {
            let mut before = first;
            for (i, item) in items.iter().enumerate() {
                let marker = if *ordered { format!("{}. ", start.saturating_add(i as u64)) } else { "- ".to_string() };
                let inner = format!("{rest}{}", " ".repeat(marker.len()));
                let mut lead = format!("{before}{marker}");
                for block in &item.blocks {
                    push_lines(block, &lead, &inner, out);
                    lead.clone_from(&inner);
                }
                before = rest;
            }
        }
        Node::Blockquote { blocks } => {
            let mut before = first;
            for block in blocks {
                push_lines(block, before, rest, out);
                before = rest;
            }
        }
        _ => {
            let mut text = String::new();
            MarkdownDocument::node_to_flat_text(node, &mut text);
            for (i, line) in text.lines().enumerate() {
                out.push(Line {
                    len: line.chars().count(),
                    before: if i == 0 { first } else { rest }.to_string(),
                    block: false,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::MarkdownDocument;

    const TEXT: &str = "# Title\n\nSome **bold** é text.\n\n1. One\n2. Two\n   - deep\n\n   ```sh\n   run me\n\n   now\n   ```\n\n```rust\nfn a() {\n    b\n}\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n";

    fn copied(from: &str, to: &str) -> String {
        let doc = MarkdownDocument::parse(TEXT);
        let at = |needle: &str| doc.plain_text[..doc.plain_text.find(needle).expect(needle)].chars().count();
        doc.copy_text(at(from), at(to) + to.chars().count())
    }

    #[test]
    fn a_whole_reply_reads_as_it_looks() {
        let doc = MarkdownDocument::parse(TEXT);
        assert_eq!(
            doc.copy_text(0, usize::MAX),
            "Title\n\nSome bold é text.\n\n1. One\n2. Two\n   - deep\n   run me\n\n   now\n\nfn a() {\n    b\n}\n\na\tb\n1\t2"
        );
        assert_eq!(MarkdownDocument::parse("").copy_text(0, usize::MAX), "");
    }

    #[test]
    fn a_part_is_only_what_was_selected() {
        assert_eq!(copied("bold", "é"), "bold é");
        assert_eq!(copied("ne\n", "Tw"), "ne\n2. Tw", "the marker of an item started halfway stays behind");
        assert_eq!(copied("fn a", "b\n}"), "fn a() {\n    b\n}");
        assert_eq!(MarkdownDocument::parse(TEXT).copy_text(3, 3), "");
    }
}
