use std::collections::{BTreeMap, BTreeSet};
use std::iter::Peekable;
use std::vec::IntoIter;

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct ScannedHeader {
    pub(crate) aggregates: BTreeMap<String, BTreeSet<String>>,
    pub(crate) enum_constants: BTreeSet<String>,
}

/// Spells the C type of a member whose aggregate has no tag.
pub(crate) fn anonymous_member_type(parent: &str, member: &str) -> String {
    format!("__typeof__((({parent} *)0)->{member})")
}

/// Lists every file the preprocessed text names in a linemarker.
pub(crate) fn included_files(preprocessed: &str) -> BTreeSet<String> {
    preprocessed
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix('#'))
        .filter_map(linemarker_file)
        .map(String::from)
        .collect()
}

/// Keeps the preprocessed text of the main file.
pub(crate) fn main_file_text(
    preprocessed: &str,
    allowed_includes: &BTreeSet<String>,
) -> Result<String, String> {
    let mut main_file: Option<&str> = None;
    let mut in_main_file = true;
    let mut text = String::new();
    for line in preprocessed.lines() {
        if let Some(directive) = line.trim_start().strip_prefix('#') {
            if let Some(file) = linemarker_file(directive) {
                let main = *main_file.get_or_insert(file);
                in_main_file = file == main;
                if !in_main_file && !allowed_includes.contains(file) {
                    return Err(format!("{main} includes {file}, which drm.h does not"));
                }
            }
            continue;
        }
        if in_main_file {
            text.push_str(line);
            text.push('\n');
        }
    }
    Ok(text)
}

fn linemarker_file(directive: &str) -> Option<&str> {
    let rest = directive.trim_start();
    let rest = rest.strip_prefix("line").unwrap_or(rest).trim_start();
    let after_number = rest.trim_start_matches(|c: char| c.is_ascii_digit());
    if after_number.len() == rest.len() {
        return None;
    }
    let quoted = after_number.trim_start().strip_prefix('"')?;
    let end = quoted.rfind('"')?;
    quoted.get(..end)
}

/// Collects the structs, unions and enums a header defines.
pub(crate) fn scan(text: &str) -> Result<ScannedHeader, String> {
    let mut tokens = tokenize(text).into_iter().peekable();
    let mut header = ScannedHeader::default();
    while let Some(token) = tokens.next() {
        match token.as_str() {
            "{" | "}" => return Err(format!("file-scope {token} outside a definition")),
            "[" => skip_bracketed(&mut tokens),
            "__attribute__" => skip_parenthesized(&mut tokens),
            _ => {}
        }
        if !is_tag_keyword(&token) {
            continue;
        }
        let tag = read_tag(&mut tokens, &token)?;
        if tokens.peek().map(String::as_str) != Some("{") {
            continue;
        }
        tokens.next();
        let Some(tag) = tag else {
            if token == "enum" {
                scan_enum_body(&mut tokens, &mut header)?;
                continue;
            }
            return Err(format!("file-scope {token} without a tag"));
        };
        scan_definition(&mut tokens, &token, &format!("{token} {tag}"), &mut header)?;
    }
    Ok(header)
}

type Tokens = Peekable<IntoIter<String>>;

const PARENT: &str = "@";

impl ScannedHeader {
    fn merge(&mut self, inner: &Self, parent: &str) {
        for (key, members) in &inner.aggregates {
            self.aggregates
                .entry(key.replace(PARENT, parent))
                .or_default()
                .extend(members.iter().cloned());
        }
        self.enum_constants
            .extend(inner.enum_constants.iter().cloned());
    }
}

fn scan_definition(
    tokens: &mut Tokens,
    keyword: &str,
    key: &str,
    header: &mut ScannedHeader,
) -> Result<(), String> {
    if keyword == "enum" {
        return scan_enum_body(tokens, header);
    }
    let members = scan_aggregate_body(tokens, key, header)?;
    header
        .aggregates
        .entry(key.to_owned())
        .or_default()
        .extend(members);
    Ok(())
}

fn scan_aggregate_body(
    tokens: &mut Tokens,
    key: &str,
    header: &mut ScannedHeader,
) -> Result<BTreeSet<String>, String> {
    let mut members = BTreeSet::new();
    loop {
        match tokens.peek().map(String::as_str) {
            None => return Err(format!("{key} has no closing brace")),
            Some("}") => {
                tokens.next();
                return Ok(members);
            }
            Some(_) => scan_member_declaration(tokens, key, header, &mut members)?,
        }
    }
}

fn scan_member_declaration(
    tokens: &mut Tokens,
    parent: &str,
    header: &mut ScannedHeader,
    members: &mut BTreeSet<String>,
) -> Result<(), String> {
    let mut anonymous: Option<(BTreeSet<String>, ScannedHeader)> = None;
    let mut declarator: Vec<String> = Vec::new();
    let mut names: Vec<String> = Vec::new();
    let mut declarator_has_type = true;
    let mut depth = 0_usize;
    while let Some(token) = tokens.next() {
        match token.as_str() {
            "__extension__" => continue,
            "__attribute__" => {
                skip_parenthesized(tokens);
                continue;
            }
            "[" if tokens.peek().map(String::as_str) == Some("[") => {
                skip_bracketed(tokens);
                continue;
            }
            "{" => return Err(format!("unexpected {{ in a member of {parent}")),
            "(" | "[" => depth += 1,
            ")" | "]" => depth = depth.saturating_sub(1),
            "," | ";" if depth == 0 => {
                names.extend(declarator_name(&declarator, declarator_has_type, parent)?);
                declarator.clear();
                declarator_has_type = false;
                if token == ";" {
                    break;
                }
                continue;
            }
            keyword if depth == 0 && is_tag_keyword(keyword) => {
                let tag = read_tag(tokens, keyword)?;
                declarator_has_type = false;
                if tokens.peek().map(String::as_str) == Some("{") {
                    tokens.next();
                    match (keyword, tag) {
                        ("enum", _) => scan_enum_body(tokens, header)?,
                        (_, Some(tag)) => {
                            scan_definition(tokens, keyword, &format!("{keyword} {tag}"), header)?;
                        }
                        (_, None) => {
                            let mut inner = ScannedHeader::default();
                            let body = scan_aggregate_body(tokens, PARENT, &mut inner)?;
                            anonymous = Some((body, inner));
                        }
                    }
                }
                continue;
            }
            _ => {}
        }
        declarator.push(token);
    }
    let Some((body, inner)) = anonymous else {
        members.extend(names);
        return Ok(());
    };
    if names.is_empty() {
        header.merge(&inner, parent);
        members.extend(body);
        return Ok(());
    }
    for name in &names {
        let key = anonymous_member_type(parent, name);
        header.merge(&inner, &key);
        header
            .aggregates
            .entry(key)
            .or_default()
            .extend(body.iter().cloned());
    }
    members.extend(names);
    Ok(())
}

fn scan_enum_body(tokens: &mut Tokens, header: &mut ScannedHeader) -> Result<(), String> {
    let mut expecting_name = true;
    let mut depth = 0_usize;
    for token in tokens.by_ref() {
        match token.as_str() {
            "}" if depth == 0 => return Ok(()),
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth = depth.saturating_sub(1),
            "," if depth == 0 => expecting_name = true,
            name if expecting_name && is_identifier(name) => {
                header.enum_constants.insert(token.clone());
                expecting_name = false;
            }
            _ => {}
        }
    }
    Err("enum has no closing brace".to_owned())
}

fn read_tag(tokens: &mut Tokens, keyword: &str) -> Result<Option<String>, String> {
    skip_attributes(tokens);
    let tag = tokens.next_if(|next| is_identifier(next));
    skip_attributes(tokens);
    if keyword == "enum" && tokens.next_if(|next| next == ":").is_some() {
        while tokens.next_if(|next| is_identifier(next)).is_some() {}
        skip_attributes(tokens);
    }
    match (&tag, tokens.peek().map(String::as_str)) {
        (Some(_), _) | (None, Some("{")) => Ok(tag),
        (None, next) => Err(format!("{keyword} followed by {next:?}")),
    }
}

fn skip_attributes(tokens: &mut Tokens) {
    while let Some(token) = tokens.next_if(|next| next == "__attribute__" || next == "[") {
        if token == "[" {
            skip_bracketed(tokens);
        } else {
            skip_parenthesized(tokens);
        }
    }
}

fn skip_bracketed(tokens: &mut Tokens) {
    let mut depth = 1_usize;
    for token in tokens.by_ref() {
        match token.as_str() {
            "[" => depth += 1,
            "]" => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return;
        }
    }
}

fn skip_parenthesized(tokens: &mut Tokens) {
    let mut depth = 0_usize;
    while let Some(token) = tokens.next_if(|token| depth > 0 || token == "(") {
        match token.as_str() {
            "(" => depth += 1,
            ")" => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth == 0 {
            return;
        }
    }
}

/// Names the member a declarator declares.
fn declarator_name(
    declarator: &[String],
    has_type: bool,
    parent: &str,
) -> Result<Option<String>, String> {
    let head: Vec<&str> = declarator
        .iter()
        .map(String::as_str)
        .take_while(|token| !matches!(*token, "[" | ":" | "="))
        .collect();
    if head.contains(&"(") {
        return Err(format!(
            "a parenthesis before the member name in a member of {parent}"
        ));
    }
    let identifiers: Vec<&str> = head
        .into_iter()
        .filter(|token| is_identifier(token) && !is_qualifier(token))
        .collect();
    match identifiers.last() {
        Some(name) if identifiers.len() > usize::from(has_type) && !is_type_keyword(name) => {
            Ok(Some((*name).to_owned()))
        }
        None if declarator.is_empty() => Ok(None),
        _ => Err(format!("unnamed member in {parent}")),
    }
}

fn is_qualifier(token: &str) -> bool {
    matches!(token, "const" | "volatile" | "restrict" | "_Atomic")
}

fn is_type_keyword(token: &str) -> bool {
    matches!(
        token,
        "char" | "short" | "int" | "long" | "signed" | "unsigned" | "_Bool" | "float" | "double"
    )
}

fn is_tag_keyword(token: &str) -> bool {
    matches!(token, "struct" | "union" | "enum")
}

fn is_identifier(token: &str) -> bool {
    token
        .chars()
        .next()
        .is_some_and(|first| first == '_' || first.is_ascii_alphabetic())
}

fn tokenize(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(first) = chars.next() {
        if first.is_whitespace() {
            continue;
        }
        let mut token = String::from(first);
        if first == '_' || first.is_ascii_alphanumeric() {
            while let Some(&next) = chars.peek() {
                if next != '_' && !next.is_ascii_alphanumeric() {
                    break;
                }
                token.push(next);
                chars.next();
            }
        }
        tokens.push(token);
    }
    tokens
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_names_a_member_with_a_trailing_attribute() {
        let text = "struct drm_gsgpu_x { __u64 value __attribute__((aligned(8))); };";

        let actual = scan(text).unwrap();

        assert_eq!(
            actual.aggregates["struct drm_gsgpu_x"],
            BTreeSet::from([String::from("value")])
        );
    }

    #[test]
    fn scan_reads_a_struct_with_an_attribute_after_the_keyword() {
        let text = "struct __attribute__((aligned(8))) drm_gsgpu_new { __u64 a; };";

        let actual = scan(text).unwrap();

        assert_eq!(
            actual.aggregates["struct drm_gsgpu_new"],
            BTreeSet::from([String::from("a")])
        );
    }

    #[test]
    fn scan_reads_an_enum_with_an_attribute_after_the_keyword() {
        let text = "enum __attribute__((packed)) gsgpu_e { GSGPU_E_A = 1 };";

        let actual = scan(text).unwrap();

        assert_eq!(
            actual.enum_constants,
            BTreeSet::from([String::from("GSGPU_E_A")])
        );
    }

    #[test]
    fn scan_keeps_members_after_an_attributed_anonymous_struct() {
        let text =
            "struct drm_gsgpu_x { struct __attribute__((packed)) { __u32 a; } s; __u32 c; };";

        let actual = scan(text).unwrap();

        assert_eq!(
            actual.aggregates["struct drm_gsgpu_x"],
            BTreeSet::from([String::from("c"), String::from("s")])
        );
        assert_eq!(
            actual.aggregates["__typeof__(((struct drm_gsgpu_x *)0)->s)"],
            BTreeSet::from([String::from("a")])
        );
    }

    #[test]
    fn scan_reads_a_struct_with_a_c23_attribute() {
        let text = "struct [[gnu::aligned(8)]] drm_gsgpu_new { [[deprecated]] __u64 a; };";

        let actual = scan(text).unwrap();

        assert_eq!(
            actual.aggregates["struct drm_gsgpu_new"],
            BTreeSet::from([String::from("a")])
        );
    }

    #[test]
    fn scan_keeps_members_after_a_c23_attributed_anonymous_struct() {
        let text = "struct drm_gsgpu_x { struct [[gnu::packed]] { __u32 a; } s; __u32 c; };";

        let actual = scan(text).unwrap();

        assert_eq!(
            actual.aggregates["struct drm_gsgpu_x"],
            BTreeSet::from([String::from("c"), String::from("s")])
        );
    }

    #[test]
    fn scan_reads_an_enum_with_a_fixed_type() {
        let text = "enum gsgpu_e : __u32 { GSGPU_E_A = 1 };";

        let actual = scan(text).unwrap();

        assert_eq!(
            actual.enum_constants,
            BTreeSet::from([String::from("GSGPU_E_A")])
        );
    }

    #[test]
    fn scan_rejects_a_file_scope_brace_it_does_not_understand() {
        let text = "static inline int gsgpu_f(void) { return 0; }";

        let actual = scan(text);

        assert_eq!(
            actual,
            Err(String::from("file-scope { outside a definition"))
        );
    }

    #[test]
    fn scan_rejects_a_tag_keyword_followed_by_an_unknown_token() {
        let text = "struct drm_gsgpu_x { struct * p; };";

        let actual = scan(text);

        assert_eq!(actual, Err(String::from("struct followed by Some(\"*\")")));
    }

    #[test]
    fn scan_rejects_an_unnamed_bit_field() {
        let texts = [
            "struct drm_gsgpu_x { __u32 a; __u32 :4; };",
            "struct drm_gsgpu_x { unsigned int :4; };",
            "struct drm_gsgpu_x { __u32 a : 4, : 4; };",
            "struct drm_gsgpu_x { __u32 volatile :4; };",
            "struct drm_gsgpu_x { const __u32 :4; };",
            "struct drm_gsgpu_x { _Atomic __u32 :4; };",
            "struct drm_gsgpu_x { struct drm_gsgpu_y * restrict; };",
        ];

        for text in texts {
            let actual = scan(text);

            assert_eq!(
                actual,
                Err(String::from("unnamed member in struct drm_gsgpu_x")),
                "{text}"
            );
        }
    }

    #[test]
    fn scan_rejects_a_function_pointer_member() {
        let text = "struct drm_gsgpu_x { void (*cb)(int); };";

        let actual = scan(text);

        assert_eq!(
            actual,
            Err(String::from(
                "a parenthesis before the member name in a member of struct drm_gsgpu_x"
            ))
        );
    }

    #[test]
    fn scan_names_bit_fields_and_later_declarators() {
        let text = "struct drm_gsgpu_x { unsigned a : 4, b : 4; struct drm_gsgpu_y *p, q; \
                    const __u32 c; __u32 * const volatile d; };";

        let actual = scan(text).unwrap();

        assert_eq!(
            actual.aggregates["struct drm_gsgpu_x"],
            ["a", "b", "c", "d", "p", "q"].map(String::from).into()
        );
    }

    #[test]
    fn scan_flattens_an_anonymous_union_behind_extension() {
        let text = "struct drm_gsgpu_x { __extension__ union { __u32 a; __u64 b; }; };";

        let actual = scan(text).unwrap();

        assert_eq!(
            actual.aggregates["struct drm_gsgpu_x"],
            BTreeSet::from([String::from("a"), String::from("b")])
        );
    }
}
