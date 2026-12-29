// Keep separators and comments inside TOML strings intact.
pub(crate) fn split_outside_quotes(line: &str, separator: char) -> (&str, Option<&str>) {
    let mut quote = None;
    let mut chars = line.char_indices();
    while let Some((i, ch)) = chars.next() {
        match quote {
            Some('"') if ch == '\\' => {
                chars.next();
            }
            Some(q) if ch == q => quote = None,
            None if matches!(ch, '"' | '\'') => quote = Some(ch),
            None if ch == separator => return (&line[..i], Some(&line[i + ch.len_utf8()..])),
            _ => {}
        }
    }
    (line, None)
}

pub(crate) fn string_value(value: &str) -> Option<String> {
    let value = value.trim();
    if let Some(inner) = value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')) {
        return Some(inner.to_owned());
    }
    serde_json::from_str(value).ok()
}

// Read direct fields in a table, including dotted assignments under a parent table.
pub(crate) fn fields(raw: &str, table: &str) -> Vec<(String, String)> {
    let mut result = Vec::new();
    let mut prefix = Some(table);
    let mut lines = raw.lines();
    while let Some(raw_line) = lines.next() {
        let line = split_outside_quotes(raw_line, '#').0.trim();
        if let Some(header) = line.strip_prefix('[') {
            let inner = header
                .strip_prefix('[')
                .and_then(|h| h.strip_suffix("]]"))
                .or_else(|| header.strip_suffix(']'));
            prefix = inner.and_then(|h| {
                let section = h.trim();
                if section == table {
                    Some("")
                } else {
                    table.strip_prefix(section)?.strip_prefix('.')
                }
            });
            continue;
        }
        let (key, Some(value)) = split_outside_quotes(line, '=') else {
            continue;
        };
        let value = value.trim();
        // Ignore table-like text inside multiline descriptions.
        if let Some(delimiter) = ["\"\"\"", "'''"].into_iter().find(|d| value.starts_with(d)) {
            if !value[delimiter.len()..].contains(delimiter) {
                lines.by_ref().find(|l| l.contains(delimiter));
            }
            continue;
        }
        let mut joined = value.to_owned();
        if value.starts_with('[') && split_outside_quotes(value, ']').1.is_none() {
            for raw in lines.by_ref() {
                let next = split_outside_quotes(raw, '#').0.trim();
                joined.push(' ');
                joined.push_str(next);
                if split_outside_quotes(next, ']').1.is_some() {
                    break;
                }
            }
        }
        let Some(prefix) = prefix else { continue };
        let key = key.trim();
        let key = if prefix.is_empty() {
            key
        } else if let Some(field) = key.strip_prefix(prefix).and_then(|k| k.strip_prefix('.')) {
            field
        } else {
            continue;
        };
        if split_outside_quotes(key, '.').1.is_none() {
            result.push((key.to_owned(), joined));
        }
    }
    result
}

pub(crate) fn strings(value: &str) -> Vec<String> {
    let Some(array) = value.strip_prefix('[').and_then(|v| v.strip_suffix(']')) else {
        return string_value(value).into_iter().collect();
    };
    let mut values = Vec::new();
    let mut rest = Some(array);
    while let Some(entry) = rest {
        let (value, next) = split_outside_quotes(entry, ',');
        if let Some(s) = string_value(value) {
            values.push(s);
        }
        rest = next;
    }
    values
}
