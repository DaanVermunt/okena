//! Vim for the chat's message box: modes, motions, operators, text objects,
//! registers, repeat and undo over a plain string.
//!
//! Nothing here knows about gpui. The view hands in each key with the text and
//! the caret, and paints what comes back, so every rule below is testable as
//! text in, text out.

/// What the keys mean right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Insert,
    Normal,
    Visual,
    VisualLine,
}

impl Mode {
    pub fn label(self) -> &'static str {
        match self {
            Mode::Insert => "Insert",
            Mode::Normal => "Normal",
            Mode::Visual => "Visual",
            Mode::VisualLine => "Visual line",
        }
    }

    pub fn is_visual(self) -> bool {
        matches!(self, Mode::Visual | Mode::VisualLine)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Ctrl(char),
}

/// The text and the caret, as a byte offset on a character boundary.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Buffer {
    pub text: String,
    pub cursor: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    Delete,
    Change,
    Yank,
    Indent,
    Outdent,
    Lower,
    Upper,
}

/// A key that waits for the one after it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pending {
    G,
    Find(Find),
    Replace,
    Object { around: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Find {
    till: bool,
    back: bool,
}

/// Where a motion lands and how an operator reads the distance.
#[derive(Clone, Copy, Debug)]
struct Target {
    pos: usize,
    inclusive: bool,
    linewise: bool,
}

impl Target {
    fn exclusive(pos: usize) -> Self {
        Self { pos, inclusive: false, linewise: false }
    }
    fn inclusive(pos: usize) -> Self {
        Self { pos, inclusive: true, linewise: false }
    }
    fn line(pos: usize) -> Self {
        Self { pos, inclusive: false, linewise: true }
    }
}

/// The last change, as the keys that made it and what was typed after them.
#[derive(Clone, Debug, Default)]
struct Change {
    keys: Vec<Key>,
    typed: String,
}

pub struct Vim {
    mode: Mode,
    count: Option<usize>,
    /// The count typed before the operator: `2d3w` is six words.
    op_count: Option<usize>,
    op: Option<Op>,
    pending: Option<Pending>,
    register: String,
    register_linewise: bool,
    /// Yanked or deleted text the clipboard has not been given yet.
    yanked: Option<String>,
    last_find: Option<(Find, char)>,
    /// The column `j` and `k` aim for, in characters.
    goal: Option<usize>,
    anchor: usize,
    head: usize,
    undo: Vec<Buffer>,
    redo: Vec<Buffer>,
    /// The text as it was when insert mode began.
    insert_from: Option<Buffer>,
    /// Whether the command that began insert mode already is an undo step.
    insert_saved: bool,
    keys: Vec<Key>,
    last_change: Option<Change>,
    replaying: bool,
}

impl Default for Vim {
    fn default() -> Self {
        Self::new()
    }
}

impl Vim {
    /// Starts in insert mode: a message box you can type in at once.
    pub fn new() -> Self {
        Self {
            mode: Mode::Insert,
            count: None,
            op_count: None,
            op: None,
            pending: None,
            register: String::new(),
            register_linewise: false,
            yanked: None,
            last_find: None,
            goal: None,
            anchor: 0,
            head: 0,
            undo: Vec::new(),
            redo: Vec::new(),
            insert_from: Some(Buffer::default()),
            insert_saved: false,
            keys: Vec::new(),
            last_change: None,
            replaying: false,
        }
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// The text was replaced from outside (sent, or a command filled in):
    /// back to insert mode with no undo into the old message. The register
    /// and the last change survive, as they do between files.
    pub fn reset(&mut self, buf: &Buffer) {
        self.clear_partial();
        self.undo.clear();
        self.redo.clear();
        self.mode = Mode::Insert;
        self.insert_from = Some(buf.clone());
        self.insert_saved = false;
    }

    /// A command half typed, shown next to the mode: `2d`, `ci`.
    pub fn partial(&self) -> String {
        if self.is_idle() {
            return String::new();
        }
        self.keys
            .iter()
            .map(|key| match key {
                Key::Char(c) => c.to_string(),
                Key::Ctrl(c) => format!("^{c}"),
            })
            .collect()
    }

    fn is_idle(&self) -> bool {
        self.count.is_none() && self.op.is_none() && self.pending.is_none()
    }

    fn clear_partial(&mut self) {
        self.count = None;
        self.op_count = None;
        self.op = None;
        self.pending = None;
        self.keys.clear();
    }

    /// What to select on screen: the range, and whether the caret leads it.
    pub fn selection(&self, buf: &Buffer) -> (std::ops::Range<usize>, bool) {
        let t = &buf.text;
        let (low, high) = (self.anchor.min(self.head), self.anchor.max(self.head));
        match self.mode {
            Mode::Visual => (low..next(t, high), self.head < self.anchor),
            Mode::VisualLine => (line_start(t, low)..line_end(t, high), self.head < self.anchor),
            _ => (buf.cursor..buf.cursor, false),
        }
    }

    /// The character the block caret covers.
    pub fn caret(&self, buf: &Buffer) -> usize {
        if self.mode.is_visual() { self.head } else { buf.cursor }
    }

    /// Take over a selection made with the mouse.
    pub fn adopt_selection(&mut self, text: &str, range: std::ops::Range<usize>) {
        self.clear_partial();
        self.mode = Mode::Visual;
        self.anchor = range.start;
        self.head = prev(text, range.end).max(range.start);
    }

    /// The selection on screen is no longer ours.
    pub fn leave_visual(&mut self) {
        self.clear_partial();
        self.mode = Mode::Normal;
    }

    /// Text for the clipboard, once.
    pub fn take_yanked(&mut self) -> Option<String> {
        self.yanked.take()
    }

    /// What the clipboard holds, before a paste reads the register.
    pub fn set_clipboard(&mut self, text: &str) {
        let ours = if self.register_linewise {
            text.strip_suffix('\n') == Some(self.register.as_str())
        } else {
            text == self.register
        };
        if !ours {
            self.register_linewise = text.ends_with('\n');
            self.register = text.strip_suffix('\n').unwrap_or(text).to_string();
        }
    }

    /// Escape. `false` when there was nothing to leave, so the key is free to
    /// mean something else.
    pub fn escape(&mut self, buf: &mut Buffer) -> bool {
        match self.mode {
            Mode::Insert => {
                self.mode = Mode::Normal;
                if let Some(from) = self.insert_from.take() {
                    if !self.replaying
                        && let Some(change) = &mut self.last_change
                    {
                        change.typed = typed_since(&from, buf);
                    }
                    if self.insert_saved {
                        // Nothing came of it: no step to undo.
                        if self.undo.last().is_some_and(|top| top.text == buf.text) {
                            self.undo.pop();
                        }
                    } else if from.text != buf.text {
                        self.undo.push(from);
                        self.redo.clear();
                    }
                }
                if buf.cursor > line_start(&buf.text, buf.cursor) {
                    buf.cursor = prev(&buf.text, buf.cursor);
                }
                self.goal = None;
                true
            }
            Mode::Visual | Mode::VisualLine => {
                buf.cursor = clamp(&buf.text, self.head);
                self.leave_visual();
                true
            }
            Mode::Normal => {
                let had = !self.is_idle();
                self.clear_partial();
                had
            }
        }
    }

    /// One key outside insert mode.
    pub fn key(&mut self, key: Key, buf: &mut Buffer) {
        if self.mode == Mode::Insert {
            return;
        }
        let before = buf.clone();
        let was_visual = self.mode.is_visual();
        if was_visual {
            buf.cursor = self.head;
        } else {
            buf.cursor = clamp(&buf.text, buf.cursor);
        }
        self.keys.push(key);
        let history = match key {
            Key::Char('u') if self.is_idle_but_count() && !was_visual => {
                if let Some(old) = self.undo.pop() {
                    self.redo.push(std::mem::replace(buf, old));
                }
                true
            }
            Key::Ctrl('r') => {
                if let Some(newer) = self.redo.pop() {
                    self.undo.push(std::mem::replace(buf, newer));
                }
                true
            }
            Key::Char('.') if self.is_idle_but_count() && !was_visual => {
                self.repeat(buf);
                true
            }
            _ => false,
        };
        if history {
            self.clear_partial();
            buf.cursor = clamp(&buf.text, buf.cursor);
            return;
        }
        if was_visual {
            self.visual_key(key, buf);
        } else {
            self.normal_key(key, buf);
        }
        if !self.is_idle() {
            // Half a command moves nothing.
            if !self.mode.is_visual() {
                buf.cursor = clamp(&buf.text, before.cursor);
            }
            return;
        }
        let keys = std::mem::take(&mut self.keys);
        self.op_count = None;
        let inserting = self.mode == Mode::Insert;
        if inserting {
            self.insert_from = Some(buf.clone());
            self.insert_saved = true;
        }
        if inserting || before.text != buf.text {
            self.undo.push(before);
            self.redo.clear();
            if !was_visual && !self.replaying {
                self.last_change = Some(Change { keys, typed: String::new() });
            }
        }
        match self.mode {
            Mode::Normal => buf.cursor = clamp(&buf.text, buf.cursor),
            Mode::Visual | Mode::VisualLine => self.head = buf.cursor,
            Mode::Insert => {}
        }
    }

    fn is_idle_but_count(&self) -> bool {
        self.op.is_none() && self.pending.is_none()
    }

    fn repeat(&mut self, buf: &mut Buffer) {
        let Some(change) = self.last_change.clone() else {
            return;
        };
        let times = self.count.unwrap_or(1);
        self.clear_partial();
        let before = buf.clone();
        let depth = self.undo.len();
        self.replaying = true;
        for _ in 0..times.min(1000) {
            for key in &change.keys {
                self.key(*key, buf);
            }
            if self.mode == Mode::Insert {
                buf.text.insert_str(buf.cursor, &change.typed);
                buf.cursor += change.typed.len();
                self.escape(buf);
            }
        }
        self.replaying = false;
        // However many steps it took, it undoes as one.
        self.undo.truncate(depth);
        if before.text != buf.text {
            self.undo.push(before);
            self.redo.clear();
        }
    }

    /// Digits of a count. `0` is a motion until a count has begun.
    fn take_digit(&mut self, c: char) -> bool {
        match c.to_digit(10) {
            Some(d) if d > 0 || self.count.is_some() => {
                let count = self.count.unwrap_or(0).saturating_mul(10).saturating_add(d as usize);
                self.count = Some(count.min(9999));
                true
            }
            _ => false,
        }
    }

    fn times(&self) -> usize {
        self.count.unwrap_or(1) * self.op_count.unwrap_or(1)
    }

    fn explicit_count(&self) -> Option<usize> {
        (self.count.is_some() || self.op_count.is_some()).then(|| self.times())
    }

    fn done(&mut self) {
        self.count = None;
        self.op = None;
        self.pending = None;
    }

    fn normal_key(&mut self, key: Key, buf: &mut Buffer) {
        let Key::Char(c) = key else {
            self.done();
            return;
        };
        if let Some(pending) = self.pending.take() {
            self.pending_key(pending, c, buf);
            return;
        }
        if self.take_digit(c) {
            return;
        }
        if let Some(op) = self.op {
            let doubled = match op {
                Op::Delete => c == 'd',
                Op::Change => c == 'c',
                Op::Yank => c == 'y',
                Op::Indent => c == '>',
                Op::Outdent => c == '<',
                Op::Lower => c == 'u',
                Op::Upper => c == 'U',
            };
            if doubled {
                let last = nth_line_down(&buf.text, buf.cursor, self.times() - 1);
                self.apply(op, buf.cursor, last, true, buf);
                self.done();
                return;
            }
            if c == 'i' || c == 'a' {
                self.pending = Some(Pending::Object { around: c == 'a' });
                return;
            }
        }
        if self.wait_for_more(c) {
            return;
        }
        if let Some(target) = self.motion(c, buf) {
            self.arrive(target, c, buf);
            return;
        }
        if self.op.is_some() {
            self.done();
            return;
        }
        self.command(c, buf);
    }

    fn wait_for_more(&mut self, c: char) -> bool {
        self.pending = match c {
            'g' => Some(Pending::G),
            'f' => Some(Pending::Find(Find { till: false, back: false })),
            'F' => Some(Pending::Find(Find { till: false, back: true })),
            't' => Some(Pending::Find(Find { till: true, back: false })),
            'T' => Some(Pending::Find(Find { till: true, back: true })),
            'r' if self.op.is_none() => Some(Pending::Replace),
            _ => None,
        };
        self.pending.is_some()
    }

    fn pending_key(&mut self, pending: Pending, c: char, buf: &mut Buffer) {
        match pending {
            Pending::G => {
                let t = &buf.text;
                match c {
                    'g' => {
                        let line = self.explicit_count().unwrap_or(1);
                        let pos = nth_line_down(t, 0, line - 1);
                        self.arrive(Target::line(first_nonblank(t, pos)), 'g', buf);
                    }
                    'e' => {
                        let mut pos = buf.cursor;
                        for _ in 0..self.times() {
                            pos = prev_word_end(t, pos);
                        }
                        self.arrive(Target::inclusive(pos), 'e', buf);
                    }
                    'u' | 'U' if self.op.is_none() => {
                        self.op = Some(if c == 'u' { Op::Lower } else { Op::Upper });
                        self.op_count = self.count.take();
                    }
                    _ => self.done(),
                }
            }
            Pending::Find(find) => {
                self.last_find = Some((find, c));
                match find_char(&buf.text, buf.cursor, find, c, self.times(), false) {
                    Some(pos) => self.arrive(find_target(find, pos), 'f', buf),
                    None => self.done(),
                }
            }
            Pending::Replace => {
                self.replace_chars(c, buf);
                self.done();
            }
            Pending::Object { around } => {
                let found = text_object(&buf.text, buf.cursor, c, around);
                if let (Some(op), Some((range, linewise))) = (self.op, found) {
                    self.apply(op, range.start, range.end, linewise, buf);
                }
                self.done();
            }
        }
    }

    /// Move there, or run the waiting operator over the way.
    fn arrive(&mut self, target: Target, motion: char, buf: &mut Buffer) {
        if let Some(op) = self.op {
            let (low, high) = (buf.cursor.min(target.pos), buf.cursor.max(target.pos));
            let high = if target.inclusive && !target.linewise { next(&buf.text, high) } else { high };
            self.apply(op, low, high, target.linewise, buf);
        } else {
            buf.cursor = target.pos;
        }
        if !matches!(motion, 'j' | 'k') {
            self.goal = (motion == '$').then_some(usize::MAX);
        }
        self.done();
    }

    fn motion(&mut self, c: char, buf: &Buffer) -> Option<Target> {
        let t = buf.text.as_str();
        let p = buf.cursor;
        let n = self.times();
        let operating = self.op.is_some();
        Some(match c {
            'h' => {
                let start = line_start(t, p);
                Target::exclusive((0..n).fold(p, |p, _| if p > start { prev(t, p) } else { p }))
            }
            'l' | ' ' => {
                let end = line_end(t, p);
                Target::exclusive((0..n).fold(p, |p, _| if p < end { next(t, p) } else { p }))
            }
            'j' | 'k' => {
                let goal = *self.goal.get_or_insert_with(|| column(t, p));
                let line = if c == 'j' { nth_line_down(t, p, n) } else { nth_line_up(t, p, n) };
                if operating && line == line_start(t, p) {
                    // Nowhere to go: the operator has nothing to act on.
                    return None;
                }
                Target::line(at_column(t, line, goal))
            }
            '0' => Target::exclusive(line_start(t, p)),
            '^' | '_' => Target::exclusive(first_nonblank(t, p)),
            '$' => Target::exclusive(line_end(t, nth_line_down(t, p, n - 1).max(p))),
            'w' | 'W' => {
                let big = c == 'W';
                if self.op == Some(Op::Change) && !at_space(t, p) {
                    // `cw` changes the word, not the space after it.
                    let mut end = word_run_end(t, p, big);
                    for _ in 1..n {
                        end = next(t, next_word_end(t, prev(t, end), big));
                    }
                    return Some(Target::exclusive(end));
                }
                let mut pos = p;
                for i in 0..n {
                    let to = next_word(t, pos, big);
                    let end = line_end(t, pos);
                    // An operator stops at the end of the last word's line.
                    pos = if operating && i + 1 == n && to > end && pos < end { end } else { to };
                }
                Target::exclusive(pos)
            }
            'b' | 'B' => Target::exclusive((0..n).fold(p, |p, _| prev_word(t, p, c == 'B'))),
            'e' | 'E' => Target::inclusive((0..n).fold(p, |p, _| next_word_end(t, p, c == 'E'))),
            'G' => {
                let line = match self.explicit_count() {
                    Some(line) => nth_line_down(t, 0, line - 1),
                    None => line_start(t, t.len()),
                };
                Target::line(first_nonblank(t, line))
            }
            '}' => Target::exclusive((0..n).fold(p, |p, _| next_paragraph(t, p))),
            '{' => Target::exclusive((0..n).fold(p, |p, _| prev_paragraph(t, p))),
            '%' => Target::inclusive(matching_bracket(t, p)?),
            ';' | ',' => {
                let (mut find, wanted) = self.last_find?;
                if c == ',' {
                    find.back = !find.back;
                }
                find_target(find, find_char(t, p, find, wanted, n, true)?)
            }
            _ => return None,
        })
    }

    /// Everything that is not a motion.
    fn command(&mut self, c: char, buf: &mut Buffer) {
        let n = self.times();
        let p = buf.cursor;
        let end = line_end(&buf.text, p);
        match c {
            'd' | 'c' | 'y' | '>' | '<' => {
                self.op = Some(match c {
                    'd' => Op::Delete,
                    'c' => Op::Change,
                    'y' => Op::Yank,
                    '>' => Op::Indent,
                    _ => Op::Outdent,
                });
                self.op_count = self.count.take();
                return;
            }
            'i' => self.mode = Mode::Insert,
            'a' => {
                buf.cursor = if p < end { next(&buf.text, p) } else { p };
                self.mode = Mode::Insert;
            }
            'I' => {
                buf.cursor = first_nonblank(&buf.text, p);
                self.mode = Mode::Insert;
            }
            'A' => {
                buf.cursor = end;
                self.mode = Mode::Insert;
            }
            'o' => {
                let indent = indent_of(&buf.text, p);
                buf.text.insert_str(end, &format!("\n{indent}"));
                buf.cursor = end + 1 + indent.len();
                self.mode = Mode::Insert;
            }
            'O' => {
                let indent = indent_of(&buf.text, p);
                let start = line_start(&buf.text, p);
                buf.text.insert_str(start, &format!("{indent}\n"));
                buf.cursor = start + indent.len();
                self.mode = Mode::Insert;
            }
            'x' | 's' => {
                let to = (0..n).fold(p, |p, _| if p < end { next(&buf.text, p) } else { p });
                self.apply(if c == 's' { Op::Change } else { Op::Delete }, p, to, false, buf);
            }
            'X' => {
                let start = line_start(&buf.text, p);
                let from = (0..n).fold(p, |p, _| if p > start { prev(&buf.text, p) } else { p });
                self.apply(Op::Delete, from, p, false, buf);
            }
            'D' => self.apply(Op::Delete, p, end, false, buf),
            'C' => self.apply(Op::Change, p, end, false, buf),
            'S' | 'Y' => {
                let last = nth_line_down(&buf.text, p, n - 1);
                self.apply(if c == 'S' { Op::Change } else { Op::Yank }, p, last, true, buf);
            }
            'p' | 'P' => self.paste(c == 'p', n, buf),
            'J' => self.join(n.max(2) - 1, buf),
            '~' => {
                let to = (0..n).fold(p, |p, _| if p < end { next(&buf.text, p) } else { p });
                let flipped = flip_case(&buf.text[p..to]);
                buf.text.replace_range(p..to, &flipped);
                buf.cursor = p + flipped.len();
            }
            'v' | 'V' => {
                self.mode = if c == 'v' { Mode::Visual } else { Mode::VisualLine };
                self.anchor = p;
                self.head = p;
            }
            _ => {}
        }
        self.done();
        if !matches!(c, 'v' | 'V') {
            self.goal = None;
        }
    }

    fn visual_key(&mut self, key: Key, buf: &mut Buffer) {
        let Key::Char(c) = key else {
            self.done();
            return;
        };
        match self.pending.take() {
            Some(Pending::Object { around }) => {
                if let Some((range, linewise)) = text_object(&buf.text, buf.cursor, c, around)
                    && !range.is_empty()
                {
                    if linewise {
                        self.mode = Mode::VisualLine;
                    }
                    self.anchor = range.start;
                    buf.cursor = if linewise { clamp(&buf.text, range.end) } else { prev(&buf.text, range.end) };
                }
                self.done();
                return;
            }
            Some(Pending::Replace) => {
                let (range, _) = self.selection(buf);
                let filled: String =
                    buf.text[range.clone()].chars().map(|old| if old == '\n' { old } else { c }).collect();
                buf.text.replace_range(range.clone(), &filled);
                self.finish_visual(range.start, buf);
                return;
            }
            Some(Pending::G) if c == 'u' || c == 'U' => {
                self.visual_apply(if c == 'u' { Op::Lower } else { Op::Upper }, buf);
                return;
            }
            Some(pending) => {
                self.pending_key(pending, c, buf);
                return;
            }
            None => {}
        }
        if self.take_digit(c) {
            return;
        }
        if c == 'i' || c == 'a' {
            self.pending = Some(Pending::Object { around: c == 'a' });
            return;
        }
        if self.wait_for_more(c) {
            return;
        }
        if let Some(target) = self.motion(c, buf) {
            self.arrive(target, c, buf);
            buf.cursor = clamp(&buf.text, buf.cursor);
            return;
        }
        match c {
            'd' | 'x' => self.visual_apply(Op::Delete, buf),
            'c' | 's' => self.visual_apply(Op::Change, buf),
            'y' => self.visual_apply(Op::Yank, buf),
            '>' => self.visual_apply(Op::Indent, buf),
            '<' => self.visual_apply(Op::Outdent, buf),
            'u' => self.visual_apply(Op::Lower, buf),
            'U' => self.visual_apply(Op::Upper, buf),
            'D' | 'X' | 'C' | 'S' | 'Y' => {
                self.mode = Mode::VisualLine;
                self.visual_apply(
                    match c {
                        'D' | 'X' => Op::Delete,
                        'Y' => Op::Yank,
                        _ => Op::Change,
                    },
                    buf,
                );
            }
            '~' => {
                let (range, _) = self.selection(buf);
                let flipped = flip_case(&buf.text[range.clone()]);
                buf.text.replace_range(range.clone(), &flipped);
                self.finish_visual(range.start, buf);
            }
            'J' => {
                let (range, _) = self.selection(buf);
                let breaks = buf.text[range.clone()].matches('\n').count().max(1);
                buf.cursor = range.start;
                self.join(breaks, buf);
                let at = buf.cursor;
                self.finish_visual(at, buf);
            }
            'p' | 'P' => {
                let (range, _) = self.selection(buf);
                let (put, linewise) = (self.register.clone(), self.register_linewise);
                let old = buf.text[range.clone()].to_string();
                let whole_lines = self.mode == Mode::VisualLine;
                let text = if linewise && !whole_lines { format!("\n{put}\n") } else { put };
                buf.text.replace_range(range.clone(), &text);
                if c == 'p' {
                    self.store(old, whole_lines);
                }
                self.finish_visual(range.start, buf);
            }
            'o' => std::mem::swap(&mut self.anchor, &mut buf.cursor),
            'v' | 'V' => {
                let wanted = if c == 'v' { Mode::Visual } else { Mode::VisualLine };
                self.mode = if self.mode == wanted { Mode::Normal } else { wanted };
            }
            _ => {}
        }
        self.done();
    }

    fn visual_apply(&mut self, op: Op, buf: &mut Buffer) {
        let (range, _) = self.selection(buf);
        let linewise = self.mode == Mode::VisualLine || matches!(op, Op::Indent | Op::Outdent);
        self.mode = Mode::Normal;
        self.apply(op, range.start, range.end, linewise, buf);
        self.goal = None;
        self.done();
    }

    fn finish_visual(&mut self, cursor: usize, buf: &mut Buffer) {
        self.mode = Mode::Normal;
        buf.cursor = cursor;
        self.goal = None;
        self.done();
    }

    fn store(&mut self, text: String, linewise: bool) {
        self.yanked = Some(if linewise { format!("{text}\n") } else { text.clone() });
        self.register = text;
        self.register_linewise = linewise;
    }

    /// Run `op` over `from..to`, or over the lines both of them are on.
    fn apply(&mut self, op: Op, from: usize, to: usize, linewise: bool, buf: &mut Buffer) {
        let (from, to) = if linewise {
            (line_start(&buf.text, from), line_end(&buf.text, to))
        } else {
            (from, to)
        };
        match op {
            Op::Yank => {
                self.store(buf.text[from..to].to_string(), linewise);
                if !linewise {
                    buf.cursor = from;
                } else if buf.cursor > to || from < line_start(&buf.text, buf.cursor) {
                    buf.cursor = at_column(&buf.text, from, column(&buf.text, buf.cursor));
                }
            }
            Op::Delete if linewise => {
                self.store(buf.text[from..to].to_string(), true);
                if to < buf.text.len() {
                    buf.text.replace_range(from..to + 1, "");
                } else {
                    buf.text.replace_range(from.saturating_sub(1)..to, "");
                }
                buf.cursor = first_nonblank(&buf.text, from.min(buf.text.len()));
            }
            Op::Delete => {
                if from < to {
                    self.store(buf.text[from..to].to_string(), false);
                    buf.text.replace_range(from..to, "");
                }
                buf.cursor = from;
            }
            Op::Change => {
                let from = if linewise { from + indent_of(&buf.text, from).len() } else { from };
                if from < to {
                    self.store(buf.text[from..to].to_string(), linewise);
                    buf.text.replace_range(from..to, "");
                }
                buf.cursor = from;
                self.mode = Mode::Insert;
            }
            Op::Indent | Op::Outdent => {
                let (from, to) = (line_start(&buf.text, from), line_end(&buf.text, to));
                let lines: Vec<String> = buf.text[from..to]
                    .split('\n')
                    .map(|line| match op {
                        Op::Indent if line.is_empty() => String::new(),
                        Op::Indent => format!("  {line}"),
                        _ => {
                            let spaces = line.chars().take(2).take_while(|c| *c == ' ').count();
                            line[spaces..].strip_prefix('\t').unwrap_or(&line[spaces..]).to_string()
                        }
                    })
                    .collect();
                buf.text.replace_range(from..to, &lines.join("\n"));
                buf.cursor = first_nonblank(&buf.text, from);
            }
            Op::Lower | Op::Upper => {
                let old = &buf.text[from..to];
                let new = if op == Op::Lower { old.to_lowercase() } else { old.to_uppercase() };
                buf.text.replace_range(from..to, &new);
                buf.cursor = from;
            }
        }
    }

    fn paste(&mut self, after: bool, times: usize, buf: &mut Buffer) {
        if self.register.is_empty() && !self.register_linewise {
            return;
        }
        if self.register_linewise {
            let lines = vec![self.register.as_str(); times].join("\n");
            if after {
                let end = line_end(&buf.text, buf.cursor);
                buf.text.insert_str(end, &format!("\n{lines}"));
                buf.cursor = first_nonblank(&buf.text, end + 1);
            } else {
                let start = line_start(&buf.text, buf.cursor);
                buf.text.insert_str(start, &format!("{lines}\n"));
                buf.cursor = first_nonblank(&buf.text, start);
            }
            return;
        }
        let text = self.register.repeat(times);
        let at = if after && buf.cursor < line_end(&buf.text, buf.cursor) {
            next(&buf.text, buf.cursor)
        } else {
            buf.cursor
        };
        buf.text.insert_str(at, &text);
        buf.cursor = prev(&buf.text, at + text.len());
    }

    fn join(&mut self, breaks: usize, buf: &mut Buffer) {
        for _ in 0..breaks {
            let end = line_end(&buf.text, buf.cursor);
            if end == buf.text.len() {
                return;
            }
            let rest = &buf.text[end + 1..];
            let skipped = rest.len() - rest.trim_start_matches([' ', '\t']).len();
            let next_is_empty = rest[skipped..].is_empty() || rest[skipped..].starts_with('\n');
            let glue = if next_is_empty || buf.text[..end].ends_with(' ') || end == line_start(&buf.text, end) {
                ""
            } else {
                " "
            };
            buf.text.replace_range(end..end + 1 + skipped, glue);
            buf.cursor = end;
        }
    }

    fn replace_chars(&mut self, c: char, buf: &mut Buffer) {
        let n = self.times();
        let end = line_end(&buf.text, buf.cursor);
        if buf.text[buf.cursor..end].chars().count() < n {
            return;
        }
        let to = (0..n).fold(buf.cursor, |p, _| next(&buf.text, p));
        let new = c.to_string().repeat(n);
        buf.text.replace_range(buf.cursor..to, &new);
        buf.cursor += new.len() - c.len_utf8();
    }
}

/// What was typed between `from` and now, when it went in at one place.
fn typed_since(from: &Buffer, now: &Buffer) -> String {
    let (head, tail) = from.text.split_at(from.cursor);
    now.text
        .strip_prefix(head)
        .and_then(|rest| rest.strip_suffix(tail))
        .unwrap_or_default()
        .to_string()
}

// ─── Text ────────────────────────────────────────────────────────────────────

fn next(t: &str, p: usize) -> usize {
    p + t[p..].chars().next().map_or(0, char::len_utf8)
}

fn prev(t: &str, p: usize) -> usize {
    p - t[..p].chars().next_back().map_or(0, char::len_utf8)
}

fn line_start(t: &str, p: usize) -> usize {
    t[..p].rfind('\n').map_or(0, |i| i + 1)
}

fn line_end(t: &str, p: usize) -> usize {
    t[p..].find('\n').map_or(t.len(), |i| p + i)
}

/// Outside insert mode the caret sits on a character, not past the last one.
fn clamp(t: &str, p: usize) -> usize {
    let mut p = p.min(t.len());
    while !t.is_char_boundary(p) {
        p -= 1;
    }
    if p == line_end(t, p) && p > line_start(t, p) { prev(t, p) } else { p }
}

fn indent_of(t: &str, p: usize) -> String {
    t[line_start(t, p)..line_end(t, p)].chars().take_while(|c| *c == ' ' || *c == '\t').collect()
}

fn first_nonblank(t: &str, p: usize) -> usize {
    line_start(t, p) + indent_of(t, p).len()
}

fn column(t: &str, p: usize) -> usize {
    t[line_start(t, p)..p].chars().count()
}

/// The character `goal` columns into the line at `line`, or its last one.
fn at_column(t: &str, line: usize, goal: usize) -> usize {
    let end = line_end(t, line);
    t[line..end].char_indices().nth(goal).map_or_else(|| clamp(t, end), |(i, _)| line + i)
}

fn nth_line_down(t: &str, p: usize, n: usize) -> usize {
    let mut start = line_start(t, p);
    for _ in 0..n {
        let end = line_end(t, start);
        if end == t.len() {
            break;
        }
        start = end + 1;
    }
    start
}

fn nth_line_up(t: &str, p: usize, n: usize) -> usize {
    let mut start = line_start(t, p);
    for _ in 0..n {
        if start == 0 {
            break;
        }
        start = line_start(t, start - 1);
    }
    start
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Space,
    Word,
    Punct,
}

/// `big` is vim's WORD: anything between spaces.
fn class(t: &str, p: usize, big: bool) -> Class {
    match t[p..].chars().next() {
        None => Class::Space,
        Some(c) if c.is_whitespace() => Class::Space,
        Some(c) if big || c.is_alphanumeric() || c == '_' => Class::Word,
        Some(_) => Class::Punct,
    }
}

fn at_space(t: &str, p: usize) -> bool {
    class(t, p, false) == Class::Space
}

/// Just past the run of like characters `p` is in.
fn word_run_end(t: &str, p: usize, big: bool) -> usize {
    let kind = class(t, p, big);
    let mut p = p;
    while p < t.len() && class(t, p, big) == kind {
        p = next(t, p);
    }
    p
}

fn next_word(t: &str, p: usize, big: bool) -> usize {
    let mut p = if at_space(t, p) { p } else { word_run_end(t, p, big) };
    while p < t.len() && at_space(t, p) {
        let newline = t[p..].starts_with('\n');
        p = next(t, p);
        // An empty line counts as a word.
        if newline && t[p..].starts_with('\n') {
            return p;
        }
    }
    p
}

fn next_word_end(t: &str, p: usize, big: bool) -> usize {
    let mut p = next(t, p);
    while p < t.len() && at_space(t, p) {
        p = next(t, p);
    }
    if p >= t.len() {
        return clamp(t, t.len());
    }
    prev(t, word_run_end(t, p, big))
}

fn prev_word(t: &str, p: usize, big: bool) -> usize {
    let mut p = p;
    while p > 0 && at_space(t, prev(t, p)) {
        p = prev(t, p);
    }
    if p == 0 {
        return 0;
    }
    let kind = class(t, prev(t, p), big);
    while p > 0 && class(t, prev(t, p), big) == kind {
        p = prev(t, p);
    }
    p
}

fn prev_word_end(t: &str, p: usize) -> usize {
    let mut p = p;
    while p > 0 {
        let after = class(t, p, false);
        p = prev(t, p);
        let here = class(t, p, false);
        if here != Class::Space && here != after {
            return p;
        }
    }
    0
}

fn next_paragraph(t: &str, p: usize) -> usize {
    let mut line = line_start(t, p);
    let mut seen_text = false;
    loop {
        let end = line_end(t, line);
        if end > line {
            seen_text = true;
        } else if seen_text {
            return line;
        }
        if end == t.len() {
            return end;
        }
        line = end + 1;
    }
}

fn prev_paragraph(t: &str, p: usize) -> usize {
    let mut line = line_start(t, p);
    let mut seen_text = line < p;
    while line > 0 {
        line = line_start(t, line - 1);
        if line_end(t, line) > line {
            seen_text = true;
        } else if seen_text {
            return line;
        }
    }
    0
}

fn find_target(find: Find, pos: usize) -> Target {
    if find.back { Target::exclusive(pos) } else { Target::inclusive(pos) }
}

/// `f`, `F`, `t` and `T`, which never leave the line. A repeated `t` steps
/// over the character it already stands before.
fn find_char(t: &str, p: usize, find: Find, c: char, n: usize, again: bool) -> Option<usize> {
    let (start, end) = (line_start(t, p), line_end(t, p));
    let mut hits: Vec<usize> = if find.back {
        t[start..p].char_indices().rev().filter(|(_, x)| *x == c).map(|(i, _)| start + i).collect()
    } else {
        let from = next(t, p).min(end);
        t[from..end].char_indices().filter(|(_, x)| *x == c).map(|(i, _)| from + i).collect()
    };
    if find.till && again {
        hits.retain(|hit| if find.back { next(t, *hit) != p } else { prev(t, *hit) != p });
    }
    let hit = *hits.get(n - 1)?;
    Some(match (find.till, find.back) {
        (false, _) => hit,
        (true, true) => next(t, hit),
        (true, false) => prev(t, hit),
    })
}

const BRACKETS: [(char, char); 4] = [('(', ')'), ('[', ']'), ('{', '}'), ('<', '>')];

fn matching_bracket(t: &str, p: usize) -> Option<usize> {
    let (at, c) = t[p..line_end(t, p)]
        .char_indices()
        .map(|(i, c)| (p + i, c))
        .find(|(_, c)| "()[]{}".contains(*c))?;
    let (open, close) = BRACKETS.into_iter().find(|(a, b)| *a == c || *b == c)?;
    if c == open { close_of(t, next(t, at), open, close) } else { open_of(t, at, open, close) }
}

fn close_of(t: &str, from: usize, open: char, close: char) -> Option<usize> {
    let mut depth = 0;
    for (i, c) in t[from..].char_indices() {
        if c == close {
            if depth == 0 {
                return Some(from + i);
            }
            depth -= 1;
        } else if c == open {
            depth += 1;
        }
    }
    None
}

fn open_of(t: &str, before: usize, open: char, close: char) -> Option<usize> {
    let mut depth = 0;
    for (i, c) in t[..before].char_indices().rev() {
        if c == open {
            if depth == 0 {
                return Some(i);
            }
            depth -= 1;
        } else if c == close {
            depth += 1;
        }
    }
    None
}

/// The range a text object covers, and whether it is whole lines.
fn text_object(t: &str, p: usize, c: char, around: bool) -> Option<(std::ops::Range<usize>, bool)> {
    match c {
        'w' | 'W' => {
            let big = c == 'W';
            let (start, end) = (line_start(t, p), line_end(t, p));
            if start == end {
                return None;
            }
            let run = |p: usize| {
                let kind = class(t, p, big);
                let mut low = p;
                while low > start && class(t, prev(t, low), big) == kind {
                    low = prev(t, low);
                }
                low..word_run_end(t, p, big).min(end)
            };
            let mut range = run(p);
            if around {
                if range.end < end && (at_space(t, range.start) || at_space(t, range.end)) {
                    range.end = run(range.end).end;
                } else if range.start > start && at_space(t, prev(t, range.start)) {
                    range.start = run(prev(t, range.start)).start;
                }
            }
            Some((range, false))
        }
        '"' | '\'' | '`' => {
            let (start, end) = (line_start(t, p), line_end(t, p));
            let quotes: Vec<usize> =
                t[start..end].char_indices().filter(|(_, x)| *x == c).map(|(i, _)| start + i).collect();
            // The pair the caret is in, else the next one on the line.
            let pair = quotes.as_chunks::<2>().0.iter().find(|pair| pair[1] >= p)?;
            Some(if around { (pair[0]..pair[1] + 1, false) } else { (pair[0] + 1..pair[1], false) })
        }
        '(' | ')' | 'b' | '[' | ']' | '{' | '}' | 'B' | '<' | '>' => {
            let c = match c {
                'b' => '(',
                'B' => '{',
                c => c,
            };
            let (open, close) = BRACKETS.into_iter().find(|(a, b)| *a == c || *b == c)?;
            let from = if t[p..].starts_with(open) { p } else { open_of(t, p, open, close)? };
            let to = close_of(t, from + 1, open, close)?;
            Some(if around { (from..to + 1, false) } else { (from + 1..to, false) })
        }
        'p' => {
            let blank = |line: usize| t[line..line_end(t, line)].trim().is_empty();
            let mut start = line_start(t, p);
            let kind = blank(start);
            while start > 0 && blank(line_start(t, start - 1)) == kind {
                start = line_start(t, start - 1);
            }
            let extend = |mut line: usize, kind: bool| {
                while line_end(t, line) < t.len() && blank(line_end(t, line) + 1) == kind {
                    line = line_end(t, line) + 1;
                }
                line
            };
            let mut last = extend(line_start(t, p), kind);
            if around && line_end(t, last) < t.len() {
                last = extend(line_end(t, last) + 1, !kind);
            }
            Some((start..line_end(t, last), true))
        }
        _ => None,
    }
}

fn flip_case(s: &str) -> String {
    s.chars()
        .flat_map(|c| -> Vec<char> {
            if c.is_uppercase() { c.to_lowercase().collect() } else { c.to_uppercase().collect() }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run `keys` in normal mode on text whose caret is marked `|`, and mark
    /// it again after. `<` starts `<esc>` and `<c-r>`; in insert mode keys are
    /// typed.
    fn run(marked: &str, keys: &str) -> (String, Vim) {
        let cursor = marked.find('|').expect("a caret");
        let mut buf = Buffer { text: marked.replacen('|', "", 1), cursor };
        let mut vim = Vim::new();
        vim.reset(&buf);
        vim.mode = Mode::Normal;
        vim.insert_from = None;
        let mut rest = keys;
        while let Some(c) = rest.chars().next() {
            if let Some(after) = rest.strip_prefix("<esc>") {
                vim.escape(&mut buf);
                rest = after;
            } else if let Some(after) = rest.strip_prefix("<c-r>") {
                vim.key(Key::Ctrl('r'), &mut buf);
                rest = after;
            } else {
                if vim.mode == Mode::Insert {
                    buf.text.insert(buf.cursor, c);
                    buf.cursor += c.len_utf8();
                } else {
                    vim.key(Key::Char(c), &mut buf);
                }
                rest = &rest[c.len_utf8()..];
            }
        }
        let caret = vim.caret(&buf);
        let mut out = buf.text.clone();
        out.insert(caret, '|');
        (out, vim)
    }

    fn check(cases: &[(&str, &str, &str)]) {
        for (before, keys, after) in cases {
            assert_eq!(&run(before, keys).0, after, "{keys:?} on {before:?}");
        }
    }

    #[test]
    fn motions() {
        check(&[
            ("|one two", "w", "one |two"),
            ("|one, two", "w", "one|, two"),
            ("|one, two", "W", "one, |two"),
            ("|one two three", "2w", "one two |three"),
            ("one two| three", "b", "one |two three"),
            ("|one two", "e", "on|e two"),
            ("on|e two", "e", "one tw|o"),
            ("one t|wo", "ge", "on|e two"),
            ("|one two", "$", "one tw|o"),
            ("  one tw|o", "^", "  |one two"),
            ("  one tw|o", "0", "|  one two"),
            ("abc|def\nx\nabcdef", "jj", "abcdef\nx\nabc|def"),
            ("|abc\nxy\nabcdef", "$jj", "abc\nxy\nabcde|f"),
            ("a\nb\n|c", "gg", "|a\nb\nc"),
            ("|a\nb\nc", "G", "a\nb\n|c"),
            ("|a\nb\nc", "2G", "a\n|b\nc"),
            ("|a.b.c", "f.", "a|.b.c"),
            ("|a.b.c", "f.;", "a.b|.c"),
            ("|a.b.c", "t.;", "a.|b.c"),
            ("a.b.|c", "F.", "a.b|.c"),
            ("|a\n\nb", "}", "a\n|\nb"),
            ("|f(a(b))", "%", "f(a(b)|)"),
            ("ab|c", "lll", "ab|c"),
            ("|héé wat", "w", "héé |wat"),
        ]);
    }

    #[test]
    fn operators() {
        check(&[
            ("|one two", "dw", "|two"),
            ("one |two\nthree", "dw", "one| \nthree"),
            ("|one two three four", "2dw", "|three four"),
            ("|one two three four", "d2w", "|three four"),
            ("one |two", "db", "|two"),
            ("|one two", "de", "| two"),
            ("one |two", "D", "one| "),
            ("a\n|b\nc", "dd", "a\n|c"),
            ("a\n|b", "dd", "|a"),
            ("|a", "dd", "|"),
            ("|a\nb\nc", "2dd", "|c"),
            ("|a\nb\nc", "dj", "|c"),
            ("a\n|b", "dj", "a\n|b"),
            ("|one two", "x", "|ne two"),
            ("|one two", "dt ", "| two"),
            ("|one two", "cwuno<esc>", "un|o two"),
            ("  |one\nb", "ccx<esc>", "  |x\nb"),
            ("|one two", "guwgUw", "|ONE two"),
            ("|a\nb", ">j", "  |a\n  b"),
            ("  |a", "<<", "|a"),
            ("|a\nb", "J", "a| b"),
            ("|abc", "rx", "|xbc"),
            ("|abc", "~~", "AB|c"),
        ]);
    }

    #[test]
    fn text_objects() {
        check(&[
            ("one t|wo three", "diw", "one | three"),
            ("one t|wo three", "daw", "one |three"),
            ("say \"he|llo\" now", "ci\"bye<esc>", "say \"by|e\" now"),
            ("|say \"hello\"", "di\"", "say \"|\""),
            ("f(a, (|b))", "di(", "f(a, (|))"),
            ("f(a|, b)", "da(", "|f"),
            ("a\nb|c\n\nd", "dip", "|\nd"),
            ("a\nb|c\n\nd", "dap", "|d"),
        ]);
    }

    #[test]
    fn insert_yank_paste_and_visual() {
        check(&[
            ("|abc", "ix<esc>", "|xabc"),
            ("|abc", "ax<esc>", "a|xbc"),
            ("|abc", "Ax<esc>", "abc|x"),
            ("  a|b", "ox<esc>", "  ab\n  |x"),
            ("|ab", "Ox<esc>", "|x\nab"),
            ("|a\nb", "yyp", "a\n|a\nb"),
            ("|a\nb", "yyjp", "a\nb\n|a"),
            ("|a\nb", "ddp", "b\n|a"),
            ("|one two", "yiwwP", "one on|etwo"),
            ("|abc", "xp", "b|ac"),
            ("|one two", "ved", "| two"),
            ("|one two", "vec1<esc>", "|1 two"),
            ("|a\nb\nc", "Vjd", "|c"),
            ("one t|wo", "viwU", "one |TWO"),
            ("|one two", "yiwwviwp", "one |one"),
        ]);
        assert_eq!(run("|abc def", "ve").1.selection(&Buffer { text: "abc def".into(), cursor: 2 }).0, 0..3);
    }

    #[test]
    fn repeat_and_undo() {
        check(&[
            ("|a b c", "dw.", "|c"),
            ("|one two", "cwx<esc>w.", "x |x"),
            ("|a", "Ab<esc>..", "abb|b"),
            ("|a b c", "dwdwu", "|b c"),
            ("|a b c", "dwdwuu", "|a b c"),
            ("|a b c", "dwu<c-r>", "|b c"),
            ("|one two", "cwlonger<esc>u", "|one two"),
            ("|a b c d", "dw2.u", "|b c d"),
            ("|abc", "i<esc>u", "|abc"),
        ]);
    }

    #[test]
    fn a_fresh_box_types_at_once_and_escape_is_only_taken_when_it_means_something() {
        let mut vim = Vim::new();
        assert_eq!(vim.mode(), Mode::Insert);
        let mut buf = Buffer { text: "hi there".into(), cursor: 8 };
        assert!(vim.escape(&mut buf));
        assert_eq!((vim.mode(), buf.cursor), (Mode::Normal, 7));
        assert!(!vim.escape(&mut buf), "free to interrupt the agent");
        vim.key(Key::Char('d'), &mut buf);
        assert_eq!(vim.partial(), "d");
        assert!(vim.escape(&mut buf));
        vim.key(Key::Char('u'), &mut buf);
        assert_eq!(buf.text, "", "the whole first draft is one step");
    }

    #[test]
    fn the_clipboard_keeps_lines_whole_and_takes_text_from_elsewhere() {
        let (_, mut vim) = run("|a\nb", "yy");
        assert_eq!(vim.take_yanked().as_deref(), Some("a\n"));
        vim.set_clipboard("a\n");
        assert!(vim.register_linewise);
        vim.set_clipboard("from a browser");
        let mut buf = Buffer { text: "x".into(), cursor: 0 };
        vim.key(Key::Char('p'), &mut buf);
        assert_eq!(buf.text, "xfrom a browser");
    }

    /// No key sequence may panic or leave the caret off a character boundary.
    #[test]
    fn any_keys_leave_a_valid_caret() {
        let alphabet: Vec<char> = "hjklwbeWBEG0^$gfFtT;,{}%dcy><iaIAoOxXsSDCYpPJ~vVru.\"('123 é".chars().collect();
        let mut seed = 7u64;
        for _ in 0..4000 {
            let mut buf = Buffer { text: "één (two) \"x\"\n\n  thr🦀ee\nfour".into(), cursor: 0 };
            let mut vim = Vim::new();
            vim.escape(&mut buf);
            for _ in 0..40 {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                let c = alphabet[(seed >> 33) as usize % alphabet.len()];
                if vim.mode() == Mode::Insert {
                    vim.escape(&mut buf);
                }
                vim.key(Key::Char(c), &mut buf);
                assert!(buf.text.is_char_boundary(buf.cursor));
                let (range, _) = vim.selection(&buf);
                assert!(range.end <= buf.text.len() && buf.text.is_char_boundary(range.end));
                if buf.text.len() > 4000 {
                    break;
                }
            }
        }
    }
}
