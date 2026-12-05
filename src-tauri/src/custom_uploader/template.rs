//! The templates a custom uploader reads its answer with (the Mac repo's
//! docs/custom-uploaders.md, "The answer"): ShareX's syntax, `{name}` or
//! `{name:arg1|arg2}`, calls nested inside arguments, `\` escaping the next
//! character. Parsed when the uploader is saved or imported, so a template
//! Aktar can't evaluate is refused then, never at upload time. A port of
//! the Mac's `UploaderTemplate.swift`.

use serde_json::Value;

use crate::t;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Node {
    Text(String),
    Call { name: String, args: Vec<Vec<Node>> },
}

/// The functions that read the server's answer.
pub const ANSWER_FUNCTIONS: [&str; 7] = ["response", "json", "xml", "regex", "header", "responseurl", "filename"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    Unclosed,
    EmptyName,
    UnknownFunction(String),
    Arguments(String),
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            ParseError::Unclosed => t!("A { in the template isn't closed. Write \\{ for a brace that's text."),
            ParseError::EmptyName => t!("The template has {} without a function name."),
            ParseError::UnknownFunction(name) => t!("The template uses {{0}}, which Aktar can't evaluate.", name),
            ParseError::Arguments(name) => t!("{{0}} has the wrong number of arguments.", name),
        };
        formatter.write_str(&text)
    }
}

impl std::error::Error for ParseError {}

/// The template as nodes, with the answer's functions.
pub fn parse(source: &str) -> Result<Vec<Node>, ParseError> {
    parse_with(source, &ANSWER_FUNCTIONS)
}

/// The template as nodes. `allowed` is the set of function names that may
/// appear (lowercase).
pub fn parse_with(source: &str, allowed: &[&str]) -> Result<Vec<Node>, ParseError> {
    let mut parser = Parser { chars: source.chars().collect(), allowed, index: 0 };
    parser.sequence(false)
}

/// Whether `source` parses with the answer's functions.
pub fn validate(source: &str) -> Result<(), ParseError> {
    parse(source).map(|_| ())
}

/// Writes `text` so that it parses back as that text.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        if matches!(character, '{' | '}' | '|' | '\\') {
            out.push('\\');
        }
        out.push(character);
    }
    out
}

/// The names of the functions a template calls, nested ones included, in
/// the order they appear; none when it doesn't parse.
pub fn functions(source: &str) -> Vec<String> {
    fn collect(nodes: &[Node], names: &mut Vec<String>) {
        for node in nodes {
            if let Node::Call { name, args } = node {
                if !names.contains(name) {
                    names.push(name.clone());
                }
                for arg in args {
                    collect(arg, names);
                }
            }
        }
    }
    let mut names = Vec::new();
    if let Ok(nodes) = parse(source) {
        collect(&nodes, &mut names);
    }
    names
}

struct Parser<'a> {
    chars: Vec<char>,
    allowed: &'a [&'a str],
    index: usize,
}

impl Parser<'_> {
    /// Text and calls up to the end, or (inside a call) up to the `|` or
    /// `}` that ends the argument, which is left for the caller.
    fn sequence(&mut self, in_call: bool) -> Result<Vec<Node>, ParseError> {
        let mut nodes = Vec::new();
        let mut text = String::new();
        let flush = |text: &mut String, nodes: &mut Vec<Node>| {
            if !text.is_empty() {
                nodes.push(Node::Text(std::mem::take(text)));
            }
        };
        while self.index < self.chars.len() {
            let character = self.chars[self.index];
            match character {
                '\\' => {
                    self.index += 1;
                    if self.index < self.chars.len() {
                        text.push(self.chars[self.index]);
                        self.index += 1;
                    }
                }
                '{' => {
                    flush(&mut text, &mut nodes);
                    self.index += 1;
                    nodes.push(self.call()?);
                }
                '|' | '}' if in_call => {
                    flush(&mut text, &mut nodes);
                    return Ok(nodes);
                }
                // Outside a call a stray | or } is text.
                _ => {
                    text.push(character);
                    self.index += 1;
                }
            }
        }
        if in_call {
            return Err(ParseError::Unclosed);
        }
        flush(&mut text, &mut nodes);
        Ok(nodes)
    }

    /// After a `{`: the name, then arguments after the first `:`.
    fn call(&mut self) -> Result<Node, ParseError> {
        let mut name = String::new();
        while self.index < self.chars.len() && self.chars[self.index] != ':' && self.chars[self.index] != '}' {
            name.push(self.chars[self.index]);
            self.index += 1;
        }
        if self.index >= self.chars.len() {
            return Err(ParseError::Unclosed);
        }
        let name = name.trim().to_lowercase();
        if name.is_empty() {
            return Err(ParseError::EmptyName);
        }
        if !self.allowed.contains(&name.as_str()) {
            return Err(ParseError::UnknownFunction(name));
        }
        let mut args = Vec::new();
        if self.chars[self.index] == ':' {
            self.index += 1;
            loop {
                args.push(self.sequence(true)?);
                let end = self.chars[self.index];
                self.index += 1;
                if end == '}' {
                    break;
                }
            }
        } else {
            self.index += 1;
        }
        check_arity(&name, args.len())?;
        Ok(Node::Call { name, args })
    }
}

fn check_arity(name: &str, count: usize) -> Result<(), ParseError> {
    let ok = match name {
        "response" | "responseurl" | "filename" => count == 0,
        "json" | "xml" => count == 1 || count == 2,
        "regex" => (1..=3).contains(&count),
        "header" => count == 1,
        "token" | "basename" | "ext" | "mime" | "basic" => count == 0,
        _ => true,
    };
    if ok {
        Ok(())
    } else {
        Err(ParseError::Arguments(name.to_string()))
    }
}

// MARK: - Evaluating

/// What a template is evaluated against.
#[derive(Debug, Clone, Default)]
pub struct Answer {
    pub body: Vec<u8>,
    pub headers: Vec<(String, String)>,
    pub url: Option<String>,
    pub filename: String,
}

impl Answer {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EvalError {
    Parse(ParseError),
    NotJson,
    NotXml,
    BadRegex(String),
}

impl std::fmt::Display for EvalError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            EvalError::Parse(error) => error.to_string(),
            EvalError::NotJson => t!("The server's answer isn't JSON."),
            EvalError::NotXml => t!("The server's answer isn't XML."),
            EvalError::BadRegex(pattern) => t!("The pattern {0} isn't a valid regular expression.", pattern),
        };
        formatter.write_str(&text)
    }
}

impl std::error::Error for EvalError {}

pub fn evaluate(source: &str, answer: &Answer) -> Result<String, EvalError> {
    evaluate_nodes(&parse(source).map_err(EvalError::Parse)?, answer)
}

pub fn evaluate_nodes(nodes: &[Node], answer: &Answer) -> Result<String, EvalError> {
    let mut out = String::new();
    for node in nodes {
        match node {
            Node::Text(text) => out.push_str(text),
            Node::Call { name, args } => {
                let values = args.iter().map(|arg| evaluate_nodes(arg, answer)).collect::<Result<Vec<_>, _>>()?;
                out.push_str(&call(name, &values, answer)?);
            }
        }
    }
    Ok(out)
}

fn call(name: &str, args: &[String], answer: &Answer) -> Result<String, EvalError> {
    match name {
        "response" => Ok(answer.text().trim().to_string()),
        "responseurl" => Ok(answer.url.clone().unwrap_or_default()),
        "filename" => Ok(answer.filename.clone()),
        "header" => Ok(answer.header(&args[0]).unwrap_or_default().to_string()),
        "json" => {
            let (input, path) = if args.len() == 2 { (args[0].as_bytes(), args[1].as_str()) } else { (answer.body.as_slice(), args[0].as_str()) };
            let value: Value = serde_json::from_slice(input).map_err(|_| EvalError::NotJson)?;
            Ok(json_path::string(json_path::select(path, &value)))
        }
        "xml" => {
            let (input, path) = if args.len() == 2 { (args[0].clone(), args[1].as_str()) } else { (answer.text(), args[0].as_str()) };
            let document = xml::parse(&input).ok_or(EvalError::NotXml)?;
            Ok(xml::first_match(&document, path).unwrap_or_default())
        }
        "regex" => {
            let text = answer.text();
            let (input, pattern, group) = match args.len() {
                1 => (text.as_str(), args[0].as_str(), None),
                2 => (text.as_str(), args[0].as_str(), Some(args[1].as_str())),
                _ => (args[0].as_str(), args[1].as_str(), Some(args[2].as_str())),
            };
            let regex = regex::Regex::new(pattern).map_err(|_| EvalError::BadRegex(pattern.to_string()))?;
            let Some(captures) = regex.captures(input) else { return Ok(String::new()) };
            let found = match group.filter(|group| !group.is_empty()) {
                None => captures.get(0),
                Some(group) => match group.parse::<usize>() {
                    Ok(number) => captures.get(number),
                    Err(_) => captures.name(group),
                },
            };
            Ok(found.map(|found| found.as_str().to_string()).unwrap_or_default())
        }
        _ => Ok(String::new()),
    }
}

/// The JSONPath that ShareX reads with Newtonsoft's `SelectToken`, for the
/// paths uploaders use: `$.a.b`, `a[0].b`, `['a b']`, `$[0]`.
pub mod json_path {
    use serde_json::Value;

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum Step {
        Key(String),
        Index(i64),
    }

    pub fn steps(path: &str) -> Option<Vec<Step>> {
        let mut chars: Vec<char> = path.trim().chars().collect();
        if chars.first() == Some(&'$') {
            chars.remove(0);
        }
        let mut steps = Vec::new();
        let mut index = 0;
        let mut key = String::new();
        let flush = |key: &mut String, steps: &mut Vec<Step>| {
            if !key.is_empty() {
                steps.push(Step::Key(std::mem::take(key)));
            }
        };
        while index < chars.len() {
            let c = chars[index];
            if c == '.' {
                flush(&mut key, &mut steps);
                index += 1;
            } else if c == '[' {
                flush(&mut key, &mut steps);
                let close = index + chars[index..].iter().position(|&c| c == ']')?;
                let mut inner = chars[index + 1..close].iter().collect::<String>().trim().to_string();
                if let Ok(number) = inner.parse::<i64>() {
                    steps.push(Step::Index(number));
                } else {
                    let quoted = (inner.starts_with('\'') && inner.ends_with('\'')) || (inner.starts_with('"') && inner.ends_with('"'));
                    if quoted && inner.chars().count() >= 2 {
                        inner = inner[1..inner.len() - 1].to_string();
                    }
                    if inner.is_empty() {
                        return None;
                    }
                    steps.push(Step::Key(inner));
                }
                index = close + 1;
            } else {
                key.push(c);
                index += 1;
            }
        }
        flush(&mut key, &mut steps);
        Some(steps)
    }

    pub fn select<'a>(path: &str, value: &'a Value) -> Option<&'a Value> {
        let mut current = value;
        for step in steps(path)? {
            current = match step {
                Step::Key(key) => current.as_object()?.get(&key)?,
                Step::Index(index) => {
                    let array = current.as_array()?;
                    array.get(usize::try_from(index).ok()?)?
                }
            };
        }
        Some(current)
    }

    /// Strings as they are, numbers and booleans written out, objects and
    /// arrays as JSON (keys sorted), null and missing as "".
    pub fn string(value: Option<&Value>) -> String {
        match value {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(text)) => text.clone(),
            Some(Value::Bool(flag)) => flag.to_string(),
            Some(Value::Number(number)) => number.to_string(),
            Some(other) => serde_json::to_string(&sorted(other)).unwrap_or_default(),
        }
    }

    fn sorted(value: &Value) -> Value {
        match value {
            Value::Object(object) => {
                let mut keys: Vec<&String> = object.keys().collect();
                keys.sort();
                Value::Object(keys.into_iter().map(|key| (key.clone(), sorted(&object[key]))).collect())
            }
            Value::Array(items) => Value::Array(items.iter().map(sorted).collect()),
            other => other.clone(),
        }
    }
}

/// Just enough XML and XPath for `{xml:...}`: a document read into a tree,
/// and paths of names (`/a/b`, `//b`, `a/b`, `*`), an attribute at the end
/// (`@name`) or `text()`. The first match's text is the value.
pub mod xml {
    #[derive(Debug, Clone, Default)]
    pub struct Element {
        pub name: String,
        pub attributes: Vec<(String, String)>,
        pub children: Vec<Child>,
    }

    #[derive(Debug, Clone)]
    pub enum Child {
        Element(Element),
        Text(String),
    }

    impl Element {
        /// The text of everything inside, as XPath's string value.
        pub fn string_value(&self) -> String {
            let mut out = String::new();
            for child in &self.children {
                match child {
                    Child::Element(element) => out.push_str(&element.string_value()),
                    Child::Text(text) => out.push_str(text),
                }
            }
            out
        }

        fn elements(&self) -> impl Iterator<Item = &Element> {
            self.children.iter().filter_map(|child| match child {
                Child::Element(element) => Some(element),
                Child::Text(_) => None,
            })
        }

        fn descendants<'a>(&'a self, out: &mut Vec<&'a Element>) {
            for element in self.elements() {
                out.push(element);
                element.descendants(out);
            }
        }

        fn matches(&self, test: &str) -> bool {
            test == "*" || self.name == test || self.name.rsplit(':').next() == Some(test)
        }
    }

    /// The document as an element without a name holding the root
    /// element; None when it isn't well-formed XML with one root.
    pub fn parse(text: &str) -> Option<Element> {
        use quick_xml::events::Event;
        let mut reader = quick_xml::Reader::from_str(text);
        let mut stack: Vec<Element> = vec![Element::default()];
        let attributes = |start: &quick_xml::events::BytesStart| -> Option<Vec<(String, String)>> {
            start
                .attributes()
                .map(|attribute| {
                    let attribute = attribute.ok()?;
                    Some((attribute.key.as_ref().to_string(), attribute.normalized_value(quick_xml::XmlVersion::Implicit1_0).ok()?.into_owned()))
                })
                .collect()
        };
        let push_text = |stack: &mut Vec<Element>, text: &str| {
            let top = stack.last_mut()?;
            // Text outside the root element can only be white space.
            if stack_len_is_document(top) && !text.trim().is_empty() {
                return None;
            }
            match top.children.last_mut() {
                Some(Child::Text(previous)) => previous.push_str(text),
                _ => top.children.push(Child::Text(text.to_string())),
            }
            Some(())
        };
        loop {
            match reader.read_event().ok()? {
                Event::Start(start) => {
                    let element = Element { name: start.name().as_ref().to_string(), attributes: attributes(&start)?, children: Vec::new() };
                    stack.push(element);
                }
                Event::Empty(start) => {
                    let element = Element { name: start.name().as_ref().to_string(), attributes: attributes(&start)?, children: Vec::new() };
                    stack.last_mut()?.children.push(Child::Element(element));
                }
                Event::End(_) => {
                    let element = stack.pop()?;
                    stack.last_mut()?.children.push(Child::Element(element));
                }
                Event::Text(content) => push_text(&mut stack, &content.xml10_content())?,
                Event::CData(content) => push_text(&mut stack, &content.xml10_content())?,
                Event::GeneralRef(reference) => {
                    let name = reference.xml10_content();
                    let resolved = match reference.resolve_char_ref() {
                        Ok(Some(character)) => character.to_string(),
                        _ => quick_xml::escape::resolve_predefined_entity(&name)?.to_string(),
                    };
                    push_text(&mut stack, &resolved)?;
                }
                Event::Eof => break,
                _ => {}
            }
        }
        let document = stack.pop()?;
        let roots = document.elements().count();
        (stack.is_empty() && roots == 1).then_some(document)
    }

    /// The document element has no name; only it can hold the root.
    fn stack_len_is_document(element: &Element) -> bool {
        element.name.is_empty()
    }

    enum Found<'a> {
        Element(&'a Element),
        Text(String),
    }

    /// The text of the first node `path` selects in `document`.
    pub fn first_match(document: &Element, path: &str) -> Option<String> {
        let path = path.trim();
        let mut current: Vec<Found> = vec![Found::Element(document)];
        let mut rest = path;
        let mut descendant = false;
        if let Some(after) = rest.strip_prefix("//") {
            descendant = true;
            rest = after;
        } else if let Some(after) = rest.strip_prefix('/') {
            rest = after;
        }
        loop {
            let (step, next, next_descendant) = match rest.find('/') {
                Some(slash) => {
                    let after = &rest[slash + 1..];
                    match after.strip_prefix('/') {
                        Some(after) => (&rest[..slash], Some(after), true),
                        None => (&rest[..slash], Some(after), false),
                    }
                }
                None => (rest, None, false),
            };
            let step = step.trim();
            if step.is_empty() {
                return None;
            }
            let mut found = Vec::new();
            for node in &current {
                let Found::Element(element) = node else { continue };
                let mut candidates = Vec::new();
                if descendant {
                    element.descendants(&mut candidates);
                } else {
                    candidates.extend(element.elements());
                }
                if let Some(attribute) = step.strip_prefix('@') {
                    // An attribute of the context node itself, or (after //)
                    // of any element under it.
                    let mut holders = vec![*element];
                    if descendant {
                        holders = candidates.clone();
                    }
                    for holder in holders {
                        for (name, value) in &holder.attributes {
                            if attribute == "*" || name == attribute || name.rsplit(':').next() == Some(attribute) {
                                found.push(Found::Text(value.clone()));
                            }
                        }
                    }
                } else if step == "text()" {
                    let holders = if descendant { candidates.clone() } else { vec![*element] };
                    for holder in holders {
                        for child in &holder.children {
                            if let Child::Text(text) = child {
                                found.push(Found::Text(text.clone()));
                            }
                        }
                    }
                } else {
                    found.extend(candidates.into_iter().filter(|candidate| candidate.matches(step)).map(Found::Element));
                }
            }
            current = found;
            match next {
                Some(next) => {
                    rest = next;
                    descendant = next_descendant;
                }
                None => break,
            }
        }
        current.into_iter().next().map(|found| match found {
            Found::Element(element) => element.string_value(),
            Found::Text(text) => text,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(body: &str) -> Answer {
        Answer { body: body.as_bytes().to_vec(), headers: Vec::new(), url: None, filename: "shot 1.png".into() }
    }

    fn eval(template: &str, answer: &Answer) -> String {
        evaluate(template, answer).unwrap()
    }

    #[test]
    fn json_paths() {
        let a = answer(r#"{"data":{"url":"https://files.example.com/a.png","n":3,"ok":true},"files":[{"url":"https://x.example.com/1"}],"we ird":"w"}"#);
        assert_eq!(eval("{json:data.url}", &a), "https://files.example.com/a.png");
        assert_eq!(eval("{json:$.data.url}", &a), "https://files.example.com/a.png");
        assert_eq!(eval("{json:files[0].url}", &a), "https://x.example.com/1");
        assert_eq!(eval("{json:$.files[0].url}", &a), "https://x.example.com/1");
        assert_eq!(eval("{json:['we ird']}", &a), "w");
        assert_eq!(eval("{json:data.n}/{json:data.ok}", &a), "3/true");
        assert_eq!(eval("{json:missing.path}", &a), "");
        assert_eq!(eval("{json:files[5].url}", &a), "");
        assert_eq!(eval("{json:files[0]}", &a), r#"{"url":"https://x.example.com/1"}"#);
    }

    #[test]
    fn text_around_and_nesting() {
        let a = answer(r#"{"id":"Ab3","inner":"{\"u\":\"https://i.example.com/z\"}"}"#);
        assert_eq!(eval("https://f.example.com/{json:id}.png", &a), "https://f.example.com/Ab3.png");
        assert_eq!(eval("{json:{json:inner}|u}", &a), "https://i.example.com/z");
    }

    #[test]
    fn response_header_url_and_filename() {
        let a = Answer {
            body: b"  https://catbox.example.com/x.png\n".to_vec(),
            headers: vec![("Location".into(), "https://l.example.com/1".into())],
            url: Some("https://up.example.com/done".into()),
            filename: "shot 1.png".into(),
        };
        assert_eq!(eval("{response}", &a), "https://catbox.example.com/x.png");
        assert_eq!(eval("{header:location}", &a), "https://l.example.com/1");
        assert_eq!(eval("{responseurl}", &a), "https://up.example.com/done");
        assert_eq!(eval("{filename}", &a), "shot 1.png");
        assert_eq!(eval("{header:missing}", &a), "");
    }

    #[test]
    fn regex() {
        let a = answer("<a href=\"https://r.example.com/k9\">done</a> id=77");
        assert_eq!(eval(r#"{regex:href="([^"]+)"|1}"#, &a), "https://r.example.com/k9");
        assert_eq!(eval(r"{regex:id=(?<num>\\d+)|num}", &a), "77");
        assert_eq!(eval(r"{regex:id=\\d+}", &a), "id=77");
        assert_eq!(eval(r"{regex:abc-42|(\\d+)|1}", &a), "42");
        assert_eq!(eval(r"{regex:nothing-here}", &a), "");
        assert_eq!(eval(r"{regex:id=(\\d+)|4}", &a), "");
        assert!(matches!(evaluate(r"{regex:(unclosed}", &a), Err(EvalError::BadRegex(_))));
    }

    #[test]
    fn xml() {
        let a = answer("<rsp><image><url>https://x.example.com/p.jpg</url></image></rsp>");
        assert_eq!(eval("{xml:/rsp/image/url}", &a), "https://x.example.com/p.jpg");
        assert_eq!(eval("{xml://url}", &a), "https://x.example.com/p.jpg");
        assert!(evaluate("{xml:/a}", &answer("not xml <")).is_err());
        let b = answer(r#"<?xml version="1.0"?><r stat="ok"><f id="1" href="https://a.example.com/1"/><f id="2">two &amp; more</f></r>"#);
        assert_eq!(eval("{xml:/r/@stat}", &b), "ok");
        assert_eq!(eval("{xml://f/@href}", &b), "https://a.example.com/1");
        assert_eq!(eval("{xml:/r/f}", &b), "");
        assert_eq!(eval("{xml:r/f/text()}", &b), "two & more");
        assert_eq!(eval("{xml:/nothing}", &b), "");
        assert_eq!(evaluate("{xml:/a}", &answer("<a>1</a><b>2</b>")), Err(EvalError::NotXml));
    }

    #[test]
    fn escapes_and_stray_characters() {
        let a = answer(r#"{"u":"x"}"#);
        assert_eq!(eval(r"\{literal\} a|b {json:u}", &a), "{literal} a|b x");
        assert_eq!(escape("a{b}|c\\"), r"a\{b\}\|c\\");
        assert_eq!(eval(&escape("{x}|\\"), &a), "{x}|\\");
    }

    #[test]
    fn refusals() {
        assert_eq!(parse("{json:a"), Err(ParseError::Unclosed));
        assert_eq!(parse("{}"), Err(ParseError::EmptyName));
        assert_eq!(parse("{random:a|b}"), Err(ParseError::UnknownFunction("random".into())));
        assert_eq!(parse("{inputbox}"), Err(ParseError::UnknownFunction("inputbox".into())));
        assert_eq!(parse("{json}"), Err(ParseError::Arguments("json".into())));
        assert_eq!(parse("{response:x}"), Err(ParseError::Arguments("response".into())));
        assert!(parse("{JSON:Data.Url}").is_ok());
        assert_eq!(functions("{json:{regex:a|b}|c} {response}"), vec!["json", "regex", "response"]);
    }

    #[test]
    fn not_json() {
        assert_eq!(evaluate("{json:a}", &answer("<html>")), Err(EvalError::NotJson));
    }
}
