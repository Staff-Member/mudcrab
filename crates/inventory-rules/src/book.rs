//! Books, notes and journals: what they say and what one learns from them.

use crate::item::{long, text};

/// What a `BOOK` record has besides its name, value and weight.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Book {
    /// The text with its marks.
    text: String,
    pub teaches: Option<Teaches>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Teaches {
    /// The number of the actor value.
    Skill(u32),
    Spell(u32),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Side {
    #[default]
    Left,
    Middle,
    Right,
}

/// A paragraph, or an empty line.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Line {
    pub side: Side,
    pub parts: Vec<Part>,
}

/// Words that look the same.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Part {
    pub words: String,
    pub bold: bool,
    pub italic: bool,
    /// The size of the letters, where the text asks for one.
    pub size: Option<u16>,
}

pub type Page = Vec<Line>;

impl Book {
    pub fn read<'a>(fields: impl IntoIterator<Item = (&'a [u8], &'a [u8])>) -> Self {
        const SKILL: u32 = 1;
        const SPELL: u32 = 4;
        let (mut words, mut data) = (None, None);
        for (tag, field) in fields {
            match tag {
                b"DESC" => words = words.or(Some(text(field))),
                b"DATA" => data = data.or(Some(field)),
                _ => {}
            }
        }
        let data = data.unwrap_or_default();
        let (flags, what) = (long(data, 0).unwrap_or(0), long(data, 4));
        // No form and no skill has the highest number.
        let what = what.filter(|what| *what != u32::MAX);
        Self {
            text: words.unwrap_or_default(),
            teaches: what.and_then(|what| match flags & (SKILL | SPELL) {
                SKILL => Some(Teaches::Skill(what)),
                SPELL if what != 0 => Some(Teaches::Spell(what)),
                _ => None,
            }),
        }
    }

    /// The text as its author divided it. A page can still be longer than what fits a screen.
    /// Pictures are left out.
    pub fn pages(&self) -> Vec<Page> {
        let mut reader = Reader::default();
        let mut left = self.text.as_str();
        while let Some(at) = left.find(['<', '[', '\n', '\r']) {
            reader.say(&left[..at]);
            left = &left[at..];
            let end = match left.as_bytes()[0] {
                b'\r' => 1,
                b'\n' => {
                    reader.end_line();
                    1
                }
                b'[' => match left.get(..11) {
                    Some(mark) if mark.eq_ignore_ascii_case("[pagebreak]") => {
                        reader.end_page();
                        11
                    }
                    _ => {
                        reader.say("[");
                        1
                    }
                },
                _ => match left.find('>') {
                    Some(end) => {
                        reader.mark(&left[1..end]);
                        end + 1
                    }
                    None => {
                        reader.say("<");
                        1
                    }
                },
            };
            left = &left[end..];
        }
        reader.say(left);
        reader.end_page();
        reader.pages
    }
}

impl Line {
    /// How many rows it fills.
    fn rows(&self, columns: usize) -> usize {
        let letters = self.parts.iter().map(|part| part.words.chars().count());
        letters.sum::<usize>().div_ceil(columns).max(1)
    }

    /// Cuts off what fits into these many letters, between two words if possible.
    fn cut(&mut self, letters: usize) -> Self {
        let mut cut = Self {
            side: self.side,
            parts: Vec::new(),
        };
        let mut left = letters;
        while let Some(part) = self.parts.first_mut() {
            let end = part.words.char_indices().nth(left).map(|(at, _)| at);
            let Some(end) = end else {
                left -= part.words.chars().count();
                cut.parts.push(self.parts.remove(0));
                continue;
            };
            let end = part.words[..end].rfind(' ').map_or(end, |space| space + 1);
            let rest = part.words.split_off(end);
            let words = std::mem::replace(&mut part.words, rest);
            cut.parts.push(Part {
                words,
                ..part.clone()
            });
            break;
        }
        cut
    }
}

/// Divides pages that are too long for so many rows of so many letters.
pub fn fit(pages: Vec<Page>, columns: usize, rows: usize) -> Vec<Page> {
    let mut all = Vec::with_capacity(pages.len());
    for page in pages {
        let (mut now, mut used) = (Page::new(), 0);
        for mut line in page {
            while used + line.rows(columns) > rows {
                // A paragraph that fits on a page of its own is not torn apart.
                if line.rows(columns) > rows && used < rows {
                    now.push(line.cut((rows - used) * columns));
                }
                all.push(std::mem::take(&mut now));
                used = 0;
            }
            used += line.rows(columns);
            now.push(line);
        }
        if !now.is_empty() {
            all.push(now);
        }
    }
    all
}

#[derive(Default)]
struct Reader {
    pages: Vec<Page>,
    page: Page,
    line: Line,
    bold: u32,
    italic: u32,
    /// A size for every open mark of a font, and a side for every open paragraph.
    sizes: Vec<Option<u16>>,
    sides: Vec<Side>,
}

impl Reader {
    fn say(&mut self, words: &str) {
        if words.is_empty() {
            return;
        }
        let part = Part {
            words: words
                .replace("&lt;", "<")
                .replace("&gt;", ">")
                .replace("&quot;", "\"")
                .replace("&apos;", "'")
                .replace("&nbsp;", " ")
                .replace("&amp;", "&"),
            bold: self.bold > 0,
            italic: self.italic > 0,
            size: self.sizes.iter().rev().find_map(|size| *size),
        };
        self.line.side = self.sides.last().copied().unwrap_or_default();
        match self.line.parts.last_mut() {
            Some(last)
                if (last.bold, last.italic, last.size) == (part.bold, part.italic, part.size) =>
            {
                last.words += &part.words;
            }
            _ => self.line.parts.push(part),
        }
    }

    fn end_line(&mut self) {
        let mut line = std::mem::take(&mut self.line);
        if line.parts.iter().all(|part| part.words.trim().is_empty()) {
            line.parts.clear();
        }
        // No page begins with empty lines, and no two of them follow each other.
        let after_words = self.page.last().is_some_and(|line| !line.parts.is_empty());
        if !line.parts.is_empty() || after_words {
            self.page.push(line);
        }
    }

    fn end_page(&mut self) {
        self.end_line();
        while self.page.last().is_some_and(|line| line.parts.is_empty()) {
            self.page.pop();
        }
        if !self.page.is_empty() {
            self.pages.push(std::mem::take(&mut self.page));
        }
    }

    fn mark(&mut self, mark: &str) {
        let lower = mark.trim_end_matches('/').to_ascii_lowercase();
        let (ends, lower) = match lower.strip_prefix('/') {
            Some(rest) => (true, rest),
            None => (false, lower.as_str()),
        };
        let (name, given) = lower.split_once([' ', '\t']).unwrap_or((lower, ""));
        let value = |key: &str| {
            let (_, rest) = given.split_once(key)?;
            let rest = rest.trim_start().strip_prefix('=')?.trim_start();
            rest.split(['\'', '"', ' ']).find(|word| !word.is_empty())
        };
        match (name, ends) {
            ("b", false) => self.bold += 1,
            ("b", true) => self.bold = self.bold.saturating_sub(1),
            ("i", false) => self.italic += 1,
            ("i", true) => self.italic = self.italic.saturating_sub(1),
            ("font", false) => self
                .sizes
                .push(value("size").and_then(|size| size.parse().ok())),
            ("font", true) => {
                self.sizes.pop();
            }
            ("p" | "div", false) => {
                if !self.line.parts.is_empty() {
                    self.end_line();
                }
                self.sides.push(match value("align") {
                    Some("center") => Side::Middle,
                    Some("right") => Side::Right,
                    _ => Side::Left,
                });
            }
            ("p" | "div", true) => {
                if !self.line.parts.is_empty() {
                    self.end_line();
                }
                self.sides.pop();
            }
            ("br", _) => self.end_line(),
            ("pagebreak", _) => self.end_page(),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn book(text: &str, flags: u32, what: u32) -> Book {
        let data = [flags.to_le_bytes(), what.to_le_bytes(), [0; 4], [0; 4]].concat();
        let text = format!("{text}\0");
        Book::read([(&b"DESC"[..], text.as_bytes()), (b"DATA", &data)])
    }

    #[test]
    fn the_marks_of_a_text_become_pages_lines_and_looks() {
        let pages = book(
            "<font face='$HandwrittenFont'><font size='40'><p align=\"center\">\r\nThe Title</p></font>\r\n\
             \r\n\r\n\r\nPlain <b>bold <i>both</i></b> [sic] &amp; on\r\n<img src='img://x.png'>\
             [pagebreak]\r\n\r\n[PageBreak]<br>Last 1 < 2",
            0,
            0,
        )
        .pages();
        let words = |line: &Line| {
            let words = line.parts.iter().map(|part| part.words.as_str());
            words.collect::<String>()
        };
        let lines: Vec<Vec<_>> = pages
            .iter()
            .map(|page| page.iter().map(words).collect())
            .collect();
        assert_eq!(
            lines,
            [
                vec!["The Title", "", "Plain bold both [sic] & on"],
                vec!["Last 1 < 2"]
            ]
        );
        let title = &pages[0][0];
        assert_eq!((title.side, title.parts[0].size), (Side::Middle, Some(40)));
        let looks: Vec<_> = pages[0][2]
            .parts
            .iter()
            .map(|part| (part.bold, part.italic, part.size))
            .collect();
        let expected = [
            (false, false, None),
            (true, false, None),
            (true, true, None),
            (false, false, None),
        ];
        assert_eq!(looks, expected);
        assert_eq!(pages[0][2].side, Side::Left);
        assert!(book("", 0, 0).pages().is_empty());
    }

    #[test]
    fn a_page_that_is_too_long_becomes_several() {
        let long = "word ".repeat(100);
        let pages = book(&format!("one\ntwo\n{long}\nthree"), 0, 0).pages();
        let fitting = fit(pages.clone(), 20, 10);
        assert!(fitting.len() >= 3, "{}", fitting.len());
        let rows = |page: &Page| page.iter().map(|line| line.rows(20)).sum::<usize>();
        assert!(fitting.iter().all(|page| (1..=10).contains(&rows(page))));
        let words = |pages: &[Page]| {
            let parts = pages.iter().flatten().flat_map(|line| &line.parts);
            parts.map(|part| part.words.as_str()).collect::<String>()
        };
        assert_eq!(words(&fitting), words(&pages));
        assert_eq!(fit(pages.clone(), 1_000, 50), pages);
    }

    #[test]
    fn a_book_teaches_a_skill_or_a_spell() {
        assert_eq!(book("", 1, 6).teaches, Some(Teaches::Skill(6)));
        assert_eq!(book("", 4, 0x12fcc).teaches, Some(Teaches::Spell(0x12fcc)));
        assert_eq!(book("", 1, u32::MAX).teaches, None);
        assert_eq!(book("", 2, 6).teaches, None);
    }
}
