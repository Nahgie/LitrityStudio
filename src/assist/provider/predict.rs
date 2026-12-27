//! Bounded, provisional suggestions for an unfinished statement. No disk access,
//! parsing the project or copying the editor buffer on the input thread. Core
//! supplies semantic symbols, receiver members and the active keyword catalog.
mod member;

use super::Candidate;
use crate::syntax::{self, Kind};
use gpui_kit::component::input::{Rope, RopeExt};
use lsp_types::CompletionItemKind as K;

const CONTAINERS: &[&str] = &[
    "map",
    "list",
    "queue",
    "deque",
    "matrix",
    "multimap",
    "treemap",
    "treemultimap",
    "hashmap",
    "hashmultimap",
    "sortedset",
    "sortedmultiset",
    "treeset",
    "treemultiset",
    "hashset",
    "hashmultiset",
];
const VALUE: &[&str] = &["true", "false", "not", "ref", "await", "spawn", "self"];
const STATEMENT: &[&str] = &[
    "local", "return", "if", "for", "while", "foreach", "switch", "const", "break", "continue",
    "yield", "await", "self", "goto", "label", "else", "elseif", "case", "default",
];
const DECLARATION: &[&str] = &[
    "entry",
    "fn",
    "class",
    "global",
    "const",
    "local",
    "enum",
    "flags",
    "interface",
    "async",
    "generator",
    "include",
    "module",
    "partial",
    "template",
    "abstract",
    "native",
    "static",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slot {
    Type,
    ReturnType,
    Value,
    Call,
    Await,
    Join,
    Statement,
    Declaration,
    Only(&'static [&'static str]),
    ParameterType,
    IntegerType,
    Nominal,
    Logical,
    MemberDeclaration,
    Member,
    MemberType,
    Unknown,
    Silent,
    Name,
}

// Keywords that depend on the current routine and the innermost arm. A
// truncated window has no authority to rule out an outer construct.
#[derive(Clone, Copy, Debug, Default)]
struct Flow {
    known: bool,
    can_await: bool,
    binding: bool,
    generator: bool,
    receiver: bool,
    read_only: bool,
    interface: bool,
    parameters: bool,
    looping: bool,
    switching: bool,
    branch: bool,
    clause: bool,
    first_case: bool,
}

impl Flow {
    fn allows(self, word: &str) -> bool {
        match word {
            "else" | "elseif" => self.branch,
            "case" | "default" => self.clause,
            "break" | "continue" => !self.known || self.looping,
            "yield" => !self.known || self.can_await || self.generator,
            "spawn" => self.binding && (!self.known || self.can_await),
            "await" => !self.known || self.can_await,
            "self" => !self.known || self.receiver,
            "label" => !self.switching,
            _ => true,
        }
    }
}

#[derive(Clone, Copy)]
struct Block<'a> {
    name: &'a str,
    start: usize,
    arm: &'a str,
}

#[derive(Clone, Debug)]
pub(super) struct Site {
    flow: Flow,
    slot: Slot,
    expected: String,
    argument_name: String,
    nearby: Vec<String>,
    // Allocated only while completing await or await all operands.
    pending: Vec<String>,
    pub(super) tip: Option<(usize, super::super::signature::Help)>,
}

fn name(word: &str) -> bool {
    word.starts_with(|c: char| c == '_' || c.is_ascii_alphabetic())
        && word.len() <= 256
        && word.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

fn tokens(text: &str) -> impl Iterator<Item = &str> {
    syntax::tokens(text)
        .filter(|(_, k)| *k != Kind::Comment)
        .map(move |(range, _)| &text[range])
}

fn colon_slot(words: &[&str], in_parameters: bool) -> Slot {
    match words {
        [.., "class", _, ":"] => Slot::Nominal,
        [.., "local" | "const" | "global", id, ":"] if name(id) => Slot::Type,
        [.., _, ":"] if words.contains(&"?") => Slot::Value,
        [.., id, ":"] if in_parameters && name(id) => Slot::ParameterType,
        [.., id, ":"]
            if name(id)
                && !syntax::control(id)
                && !matches!(*id, "label" | "default")
                && !words.contains(&"case") =>
        {
            Slot::Type
        }
        _ => Slot::Name,
    }
}

fn position(words: &[&str]) -> Slot {
    let Some(&last) = words.last() else {
        return Slot::Declaration;
    };
    let function_params = words
        .iter()
        .position(|s| *s == "fn")
        .is_some_and(|i| words.get(i + 2) == Some(&"(") && !words[i + 3..].contains(&")"));
    let binding = words.contains(&"foreach") && !words.contains(&"in") && !words.contains(&")");
    match last {
        ":" => colon_slot(words, function_params),
        ">" if words.ends_with(&["-", ">"]) => {
            if words.starts_with(&["entry", "fn", "main"]) && words.ends_with(&[")", "-", ">"]) {
                Slot::Only(&["i32"])
            } else if words.contains(&"fn") && words.ends_with(&[")", "-", ">"]) {
                Slot::ReturnType
            } else if words.contains(&"enum") {
                Slot::IntegerType
            } else {
                Slot::Type
            }
        }
        "(" | "," if function_params || binding => Slot::Name,
        "fn" if words.ends_with(&["entry", "fn"]) => Slot::Only(&["main"]),
        "impl" => Slot::Nominal,
        "," if words.contains(&"impl") => Slot::Nominal,
        "const" if words.ends_with(&[":", "const"]) => Slot::Only(&["ref"]),
        "local" | "global" | "fn" | "class" | "enum" | "interface" | "module" | "label"
        | "const" | "goto" => Slot::Name,
        "native" => Slot::Only(&["include"]),
        "flags" => Slot::Only(&["enum"]),
        "partial" => Slot::Only(&["class"]),
        "entry" | "async" | "generator" => Slot::Only(&["fn"]),
        "static" => Slot::Only(&["fn", "async"]),
        "override" => Slot::Only(&["fn", "const"]),
        "spawn" => Slot::Call,
        "await" => Slot::Await,
        "ref" | "multiple" if words.contains(&":") && !words.contains(&"=") => Slot::Type,
        x if CONTAINERS.contains(&x) && words.contains(&":") && !words.contains(&"=") => Slot::Type,
        "=" | "(" | "[" | "," | "return" | "and" | "or" | "not" | "in" | "case" | "?" | "+"
        | "-" | "*" | "/" | "%" | ">" | "<" | "!" | "&" | "|" | "^" | "~" => Slot::Value,
        id if binding && name(id) && words.contains(&"(") => Slot::Only(&["in"]),
        id if (name(id) || matches!(id, ")" | "]"))
            && (words.contains(&"=")
                || words.contains(&"return")
                || words
                    .iter()
                    .any(|w| matches!(*w, "if" | "while" | "elseif"))
                    && !words.ends_with(&[")"])) =>
        {
            Slot::Logical
        }
        _ => Slot::Name,
    }
}

impl Site {
    fn at(text: &Rope, start: usize) -> Self {
        // A partial identifier is never part of the context. Limit work on
        // minified lines and only read the current unfinished statement.
        let row = text.offset_to_point(start).row;
        let mut begin = text.line_start_offset(row).max(start.saturating_sub(1024));
        while !text.is_char_boundary(begin) {
            begin += 1;
        }
        let line = text.slice(begin..start).to_string();
        let mut words = Vec::new();
        for token in tokens(&line) {
            if token == ";" {
                words.clear();
            } else {
                words.push(token);
            }
        }
        let slot = position(&words);
        let expected = match &words[..] {
            [.., ":", ty, "="] if name(ty) => *ty,
            [.., "if" | "elseif" | "while", "("] | [.., "if" | "while", ":", _, "("] => "bool",
            _ => "",
        };
        Self {
            flow: Flow::default(),
            slot,
            expected: expected.into(),
            argument_name: String::new(),
            nearby: Vec::new(),
            pending: Vec::new(),
            tip: None,
        }
    }

    pub(super) fn enabled(&self, auto: bool, empty: bool, new_line: bool) -> bool {
        self.slot != Slot::Silent
            && (!auto
                || self.slot != Slot::Name
                    && (!empty
                        || new_line
                        || !matches!(
                            self.slot,
                            Slot::Statement | Slot::Declaration | Slot::Unknown
                        )))
    }

    // Small, stable categories for the editor's bounded completion history.
    pub(in crate::assist) fn context(&self) -> u8 {
        match self.slot {
            Slot::Declaration => 1,
            Slot::MemberDeclaration => 2,
            Slot::Statement => 3,
            Slot::Value if self.expected == "bool" => 4,
            Slot::Value if !self.argument_name.is_empty() => 5,
            Slot::Value => 6,
            Slot::Member => 7,
            Slot::MemberType | Slot::Nominal => 8,
            Slot::Type | Slot::ParameterType | Slot::IntegerType | Slot::ReturnType => 9,
            Slot::Call => 10,
            Slot::Await | Slot::Join => 11,
            Slot::Only(_) => 12,
            _ => 0,
        }
    }

    pub(in crate::assist) fn can_expand(&self, label: &str) -> bool {
        match self.slot {
            Slot::Statement => matches!(
                label,
                "if" | "while" | "for" | "switch" | "foreach" | "local" | "const" | "return"
            ),
            Slot::Declaration => matches!(
                label,
                "fn" | "entry" | "class" | "enum" | "interface" | "async" | "generator"
            ),
            Slot::MemberDeclaration => label == "fn",
            Slot::Only(words) => {
                !self.flow.interface
                    && words.contains(&label)
                    && matches!(
                        label,
                        "fn" | "main" | "class" | "enum" | "interface" | "async" | "generator"
                    )
            }
            _ => false,
        }
    }

    fn type_slot(&self) -> bool {
        matches!(
            self.slot,
            Slot::Type | Slot::ReturnType | Slot::ParameterType | Slot::IntegerType | Slot::Nominal
        )
    }

    fn keywords(&self) -> &'static [&'static str] {
        match self.slot {
            Slot::Declaration => DECLARATION,
            Slot::Statement | Slot::Unknown => STATEMENT,
            Slot::Value => VALUE,
            Slot::Call | Slot::Join => &[],
            Slot::Await => &["all"],
            Slot::Only(words) => words,
            Slot::Nominal | Slot::IntegerType => &[],
            Slot::ParameterType => &["ref", "const", "multiple"],
            Slot::Logical => &["and", "or"],
            Slot::MemberDeclaration => &[
                "fn", "const", "static", "local", "override", "abstract", "create", "destroy",
            ],
            Slot::Type | Slot::ReturnType => &["ref", "const"],
            Slot::Name | Slot::Silent | Slot::Member | Slot::MemberType => &[],
        }
    }

    pub(super) fn supplement(&self, entries: &mut Vec<Candidate>) {
        if matches!(self.slot, Slot::Member | Slot::MemberType) {
            return;
        }
        let mut add = |label: &str| {
            let kind = if label == "main" {
                K::FUNCTION
            } else {
                K::KEYWORD
            };
            entries.push(Candidate::new(label, kind, None));
        };
        if self.slot == Slot::Unknown {
            for word in DECLARATION {
                add(word);
            }
        }
        for word in self.keywords() {
            add(word);
        }
        if self.type_slot() || self.slot == Slot::Value {
            for ty in syntax::PRIMITIVES {
                add(ty);
            }
        }
        if self.type_slot() {
            for ty in CONTAINERS {
                add(ty);
            }
            if self.slot == Slot::ReturnType {
                add("void");
            }
        }
        if matches!(self.slot, Slot::Statement | Slot::Value) {
            // The standard streams and arithmetic modules are usable without
            // a project import. Core supplies the rest of the module catalog.
            for module in ["io", "math", "bits"] {
                entries.push(Candidate::new(module, K::MODULE, None));
            }
        }
        // Some incomplete snapshots give valid module names but omit all
        // local operation handles. Keep the ones still visible at this site.
        for handle in &self.pending {
            if !entries.iter().any(|v| v.label == *handle) {
                entries.push(Candidate::new(handle, K::VARIABLE, None));
            }
        }
        if self.slot == Slot::Statement {
            entries.push(Candidate::new(
                "assert",
                K::FUNCTION,
                Some("assert(condition: bool)".into()),
            ));
        }
    }

    // A match is a ranking hint only, never an implicit conversion or a
    // reason to discard a user expression that could continue with operators.
    pub(super) fn sortable(&self, entries: &mut Vec<Candidate>) {
        entries.retain_mut(|item| {
            if let Some(weight) = self.order(item) {
                let label = item.label.as_str();
                // Preserve compiler kinds for user-defined symbols whose
                // names coincide with contextual words.
                if item.kind == Some(K::KEYWORD)
                    && (syntax::PRIMITIVES.contains(&label)
                        || CONTAINERS.contains(&label)
                        || label == "void")
                {
                    item.kind = Some(K::STRUCT);
                    item.search_only = self.slot == Slot::Value;
                }
                let mut tie = 0;
                if matches!(item.kind, Some(K::VARIABLE | K::CONSTANT)) {
                    tie = self
                        .nearby
                        .iter()
                        .position(|id| id == label)
                        .map_or(5, |i| 1 + i as u8);
                    if label == self.argument_name {
                        tie = 0;
                    }
                }
                item.weight = weight * 6 + tie;
                true
            } else {
                false
            }
        });
    }

    fn order(&self, item: &Candidate) -> Option<u8> {
        let label = item.label.as_str();
        if label == "_" {
            return None;
        }
        let kind = item.kind.unwrap_or(K::VARIABLE);
        let ty = matches!(
            kind,
            K::CLASS | K::STRUCT | K::ENUM | K::INTERFACE | K::TYPE_PARAMETER
        );
        let module = kind == K::MODULE;
        let kw = kind == K::KEYWORD;
        let function = matches!(kind, K::FUNCTION | K::METHOD);
        let primitive = syntax::PRIMITIVES.contains(&label);
        if self.slot == Slot::MemberType {
            return ty.then_some(0);
        }
        if self.slot == Slot::Member {
            return (!kw).then_some(if ty { 2 } else { u8::from(function) });
        }
        if kw && !self.flow.allows(label) {
            return None;
        }
        if let Slot::Only(words) = self.slot {
            return words.iter().position(|&s| s == label).map(|i| i as u8);
        }
        if function && label == "main" {
            return None;
        }
        if self.slot == Slot::Logical {
            return matches!(label, "and" | "or").then_some(0);
        }
        if self.slot == Slot::IntegerType {
            return (primitive && label.starts_with(['i', 'u']))
                .then_some(u8::from(label != "i32"));
        }
        if self.slot == Slot::Nominal {
            return (ty || module).then_some(u8::from(module));
        }
        if self.type_slot() {
            return match label {
                "i32" => Some(0),
                "void" if self.slot == Slot::ReturnType => Some(1),
                _ if ty => Some(2),
                "string" => Some(3),
                "bool" => Some(4),
                "f64" => Some(5),
                "ref" if self.slot == Slot::ParameterType => Some(6),
                _ if primitive => Some(7),
                _ if CONTAINERS.contains(&label) || self.keywords().contains(&label) => Some(8),
                _ if module => Some(9),
                _ => None,
            };
        }
        if matches!(self.slot, Slot::Call | Slot::Await | Slot::Join) {
            if self.slot != Slot::Call && self.pending.iter().any(|id| id == label) {
                return Some(0);
            }
            if module {
                return Some(4);
            }
            if self.slot == Slot::Await && label == "all" {
                return Some(2);
            }
            if function && label != "main" && label != "assert" {
                let detail = item.detail.as_deref().unwrap_or_default();
                // An ordinary free function can be spawned, but its value
                // cannot be awaited directly. Borrowing requires a direct await.
                if detail.starts_with("generator fn ")
                    || self.slot != Slot::Await
                        && (detail.contains(": ref ") || detail.contains(": const ref "))
                {
                    return None;
                }
                if detail.starts_with("async fn ") {
                    return Some(1);
                }
                if detail.starts_with("fn ") {
                    return (self.slot == Slot::Call).then_some(2);
                }
                return Some(3);
            }
            return None;
        }
        if item.operation {
            return None;
        }
        if self.slot == Slot::Value {
            if kw && !VALUE.contains(&label) && !primitive {
                return None;
            }
            let exact = !self.expected.is_empty()
                && member::result_type(item)
                    .is_some_and(|ty| member::plain(ty) == member::plain(&self.expected));
            return Some(if exact {
                u8::from(function)
            } else if self.expected == "bool" && matches!(label, "true" | "false") {
                2
            } else if primitive && kw {
                8
            } else if module || ty {
                6
            } else if kw {
                5
            } else {
                3 + u8::from(function)
            });
        }
        if self.slot == Slot::Statement && self.flow.first_case {
            return match label {
                "case" => Some(0),
                "default" => Some(1),
                "switch" => Some(2),
                _ => None,
            };
        }
        if kw && let Some(pos) = self.keywords().iter().position(|w| *w == label) {
            if self.slot == Slot::Statement && matches!(label, "case" | "else" | "elseif" | "self")
            {
                return Some(1);
            }
            return Some(if pos < 3 { 1 } else { 3 });
        }
        if self.slot == Slot::MemberDeclaration || self.slot == Slot::Declaration && !kw {
            return None;
        }
        // Known words for other slots should not crowd out visible symbols.
        // Leave previously unknown words from a newer Core searchable.
        if self.slot == Slot::Unknown && kw && DECLARATION.contains(&label) {
            return Some(3);
        }
        if kw
            && (primitive
                || CONTAINERS.contains(&label)
                || DECLARATION.contains(&label)
                || STATEMENT.contains(&label)
                || VALUE.contains(&label)
                || matches!(
                    label,
                    "null"
                        | "end"
                        | "void"
                        | "in"
                        | "and"
                        | "or"
                        | "all"
                        | "impl"
                        | "multiple"
                        | "override"
                        | "create"
                        | "destroy"
                ))
        {
            return None;
        }
        Some(if kw {
            5
        } else if ty {
            4
        } else if module {
            3
        } else {
            2
        })
    }
}

// This index exists for one word, on a background executor. Keep only visible
// locals of the active routine and declarations that can be named without a
// receiver. Resolve other files, overloads and more complex scopes in Core.
const BUDGET: usize = 128;
const TOKEN_LIMIT: usize = 12288;

fn declaration(label: &str, ty: &str, kind: K) -> Candidate {
    let detail = (!ty.is_empty()).then(|| format!("{label}: {ty}"));
    Candidate::new(label, kind, detail)
}

// A short type spelling is enough for ranking. Preserve qualifiers and
// array suffixes so a Book[] or other.Book never looks like a local Book.
fn written_type(words: &[&str]) -> Option<String> {
    type_prefix(words).map(|(ty, _)| ty)
}

fn type_prefix<'a>(words: &'a [&'a str]) -> Option<(String, &'a [&'a str])> {
    let mut ty = String::new();
    let mut tail = words;
    while let [word @ ("const" | "ref" | "multiple"), rest @ ..] = tail {
        if ty.len() > 24 {
            return None;
        }
        ty.push_str(word);
        ty.push(' ');
        tail = rest;
    }
    if let [container, atom, ..] = tail
        && CONTAINERS.contains(container)
        && name(atom)
        && (syntax::PRIMITIVES.contains(atom) || syntax::is_block_name(atom))
    {
        ty.push_str(container);
        ty.push(' ');
        tail = &tail[1..];
        if container.ends_with("map") {
            let [key, "-", ">", rest @ ..] = tail else {
                return None;
            };
            ty.push_str(key);
            ty.push_str(" -> ");
            tail = rest;
        }
    }
    let [id, rest @ ..] = tail else { return None };
    if !name(id) {
        return None;
    }
    ty.push_str(id);
    tail = rest;
    if let [".", id, rest @ ..] = tail
        && name(id)
    {
        ty.push('.');
        ty.push_str(id);
        tail = rest;
    }
    if let ["[", "]", rest @ ..] = tail {
        ty.push_str("[]");
        tail = rest;
    } else if let ["[", size, "]", rest @ ..] = tail
        && size.len() < 32
    {
        ty.push('[');
        ty.push_str(size);
        ty.push(']');
        tail = rest;
    } else if matches!(tail.first(), Some(&"[" | &"<")) {
        return None;
    }
    (ty.len() <= 256).then_some((ty, tail))
}

fn local_scope<'a>(
    words: &'a [&'a str],
    entries: &mut Vec<Candidate>,
    flow: &mut Flow,
    implicit: &mut Vec<(usize, &'a [&'a str])>,
) -> (bool, &'a str, String) {
    let mut function = "";
    let mut owner = "";
    let mut interface = false;
    let mut result = String::new();
    let mut scopes = Vec::new();
    let mut parameters = false;
    for (i, &word) in words.iter().enumerate() {
        let rest = &words[i + 1..];
        if function.is_empty() {
            if matches!(word, "class" | "interface")
                && let [id, ..] = rest
                && name(id)
            {
                owner = id;
                interface = word == "interface";
            } else if word == owner && rest.first() == Some(&"end") {
                owner = "";
                interface = false;
            }
        }
        if function.is_empty()
            && (word == "fn" || !owner.is_empty() && matches!(word, "create" | "destroy"))
            && let [id, "(", ..] = rest
        {
            let modifiers = &words[i.saturating_sub(3)..i];
            // Interface and abstract signatures have no statement scope.
            if interface
                || modifiers.ends_with(&["abstract"])
                || modifiers.ends_with(&["abstract", "const"])
            {
                continue;
            }
            function = id;
            let asynchronous =
                modifiers.last() == Some(&"async") || *id == "main" && modifiers.contains(&"entry");
            *flow = Flow {
                known: true,
                can_await: asynchronous,
                generator: modifiers.last() == Some(&"generator"),
                receiver: !owner.is_empty() && !modifiers.contains(&"static"),
                read_only: modifiers.contains(&"const"),
                ..Flow::default()
            };
            result.clear();
            parameters = true;
            scopes.clear();
            entries.clear();
            implicit.clear();
            continue;
        }
        if function.is_empty() {
            continue;
        }
        if word == function && rest.first() == Some(&"end") {
            function = "";
            scopes.clear();
            *flow = Flow::default();
            entries.clear();
            implicit.clear();
            result.clear();
            continue;
        }
        if parameters && word == ")" {
            parameters = false;
            if let ["-", ">", ty @ ..] = rest {
                result = written_type(ty).unwrap_or_default();
            }
        }
        if syntax::control(word) {
            let after_name = match rest {
                [":", _, tail @ ..] => tail,
                _ => rest,
            };
            match after_name.first() {
                Some(&"(") => {
                    scopes.push(Block {
                        name: word,
                        start: entries.len(),
                        arm: "",
                    });
                    if entries.len() + 2 <= BUDGET {
                        match (word, &after_name[1..]) {
                            ("for", [id, ":", ty, "=", ..]) if name(id) && name(ty) => {
                                entries.push(declaration(id, ty, K::VARIABLE))
                            }
                            ("foreach", [id, "in", ..]) if name(id) => {
                                implicit.push((entries.len(), &after_name[2..]));
                                entries.push(declaration(id, "", K::VARIABLE))
                            }
                            ("foreach", [key, ",", id, "in", ..]) if name(key) && name(id) => {
                                implicit.push((entries.len(), &after_name[2..]));
                                entries.push(declaration(key, "", K::VARIABLE));
                                implicit.push((entries.len(), &after_name[4..]));
                                entries.push(declaration(id, "", K::VARIABLE));
                            }
                            _ => {}
                        }
                    }
                }
                Some(&"end") => {
                    if let Some(scope) = scopes.pop() {
                        entries.truncate(scope.start);
                        implicit.truncate(implicit.partition_point(|(i, _)| *i < scope.start));
                    }
                }
                _ => {}
            }
        }
        if matches!(word, "else" | "elseif" | "case" | "default")
            && let Some(scope) = scopes.last_mut()
        {
            entries.truncate(scope.start);
            implicit.truncate(implicit.partition_point(|(i, _)| *i < scope.start));
            scope.arm = word;
        }
        if entries.len() >= BUDGET {
            continue;
        }
        if parameters && matches!(word, "(" | ",") {
            if let [id, ":", tail @ ..] = rest
                && name(id)
                && let Some(ty) = written_type(tail)
            {
                entries.push(declaration(id, &ty, K::VARIABLE));
            }
        } else if matches!(word, "local" | "const")
            && let [id, tail @ ..] = rest
            && name(id)
            && (tail.iter().take(256).any(|t| *t == ";")
                || matches!(tail, [":", _, value, "end", ..] if value == id))
        {
            let ty = match tail {
                [":", rest @ ..] => written_type(rest),
                ["=", ..] => None,
                _ => continue,
            };
            let kind = if word == "const" {
                K::CONSTANT
            } else {
                K::VARIABLE
            };
            let mut local = declaration(id, ty.as_deref().unwrap_or(""), kind);
            local.operation = tail.starts_with(&["=", "spawn"]);
            if word == "local" && tail.first() == Some(&"=") && !local.operation {
                implicit.push((entries.len(), tail));
            }
            entries.push(local);
        }
    }
    flow.binding = matches!(words, [.., "local", id, "="] if name(id));
    flow.interface = interface;
    flow.parameters = parameters;
    flow.looping = scopes
        .iter()
        .any(|s| matches!(s.name, "while" | "for" | "foreach"));
    flow.switching = scopes.iter().any(|s| s.name == "switch");
    if let Some(inner) = scopes.last() {
        flow.branch = inner.name == "if" && inner.arm != "else";
        flow.clause = inner.name == "switch" && inner.arm != "default";
        flow.first_case = flow.clause && inner.arm.is_empty();
    }
    (!function.is_empty(), owner, result)
}

// Retain the argument names and the written return type rather than a
// guessed declaration when the semantic snapshot is still being rebuilt.
fn function_candidate(id: &str, rest: &[&str], modifier: &str) -> Candidate {
    let mut label = format!("{modifier}fn {id}(");
    let mut previous = "(";
    for (i, &token) in rest.iter().enumerate().skip(2).take(128) {
        if label.len() + token.len() > 480 || matches!(token, ";" | "=" | "fn" | "end") {
            break;
        }
        if name(token) && name(previous) {
            label.push(' ');
        }
        label.push_str(token);
        if matches!(token, ":" | ",") {
            label.push(' ');
        }
        if token == ")" {
            if let ["-", ">", tail @ ..] = &rest[i + 1..]
                && let Some(ty) = written_type(tail)
                && label.len() + ty.len() <= 508
            {
                label.push_str(" -> ");
                label.push_str(&ty);
            }
            return Candidate::new(id, K::FUNCTION, Some(label));
        }
        previous = token;
    }
    Candidate::new(id, K::FUNCTION, None)
}

fn argument(words: &[&str]) -> Option<(usize, usize, bool)> {
    let mut depth = 0usize;
    let mut active = 0usize;
    for (i, token) in words.iter().enumerate().rev().take(512) {
        match *token {
            ")" | "]" | "}" => depth += 1,
            "(" | "[" | "{" if depth > 0 => depth -= 1,
            "," if depth == 0 => active += 1,
            "(" if i > 0 => {
                let call = words[i - 1];
                if !name(call)
                    || i > 1 && matches!(words[i - 2], "fn" | ":")
                    || syntax::control(call)
                {
                    return None;
                }
                return Some((
                    i - 1,
                    active,
                    call == "all" && i > 1 && words[i - 2] == "await",
                ));
            }
            ";" | "[" | "{" => break,
            _ => {}
        }
    }
    None
}

fn call_tip(
    site: &mut Site,
    words: &[&str],
    entries: &[Candidate],
    lookup: &mut member::Lookup<'_>,
) {
    use super::super::signature::{Help, Signature};

    let Some((at, active, join)) = argument(words) else {
        return;
    };
    if join {
        site.slot = Slot::Join;
        return;
    }
    let id = words[at];
    let methods;
    let entries = if let [receiver @ .., "."] = &words[..at] {
        methods = lookup.suggest(receiver, entries, None);
        &methods[..]
    } else {
        entries
    };
    let choices = entries
        .iter()
        .filter(|entry| matches!(entry.kind, Some(K::FUNCTION | K::METHOD)) && entry.label == id)
        .filter_map(|item| {
            let label = item.detail.clone()?;
            Some(Signature::preview(label, active))
        })
        .take(32)
        .collect::<Vec<_>>();
    if !choices.is_empty() {
        // Multiple overloads can still agree on the active argument's
        // type. Never rank against an arbitrary overload if they disagree.
        let mut params = choices.iter().filter_map(|choice| {
            choice
                .label
                .get(choice.highlight.clone()?)?
                .split_once(": ")
        });
        if let Some((param, ty)) = params.next() {
            let mut same_name = true;
            if params.all(|(name, other)| {
                same_name &= param == name;
                other == ty
            }) {
                if site.expected.is_empty() {
                    site.expected = ty.strip_prefix("multiple ").unwrap_or(ty).to_owned();
                }
                if same_name {
                    site.argument_name = param.trim().to_owned();
                }
            }
        }
        site.tip = Some((
            active,
            Help {
                choices,
                selected: 0,
                resolved: false,
            },
        ));
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Declarations {
    All,
    Exports,
    Types,
}

fn declarations(words: &[&str], entries: &mut Vec<Candidate>, mode: Declarations) {
    let mut owner = "";
    let mut function = "";
    for (i, &word) in words.iter().enumerate() {
        if entries.len() >= BUDGET + 48 {
            break;
        }
        let rest = &words[i + 1..];
        if !function.is_empty() {
            if word == function && rest.first() == Some(&"end") {
                function = "";
            }
            continue;
        }
        if !owner.is_empty() {
            // Lifecycle routines and their class share the same end marker.
            if matches!(word, "create" | "destroy") && rest.starts_with(&[owner, "("]) {
                function = owner;
            } else if word == owner && rest.first() == Some(&"end") {
                owner = "";
            }
            continue;
        }
        let Some(&id) = rest.first().filter(|id| name(id)) else {
            continue;
        };
        let item = match word {
            "fn" if rest.get(1) == Some(&"(") => {
                function = id;
                if id == "main" || mode == Declarations::Types {
                    continue;
                }
                let modifier = match i.checked_sub(1).map(|prev| words[prev]) {
                    Some("async") => "async ",
                    Some("generator") => "generator ",
                    _ => "",
                };
                function_candidate(id, rest, modifier)
            }
            "class" | "interface" | "enum" => {
                owner = id;
                let kind = match word {
                    "class" => K::CLASS,
                    "enum" => K::ENUM,
                    _ => K::INTERFACE,
                };
                Candidate::new(id, kind, None)
            }
            "include" if rest.get(1) == Some(&";") => Candidate::new(id, K::MODULE, None),
            "global" | "local" | "const"
                if mode != Declarations::Types && rest.get(1) == Some(&":") =>
            {
                let kind = if word == "const" {
                    K::CONSTANT
                } else {
                    K::VARIABLE
                };
                declaration(id, written_type(&rest[2..]).as_deref().unwrap_or(""), kind)
            }
            _ => continue,
        };
        if mode != Declarations::Exports
            || word == "global"
            || matches!(word, "fn" | "class" | "interface" | "enum")
                && words[..i]
                    .iter()
                    .rev()
                    .skip_while(|word| {
                        matches!(
                            **word,
                            "const"
                                | "static"
                                | "partial"
                                | "abstract"
                                | "async"
                                | "generator"
                                | "flags"
                        )
                    })
                    .next()
                    == Some(&"global")
        {
            entries.push(item);
        }
    }
}

// A spawned handle can be used once. On incomplete text, track simple
// local declarations and direct operands, leaving full flow analysis to Core.
fn pending_handles(words: &[&str], visible: &[Candidate]) -> Vec<String> {
    let mut handles = std::collections::HashSet::<&str>::new();
    let body = words.rsplit(|&w| w == "fn").next().unwrap_or_default();
    for (i, word) in body.iter().enumerate() {
        let tail = &body[i + 1..];
        if *word == "local"
            && let [id, "=", "spawn", ..] = tail
            && name(id)
            && handles.len() < BUDGET
        {
            handles.insert(*id);
        } else if !handles.is_empty() && i != 0 && matches!(body[i - 1], "await" | "(" | ",") {
            handles.remove(*word);
        }
    }
    visible
        .iter()
        .filter(|v| v.operation && handles.contains(v.label.as_str()))
        .map(|v| v.label.clone())
        .collect()
}

pub(super) fn prepare(text: Rope, start: usize, sibling: Option<Rope>) -> (Site, Vec<Candidate>) {
    let mut entries = Vec::new();
    let mut site = Site::at(&text, start);
    // Only a bounded prefix and lookahead are copied. In a large document
    // keep the neighborhood of the caret instead of dropping local hints.
    let large = text.len() > crate::highlight::LIMIT;
    let mut begin = if large {
        start.saturating_sub(48 * 1024)
    } else {
        0
    };
    let mut end = if large {
        text.len().min(start + 16 * 1024)
    } else {
        text.len()
    };
    while !text.is_char_boundary(begin) {
        begin += 1;
    }
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let source: std::borrow::Cow<'_, str> = text.slice(begin..end).into();
    let start = start - begin;
    let mut scan = syntax::tokens(&source).peekable();
    let mut words = Vec::new();
    let mut truncated = begin > 0;
    while let Some((span, kind)) = scan.next_if(|(span, _)| span.start < start) {
        if matches!(kind, Kind::Comment | Kind::String | Kind::Number)
            && (span.end > start
                || span.end == start
                    && matches!(kind, Kind::Comment)
                    && !source[span.clone()].ends_with("*/"))
        {
            site.slot = Slot::Silent;
            return (site, entries);
        }
        if kind == Kind::Comment {
            continue;
        }
        if words.len() == TOKEN_LIMIT {
            words.drain(..TOKEN_LIMIT / 2);
            truncated = true;
        }
        words.push(&source[span]);
    }
    let split = words.len();
    words.extend(
        scan.filter(|(_, k)| *k != Kind::Comment)
            .take(TOKEN_LIMIT - split)
            .map(|(span, _)| &source[span]),
    );
    let all = &words[..];
    let words = &all[..split];
    let mut implicit = Vec::new();
    let (inside, owner, result) = local_scope(words, &mut entries, &mut site.flow, &mut implicit);
    // Keep the unfinished declaration across line breaks as well as the
    // current line. A new parameter name should never open a statement list.
    let recent = &words[words.len().saturating_sub(96)..];
    let tail = recent
        .rsplit(|w| matches!(*w, ";" | "end"))
        .next()
        .unwrap_or_default();
    let continuation = position(tail);
    if site.slot == Slot::Declaration {
        site.slot = match continuation {
            Slot::Type
            | Slot::ParameterType
            | Slot::IntegerType
            | Slot::ReturnType
            | Slot::Nominal
            | Slot::Await
            | Slot::Call
            | Slot::Only(_) => continuation,
            Slot::Value if !tail.ends_with(&["case"]) => Slot::Value,
            _ if site.flow.parameters
                || matches!(tail, [.., "local" | "fn" | "class" | "label" | "goto"])
                || matches!(tail, [.., "foreach", "("] | [.., "foreach", ":", _, "("]) =>
            {
                Slot::Name
            }
            _ if inside => Slot::Statement,
            _ if site.flow.interface => Slot::Only(&["fn", "const"]),
            _ if !owner.is_empty() => Slot::MemberDeclaration,
            _ if truncated => Slot::Unknown,
            _ => Slot::Declaration,
        };
        if let [.., ":", ty, "="] = tail
            && name(ty)
        {
            site.expected = ty.to_string();
        }
    } else if matches!(
        site.slot,
        Slot::Name | Slot::Value | Slot::Type | Slot::ReturnType
    ) && matches!(
        continuation,
        Slot::ParameterType | Slot::ReturnType | Slot::Only(_)
    ) {
        site.slot = continuation;
    }
    if site.slot == Slot::Name {
        site.slot = match words.last().copied() {
            Some("yield") if site.flow.generator => Slot::Value,
            Some("abstract") if !inside && !owner.is_empty() => Slot::Only(&["fn", "const"]),
            Some("abstract") if !inside => Slot::Only(&["class", "partial"]),
            Some("global") if !inside => Slot::Only(&[
                "fn",
                "class",
                "interface",
                "enum",
                "flags",
                "async",
                "generator",
                "abstract",
                "partial",
                "static",
                "const",
            ]),
            Some("local") if !inside && !owner.is_empty() => {
                Slot::Only(&["fn", "const", "override", "abstract", "static"])
            }
            Some("local") if !inside && !truncated => {
                Slot::Only(&["fn", "async", "generator", "static", "const"])
            }
            Some("const") if !inside && !truncated => Slot::Only(&["fn"]),
            _ => Slot::Name,
        };
    }
    if matches!(words.last(), Some(&"return"))
        || words.last() == Some(&"yield") && site.flow.generator
    {
        site.expected = result;
    }
    if words.last() == Some(&"=") && site.expected.is_empty() {
        let recent = &words[words.len().saturating_sub(12)..];
        // Only a complete type immediately before '=' belongs to this
        // initializer. An earlier 'if:check end' has no closing semicolon.
        if let Some(i) = recent.iter().rposition(|w| *w == ":")
            && let Some((ty, ["="])) = type_prefix(&recent[i + 1..])
        {
            site.expected = ty;
        }
    }
    // A type position cannot use value bindings or function signatures.
    // Still walk declaration boundaries and include types *after* the
    // cursor. Qualified names need the full receiver lookup below.
    let member_access = source[..start].ends_with('.');
    if site.type_slot() && !member_access {
        entries.clear();
        declarations(all, &mut entries, Declarations::Types);
        if site.slot == Slot::Nominal && !owner.is_empty() {
            entries.retain(|entry| entry.label != owner);
        }
        site.supplement(&mut entries);
        return (site, entries);
    }
    let local_count = entries.len();
    declarations(all, &mut entries, Declarations::All);
    if !implicit.is_empty() {
        let mut bindings = member::Lookup::new(all, owner, site.flow);
        for (index, source) in implicit {
            if let Some(ty) = bindings.binding(source, &entries) {
                let local = &mut entries[index];
                local.detail = Some(format!("{}: {ty}", local.label));
            }
        }
    }
    let mut lookup = member::Lookup::new(all, owner, site.flow);
    if site.expected.is_empty() && site.slot == Slot::Value {
        site.expected = match words {
            [.., "if" | "elseif" | "while", "("]
            | [.., "if" | "while", ":", _, "("]
            | [.., "and" | "or" | "not"]
            | [.., "&", "&"]
            | [.., "|", "|"] => "bool".into(),
            [
                target @ ..,
                "!" | "<" | ">" | "=" | "+" | "-" | "*" | "/" | "%",
                "=",
            ]
            | [target @ .., "=" | "<" | ">"] => {
                lookup.expected(target, &entries).unwrap_or_default()
            }
            _ => String::new(),
        };
    }
    if member_access {
        let before_receiver = &words[split.saturating_sub(66)..split.saturating_sub(2)];
        site.slot = position(
            before_receiver
                .rsplit(|&w| w == ";")
                .next()
                .unwrap_or_default(),
        );
        site.slot = if site.type_slot() {
            Slot::MemberType
        } else {
            Slot::Member
        };
        let [receiver @ .., "."] = words else {
            return (site, Vec::new());
        };
        let members = lookup.suggest(receiver, &entries, sibling);
        return (site, members);
    }
    if matches!(site.slot, Slot::Value | Slot::Statement) {
        // Preserve the same local ordering while applying delayed symbol
        // information. Keep the per-word metadata small even in a long scope.
        site.nearby = entries[..local_count]
            .iter()
            .rev()
            .filter(|e| !e.operation && e.label.len() <= 64)
            .take(4)
            .map(|e| e.label.clone())
            .collect();
    }
    if site.slot == Slot::Value {
        call_tip(&mut site, words, &entries, &mut lookup);
    }
    if matches!(site.slot, Slot::Await | Slot::Join) {
        site.pending = pending_handles(words, &entries);
    }
    site.supplement(&mut entries);
    (site, entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assist::provider::Word;

    fn choices(source: &str) -> Vec<String> {
        let start = source.find('|').unwrap();
        let doc = source.replacen('|', "", 1);
        let text = Rope::from(doc.as_str());
        let word = Word::at(&text, start).unwrap();
        let (site, mut entries) = prepare(text, word.bytes.start, None);
        if !site.enabled(true, word.prefix.is_empty(), true) {
            return Vec::new();
        }
        site.sortable(&mut entries);
        word.visible(&entries, true)
            .into_iter()
            .map(|i| i.label)
            .collect()
    }

    #[test]
    fn type_preview_keeps_modules_and_forward_types_without_value_signatures() {
        let source = concat!(
            "include catalog;\nglobal count:i32 = 1;\n",
            "fn compute(x:i32) -> i32\nreturn x;\ncompute end\n",
            "fn run()\nlocal other = compute(1);\nlocal n:|\nrun end\n",
            "class Later\nLater end\ninterface Named\nNamed end\nenum Status\nStatus end\n"
        );
        let items = choices(source);
        for expected in ["i32", "catalog", "Later", "Named", "Status"] {
            assert!(items.iter().any(|i| i == expected), "{expected} {items:?}");
        }
        assert!(
            !items
                .iter()
                .any(|i| matches!(i.as_str(), "compute" | "count" | "other"))
        );
    }

    #[test]
    fn type_positions_and_names_stay_distinct() {
        for fragment in [
            "local n:|",
            "local n: |",
            "fn run(item:|",
            "fn run(n:i32, label:|",
            "local label:|",
            "local x:map string -> |",
            "global count:|",
        ] {
            let actual = choices(&format!("class Book\nBook end\n{fragment}"));
            assert_eq!(
                actual.first().map(String::as_str),
                Some("i32"),
                "{fragment}"
            );
            assert!(actual.iter().any(|v| v == "Book"));
            assert!(actual.iter().any(|v| v == "string"));
            assert!(
                !actual
                    .iter()
                    .any(|v| matches!(v.as_str(), "return" | "void" | "fn"))
            );
        }
        for fragment in [
            "if:|",
            "while:rea|",
            "label:|",
            "local na|",
            "fn f(|",
            "fn fo|",
            "case a:|",
            "const v|",
        ] {
            assert!(choices(fragment).is_empty(), "{fragment}");
        }
        assert!(choices("fn run() -> |").iter().any(|v| v == "void"));
        assert_eq!(choices("local n:i|")[0], "i32");
        assert_eq!(choices("e|")[0], "entry");
    }

    #[test]
    fn active_scope_values_calls_and_target_type() {
        let head = concat!(
            "fn readCount() -> i32\nlocal hidden:i32 = 0; return hidden;\nreadCount end\n",
            "entry fn main() -> i32\nlocal unused:string = \"한글\";\nlocal count:i32 = 1;\n",
            "if:check (true)\nlocal inner:i32 = 3;\nif:check end\n",
            "// local fake:i32 = 0;\n"
        );
        for tail in ["local n:i32 = |", "return |", "count = |", "count += |"] {
            let actual = choices(&format!("{head}{tail}"));
            assert_eq!(&actual[..2], ["count", "readCount"], "{tail}: {actual:?}");
            assert!(
                !actual
                    .iter()
                    .any(|s| matches!(s.as_str(), "fake" | "hidden" | "inner" | "n" | "class"))
            );
        }
        let assign = format!("{head}local series:i32[] = ");
        let (site, _) = prepare(Rope::from(assign.as_str()), assign.len(), None);
        assert_eq!(site.expected, "i32[]");
        for tail in ["send(|", "send(0, |", "count + |"] {
            let actual = choices(&format!("{head}{tail}"));
            assert!(actual.iter().any(|v| v == "count"));
            assert!(actual.iter().any(|v| v == "readCount"));
        }
        assert!(choices(&format!("{head}|")).iter().any(|v| v == "return"));
        assert_eq!(choices(&format!("{head}return c|"))[0], "count");
    }

    #[test]
    fn explicit_generic_calls_never_guess_members_from_the_argument() {
        let code = concat!(
            "class Book\ntitle:string;\nBook end\n",
            "entry fn main() -> i32\nlocal book:Book;\n",
        );
        assert!(
            choices(&format!("{code}(book).|"))
                .iter()
                .any(|id| id == "title")
        );
        assert!(choices(&format!("{code}read<i32>(book).|")).is_empty());
    }

    #[test]
    fn details_and_argument_type_come_before_a_call() {
        let fragment = concat!(
            "fn ask(count:i32, label:string) -> bool\nreturn true;\nask end\n",
            "entry fn main() -> i32\nlocal books:i32 = 2;\nlocal text:string = \"책\";\nask(1, "
        );
        let rope = Rope::from(fragment);
        let (mut site, mut candidates) = prepare(rope, fragment.len(), None);
        let (active, help) = site.tip.take().unwrap();
        assert_eq!(active, 1);
        let sig = &help.choices[0];
        assert_eq!(sig.label, "fn ask(count: i32, label: string) -> bool");
        assert_eq!(&sig.label[sig.highlight.clone().unwrap()], "label: string");
        assert_eq!(site.expected, "string");
        site.sortable(&mut candidates);
        assert_eq!(choices(&format!("{fragment}|"))[0], "text");
    }

    #[test]
    fn contexts_follow_the_grammar_across_newlines() {
        let head = "fn square(v:i32) -> i32\nreturn v*v;\nsquare end\nentry fn main() -> i32\nlocal count:i32 = 1;\n";
        for tail in [
            "return count > 0 ? |",
            "return true ? count : |",
            "return\n    |",
            "local n:i32 =\n    |",
            "square(\n    |",
            "if:again (count == |",
        ] {
            let list = choices(&format!("{head}{tail}"));
            for value in ["count", "square"] {
                assert!(list.iter().any(|s| s == value), "{tail} {list:?}");
            }
            assert!(
                !list.iter().any(|s| s == "class" || s == "return"),
                "{tail}"
            );
        }
        for (input, word) in [
            ("flags |", "enum"),
            ("async |", "fn"),
            ("native |", "include"),
            ("local x:const |", "ref"),
            ("foreach (key, value |", "in"),
        ] {
            assert_eq!(choices(input), [word], "{input}");
        }
        let list = choices("class Data\n    |");
        assert!(list.iter().any(|s| s == "fn") && list.iter().any(|s| s == "create"));
        assert_eq!(choices("enum Format -> |").len(), 8);
        assert_eq!(choices("class Base\nBase end\nclass View:|"), ["Base"]);
        assert!(choices("fn load(items:|").iter().any(|s| s == "multiple"));
        assert!(choices("foreach (|").is_empty());
        assert!(
            choices("return ready |")
                .iter()
                .all(|v| matches!(v.as_str(), "or" | "and"))
        );
        let body = format!("{head}for:loop (index:i32=0; index<count; index+=1)\n");
        assert!(
            choices(&format!("{body}return |"))
                .iter()
                .any(|x| x == "index")
        );
        assert!(
            !choices(&format!("{body}for:loop end\nreturn |"))
                .iter()
                .any(|x| x == "index")
        );
    }

    #[test]
    fn declaration_modifiers_are_separate_from_local_names() {
        for (fragment, word) in [
            ("entry fn |", "main"),
            ("entry fn m|", "main"),
            ("entry fn main() -> |", "i32"),
            ("global async |", "fn"),
            ("global partial |", "class"),
            ("local f|", "fn"),
            ("override c|", "const"),
        ] {
            assert_eq!(
                choices(fragment).first().map(String::as_str),
                Some(word),
                "{fragment}"
            );
        }
        assert!(choices("fn work()\nlocal f|").is_empty());
        assert!(choices("global |").iter().any(|v| v == "async"));
        assert!(choices("global abstract |").iter().any(|v| v == "class"));
        assert_eq!(
            choices("interface Draw\nfn draw(x:i32);\n|"),
            ["fn", "const"]
        );
        let after = choices("interface Draw\nfn draw(x:i32);\nDraw end\n|");
        assert!(
            after.iter().any(|s| s == "entry") && !after.iter().any(|s| s == "return" || s == "x")
        );
        let body = choices("class Pen\ncreate Pen(size:i32)\nlocal n:i32 = |");
        assert!(body.iter().any(|s| s == "size") && body.iter().any(|s| s == "self"));
        let body = choices("generator fn values(n:i32) -> i32\nyield |");
        assert_eq!(body[0], "n");
    }

    #[test]
    fn task_positions_offer_async_functions_and_unconsumed_operations() {
        let head = concat!(
            "async fn worker(n:i32) -> i32\nyield;\nreturn n;\nworker end\n",
            "fn read() -> i32\nreturn 0;\nread end\n",
            "async fn borrow(n:ref i32) -> i32\nreturn n;\nborrow end\n",
            "generator fn stream() -> i32\nyield 1;\nstream end\n",
            "entry fn main() -> i32\nlocal count:i32 = 7;\n",
            "local past = spawn worker(1);\nlocal old:i32 = await past;\n",
            "local first = spawn worker(2);\nlocal second = spawn worker(3);\n"
        );
        assert_eq!(
            choices(&format!("{head}local next = spawn |")),
            ["worker", "read"]
        );
        let list = choices(&format!("{head}local x:i32 = await |"));
        assert_eq!(list, ["first", "second", "borrow", "worker", "all"]);
        for suffix in ["await all(first, |", "await all(\n first,\n |"] {
            assert_eq!(
                choices(&format!("{head}local x:i32[] = {suffix}")),
                ["second", "worker"]
            );
        }
        let list = choices(&format!(
            "{head}local x:i32[] = await all(first, second);\nlocal v:i32 = await |"
        ));
        assert_eq!(list, ["borrow", "worker", "all"]);
        let labels = choices(&format!("{head}local v:i32 = |"));
        assert!(labels.iter().any(|item| item == "read"));
        assert!(
            !labels
                .iter()
                .any(|item| matches!(item.as_str(), "first" | "second" | "past" | "spawn"))
        );
    }

    #[test]
    fn control_arms_and_execution_context() {
        let head = "include catalog;\nfn total(n:i32) -> i32\nlocal v:i32 = n;\n";
        let base = choices(&format!("{head}|"));
        for bad in [
            "else", "elseif", "case", "default", "yield", "break", "continue", "await", "null",
        ] {
            assert!(!base.iter().any(|w| w == bad), "{bad} {base:?}");
        }
        assert!(base.iter().any(|w| w == "catalog"));
        assert!(base.iter().any(|w| w == "io"));
        assert!(
            !choices(&format!("{head}return |"))
                .iter()
                .any(|w| matches!(w.as_str(), "self" | "spawn" | "await" | "null"))
        );
        let body = format!("{head}while:more (true)\n if:ok (v == 0)\n");
        let inside = choices(&format!("{body}|"));
        for keyword in ["else", "elseif", "continue", "break"] {
            assert!(inside.iter().any(|w| w == keyword), "{keyword} {inside:?}");
        }
        let last = choices(&format!("{body}else\n|"));
        assert!(!last.iter().any(|w| w.starts_with("else")));
        let switch = format!("{head}switch:amount (n)\n");
        assert_eq!(
            choices(&format!("{switch}|")),
            ["case", "default", "switch"]
        );
        let arm = choices(&format!("{switch}case 1:\n|"));
        assert!(arm.iter().any(|w| w == "case") && arm.iter().any(|w| w == "return"));
        assert!(!arm.iter().any(|w| matches!(w.as_str(), "label" | "break")));
        let last = choices(&format!("{switch}default:\n|"));
        assert!(
            !last
                .iter()
                .any(|w| matches!(w.as_str(), "case" | "default"))
        );
        let entry = "entry fn main() -> i32\n";
        assert!(
            choices(&format!("{entry}local p = |"))
                .iter()
                .any(|w| w == "spawn")
        );
        assert!(
            choices("async fn add() -> i32\ny|")
                .iter()
                .any(|w| w == "yield")
        );
    }

    #[test]
    fn bounded_window_retains_nearby_hints_and_skips_comments() {
        for prefix in ["// 한글 📚\n".repeat(17000), ";\n".repeat(TOKEN_LIMIT + 1)] {
            let code = format!(
                "{prefix}fn next(n:i32) -> i32\nreturn n+1;\nnext end\nentry fn main() -> i32\nlocal counter:i32 = 0;\n"
            );
            let list = choices(&format!("{code}return |"));
            assert_eq!(&list[..2], ["counter", "next"]);
            assert_eq!(choices(&format!("{code}local n:|"))[0], "i32");
            assert!(choices(&format!("{code}|")).iter().any(|w| w == "local"));
            for tail in [
                "// local n:|",
                "/* return | */",
                "local s:string = \"return |\";",
                "local s:string = r#\"return |\"#;",
            ] {
                assert!(choices(&format!("{code}{tail}")).is_empty(), "{tail}");
            }
        }
    }

    #[test]
    fn rank_argument_names_recent_locals_and_common_types() {
        let code = concat!(
            "fn open(source:string, title:string) -> bool\nreturn true;\nopen end\n",
            "entry fn main() -> i32\nlocal source:string = \"a\";\n",
            "local mostRecent:string = \"b\";\n"
        );
        assert_eq!(choices(&format!("{code}open(|"))[0], "source");
        let values = choices(&format!("{code}local name:string = |"));
        assert_eq!(&values[..2], ["mostRecent", "source"]);
        assert!(
            !values
                .iter()
                .any(|s| matches!(s.as_str(), "main" | "i8" | "u32"))
        );
        assert!(
            choices(&format!("{code}local n:i32 = i|"))
                .iter()
                .any(|s| s == "i32")
        );
        let types = choices(&format!("{code}local name:|"));
        assert_eq!(&types[..3], ["i32", "string", "bool"]);
        assert_eq!(choices(&format!("{code}if (|"))[0], "open");
        let text = Rope::from("local n:");
        let (site, mut entries) = prepare(text, "local n:".len(), None);
        site.sortable(&mut entries);
        assert_eq!(
            entries.iter().find(|v| v.label == "i32").unwrap().kind,
            Some(K::STRUCT)
        );
    }

    #[test]
    fn direct_members_preserve_receiver_scope_and_visibility() {
        let class = concat!(
            "class Book\ncount:i32;\nlocal serial:i32;\ncreate Book()\nBook end\n",
            "static fn empty() -> Book\nempty end\n",
            "fn write(amount:i32)\nlocal hidden:i32 = 0;\nwrite end\n",
            "local fn close()\nclose end\n",
            "const fn read() -> i32\nreturn self.count;\nread end\nBook end\n",
        );
        let code = format!("{class}fn show(b:Book, items:Book[], view:const ref Book)\n");
        assert_eq!(choices(&format!("{code}b.|")), ["count", "read", "write"]);
        assert_eq!(choices(&format!("{code}view.|")), ["count", "read"]);
        assert_eq!(choices(&format!("{code}Book.|")), ["empty"]);
        assert!(!choices(&format!("{code}wr|")).iter().any(|w| w == "write"));
        for expr in ["items.", "obj.b.", "missing."] {
            assert!(choices(&format!("{code}{expr}|")).is_empty());
        }
        assert_eq!(
            choices(&class.replace("return self.count;", "return self.|")),
            ["count", "serial", "read"]
        );
        assert_eq!(
            choices("enum Mode -> i32\nOn = 1, Off,\nMode end\nfn act()\nMode.|"),
            ["On", "Off"]
        );
    }

    #[test]
    fn open_module_preview_requires_import_and_global_visibility() {
        let exports = concat!(
            "module catalog;\nglobal fn borrowOne(n:i32) -> bool\n",
            "local hidden:i32 = 1;\nreturn true;\nborrowOne end\n",
            "local fn localOnly()\nlocalOnly end\n",
            "global class Book\nfield:i32;\nBook end\n",
            "class Internal\nInternal end\n"
        );
        let doc = "include catalog;\nentry fn main() -> i32\nlocal b:catalog.";
        let (site, mut entries) = prepare(Rope::from(doc), doc.len(), Some(Rope::from(exports)));
        site.sortable(&mut entries);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].label, "Book");
        for (head, module, count) in [
            ("include catalog;", exports, 2),
            ("include other;", exports, 0),
            (
                "include catalog;",
                "module different; global fn x()\nx end",
                0,
            ),
        ] {
            let doc = format!("{head}\nentry fn main() -> i32\ncatalog.");
            let (_, entries) = prepare(
                Rope::from(doc.as_str()),
                doc.len(),
                Some(Rope::from(module)),
            );
            assert_eq!(entries.len(), count, "{head} {entries:?}");
            assert!(
                entries
                    .iter()
                    .all(|entry| matches!(entry.label.as_str(), "borrowOne" | "Book"))
            );
        }
    }

    const SHELF: &str = concat!(
        "class Book\ntitle:string;\npages:i32;\n",
        "fn write(title:string)\nwrite end\nconst fn read() -> string\nreturn self.title;\nread end\nBook end\n",
        "class Shelf\nbooks:Book[];\nfavorite:Book;\n",
        "const fn pick(index:i32) -> Book\nreturn self.books[index];\npick end\nShelf end\n",
        "fn latest() -> Shelf\nlatest end\n"
    );

    #[test]
    fn bounded_postfix_chains_follow_call_field_and_index_types() {
        let code = format!(
            "{SHELF}fn edit(s:Shelf, view:const ref Shelf, queueOfBooks:queue Book, grid:matrix Book, byKey:map string -> Book)\n"
        );
        for expr in [
            "s.favorite",
            "s.books[0]",
            "s.pick(1)",
            "latest().pick(0)",
            "latest()\n  .books[at(1,2)]",
            "(s.favorite)",
            "grid[0,1]",
            "byKey[\"title\"]",
        ] {
            assert_eq!(
                choices(&format!("{code}{expr}.|")),
                ["pages", "title", "read", "write"],
                "{expr}"
            );
        }
        assert_eq!(
            choices(&format!("{code}view.books[0].|")),
            ["pages", "title", "read"]
        );
        for invalid in [
            "s.books",
            "s.books[]",
            "s.books[0,1]",
            "grid[0]",
            "queueOfBooks[0]",
            "s.missing()",
            "unknown().favorite",
        ] {
            assert!(
                choices(&format!("{code}{invalid}.|")).is_empty(),
                "{invalid}"
            );
        }
        let overloaded =
            format!("{SHELF}fn latest(id:i32) -> Book\nlatest end\nfn edit()\nlatest().|");
        assert!(choices(&overloaded).is_empty());
    }

    #[test]
    fn provisional_borrows_and_loop_bindings_keep_their_scope() {
        let code = format!(
            "{SHELF}fn edit(s:Shelf)\nlocal loan = ref(s.favorite);\nlocal preview = const ref(s.books[0]);\n"
        );
        for expr in [
            "loan.",
            "foreach (b in s.books)\nb.",
            "local x = latest();\nx.favorite.",
        ] {
            assert!(
                choices(&format!("{code}{expr}|"))
                    .iter()
                    .any(|w| w == "write"),
                "{expr}"
            );
        }
        for expr in ["preview.", "foreach:loop (b in const ref(s.books))\nb."] {
            assert_eq!(
                choices(&format!("{code}{expr}|")),
                ["pages", "title", "read"],
                "{expr}"
            );
        }
        for expr in ["ref(loan)", "ref(latest().favorite)", "ref(preview)"] {
            assert!(
                choices(&format!("{code}local r = {expr};\nr.|")).is_empty(),
                "{expr}"
            );
        }
        let escaped = format!("{code}foreach (b in s.books)\nlocal r = ref(b);\nforeach end\n");
        for expr in ["b.", "r."] {
            assert!(choices(&format!("{escaped}{expr}|")).is_empty(), "{expr}");
        }
    }

    #[test]
    fn projected_assignments_method_arguments_and_multiline_returns_use_the_expected_type() {
        let code = format!(
            "{SHELF}fn update(s:Shelf, title:string, count:i32, ready:bool)\n -> string\nlocal other:string = \"test\";\nlocal unused:u32 = 2;\n"
        );
        for (expr, expected) in [
            ("s.favorite.write(\n  ", "title"),
            ("s.pick(", "count"),
            ("s.books[0].pages += ", "count"),
            ("s.favorite.title =\n  ", "other"),
            ("if:ok (\n  ", "ready"),
            ("while (ready and\n  ", "ready"),
            ("return\n  ", "other"),
        ] {
            let values = choices(&format!("{code}{expr}|"));
            assert_eq!(
                values.first().map(String::as_str),
                Some(expected),
                "{expr} {values:?}"
            );
        }
    }

    #[test]
    fn declaration_templates_are_scoped_across_newlines() {
        let get = |s: &str| prepare(Rope::from(s), s.len(), None).0;
        for prefix in ["", "global ", "async ", "entry ", "class C\n"] {
            assert!(get(prefix).can_expand("fn"), "{prefix}");
            assert!(
                choices(&format!("{prefix}f|")).iter().any(|w| w == "fn"),
                "{prefix}"
            );
        }
        assert!(get("entry\n fn ").can_expand("main"));
        assert_eq!(choices("entry\n fn |"), ["main"]);
        assert!(choices("fn test(\n  |").is_empty());
        assert!(choices("fn test(\n  a:i32,\n |").is_empty());
        assert!(choices("fn test(\n  a:|").iter().any(|w| w == "multiple"));
        assert_eq!(choices("entry fn main()\n  -> |"), ["i32"]);
        let body = get("fn test()\n");
        assert!(body.can_expand("foreach"));
        assert!(!body.can_expand("fn"));
        assert!(!get("fn test()\nreturn ").can_expand("while"));
        assert_ne!(get("fn test()\nlocal x:").context(), body.context());
    }

    #[test]
    fn completion_probe() {
        let source = format!(
            "{}\nfn f(id:i32) -> i32\nlocal n:i32 = id;\nlocal result:i32 = |",
            "fn scale(n:i32) -> i32\nreturn n*2;\nscale end\n".repeat(150)
        );
        let mut samples = [0u128; 101];
        for value in &mut samples {
            let begin = std::time::Instant::now();
            let result = choices(&source);
            *value = begin.elapsed().as_micros();
            assert!(result.iter().any(|s| s == "n"));
            assert!(result.iter().any(|s| s == "id"));
        }
        samples.sort_unstable();
        println!(
            "prediction including Rope construction {} bytes median {} us p95 {} us",
            source.len(),
            samples[50],
            samples[95]
        );
    }
}
