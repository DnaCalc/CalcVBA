//! Initialization files for the GetPrivateProfileString and WritePrivateProfileString shims:
//! `[section]` lines, each followed by `key=string` lines (Win32 reference), read and edited as
//! Excel 16.0.20625 answered ini1v.bas and Decl5Safe (vbe2) where the reference stops.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Kind<'a> {
    Blank,
    /// A comment (`;`) or text without an equals sign: no entry.
    Other,
    /// A section header, its name without the blanks inside the brackets.
    Section(&'a str),
    /// A key and its string, each without the blanks around it.
    Entry(&'a str, &'a str),
}

#[derive(Clone, Copy, Debug)]
struct Line<'a> {
    raw: &'a str,
    /// The line break that ends it: CR LF, LF, or nothing at the end of the file.
    end: &'a str,
    kind: Kind<'a>,
}

/// A file's lines.
#[derive(Debug)]
pub(super) struct Profile<'a> {
    lines: Vec<Line<'a>>,
}

/// What a lookup copies to the caller's buffer.
#[derive(Debug, Eq, PartialEq)]
pub(super) enum Answer {
    /// One string (the value or the default), copied with a NUL.
    Text(String),
    /// Section or key names, each followed by a NUL and the last by a second.
    Names(Vec<String>),
}

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// A section or key name as a caller may give it: no blanks around it, and not the character
/// that would end it in the file.
fn asked(name: &str, closing: char) -> bool {
    !name.contains(['\0', '\r', '\n', closing]) && name.trim_matches([' ', '\t']) == name
}

fn asked_key(key: Option<&str>) -> bool {
    key.is_none_or(|key| !key.is_empty() && asked(key, '='))
}

fn kind(raw: &str) -> Option<Kind<'_>> {
    let line = raw.trim_matches([' ', '\t']);
    if raw.contains(['\0', '\r']) {
        return None;
    }
    if line.is_empty() {
        return Some(Kind::Blank);
    }
    if line.starts_with(';') {
        return Some(Kind::Other);
    }
    if let Some(inner) = line.strip_prefix('[') {
        let name = inner.split_once(']').map_or(inner, |(name, _)| name);
        return Some(Kind::Section(name.trim_matches([' ', '\t'])));
    }
    let Some((key, value)) = line.split_once('=') else {
        return Some(Kind::Other);
    };
    let key = key.trim_matches([' ', '\t']);
    let value = value.trim_matches([' ', '\t']);
    Some(if key.is_empty() {
        Kind::Other
    } else {
        Kind::Entry(key, value)
    })
}

impl<'a> Profile<'a> {
    /// The file's lines, retaining their original text and line endings for writes.
    pub(super) fn parse(text: &'a str) -> Option<Self> {
        let mut lines = Vec::new();
        let mut rest = text;
        while !rest.is_empty() {
            let (line, next) = match rest.find('\n') {
                Some(at) => rest.split_at(at + 1),
                None => (rest, ""),
            };
            rest = next;
            let raw = match line.strip_suffix('\n') {
                Some(line) => line.strip_suffix('\r').unwrap_or(line),
                None => line,
            };
            lines.push(Line {
                raw,
                end: &line[raw.len()..],
                kind: kind(raw)?,
            });
        }
        Some(Self { lines })
    }

    /// The first section of that name: its header's index and the index after its last line. A
    /// later section of the same name is never read.
    fn section(&self, name: &str) -> Option<(usize, usize)> {
        let header = self
            .lines
            .iter()
            .position(|line| matches!(line.kind, Kind::Section(s) if same(s, name)))?;
        let end = self.lines[header + 1..]
            .iter()
            .position(|line| matches!(line.kind, Kind::Section(_)))
            .map_or(self.lines.len(), |offset| header + 1 + offset);
        Some((header, end))
    }

    /// The first entry of that key in a section.
    fn entry(&self, (header, end): (usize, usize), key: &str) -> Option<usize> {
        (header + 1..end)
            .find(|&index| matches!(self.lines[index].kind, Kind::Entry(k, _) if same(k, key)))
    }

    /// The section's last line that is not blank (its header when it has no other).
    fn last_line(&self, (header, end): (usize, usize)) -> usize {
        (header..end)
            .rev()
            .find(|&index| self.lines[index].kind != Kind::Blank)
            .unwrap_or(header)
    }

    /// GetPrivateProfileString's answer for a section and key (`None` meaning NULL), and whether
    /// the file had it: a missing section or key answers the default (NULL is the empty string;
    /// trailing blanks stripped), also when the keys of a missing section are asked for. A
    /// section's keys may be none. Every header is in the section names, a repeated one too.
    pub(super) fn lookup(
        &self,
        section: Option<&str>,
        key: Option<&str>,
        default: Option<&str>,
    ) -> Option<(Answer, bool)> {
        let Some(section) = section else {
            if key.is_some() {
                return None;
            }
            let names: Vec<String> = self
                .lines
                .iter()
                .filter_map(|line| match line.kind {
                    Kind::Section(name) => Some(name.to_owned()),
                    _ => None,
                })
                .collect();
            return Some((Answer::Names(names), true));
        };
        let section = section.trim_matches([' ', '\t']);
        let key = key.map(|key| key.trim_matches([' ', '\t']));
        if !asked(section, ']') || key.is_some_and(|key| !asked(key, '=')) {
            return None;
        }
        let Some(range) = self.section(section) else {
            return Some((Answer::Text(default_text(default)), false));
        };
        let Some(key) = key else {
            let names = (range.0 + 1..range.1)
                .filter_map(|index| match self.lines[index].kind {
                    Kind::Entry(key, _) => Some(key.to_owned()),
                    _ => None,
                })
                .collect();
            return Some((Answer::Names(names), true));
        };
        Some(
            match self.entry(range, key).map(|index| self.lines[index].kind) {
                Some(Kind::Entry(_, value)) => (Answer::Text(unquoted(value).to_owned()), true),
                _ => (Answer::Text(default_text(default)), false),
            },
        )
    }

    /// The file after WritePrivateProfileString(section, key, value): `None` for a NULL key or
    /// value meaning a deletion. A new key follows the section's last line that is not blank; a
    /// new section goes to the end of the file; a key that is there keeps its spelling; deleting
    /// a section takes its header through its last line that is not blank; deleting what is not
    /// there changes nothing. New lines end in CR LF.
    pub(super) fn write(
        &self,
        section: &str,
        key: Option<&str>,
        value: Option<&str>,
    ) -> Option<String> {
        if !asked(section, ']')
            || !asked_key(key)
            || value.is_some_and(|value| value.contains(['\r', '\n', '\0']))
        {
            return None;
        }
        let unchanged = (0..0, String::new());
        // The lines that go, and the text that takes their place.
        let (range, new) = match (self.section(section), key, value) {
            (None, Some(key), Some(value)) => {
                let end = self.lines.len();
                let separator = self.insertion_separator(end);
                (
                    end..end,
                    format!("{separator}[{section}]\r\n{key}={value}\r\n"),
                )
            }
            (None, ..) => unchanged,
            (Some(found), None, _) => (found.0..self.last_line(found) + 1, String::new()),
            (Some(found), Some(key), None) => match self.entry(found, key) {
                Some(index) => (index..index + 1, String::new()),
                None => unchanged,
            },
            (Some(found), Some(key), Some(value)) => match self.entry(found, key) {
                Some(index) => {
                    let line = self.lines[index];
                    let (key_text, old_value) = line.raw.split_once('=')?;
                    let trailing = &old_value[old_value.trim_end_matches([' ', '\t']).len()..];
                    (
                        index..index + 1,
                        format!("{key_text}={value}{trailing}{}", line.end),
                    )
                }
                None => {
                    let at = (found.0 + 1..found.1)
                        .rev()
                        .find(|&index| matches!(self.lines[index].kind, Kind::Entry(..)))
                        .unwrap_or(found.0)
                        + 1;
                    let separator = self.insertion_separator(at);
                    (at..at, format!("{separator}{key}={value}\r\n"))
                }
            },
        };
        let mut text = String::new();
        for (index, line) in self.lines.iter().enumerate() {
            if index == range.start {
                text.push_str(&new);
            }
            if !range.contains(&index) {
                text.push_str(line.raw);
                text.push_str(line.end);
            }
        }
        if range.start == self.lines.len() {
            text.push_str(&new);
        }
        if (!new.is_empty() || !range.is_empty()) && !text.is_empty() && !text.ends_with('\n') {
            text.push_str("\r\n");
        }
        Some(text)
    }

    fn insertion_separator(&self, index: usize) -> &str {
        match index
            .checked_sub(1)
            .and_then(|previous| self.lines.get(previous))
        {
            Some(line) if line.end.is_empty() => "\r\n",
            _ => "",
        }
    }
}

/// The new file WritePrivateProfileString makes when there is none: the one key, or nothing at
/// all for a deletion (an empty file).
pub(super) fn create(section: &str, key: Option<&str>, value: Option<&str>) -> Option<String> {
    Profile { lines: Vec::new() }.write(section, key, value)
}

/// The answer when the file does not exist: the default, for a key and for the lists alike.
pub(super) fn missing_file_lookup(
    section: Option<&str>,
    key: Option<&str>,
    default: Option<&str>,
) -> Option<Answer> {
    let known = match (section, key) {
        (None, key) => key.is_none(),
        (Some(section), key) => {
            asked(section.trim_matches([' ', '\t']), ']')
                && key.is_none_or(|key| asked(key.trim_matches([' ', '\t']), '='))
        }
    };
    known.then(|| Answer::Text(default_text(default)))
}

/// The default without its trailing blanks; a trailing tab stays.
fn default_text(default: Option<&str>) -> String {
    default.unwrap_or("").trim_end_matches(' ').to_owned()
}

/// A value enclosed in matching single or double quotation marks loses them.
fn unquoted(value: &str) -> &str {
    for quote in ['"', '\''] {
        if value.len() >= 2
            && let Some(inner) = value
                .strip_prefix(quote)
                .and_then(|v| v.strip_suffix(quote))
        {
            return inner;
        }
    }
    value
}

/// The characters GetPrivateProfileString copies into a buffer of `size` characters, its return
/// value, and whether the answer was cut short (ERROR_MORE_DATA): a string that does not fit
/// keeps `size - 1` characters and a NUL, a list `size - 2` and two; a size of zero writes
/// nothing, a list in a size of one a NUL; a list of no names is one NUL.
pub(super) fn fill<T: Copy>(
    answer: &Answer,
    size: usize,
    units: impl Fn(&str) -> Vec<T>,
    nul: T,
) -> (Vec<T>, usize, bool) {
    if size == 0 {
        return (Vec::new(), 0, true);
    }
    match answer {
        Answer::Text(text) => {
            let mut text = units(text);
            let cut = text.len() >= size;
            text.truncate(size - 1);
            let count = text.len();
            text.push(nul);
            (text, count, cut)
        }
        Answer::Names(names) => {
            let mut all = Vec::new();
            for name in names {
                all.extend(units(name));
                all.push(nul);
            }
            if all.is_empty() {
                (vec![nul], 0, false)
            } else if all.len() < size {
                let count = all.len();
                all.push(nul);
                (all, count, false)
            } else if size == 1 {
                (vec![nul], 0, true)
            } else {
                all.truncate(size - 2);
                all.extend([nul, nul]);
                (all, size - 2, true)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Answer, Profile, create, fill, missing_file_lookup};

    /// ini1v.bas's loose.ini.
    const LOOSE: &str = "top=1\r\n; note\r\n[S]\r\n k = v \r\n;c=2\r\nbare\r\nq=\"a'\r\nt=v  \r\n\
                         dup=1\r\nDUP=2\r\n[ T ]\r\nx=1\r\n[s]\r\nk=second\r\nz=3\r\n";

    fn text(answer: Option<(Answer, bool)>) -> (String, bool) {
        match answer {
            Some((Answer::Text(text), found)) => (text, found),
            other => panic!("{other:?}"),
        }
    }

    fn names(list: &[&str]) -> Answer {
        Answer::Names(list.iter().map(|name| (*name).to_owned()).collect())
    }

    /// Excel 16.0.20625 (vbe2, ini1v.bas), the rows read from loose.ini.
    #[test]
    fn looks_up_as_excel_read_loose_lines() {
        let profile = Profile::parse(LOOSE).unwrap();
        let look = |section, key| text(profile.lookup(Some(section), Some(key), Some("dflt")));
        assert_eq!(look("S", "k"), ("v".into(), true));
        assert_eq!(look("S", ";c"), ("dflt".into(), false));
        assert_eq!(look("S", "bare"), ("dflt".into(), false));
        assert_eq!(look("S", "q"), ("\"a'".into(), true));
        assert_eq!(look("S", "t"), ("v".into(), true));
        assert_eq!(look("S", "dup"), ("1".into(), true));
        assert_eq!(look("T", "x"), ("1".into(), true));
        assert_eq!(look("S", "z"), ("dflt".into(), false));
        assert_eq!(look("", "top"), ("dflt".into(), false));
        assert_eq!(
            profile.lookup(None, None, None),
            Some((names(&["S", "T", "s"]), true))
        );
        assert_eq!(
            profile.lookup(Some("S"), None, None),
            Some((names(&["k", "q", "t", "dup", "DUP"]), true))
        );
        assert_eq!(
            text(profile.lookup(Some("Z"), None, Some(" d "))),
            (" d".into(), false)
        );
        assert_eq!(
            text(profile.lookup(Some("S"), Some("x"), Some("d\t"))),
            ("d\t".into(), false)
        );
        let quoted = Profile::parse("[One]\r\na=\"quoted\"\r\nb='x'\r\n[Empty]\r\n").unwrap();
        assert_eq!(
            text(quoted.lookup(Some("one"), Some("A"), None)),
            ("quoted".into(), true)
        );
        assert_eq!(
            quoted.lookup(Some("Empty"), None, None),
            Some((names(&[]), true))
        );
        assert_eq!(
            missing_file_lookup(None, None, Some("dflt")),
            Some(Answer::Text("dflt".into()))
        );
    }

    #[test]
    fn loose_profile_syntax_and_edits_match_decl5() {
        let loose = "[S] ; note\r\n\tk\t=\tv\t\r\n[T\r\na=1\r\n=2\r\n[U]x\r\nb=3\r\n";
        let profile = Profile::parse(loose).unwrap();
        let look = |section, key| text(profile.lookup(Some(section), Some(key), Some("dflt")));
        assert_eq!(look("S", " k"), ("v".into(), true));
        assert_eq!(look("S", "a"), ("dflt".into(), false));
        assert_eq!(look("S", ""), ("dflt".into(), false));
        assert_eq!(look("T", "a"), ("1".into(), true));
        assert_eq!(look("U", "b"), ("3".into(), true));
        assert_eq!(
            profile.lookup(None, None, None),
            Some((names(&["S", "T", "U"]), true))
        );
        assert_eq!(
            Profile::parse("k=v\r\n").unwrap().lookup(None, None, None),
            Some((names(&[]), true))
        );

        let write = |file: &str, section, key, value| {
            Profile::parse(file)
                .unwrap()
                .write(section, Some(key), Some(value))
                .unwrap()
        };
        let file = write("[A]\r\n k = 1 \r\n; c\r\n\r\n[B]\r\nz=1", "A", "k", "2");
        assert_eq!(file, "[A]\r\n k =2 \r\n; c\r\n\r\n[B]\r\nz=1\r\n");
        assert_eq!(
            write(&file, "A", "n", "3"),
            "[A]\r\n k =2 \r\nn=3\r\n; c\r\n\r\n[B]\r\nz=1\r\n"
        );
        assert_eq!(write("[B]\r\nz=1", "B", "y", "4"), "[B]\r\nz=1\r\ny=4\r\n");
        assert_eq!(write("[B]\r\ny=4", "B", "y", "5"), "[B]\r\ny=5\r\n");
        assert_eq!(
            write("[B]\r\nz=1", "", "y", "6"),
            "[B]\r\nz=1\r\n[]\r\ny=6\r\n"
        );
        assert!(profile.lookup(None, Some("k"), None).is_none());
        assert!(Profile::parse("[S]\r\nk=a\0b").is_none());
    }

    /// Excel 16.0.20625 (vbe2, ini1v.bas), the writes to w.ini in the probe's order.
    #[test]
    fn writes_as_excel_wrote() {
        let write = |file: &str, section, key, value| {
            Profile::parse(file)
                .unwrap()
                .write(section, key, value)
                .unwrap()
        };
        let file = "[A]\r\nk=1\r\n\r\n[B]\r\nk=2\r\n".to_owned();
        let file = write(&file, "A", Some("n"), Some("x"));
        assert_eq!(file, "[A]\r\nk=1\r\nn=x\r\n\r\n[B]\r\nk=2\r\n");
        let file = write(&file, "C", Some("k"), Some("3"));
        assert_eq!(
            file,
            "[A]\r\nk=1\r\nn=x\r\n\r\n[B]\r\nk=2\r\n[C]\r\nk=3\r\n"
        );
        let file = write(&file, "a", Some("K"), Some("9"));
        assert_eq!(
            file,
            "[A]\r\nk=9\r\nn=x\r\n\r\n[B]\r\nk=2\r\n[C]\r\nk=3\r\n"
        );
        let file = write(&file, "B", Some("s"), Some(" v "));
        let after = "[A]\r\nk=9\r\nn=x\r\n\r\n[B]\r\nk=2\r\ns= v \r\n[C]\r\nk=3\r\n";
        assert_eq!(file, after);
        assert_eq!(write(&file, "B", Some("zz"), None), after);
        assert_eq!(write(&file, "Z", None, None), after);
        assert_eq!(
            write(&file, "A", None, None),
            "\r\n[B]\r\nk=2\r\ns= v \r\n[C]\r\nk=3\r\n"
        );
        assert_eq!(write(&file, "b", Some("K"), None), {
            "[A]\r\nk=9\r\nn=x\r\n\r\n[B]\r\ns= v \r\n[C]\r\nk=3\r\n"
        });
        assert_eq!(
            write("[S]\nk=v\n", "S", Some("n"), Some("x")),
            "[S]\nk=v\nn=x\r\n"
        );
        assert_eq!(create("S", Some("k"), Some("v")).unwrap(), "[S]\r\nk=v\r\n");
        assert_eq!(create("S", Some("k"), None).unwrap(), "");
        assert_eq!(create("S", None, None).unwrap(), "");
    }

    #[test]
    fn fills_buffers_as_the_reference_counts() {
        let units = |text: &str| text.chars().collect::<Vec<_>>();
        let value = Answer::Text("Bob".into());
        assert_eq!(
            fill(&value, 8, units, '\0'),
            (vec!['B', 'o', 'b', '\0'], 3, false)
        );
        assert_eq!(
            fill(&value, 3, units, '\0'),
            (vec!['B', 'o', '\0'], 2, true)
        );
        assert_eq!(fill(&value, 1, units, '\0'), (vec!['\0'], 0, true));
        assert_eq!(fill(&value, 0, units, '\0'), (vec![], 0, true));
        let names = Answer::Names(vec!["One".into(), "Two".into()]);
        assert_eq!(fill(&names, 9, units, '\0').1, 8);
        assert_eq!(
            fill(&names, 5, units, '\0'),
            (vec!['O', 'n', 'e', '\0', '\0'], 3, true)
        );
        assert_eq!(fill(&names, 1, units, '\0'), (vec!['\0'], 0, true));
        assert_eq!(
            fill(&Answer::Names(Vec::new()), 9, units, '\0'),
            (vec!['\0'], 0, false)
        );
    }
}
