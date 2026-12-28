const ORDER_DIGITS: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

pub(crate) fn table_order(mut index: usize) -> String {
  let mut width = 1;
  let mut capacity = ORDER_DIGITS.len();
  while index >= capacity {
    index -= capacity;
    width += 1;
    capacity = capacity.saturating_mul(ORDER_DIGITS.len());
  }
  let mut key = vec![b'a' + width as u8 - 1; width + 1];
  for digit in key[1..].iter_mut().rev() {
    *digit = ORDER_DIGITS[index % ORDER_DIGITS.len()];
    index /= ORDER_DIGITS.len();
  }
  String::from_utf8(key).unwrap()
}

pub(super) fn render_markdown_table(rows: &[Vec<String>]) -> Option<String> {
  let (header, body) = rows.split_first()?;
  let mut lines = vec![
    format_table_row(header),
    format!("|{}|", vec!["---"; header.len()].join("|")),
  ];
  lines.extend(body.iter().map(|row| format_table_row(row)));
  Some(lines.join("\n"))
}

fn format_table_row(row: &[String]) -> String {
  let cells = row.iter().map(|cell| format_table_cell(cell)).collect::<Vec<_>>();
  format!("|{}|", cells.join("|"))
}

fn format_table_cell(cell: &str) -> String {
  let mut out = String::with_capacity(cell.len());
  let mut in_newline = false;
  for ch in cell.trim().chars() {
    if ch != '\n' {
      out.push(ch);
      in_newline = false;
    } else if !in_newline {
      close_backslash_run(&mut out);
      out.push_str("<br />");
      in_newline = true;
    }
  }
  close_backslash_run(&mut out);
  out
}

/// Keeps a trailing backslash from escaping the `<br />` or `|` written after
/// it.
fn close_backslash_run(out: &mut String) {
  if !trailing_backslashes(out).is_multiple_of(2) {
    out.push('\\');
  }
}

fn trailing_backslashes(text: &str) -> usize {
  text.chars().rev().take_while(|&ch| ch == '\\').count()
}

/// Escapes cell text so that every `|` sits behind an odd backslash run: the
/// GFM table scanner then keeps it in the cell, and inline parsing shows what
/// the same text shows outside a table. Code spans take the same rule, since
/// GFM unescapes only `\|` inside them.
pub(super) fn escape_table_text(text: &str) -> String {
  let mut out = String::with_capacity(text.len());
  for ch in text.chars() {
    if ch == '|' && trailing_backslashes(&out).is_multiple_of(2) {
      out.push('\\');
    }
    out.push(ch);
  }
  out
}

/// Code whose text puts an odd backslash run before a pipe has no code-span
/// encoding inside a table: the scanner needs an odd run, GFM then drops one
/// backslash. Such code becomes a `<code>` element whose text is escaped as
/// markdown, with repeated spaces kept as character references.
pub(super) fn table_code_html(text: &str) -> Option<String> {
  let mut run = 0usize;
  let lossy = text.chars().any(|ch| {
    let lossy = ch == '|' && !run.is_multiple_of(2);
    run = if ch == '\\' { run + 1 } else { 0 };
    lossy
  });
  if !lossy {
    return None;
  }
  let mut out = String::with_capacity(text.len() * 2);
  let mut previous = None;
  for ch in text.chars() {
    if ch.is_ascii_punctuation() {
      out.push('\\');
      out.push(ch);
    } else if ch == ' ' && previous == Some(' ') {
      out.push_str("&#32;");
    } else {
      out.push(ch);
    }
    previous = Some(ch);
  }
  Some(out)
}
