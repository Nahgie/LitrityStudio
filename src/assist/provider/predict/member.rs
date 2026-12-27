//! Resolve a short postfix chain in the scan window. No filesystem lookup.
//! Inheritance, templates and ambiguous overload resolution stay with Core.
use super::{
    BUDGET, Candidate, Flow, K, Rope, TOKEN_LIMIT, declaration, declarations, function_candidate,
    name, tokens, written_type,
};

pub(super) fn result_type(candidate: &Candidate) -> Option<&str> {
    let detail = candidate.detail.as_deref()?;
    if matches!(candidate.kind, Some(K::FUNCTION | K::METHOD)) {
        detail
            .rsplit_once(')')?
            .1
            .trim()
            .strip_prefix("->")
            .map(str::trim)
    } else {
        detail.split_once(':').map(|(_, ty)| ty.trim())
    }
}

fn result(entries: &[Candidate], id: &str, call: bool) -> Option<Value> {
    let mut choices = entries.iter().filter(|e| {
        e.label == id
            && if call {
                matches!(e.kind, Some(K::FUNCTION | K::METHOD))
            } else {
                matches!(e.kind, Some(K::VARIABLE | K::CONSTANT | K::FIELD))
            }
    });
    let first = choices.next()?;
    let ty = result_type(first)?;
    if ty == "void" || ty.len() > 256 || choices.any(|e| result_type(e) != Some(ty)) {
        return None;
    }
    Some(Value {
        ty: plain(ty).to_owned(),
        read_only: first.kind == Some(K::CONSTANT) || ty.starts_with("const ref "),
        static_access: false,
        borrowable: !call,
    })
}

pub(super) fn plain(ty: &str) -> &str {
    ty.strip_prefix("const ref ")
        .or_else(|| ty.strip_prefix("ref "))
        .unwrap_or(ty)
}

fn element(ty: &str, dimensions: usize) -> Option<&str> {
    if dimensions == 2 {
        return ty.strip_prefix("matrix ");
    }
    if dimensions != 1 {
        return None;
    }
    if let Some((root, _)) = ty.strip_suffix(']').and_then(|ty| ty.rsplit_once('[')) {
        return Some(root);
    }
    if let Some((container, rest)) = ty.split_once(' ') {
        return match container {
            "list" | "deque" => Some(rest),
            "map" | "hashmap" | "treemap" => rest.split_once(" -> ").map(|(_, value)| value),
            _ => None,
        };
    }
    None
}

// Reverse just the final suffix. Nested index and call commas do not turn
// a single index into a two-dimensional matrix coordinate.
fn suffix(words: &[&str]) -> Option<(usize, usize)> {
    let mut depth = 0usize;
    let mut count = 1usize;
    for (i, &token) in words.iter().enumerate().rev().take(192) {
        match token {
            ")" | "]" => depth += 1,
            "(" | "[" if depth == 1 => return Some((i, count)),
            "(" | "[" => depth = depth.checked_sub(1)?,
            "," if depth == 1 => count += 1,
            ";" => break,
            _ => {}
        }
    }
    None
}

struct Value {
    ty: String,
    read_only: bool,
    static_access: bool,
    borrowable: bool,
}

pub(super) struct Lookup<'a> {
    words: &'a [&'a str],
    owner: &'a str,
    flow: Flow,
    scans: u8,
}

impl<'a> Lookup<'a> {
    pub(super) fn new(words: &'a [&'a str], owner: &'a str, flow: Flow) -> Self {
        Self {
            words,
            owner,
            flow,
            scans: 8,
        }
    }

    fn members(&mut self, value: &Value) -> Vec<Candidate> {
        if self.scans == 0 || !name(&value.ty) {
            return Vec::new();
        }
        self.scans -= 1;
        class_members(
            self.words,
            self.owner,
            &value.ty,
            value.static_access,
            value.read_only,
        )
    }

    fn resolve(&mut self, words: &[&str], entries: &[Candidate], depth: u8) -> Option<Value> {
        if depth == 0 {
            return None;
        }
        let last = *words.last()?;
        if last == "]" {
            let (open, count) = suffix(words)?;
            if words[open] != "[" || open + 2 > words.len() - 1 {
                return None;
            }
            let mut base = self.resolve(&words[..open], entries, depth - 1)?;
            base.borrowable &= !base
                .ty
                .split_once(' ')
                .is_some_and(|(kind, _)| kind.ends_with("map"));
            base.ty = element(&base.ty, count)?.to_owned();
            return Some(base);
        }
        let call = last == ")";
        let before = if call {
            let (open, _) = suffix(words)?;
            // Explicit generic calls need substitution by Core. They are
            // not grouping parentheses around the last argument.
            if words[open] != "(" || open > 0 && words[open - 1] == ">" {
                return None;
            }
            if open == 0 || !name(words[open - 1]) || matches!(words[open - 1], "return" | "yield")
            {
                return self.resolve(&words[open + 1..words.len() - 1], entries, depth - 1);
            }
            &words[..open]
        } else {
            words
        };
        let [prefix @ .., id] = before else {
            return None;
        };
        if !name(id) {
            return None;
        }
        if let [base @ .., "."] = prefix {
            let parent = self.resolve(base, entries, depth - 1)?;
            let mut value = result(&self.members(&parent), id, call)?;
            value.read_only |= !call && parent.read_only;
            value.borrowable &= parent.borrowable;
            return Some(value);
        }
        if *id == "self" && !call && self.flow.receiver {
            return Some(Value {
                ty: self.owner.into(),
                read_only: self.flow.read_only,
                static_access: false,
                borrowable: true,
            });
        }
        if let Some(value) = result(entries, id, call) {
            return Some(value);
        }
        // A type on its own can only start static access. A constructor
        // produces an instance. Do not invent a type for an unknown name.
        entries.iter().find(|v| {
            v.label == *id
                && (v.kind == Some(K::CLASS)
                    || !call && matches!(v.kind, Some(K::ENUM | K::INTERFACE)))
        })?;
        Some(Value {
            ty: (*id).into(),
            read_only: false,
            static_access: !call,
            borrowable: false,
        })
    }

    // Sources are the tokens immediately after a binding name. Defer
    // resolution until globals and later declarations have been collected.
    pub(super) fn binding(&mut self, source: &[&str], entries: &[Candidate]) -> Option<String> {
        let (source, iteration, key) = match source {
            ["=", tail @ ..] => (tail, false, false),
            ["in", tail @ ..] => (tail, true, false),
            [",", _, "in", tail @ ..] => (tail, true, true),
            _ => return None,
        };
        let mut depth = 0usize;
        let end = source.iter().take(128).position(|&w| match w {
            "(" | "[" => {
                depth += 1;
                false
            }
            ")" if iteration && depth == 0 => true,
            ")" | "]" => {
                depth = depth.saturating_sub(1);
                false
            }
            ";" => true,
            _ => false,
        })?;
        let (expr, qualifier) = match &source[..end] {
            ["const", "ref", "(", expr @ .., ")"] => (expr, "const ref "),
            ["ref", "(", expr @ .., ")"] => (expr, "ref "),
            expr => (expr, ""),
        };
        // A simple tentative expression is useful while its annotation is
        // being written. Never infer a binary result from its final operand.
        if expr
            .iter()
            .any(|w| matches!(*w, "+" | "-" | "*" | "/" | "=" | "?" | ":" | "and" | "or"))
        {
            return None;
        }
        let value = self.resolve(expr, entries, 6)?;
        if value.static_access || value.read_only && qualifier == "ref " {
            return None;
        }
        if !qualifier.is_empty() {
            // Only projections of existing references can be borrowed again.
            if !value.borrowable
                || matches!(expr,[id] if entries.iter().any(|item|
                item.label==*id && result_type(item).is_some_and(|ty|plain(ty)!=ty)))
            {
                return None;
            }
        }
        let ty = if iteration {
            if let Some((map, rest)) = value.ty.split_once(' ')
                && map.ends_with("map")
            {
                if !qualifier.is_empty() {
                    return None;
                }
                let (k, v) = rest.split_once(" -> ")?;
                if key { k } else { v }
            } else {
                if key {
                    return None;
                }
                value
                    .ty
                    .strip_prefix("matrix ")
                    .or_else(|| element(&value.ty, 1))?
            }
        } else {
            &value.ty
        };
        Some(format!("{qualifier}{ty}"))
    }

    pub(super) fn expected(&mut self, words: &[&str], entries: &[Candidate]) -> Option<String> {
        self.resolve(words, entries, 6)
            .filter(|v| !v.static_access)
            .map(|v| v.ty)
    }

    pub(super) fn suggest(
        &mut self,
        words: &[&str],
        entries: &[Candidate],
        sibling: Option<Rope>,
    ) -> Vec<Candidate> {
        if let [prefix @ .., receiver] = words
            && prefix.last() != Some(&".")
            && let Some(text) = sibling.filter(|text| text.len() <= 64 * 1024)
            && prefix.windows(3).any(|w| w == ["include", *receiver, ";"])
        {
            let mut out = Vec::new();
            let source = text.to_string();
            let exported: Vec<_> = tokens(&source).take(TOKEN_LIMIT).collect();
            if !exported.starts_with(&["module"])
                || exported.starts_with(&["module", *receiver, ";"])
            {
                declarations(&exported, &mut out, super::Declarations::Exports);
            }
            return out;
        }
        let Some(value) = self.resolve(words, entries, 6) else {
            return Vec::new();
        };
        self.members(&value)
    }
}

fn class_members(
    words: &[&str],
    owner: &str,
    target: &str,
    static_access: bool,
    read_only: bool,
) -> Vec<Candidate> {
    let mut out = Vec::new();
    // Visit a matching body only once, including same-file partial parts.
    let mut i = 0;
    while i + 1 < words.len() && out.len() < BUDGET {
        let kind = words[i];
        if words[i + 1] != target || !matches!(kind, "class" | "interface" | "enum") {
            i += 1;
            continue;
        }
        i += 2;
        if kind == "enum" {
            if static_access {
                variants(&words[i..], target, &mut out);
            }
            break;
        }
        while i + 1 < words.len() && out.len() < BUDGET {
            let word = words[i];
            if word == target && words[i + 1] == "end" {
                i += 2;
                break;
            }
            let rest = &words[i + 1..];
            let modifiers = &words[i.saturating_sub(3)..i];
            if matches!(word, "fn" | "create" | "destroy")
                && let [id, "(", ..] = rest
            {
                let private = modifiers.contains(&"local");
                let constant = modifiers.contains(&"const");
                let is_static = modifiers.contains(&"static");
                if word == "fn"
                    && name(id)
                    && is_static == static_access
                    && (!private || owner == target)
                    && (!read_only || constant)
                {
                    let modifier = if is_static {
                        "static "
                    } else if constant {
                        "const "
                    } else {
                        ""
                    };
                    let mut method = function_candidate(id, rest, modifier);
                    method.kind = Some(K::METHOD);
                    out.push(method);
                }
                // Skip parameters, local variables, and control annotations.
                if kind == "interface" || modifiers.contains(&"abstract") {
                    let Some(stop) = rest.iter().position(|w| *w == ";") else {
                        return out;
                    };
                    i += 2 + stop;
                } else {
                    let Some(stop) = rest.windows(2).position(|w| w == [*id, "end"]) else {
                        return out;
                    };
                    i += 3 + stop;
                }
                continue;
            }
            if !static_access
                && name(word)
                && rest[0] == ":"
                && (owner == target || !modifiers.ends_with(&["local"]))
                && let Some(ty) = written_type(&rest[1..])
            {
                out.push(declaration(word, &ty, K::FIELD));
            }
            i += 1;
        }
    }
    out
}

fn variants(words: &[&str], ty: &str, out: &mut Vec<Candidate>) {
    let ["-", ">", _, body @ ..] = words else {
        return;
    };
    let mut level = 0usize;
    for (i, &word) in body.iter().enumerate() {
        if out.len() >= BUDGET || word == ty && body.get(i + 1) == Some(&"end") {
            break;
        }
        if level == 0 && (i == 0 || body[i - 1] == ",") && name(word) {
            out.push(declaration(word, ty, K::ENUM_MEMBER));
        }
        match word {
            "(" | "[" | "{" => level += 1,
            ")" | "]" | "}" => level = level.saturating_sub(1),
            _ => {}
        }
    }
}
