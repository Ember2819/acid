use super::*;
use std::sync::OnceLock;

#[derive(Clone)]
struct Code {
    line: usize,
    text: std::ops::Range<usize>,
}
pub(super) struct Row {
    pub key: usize,
    header: Option<String>,
    old: Option<Code>,
    new: Option<Code>,
    changed: bool,
}
impl Row {
    pub fn anchor(&self) -> usize {
        self.new
            .as_ref()
            .or(self.old.as_ref())
            .map_or(self.key, |c| c.text.start)
    }
    pub fn contains(&self, offset: usize) -> bool {
        self.anchor() == offset || self.old.as_ref().is_some_and(|c| c.text.start == offset)
    }
    pub fn location(&self, path: &str) -> String {
        if let Some(new) = &self.new {
            format!("{path}:{}", new.line)
        } else if let Some(old) = &self.old {
            format!("{path}:{} (before)", old.line)
        } else {
            format!("{path} {}", self.header.as_deref().unwrap_or(""))
        }
    }
}

pub(super) fn rows(patch: &str, file: &FileDiff, unified: bool) -> Vec<Row> {
    let mut rows = vec![];
    let mut key = file.header.start;
    let mut a = 0;
    let mut b = 0;
    let mut removed = std::collections::VecDeque::new();
    let mut offset = file.header.start;
    let end = file.hunks.last().map_or(file.header.end, |h| h.end);
    for raw in patch[file.header.start..end].split_inclusive('\n') {
        let s = raw.trim_end_matches('\n');
        let at = offset;
        offset += raw.len();
        let clean = |v: &str| v.replace('\t', "    ").replace(char::is_control, "�");
        let mut header = None;
        let mut old = None;
        let mut new = None;
        let mut changed = false;
        if at < file.header.end || s.starts_with("@@ ") {
            if s.starts_with("@@ ") {
                let start = |i| {
                    s.split_whitespace()
                        .nth(i)
                        .and_then(|word| word.get(1..)?.split(',').next()?.parse::<usize>().ok())
                        .unwrap_or(0)
                };
                a = start(1);
                b = start(2);
                if !file.atomic {
                    key = at
                }
            } else if s.starts_with("diff --git ")
                || s.starts_with("index ")
                || s.starts_with("--- ")
                || s.starts_with("+++ ")
            {
                continue;
            }
            header = Some(clean(s));
            removed.clear();
        } else if s.starts_with('\\') {
            header = Some(clean(s));
        } else {
            // Keep offsets into the immutable patch. Only visible code needs
            // tab expansion, and context is shared between both columns.
            let prefix = usize::from(s.starts_with(['+', '-', ' ']));
            let text = at + prefix..at + s.len();
            let add = s.starts_with('+');
            let del = s.starts_with('-');
            changed = add || del;
            if !add {
                old = Some(Code {
                    line: a,
                    text: text.clone(),
                });
                a += 1
            }
            if !del {
                new = Some(Code { line: b, text });
                b += 1
            }
            if !changed {
                removed.clear()
            } else if !unified {
                if del {
                    removed.push_back(rows.len());
                } else if let Some(i) = removed.pop_front() {
                    let row: &mut Row = &mut rows[i];
                    row.new = new;
                    continue;
                }
            }
        }
        rows.push(Row {
            key,
            header,
            old,
            new,
            changed,
        });
    }
    rows
}

fn code(p: &mut Paint, r: Rect, patch: &str, code: &Code, prefix: &str, skip: usize) {
    static TOKENS: OnceLock<regex::Regex> = OnceLock::new();
    let regex=TOKENS.get_or_init(||regex::Regex::new(r#"//.*|# .*|"(?:\\.|[^"\\])*"|'[^']*'|\b(?:const|let|var|mut|pub|use|fn|return|import|from|as|export|async|await|class|def|function|if|else|for|in|while|match|struct|enum|impl|type|trait|true|false|null|None|Some|new|package|func|interface|try|catch|throw|[0-9]+)\b"#).unwrap());
    let t = p.theme;
    let color = match prefix {
        "+" => t.ansi[2],
        "-" => t.ansi[1],
        _ => t.dim(false),
    };
    if !prefix.is_empty() {
        p.round(r, 0., crate::theme::mix(t.base(), color, 0.10))
    }
    let num = Rect { w: 50., ..r };
    p.note_end(num, &format!("{prefix}{}", code.line), color);
    let text = patch[code.text.clone()]
        .chars()
        .flat_map(|c| {
            let n = if c == '\t' { 4 } else { 1 };
            let c = match c {
                '\t' => ' ',
                c if c.is_control() => '�',
                _ => c,
            };
            std::iter::repeat_n(c, n)
        })
        .skip(skip)
        .take((r.w / 5.) as usize)
        .collect::<String>();
    let area = Rect {
        x: r.x + 56.,
        w: (r.w - 56.).max(0.),
        ..r
    };
    p.clip(area, |p| {
        let mut x = area.x;
        let mut render = |s: &str, color| {
            if s.is_empty() {
                return;
            }
            let line = p.mono_line(s, 13., color);
            let _ = line.paint(
                gpui::point(px(x), px(r.y)),
                px(20.),
                gpui::TextAlign::Left,
                None,
                p.window,
                p.cx,
            );
            x += f32::from(line.width);
        };
        let mut last = 0;
        for m in regex.find_iter(&text) {
            render(&text[last..m.start()], t.text());
            let token = m.as_str();
            let color = if token.starts_with(['"', '\'']) {
                t.ansi[2]
            } else if token.starts_with(['#', '/']) {
                t.dim(false)
            } else if token.as_bytes()[0].is_ascii_digit() {
                t.ansi[3]
            } else {
                t.ansi[5]
            };
            render(token, color);
            last = m.end();
        }
        render(&text[last..], t.text());
    });
}

impl View {
    pub(super) fn draw_diff(&mut self, body: Rect, p: &mut Paint) {
        let t = p.theme;
        let width = if body.w > 660. {
            (body.w * 0.23).min(242.)
        } else {
            0.
        };
        let content = Rect {
            x: body.x + width,
            w: body.w - width,
            ..body
        };
        self.review.tree_right = if width > 0. { content.x } else { 0. };
        if width > 0. {
            let rows = ((body.h - 28.) / 29.).max(1.) as usize;
            let n = self.review.files.len();
            let count = self.review.tree.len();
            let first = self
                .menu_scroll
                .reveal(self.review.tree_cursor, count, rows);
            p.tint(
                Rect::new(content.x - 1., body.y, 1., body.h),
                0.,
                parts::EDGE,
            );
            p.note(
                Rect::new(body.x + 12., body.y, width - 24., 24.),
                &format!("Changed files   {n}"),
                t.dim(false),
            );
            for index in first..count.min(first + rows) {
                let (i, dir) = self.review.tree[index];
                let row = Rect::new(
                    body.x + 4.,
                    body.y + 26. + (index - first) as f32 * 29.,
                    width - 9.,
                    28.,
                );
                if dir {
                    let (directory, _) = self.review.files[i].path.rsplit_once('/').unwrap();
                    p.identifier(
                        Rect {
                            x: row.x + 8.,
                            w: row.w - 14.,
                            ..row
                        },
                        &format!("⌄  {directory}"),
                        12.,
                        gpui::FontWeight::NORMAL,
                        t.dim(true),
                    );
                    continue;
                }
                let indent = if self.review.files[i].path.contains('/') {
                    12.
                } else {
                    0.
                };
                let row = Rect {
                    x: row.x + indent,
                    w: row.w - indent,
                    ..row
                };
                let target = Target::Review(Hit::File(i));
                let check = Target::Review(Hit::ToggleFile(i));
                self.hit(target, row);
                self.hit(check, Rect { w: 30., ..row });
                if self.review.current == i {
                    p.selected(row)
                } else if self.hover == Some(target) || self.hover == Some(check) {
                    p.hovered(row)
                }
                let file = &self.review.files[i];
                let skipped = &self.review.selection.as_ref().unwrap().excluded;
                let count = file.keys().filter(|k| skipped.contains(k)).count();
                let mark = if count == 0 {
                    "✓"
                } else if count == file.keys().count() {
                    "○"
                } else {
                    "−"
                };
                p.title(Rect::new(row.x + 8., row.y, 21., row.h), mark, t.accent);
                let overlap = self.review.overlap.contains(&file.path);
                let label = Rect::new(row.x + 29., row.y, row.w - 35., row.h);
                if overlap {
                    p.note_end(label, "!", t.ansi[3]);
                }
                p.identifier(
                    Rect {
                        w: label.w - if overlap { 14. } else { 0. },
                        ..label
                    },
                    file.path.rsplit('/').next().unwrap_or(&file.path),
                    13.,
                    gpui::FontWeight::NORMAL,
                    if overlap { t.ansi[3] } else { t.text() },
                );
            }
        }
        let Some(file) = self.review.files.get(self.review.current) else {
            return;
        };
        let title = Rect::new(content.x + 9., content.y, content.w - 18., 24.);
        let label = if self.review.all_lines {
            "Unified"
        } else {
            "Before    /    After"
        };
        let w = p.note_end(title, label, t.dim(false));
        p.identifier(
            Rect { w, ..title },
            &file.path,
            13.,
            gpui::FontWeight::MEDIUM,
            t.text(),
        );
        let total = self.review.rows.len();
        let height = (content.h - 26.).max(0.);
        let n = (height / 20.) as usize;
        self.review.visible_rows = n;
        self.review.reveal_line();
        let first = self.review.first;
        let skip = self.review.horizontal;
        p.clip(content, |p| {
            for i in first..total.min(first + n) {
                let r = Rect::new(
                    content.x,
                    content.y + 26. + (i - first) as f32 * 20.,
                    content.w,
                    20.,
                );
                let hit = Target::Review(Hit::Line(i));
                self.hit(hit, r);
                let toggle = Target::Review(Hit::Toggle(self.review.rows[i].key));
                if self.review.rows[i].header.is_some() {
                    self.hit(toggle, r);
                }
                let row = &self.review.rows[i];
                let selection = self.review.selection.as_ref().unwrap();
                let patch = &selection.patch;
                let checked = !selection.excluded.contains(&row.key);
                if let Some(label) = &row.header {
                    if self.hover == Some(toggle) {
                        p.hovered(r)
                    }
                    let mark = if checked { "✓" } else { "○" };
                    p.note(
                        Rect::new(r.x + 8., r.y, r.w - 18., 20.),
                        &format!("{mark}    {label}"),
                        if checked { t.accent } else { t.dim(false) },
                    );
                } else {
                    let before = if row.changed { "-" } else { "" };
                    let after = if row.changed { "+" } else { "" };
                    let alpha = p.alpha;
                    if !checked {
                        p.alpha *= 0.46
                    }
                    if self.review.all_lines {
                        if let Some(line) = &row.new {
                            code(p, r, patch, line, after, skip)
                        } else if let Some(line) = &row.old {
                            code(p, r, patch, line, before, skip)
                        }
                    } else {
                        let left = Rect {
                            w: (r.w / 2.).floor(),
                            ..r
                        };
                        if let Some(line) = &row.old {
                            code(p, left, patch, line, before, skip)
                        }
                        if let Some(line) = &row.new {
                            code(p, left.offset(left.w, 0.), patch, line, after, skip)
                        }
                        p.tint(Rect::new(left.right(), r.y, 1., r.h), 0., parts::EDGE);
                    }
                    p.alpha = alpha;
                }
                if self.review.at == i {
                    p.tint(r, 0., 0.06);
                    p.round(Rect { w: 2., ..r }, 0., t.accent)
                } else if self.hover == Some(hit) {
                    p.hovered(r)
                }
            }
        });
    }
}
