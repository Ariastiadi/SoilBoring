//! Python's `csv` module (default `excel` dialect), byte for byte: the reader state machine of
//! `_csv.c` (non-strict mode, as Python 3.13 runs it over `io.StringIO(text)`) and the writer's
//! `QUOTE_MINIMAL` rule. `reports.csv` is shared with the Python server, so both servers must read
//! and write it the same way.

/// `csv.field_size_limit()` default.
pub const FIELD_LIMIT: usize = 131_072;

/// `csv.Error` with Python's message.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct CsvError(pub String);

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    StartRecord,
    StartField,
    InField,
    InQuotedField,
    QuoteInQuotedField,
    EatCrnl,
}

/// One character or the end of a line (`EOL` in `_csv.c`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Input {
    Char(char),
    Eol,
}

struct Parser {
    state: State,
    fields: Vec<String>,
    field: String,
    field_len: usize,
}

impl Parser {
    fn new() -> Self {
        Parser {
            state: State::StartRecord,
            fields: Vec::new(),
            field: String::new(),
            field_len: 0,
        }
    }

    fn save_field(&mut self) {
        self.fields.push(std::mem::take(&mut self.field));
        self.field_len = 0;
    }

    fn add_char(&mut self, c: char) -> Result<(), CsvError> {
        if self.field_len >= FIELD_LIMIT {
            return Err(CsvError(format!(
                "field larger than field limit ({FIELD_LIMIT})"
            )));
        }
        self.field.push(c);
        self.field_len += 1;
        Ok(())
    }

    fn process(&mut self, input: Input) -> Result<(), CsvError> {
        let is_nl = |i: Input| matches!(i, Input::Char('\n') | Input::Char('\r'));
        let after_line = |i: Input| {
            if i == Input::Eol {
                State::StartRecord
            } else {
                State::EatCrnl
            }
        };
        match self.state {
            State::StartRecord => {
                if input == Input::Eol {
                    return Ok(());
                }
                if is_nl(input) {
                    self.state = State::EatCrnl;
                    return Ok(());
                }
                self.state = State::StartField;
                self.start_field(input)
            }
            State::StartField => self.start_field(input),
            State::InField => {
                if is_nl(input) || input == Input::Eol {
                    self.save_field();
                    self.state = after_line(input);
                } else if input == Input::Char(',') {
                    self.save_field();
                    self.state = State::StartField;
                } else if let Input::Char(c) = input {
                    self.add_char(c)?;
                }
                Ok(())
            }
            State::InQuotedField => {
                match input {
                    Input::Eol => {}
                    Input::Char('"') => self.state = State::QuoteInQuotedField,
                    Input::Char(c) => self.add_char(c)?,
                }
                Ok(())
            }
            State::QuoteInQuotedField => {
                match input {
                    Input::Char('"') => {
                        self.add_char('"')?;
                        self.state = State::InQuotedField;
                    }
                    Input::Char(',') => {
                        self.save_field();
                        self.state = State::StartField;
                    }
                    i if is_nl(i) || i == Input::Eol => {
                        self.save_field();
                        self.state = after_line(i);
                    }
                    Input::Char(c) => {
                        self.add_char(c)?;
                        self.state = State::InField;
                    }
                    Input::Eol => {}
                }
                Ok(())
            }
            State::EatCrnl => {
                if is_nl(input) {
                } else if input == Input::Eol {
                    self.state = State::StartRecord;
                } else {
                    return Err(CsvError(
                        "new-line character seen in unquoted field - do you need to open the file with newline=''?"
                            .into(),
                    ));
                }
                Ok(())
            }
        }
    }

    fn start_field(&mut self, input: Input) -> Result<(), CsvError> {
        match input {
            Input::Eol | Input::Char('\n') | Input::Char('\r') => {
                self.save_field();
                self.state = if input == Input::Eol {
                    State::StartRecord
                } else {
                    State::EatCrnl
                };
            }
            Input::Char('"') => self.state = State::InQuotedField,
            Input::Char(',') => self.save_field(),
            Input::Char(c) => {
                self.add_char(c)?;
                self.state = State::InField;
            }
        }
        Ok(())
    }
}

/// `io.StringIO(text)` iteration: lines split after each `\n` (no other line breaks).
fn stringio_lines(text: &str) -> impl Iterator<Item = &str> {
    text.split_inclusive('\n')
}

/// `list(csv.reader(io.StringIO(text)))`.
pub fn read_all(text: &str) -> Result<Vec<Vec<String>>, CsvError> {
    read_lines(stringio_lines(text))
}

/// `list(csv.reader(lines))` for already split lines (each line is fed as one item).
pub fn read_lines<'a>(
    lines: impl IntoIterator<Item = &'a str>,
) -> Result<Vec<Vec<String>>, CsvError> {
    let mut out = Vec::new();
    let mut parser = Parser::new();
    let mut in_record = false;
    for line in lines {
        if !in_record {
            parser = Parser::new();
            in_record = true;
        }
        for c in line.chars() {
            parser.process(Input::Char(c))?;
        }
        parser.process(Input::Eol)?;
        if parser.state == State::StartRecord {
            out.push(std::mem::take(&mut parser.fields));
            in_record = false;
        }
    }
    if in_record && (parser.field_len != 0 || parser.state == State::InQuotedField) {
        parser.save_field();
        out.push(std::mem::take(&mut parser.fields));
    }
    Ok(out)
}

/// `next(csv.reader([line]))`: the first record of one line.
pub fn split_line(line: &str) -> Result<Vec<String>, CsvError> {
    Ok(read_lines([line])?.into_iter().next().unwrap_or_default())
}

/// `csv.DictReader(io.StringIO(text))`: the header (first record, `None` when there is none) and
/// the data rows as (column, value) pairs. Blank rows are skipped; columns missing from a short
/// row are `None` (`restval=None`, which also replaces an earlier column of the same name);
/// values beyond the header (`restkey`) are dropped.
pub type DictRows = (Option<Vec<String>>, Vec<Vec<(String, Option<String>)>>);

pub fn dict_read(text: &str) -> Result<DictRows, CsvError> {
    let mut records = read_all(text)?.into_iter();
    let Some(header) = records.next() else {
        return Ok((None, Vec::new()));
    };
    let rows = records
        .filter(|r| !r.is_empty())
        .map(|r| {
            let n = r.len();
            let mut row: Vec<(String, Option<String>)> = header
                .iter()
                .cloned()
                .zip(r.into_iter().map(Some))
                .collect();
            row.extend(header.iter().skip(n).map(|h| (h.clone(), None)));
            row
        })
        .collect();
    Ok((Some(header), rows))
}

/// One field as `csv.writer` (`QUOTE_MINIMAL`) writes it.
fn write_field(out: &mut String, field: &str, only_field: bool) {
    let quote = field.contains([',', '"', '\n', '\r']) || (only_field && field.is_empty());
    if quote {
        out.push('"');
        out.push_str(&field.replace('"', "\"\""));
        out.push('"');
    } else {
        out.push_str(field);
    }
}

/// `writer.writerow(fields)` with `lineterminator="\n"`.
pub fn write_row(out: &mut String, fields: &[String]) {
    let only = fields.len() == 1;
    for (i, field) in fields.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        write_field(out, field, only);
    }
    out.push('\n');
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(text: &str) -> Vec<Vec<String>> {
        read_all(text).unwrap()
    }

    fn v(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn reader_matches_python() {
        // Expected values printed by Python 3.13's csv module.
        assert_eq!(rows("\"ab\"c,d\n"), vec![v(&["abc", "d"])]);
        assert_eq!(
            rows("a,\"b\nc\"\n\nd\n"),
            vec![v(&["a", "b\nc"]), v(&[]), v(&["d"])]
        );
        assert_eq!(rows("\"unterminated"), vec![v(&["unterminated"])]);
        assert_eq!(rows("a,\"x\"\""), vec![v(&["a", "x\""])]);
        assert_eq!(rows(" a , \"b\" \n"), vec![v(&[" a ", " \"b\" "])]);
        assert_eq!(rows("a,b\r\nc,d\r\n"), vec![v(&["a", "b"]), v(&["c", "d"])]);
        assert_eq!(rows("a\u{2028}b,c\n"), vec![v(&["a\u{2028}b", "c"])]);
        assert_eq!(rows("a\r\n"), vec![v(&["a"])]);
        assert_eq!(rows("a\r"), vec![v(&["a"])]);
        assert_eq!(rows("a,\"b\r\nc\"\r\n"), vec![v(&["a", "b\r\nc"])]);
        assert_eq!(rows("a,"), vec![v(&["a", ""])]);
        assert_eq!(rows("a,\""), vec![v(&["a", ""])]);
        assert!(read_all("a\rb\n").is_err());
        assert!(read_all("\"a\"\rb\n").is_err());
        assert_eq!(rows(""), Vec::<Vec<String>>::new());
        let big = "x".repeat(FIELD_LIMIT + 1);
        assert_eq!(
            read_all(&big).unwrap_err().0,
            "field larger than field limit (131072)"
        );
        assert_eq!(
            split_line("\"GROUP\",\"PROJ\"").unwrap(),
            v(&["GROUP", "PROJ"])
        );
    }

    #[test]
    fn dict_reader() {
        let (header, rows) = dict_read("A,B,C\n1,2\n\n3,4,5,6\n").unwrap();
        assert_eq!(header.unwrap(), v(&["A", "B", "C"]));
        assert_eq!(rows.len(), 2);
        assert_eq!(
            rows[0],
            vec![
                ("A".into(), Some("1".into())),
                ("B".into(), Some("2".into())),
                ("C".into(), None)
            ]
        );
        assert_eq!(rows[1].len(), 3);
        assert_eq!(dict_read("").unwrap().0, None);
    }

    #[test]
    fn writer_matches_python() {
        let mut out = String::new();
        write_row(
            &mut out,
            &v(&[
                "a,b", "q\"x", "l\nn", "c\rr", " s ", "", "t\tt", "#", "é", "\u{2028}",
            ]),
        );
        write_row(&mut out, &v(&[""]));
        assert_eq!(
            out,
            "\"a,b\",\"q\"\"x\",\"l\nn\",\"c\rr\", s ,,t\tt,#,é,\u{2028}\n\"\"\n"
        );
    }
}
