//! Reads the files of Steam, which exist as text and in a binary form.

/// Files are not nested deeper. Broken ones must not use up the stack.
const MAX_DEPTH: usize = 32;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Value {
    Text(String),
    Number(u64),
    Map(Vec<(String, Value)>),
}

impl Value {
    /// Follows the names, whose case Steam does not always keep.
    pub(crate) fn at(&self, names: &[&str]) -> Option<&Self> {
        names.iter().try_fold(self, |value, name| {
            let mut entries = value.entries().iter();
            let (_, found) = entries.find(|(key, _)| key.eq_ignore_ascii_case(name))?;
            Some(found)
        })
    }

    /// Empty for everything but maps.
    pub(crate) fn entries(&self) -> &[(String, Self)] {
        match self {
            Self::Map(entries) => entries,
            Self::Text(_) | Self::Number(_) => &[],
        }
    }

    pub(crate) fn text(&self, name: &str) -> Option<&str> {
        match self.at(&[name])? {
            Self::Text(text) => Some(text),
            Self::Number(_) | Self::Map(_) => None,
        }
    }

    pub(crate) fn number(&self, name: &str) -> Option<u64> {
        match self.at(&[name])? {
            Self::Text(text) => text.parse().ok(),
            Self::Number(number) => Some(*number),
            Self::Map(_) => None,
        }
    }
}

/// Returns `None` if the file is incomplete.
pub(crate) fn parse(text: &str) -> Option<Value> {
    let mut characters = text.chars().peekable();
    parse_map(&mut characters, 0)
}

enum Token {
    Text(String),
    Open,
    Close,
}

type Characters<'a> = std::iter::Peekable<std::str::Chars<'a>>;

fn parse_map(characters: &mut Characters, depth: usize) -> Option<Value> {
    if depth > MAX_DEPTH {
        return None;
    }
    let mut entries = Vec::new();
    loop {
        let name = match next_token(characters)? {
            Some(Token::Text(name)) => name,
            Some(Token::Close) if depth > 0 => return Some(Value::Map(entries)),
            None if depth == 0 => return Some(Value::Map(entries)),
            _ => return None,
        };
        let value = match next_token(characters)?? {
            Token::Text(text) => Value::Text(text),
            Token::Open => parse_map(characters, depth + 1)?,
            Token::Close => return None,
        };
        entries.push((name, value));
    }
}

/// The inner value is `None` at the end. The outer one is `None` if a quote is not closed.
fn next_token(characters: &mut Characters) -> Option<Option<Token>> {
    loop {
        return Some(Some(match characters.next() {
            None => return Some(None),
            Some('{') => Token::Open,
            Some('}') => Token::Close,
            Some('"') => {
                let mut text = String::new();
                loop {
                    match characters.next()? {
                        '"' => break,
                        '\\' => text.push(match characters.next()? {
                            'n' => '\n',
                            't' => '\t',
                            other => other,
                        }),
                        other => text.push(other),
                    }
                }
                Token::Text(text)
            }
            // A comment.
            Some('/') => {
                characters.by_ref().find(|character| *character == '\n');
                continue;
            }
            Some(_) => continue,
        }));
    }
}

/// Returns `None` if the file is incomplete, or contains something unknown.
pub(crate) fn parse_binary(mut bytes: &[u8]) -> Option<Value> {
    parse_binary_map(&mut bytes, 0)
}

fn parse_binary_map(bytes: &mut &[u8], depth: usize) -> Option<Value> {
    if depth > MAX_DEPTH {
        return None;
    }
    let mut entries = Vec::new();
    loop {
        let kind = match bytes.split_first() {
            Some((kind, rest)) => {
                *bytes = rest;
                *kind
            }
            None if depth == 0 => return Some(Value::Map(entries)),
            None => return None,
        };
        if kind == 8 {
            return Some(Value::Map(entries));
        }
        let name = take_text(bytes)?;
        let value = match kind {
            0 => parse_binary_map(bytes, depth + 1)?,
            1 => Value::Text(take_text(bytes)?),
            2 => Value::Number(u32::from_le_bytes(take(bytes)?).into()),
            7 => Value::Number(u64::from_le_bytes(take(bytes)?)),
            _ => return None,
        };
        entries.push((name, value));
    }
}

fn take_text(bytes: &mut &[u8]) -> Option<String> {
    let end = bytes.iter().position(|byte| *byte == 0)?;
    let text = String::from_utf8_lossy(&bytes[..end]).into_owned();
    *bytes = &bytes[end + 1..];
    Some(text)
}

fn take<const N: usize>(bytes: &mut &[u8]) -> Option<[u8; N]> {
    let (taken, rest) = bytes.split_first_chunk()?;
    *bytes = rest;
    Some(*taken)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_read() {
        let file = "\"AppState\"\n{\n\t\"appid\"\t\t\"620\" // two\n\t\"name\" \"A \\\"B\\\" C:\\\\\"\n\t\"Sub\" { \"x\" \"1\" }\n}\n";
        let value = parse(file).unwrap();
        let app = value.at(&["appstate"]).unwrap();
        assert_eq!(app.number("AppID"), Some(620));
        assert_eq!(app.text("name"), Some("A \"B\" C:\\"));
        assert_eq!(value.at(&["AppState", "sub"]).unwrap().number("x"), Some(1));
        assert_eq!(app.text("sub"), None);
        assert_eq!(app.at(&["name", "x"]), None);
        for broken in ["\"a\"", "\"a\" {", "}", "\"a", "\"a\" }", "{"] {
            assert_eq!(parse(broken), None, "{broken}");
        }
        assert_eq!(parse(&"\"a\" {".repeat(100_000)), None);
        assert_eq!(parse(""), Some(Value::Map(Vec::new())));
    }

    #[test]
    fn binary_is_read() {
        let file = b"\0shortcuts\0\x000\0\x02appid\0\x01\0\0\xf0\x01AppName\0Game\0\x07big\0\x01\0\0\0\0\0\0\0\x08\x08\x08";
        let value = parse_binary(file).unwrap();
        let game = value.at(&["shortcuts", "0"]).unwrap();
        assert_eq!(game.number("appid"), Some(0xf000_0001));
        assert_eq!(game.text("appname"), Some("Game"));
        assert_eq!(game.number("big"), Some(1));
        for end in 1..file.len() - 2 {
            assert_eq!(parse_binary(&file[..end]), None, "{end}");
        }
        assert_eq!(parse_binary(b"\x05name\0"), None);
        assert_eq!(parse_binary(&b"\0a\0".repeat(100_000)), None);
    }
}
