//! Initialization files for the GetPrivateProfileString and WritePrivateProfileString shims, in
//! the form the Win32 reference gives them: `[section]` lines, each followed by `key=string`
//! lines. Only what the reference settles is answered; a file or an edit it leaves open
//! (comments, blanks around names or values, repeated names, where a new section goes) gives
//! `None`, which the shim refuses.

/// One line of a file in the reference's form.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Line<'a> {
    Blank,
    Section(&'a str),
    Entry(&'a str, &'a str),
}

/// A file read in the reference's form: its lines and whether each ends in CR LF.
#[derive(Debug)]
pub(super) struct Profile<'a> {
    lines: Vec<Line<'a>>,
    /// Every line ends in CR LF (an empty file counts), which is what a rewrite keeps.
    crlf: bool,
}

/// What a lookup copies to the caller's buffer.
#[derive(Debug, Eq, PartialEq)]
pub(super) enum Answer {
    /// One string (the value or the default), copied with a NUL.
    Text(String),
    /// Section or key names, each followed by a NUL and the last by a second.
    Names(Vec<String>),
}

fn plain(text: &str) -> bool {
    !text.is_empty()
        && text.is_ascii()
        && text.trim() == text
        && !text.contains(['\r', '\n', '\0', '[', ']', '=', ';'])
}

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

impl<'a> Profile<'a> {
    /// The file's lines, or `None` when one is outside the reference's form.
    pub(super) fn parse(text: &'a str) -> Option<Self> {
        let mut lines = Vec::new();
        let mut crlf = true;
        let mut rest = text;
        while !rest.is_empty() {
            let (line, next) = match rest.find('\n') {
                Some(end) => {
                    let line = &rest[..end];
                    match line.strip_suffix('\r') {
                        Some(line) => (line, &rest[end + 1..]),
                        None => {
                            crlf = false;
                            (line, &rest[end + 1..])
                        }
                    }
                }
                None => {
                    crlf = false;
                    (rest, "")
                }
            };
            rest = next;
            let parsed = if line.is_empty() {
                Line::Blank
            } else if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                if !plain(name) {
                    return None;
                }
                Line::Section(name)
            } else {
                let (key, value) = line.split_once('=')?;
                if !plain(key) || value.trim() != value || value.contains(['\r', '\0']) {
                    return None;
                }
                Line::Entry(key, value)
            };
            lines.push(parsed);
        }
        let profile = Self { lines, crlf };
        profile.well_formed().then_some(profile)
    }

    /// Entries only inside sections, and no section or key named twice.
    fn well_formed(&self) -> bool {
        let mut sections: Vec<&str> = Vec::new();
        let mut keys: Vec<&str> = Vec::new();
        for line in &self.lines {
            match *line {
                Line::Blank => {}
                Line::Section(name) => {
                    if sections.iter().any(|seen| same(seen, name)) {
                        return false;
                    }
                    sections.push(name);
                    keys.clear();
                }
                Line::Entry(key, _) => {
                    if sections.is_empty() || keys.iter().any(|seen| same(seen, key)) {
                        return false;
                    }
                    keys.push(key);
                }
            }
        }
        true
    }

    /// The line range of a section's entries and blanks (after its header), with the header's
    /// index.
    fn section(&self, name: &str) -> Option<(usize, std::ops::Range<usize>)> {
        let header = self
            .lines
            .iter()
            .position(|line| matches!(line, Line::Section(s) if same(s, name)))?;
        let end = self.lines[header + 1..]
            .iter()
            .position(|line| matches!(line, Line::Section(_)))
            .map_or(self.lines.len(), |offset| header + 1 + offset);
        Some((header, header + 1..end))
    }

    fn entry(&self, range: std::ops::Range<usize>, key: &str) -> Option<usize> {
        range
            .clone()
            .find(|&index| matches!(self.lines[index], Line::Entry(k, _) if same(k, key)))
    }

    /// GetPrivateProfileString's answer for a section and key (`None` meaning NULL), with the
    /// default (NULL is the empty string; trailing blanks stripped).
    pub(super) fn lookup(
        &self,
        section: Option<&str>,
        key: Option<&str>,
        default: Option<&str>,
    ) -> Option<Answer> {
        let Some(section) = section else {
            if key.is_some() {
                return None;
            }
            let names: Vec<String> = self
                .lines
                .iter()
                .filter_map(|line| match line {
                    Line::Section(name) => Some((*name).to_owned()),
                    _ => None,
                })
                .collect();
            return (!names.is_empty()).then_some(Answer::Names(names));
        };
        if !plain(section) {
            return None;
        }
        let Some(key) = key else {
            let (_, range) = self.section(section)?;
            let names: Vec<String> = self.lines[range]
                .iter()
                .filter_map(|line| match line {
                    Line::Entry(key, _) => Some((*key).to_owned()),
                    _ => None,
                })
                .collect();
            return (!names.is_empty()).then_some(Answer::Names(names));
        };
        if !plain(key) {
            return None;
        }
        let value = self
            .section(section)
            .and_then(|(_, range)| self.entry(range, key))
            .map(|index| match self.lines[index] {
                Line::Entry(_, value) => value,
                _ => unreachable!("entry() finds entries"),
            });
        Some(Answer::Text(match value {
            Some(value) => unquoted(value).to_owned(),
            None => default_text(default)?,
        }))
    }

    /// The file after WritePrivateProfileString(section, key, value): `None` for a NULL key or
    /// value meaning a deletion. `None` when the reference leaves the result open.
    pub(super) fn write(
        &self,
        section: &str,
        key: Option<&str>,
        value: Option<&str>,
    ) -> Option<String> {
        if !self.crlf || !plain(section) || key.is_some_and(|key| !plain(key)) {
            return None;
        }
        if value.is_some_and(|value| value.trim() != value || value.contains(['\r', '\n', '\0'])) {
            return None;
        }
        let (header, range) = self.section(section)?;
        if self.lines[header] != Line::Section(section) {
            return None;
        }
        let mut lines = self.lines.clone();
        match (key, value) {
            (None, _) => {
                // Delete the section: only when it holds entries alone.
                if self.lines[range.clone()].contains(&Line::Blank) {
                    return None;
                }
                lines.drain(header..range.end);
            }
            (Some(key), None) => {
                let index = self.entry(range, key)?;
                lines.remove(index);
            }
            (Some(key), Some(value)) => match self.entry(range.clone(), key) {
                Some(index) => {
                    if !matches!(self.lines[index], Line::Entry(k, _) if k == key) {
                        return None;
                    }
                    lines[index] = Line::Entry(key, value);
                }
                None => {
                    // A new key follows the section's last entry, when nothing but the next
                    // section or the end of the file comes after it.
                    if self.lines[range.clone()].contains(&Line::Blank) {
                        return None;
                    }
                    lines.insert(range.end, Line::Entry(key, value));
                }
            },
        }
        Some(render(&lines))
    }
}

/// A new file holding one key (WritePrivateProfileString on a file that does not exist).
pub(super) fn create(section: &str, key: &str, value: &str) -> Option<String> {
    (plain(section) && plain(key) && value.trim() == value && !value.contains(['\r', '\n', '\0']))
        .then(|| render(&[Line::Section(section), Line::Entry(key, value)]))
}

/// The answer when the file does not exist: the default for a key, nothing for the lists.
pub(super) fn missing_file_lookup(
    section: Option<&str>,
    key: Option<&str>,
    default: Option<&str>,
) -> Option<Answer> {
    (section.is_some_and(plain) && key.is_some_and(plain))
        .then(|| default_text(default).map(Answer::Text))
        .flatten()
}

fn default_text(default: Option<&str>) -> Option<String> {
    let default = default.unwrap_or("");
    // Trailing blanks are stripped; other trailing white space is not settled.
    let stripped = default.trim_end_matches(' ');
    (stripped.trim_end() == stripped && !default.contains('\0')).then(|| stripped.to_owned())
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

fn render(lines: &[Line<'_>]) -> String {
    let mut text = String::new();
    for line in lines {
        match line {
            Line::Blank => {}
            Line::Section(name) => {
                text.push('[');
                text.push_str(name);
                text.push(']');
            }
            Line::Entry(key, value) => {
                text.push_str(key);
                text.push('=');
                text.push_str(value);
            }
        }
        text.push_str("\r\n");
    }
    text
}

/// The characters GetPrivateProfileString copies into a buffer of `size` characters, and its
/// return value; `None` for a size the reference does not cover.
pub(super) fn fill<T: Copy>(
    answer: &Answer,
    size: usize,
    units: impl Fn(&str) -> Vec<T>,
    nul: T,
) -> Option<(Vec<T>, usize)> {
    match answer {
        Answer::Text(text) => {
            let text = units(text);
            if size == 0 {
                return None;
            }
            if text.len() < size {
                let count = text.len();
                Some((text.into_iter().chain([nul]).collect(), count))
            } else {
                let mut copied: Vec<T> = text[..size - 1].to_vec();
                copied.push(nul);
                Some((copied, size - 1))
            }
        }
        Answer::Names(names) => {
            if size < 2 {
                return None;
            }
            let mut all = Vec::new();
            for name in names {
                all.extend(units(name));
                all.push(nul);
            }
            if all.len() < size {
                let count = all.len();
                all.push(nul);
                Some((all, count))
            } else {
                let mut copied: Vec<T> = all[..size - 2].to_vec();
                copied.extend([nul, nul]);
                Some((copied, size - 2))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Answer, Profile, create, fill, missing_file_lookup};

    const FILE: &str = "[One]\r\na=\"quoted\"\r\nb='x'\r\n[Two]\r\nc=1\r\n";

    fn text(answer: Option<Answer>) -> String {
        match answer {
            Some(Answer::Text(text)) => text,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn looks_up_values_names_and_defaults() {
        let profile = Profile::parse(FILE).unwrap();
        assert_eq!(text(profile.lookup(Some("one"), Some("A"), None)), "quoted");
        assert_eq!(text(profile.lookup(Some("One"), Some("b"), None)), "x");
        assert_eq!(
            text(profile.lookup(Some("Two"), Some("z"), Some("d  "))),
            "d"
        );
        assert_eq!(
            profile.lookup(None, None, None),
            Some(Answer::Names(vec!["One".into(), "Two".into()]))
        );
        assert_eq!(
            profile.lookup(Some("One"), None, None),
            Some(Answer::Names(vec!["a".into(), "b".into()]))
        );
        assert_eq!(text(missing_file_lookup(Some("s"), Some("k"), None)), "");
    }

    #[test]
    fn refuses_files_outside_the_reference_form() {
        for file in [
            "; comment\r\n[s]\r\n",
            "[s]\r\n k=v\r\n",
            "[s]\r\nk = v\r\n",
            "[s]\r\nk=v \r\n",
            "k=v\r\n[s]\r\n",
            "[s]\r\n[S]\r\n",
            "[s]\r\nk=1\r\nK=2\r\n",
            "[s]\r\nnot an entry\r\n",
            "[ s]\r\n",
        ] {
            assert!(Profile::parse(file).is_none(), "{file:?}");
        }
    }

    #[test]
    fn writes_keep_the_reference_form() {
        let profile = Profile::parse(FILE).unwrap();
        assert_eq!(
            profile.write("Two", Some("d"), Some("2")).unwrap(),
            "[One]\r\na=\"quoted\"\r\nb='x'\r\n[Two]\r\nc=1\r\nd=2\r\n"
        );
        assert_eq!(
            profile.write("One", Some("c"), Some("3")).unwrap(),
            "[One]\r\na=\"quoted\"\r\nb='x'\r\nc=3\r\n[Two]\r\nc=1\r\n"
        );
        assert_eq!(
            profile.write("One", Some("b"), None).unwrap(),
            "[One]\r\na=\"quoted\"\r\n[Two]\r\nc=1\r\n"
        );
        assert_eq!(
            profile.write("One", None, None).unwrap(),
            "[Two]\r\nc=1\r\n"
        );
        assert!(profile.write("Three", Some("k"), Some("v")).is_none());
        assert!(profile.write("one", Some("k"), Some("v")).is_none());
        assert!(profile.write("One", Some("A"), Some("v")).is_none());
        assert!(profile.write("One", Some("zz"), None).is_none());
        assert!(
            Profile::parse("[s]\nk=v\n")
                .unwrap()
                .write("s", Some("k"), Some("w"))
                .is_none()
        );
        assert_eq!(create("s", "k", "v").unwrap(), "[s]\r\nk=v\r\n");
    }

    #[test]
    fn fills_buffers_as_the_reference_counts() {
        let units = |text: &str| text.chars().collect::<Vec<_>>();
        let value = Answer::Text("Bob".into());
        assert_eq!(
            fill(&value, 8, units, '\0'),
            Some((vec!['B', 'o', 'b', '\0'], 3))
        );
        assert_eq!(
            fill(&value, 3, units, '\0'),
            Some((vec!['B', 'o', '\0'], 2))
        );
        let names = Answer::Names(vec!["One".into(), "Two".into()]);
        assert_eq!(fill(&names, 9, units, '\0').unwrap().1, 8);
        assert_eq!(
            fill(&names, 5, units, '\0'),
            Some((vec!['O', 'n', 'e', '\0', '\0'], 3))
        );
    }
}
