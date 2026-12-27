mod predict;
use super::{Studio, wire, worker::Query};
use crate::{blocks, highlight::Hints};
use gpui_kit::{
    App, Focusable, Task, WeakEntity, Window,
    component::input::{DefinitionProvider, EditorState, HoverProvider, Rope},
};
use lsp_types::{
    CompletionItem, CompletionItemKind as K, CompletionTextEdit, Location, LocationLink, Range,
    TextEdit,
};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::rc::Rc;

struct Provider {
    studio: WeakEntity<Studio>,
    path: PathBuf,
}

pub(super) fn install(editor: &mut EditorState, studio: WeakEntity<Studio>, path: &Path) {
    let provider = Rc::new(Provider {
        studio: studio.clone(),
        path: path.to_owned(),
    });
    let lsp = editor.lsp_mut();
    lsp.completion_menu.max_width = gpui_kit::px(530.);
    lsp.definition_provider = Some(provider.clone());
    lsp.hover_provider = Some(provider);
    lsp.set_completion_highlighter(Rc::new(super::ranking::highlight));
    let origin = path.to_owned();
    lsp.show_document = Some(Rc::new(move |request, window, cx| {
        if request.external != Some(true)
            && let Some(range) = request.selection
        {
            let uri = request.uri.as_str().to_owned();
            let origin = origin.clone();
            let studio = studio.clone();
            window.defer(cx, move |window, cx| {
                let _ = studio.update(cx, |this, cx| {
                    if this
                        .current
                        .is_some_and(|i| this.tabs[i].doc.path == origin)
                        && this.settings.is_none()
                        && this.prefs.assistance
                        && let Some(path) = wire::local_path(&this.root, &uri)
                    {
                        this.jump(&path, range, window, cx);
                    }
                });
            });
        }
        true
    }));
}

// Match decisions stay local to one window. Never rank an abbreviation above
// a prefix or disturb an exact spelling after a second response.
pub(super) const IMPORT: u8 = 13;
#[derive(Default)]
pub(super) struct History(std::collections::VecDeque<(u8, String, String)>);
impl History {
    pub(super) fn remember(&mut self, context: u8, prefix: &str, label: &str) {
        if context == 0
            || prefix.is_empty()
            || prefix.len() > 48
            || label.len() > 128
            || prefix == label
        {
            return;
        }
        self.0.retain(|(c, q, _)| *c != context || q != prefix);
        self.0
            .push_front((context, prefix.to_owned(), label.to_owned()));
        self.0.truncate(32);
    }
    pub(super) fn promote(&self, context: u8, query: &str, items: &mut [CompletionItem]) {
        if query.is_empty() || items.len() < 2 {
            return;
        }
        let Some((_, _, label)) = self.0.iter().find(|(c, q, _)| *c == context && q == query)
        else {
            return;
        };
        let Some(index) = items.iter().position(|i| i.label == *label) else {
            return;
        };
        if index > 0
            && super::ranking::rank(query, label) == super::ranking::rank(query, &items[0].label)
        {
            items[..=index].rotate_right(1);
        }
    }
}

pub(super) fn offer(
    editor: &mut EditorState,
    studio: WeakEntity<Studio>,
    path: &Path,
    hints: Hints,
    auto: bool,
    w: &mut Window,
    cx: &mut gpui_kit::Context<EditorState>,
) -> Option<Task<()>> {
    let offset = editor.cursor();
    if editor.selections().len() != 1
        || !editor.selected_range().is_empty()
        || hints.silent(offset.saturating_sub(1))
    {
        return None;
    }
    let Some(word) = Word::at(editor.text(), offset) else {
        return None;
    };
    if let Some(pair) = blocks::pair(editor.text(), word.bytes.clone()) {
        let Some(target) = pair.target else {
            return None;
        };
        let name = editor.text().slice(target).to_string();
        // A bare prefix might still be the start of another named block.
        // Offer a whole close there only on explicit Ctrl+Space.
        if name.len() > 256
            || (auto
                && (!pair.has_end
                    || name == word.prefix
                    || !name
                        .get(..word.prefix.len())
                        .is_some_and(|v| v.eq_ignore_ascii_case(&word.prefix))))
        {
            return None;
        }
        let label = if pair.has_end {
            name
        } else {
            format!("{name} end")
        };
        let item = CompletionItem {
            label: label.clone(),
            kind: Some(K::REFERENCE),
            text_edit: Some(CompletionTextEdit::Edit(TextEdit::new(word.range, label))),
            ..Default::default()
        };
        editor.present_completion_items(word.bytes.start, word.prefix, vec![item], cx);
        return None;
    }
    Some(prediction(editor, studio, path, word, auto, None, w, cx))
}

// Unsaved tabs take priority over disk. The worker checks the import.
fn sibling(text: &Rope, start: usize, path: &Path, source: &Path) -> Option<PathBuf> {
    let end = start.checked_sub(1)?;
    let n = text
        .chars_at(end)
        .reversed()
        .take(257)
        .take_while(|c| identifier(*c))
        .count();
    if n == 0 || n > 256 {
        return None;
    }
    let id = text.slice(end - n..end).to_string();
    let other = source.join(format!("{id}.lits"));
    (other != path).then_some(other)
}

// Short-lived per-word work. Editing, navigation, Escape and switching tabs
// cancel it. A slow semantic response must never take focus or change a row
// already selected with the keyboard.
fn prediction(
    editor: &EditorState,
    studio: WeakEntity<Studio>,
    path: &Path,
    word: Word,
    auto: bool,
    reuse: Option<predict::Site>,
    window: &mut Window,
    cx: &mut gpui_kit::Context<EditorState>,
) -> Task<()> {
    let path = path.to_owned();
    let offset = editor.cursor();
    let text = editor.text().clone();
    let start = word.bytes.start;
    let empty = word.prefix.is_empty();
    let member = word.member;
    let new_line = empty
        && text
            .chars_at(start)
            .reversed()
            .take(512)
            .find(|c| !matches!(c, ' ' | '\t'))
            .is_none_or(|c| matches!(c, '\n' | ';'));
    let entity = cx.entity();
    let target = studio.clone();
    let search = word.clone();
    let show = move |menu: Menu,
                     site: &mut predict::Site,
                     provisional: bool,
                     imports: bool,
                     cx: &mut gpui_kit::AsyncWindowContext| {
        target
            .update_in(cx, |s, w, cx| {
                let Some(index) = s.current else { return false };
                let tab = &s.tabs[index];
                let e = tab.editor.read(cx);
                if tab.editor != entity
                    || !s.prefs.assistance
                    || s.settings.is_some()
                    || s.confirming
                    || s.debug.inspector.prompt.is_some()
                    || !tab.editor.focus_handle(cx).is_focused(w)
                    || e.cursor() != offset
                    || !e.is_editable()
                    || e.is_composing()
                    || !e.selected_range().is_empty()
                    || e.selections().len() != 1
                {
                    return false;
                }
                let tip_changed = !imports
                    && site
                        .tip
                        .take()
                        .is_some_and(|(arg, help)| s.assist.guide.preview(index, arg, help));
                let Menu { mut items, entries } = menu;
                if items.is_empty() && provisional {
                    if tip_changed {
                        cx.notify();
                    }
                    return true;
                }
                s.assist.context = if imports { IMPORT } else { site.context() };
                s.assist.shapes =
                    super::snippets::Shapes::matching(|name| !imports && site.can_expand(name));
                s.assist
                    .history
                    .promote(s.assist.context, &word.prefix, &mut items);
                let current = e.completion_items();
                let unchanged = current.open
                    && current.query == word.prefix
                    && current.trigger_start_offset == Some(start)
                    && current.items == items;
                s.assist.soft =
                    auto && (empty || items.first().is_some_and(|i| i.label == word.prefix));
                s.assist.recent = entries.map(|entries| Recent {
                    entries,
                    start,
                    end: word.bytes.end,
                    at: offset,
                    tab: index,
                    site: site.clone(),
                    provisional,
                });
                if !unchanged {
                    entity.update(cx, |e, cx| {
                        e.present_completion_items(start, word.prefix.clone(), items, cx)
                    });
                } else if tip_changed {
                    cx.notify();
                }
                true
            })
            .unwrap_or(false)
    };
    let initial = search.clone();
    let preview = move |text, open, imports: Option<Vec<String>>| {
        let (site, mut entries) = predict::prepare(text, start, open);
        if let Some(names) = imports {
            let entries = names
                .into_iter()
                .map(|name| Candidate::new(&name, K::MODULE, None))
                .collect();
            return Some((site, initial.menu(entries, auto, true), true));
        }
        if !site.enabled(auto, empty, new_line) {
            return None;
        }
        site.sortable(&mut entries);
        Some((site, initial.menu(entries, auto, true), false))
    };
    // Dispatch larger local scans before the next window task, overlapping
    // them with layout. The only work on the input path is a bounded check
    // for an include and a shared snapshot of the rope. Keep tiny previews
    // on the next turn and all filesystem access on the worker.
    let local = reuse.is_none() && !member && !super::modules::near_include(&text, start);
    let pending = if local && text.len() > 1024 {
        let source = text.clone();
        let scan = preview.clone();
        Some(
            cx.background_executor()
                .spawn(async move { scan(source, None, None) }),
        )
    } else {
        None
    };
    window.spawn(cx, async move |cx| {
        let site = if let Some(site) = reuse {
            site
        } else {
            let first = if let Some(scan) = pending {
                scan.await
            } else if local {
                preview(text, None, None)
            } else {
                let (source, open, composing) = studio
                    .update(cx, |s, cx| {
                        let source = s
                            .project
                            .as_ref()
                            .and_then(|p| p.details.as_ref())
                            .map(|d| d.source.clone())
                            .unwrap_or_else(|| s.root.clone());
                        let tab = member
                            .then(|| sibling(&text, start, &path, &source))
                            .flatten()
                            .and_then(|other| {
                                s.tabs
                                    .iter()
                                    .find(|t| t.doc.path == other && t.tracked.is_some())
                            });
                        let open = tab.map(|tab| tab.editor.read(cx));
                        (
                            source,
                            open.filter(|e| !e.is_composing()).map(|e| e.text().clone()),
                            open.is_some_and(|e| e.is_composing()),
                        )
                    })
                    .unwrap_or_default();
                let path = path.clone();
                cx.background_executor()
                    .spawn(async move {
                        let imports = super::modules::imports(&text, start, &path, &source);
                        let open = if member && !composing && imports.is_none() {
                            super::modules::sibling(&text, start, &path, &source, open)
                        } else {
                            None
                        };
                        preview(text, open, imports)
                    })
                    .await
            };
            let Some((mut site, menu, imports)) = first else {
                return;
            };
            if imports {
                show(menu, &mut site, false, true, cx);
                return;
            }
            if !show(menu, &mut site, true, false, cx) {
                return;
            }
            site
        };
        if auto && !member {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(36))
                .await;
        }
        let provider = Provider { studio, path };
        let Ok(query) =
            cx.update(|w, cx| provider.request(offset, "textDocument/completion", !member, w, cx))
        else {
            return;
        };
        let Some(value) = query.await else { return };
        let result = cx
            .background_executor()
            .spawn(async move {
                // A complete empty member set is meaningful (e.g. inaccessible
                // members). Don't leave provisional declarations selectable.
                if member && empty_complete(&value) {
                    return Some((
                        Menu {
                            items: Vec::new(),
                            entries: None,
                        },
                        site,
                    ));
                }
                let (mut entries, reusable) = candidates(value);
                // A compiler may return just its keyword catalog during recovery.
                // Retain provisional local names in that case.
                if !entries
                    .iter()
                    .any(|e| e.kind != Some(lsp_types::CompletionItemKind::KEYWORD))
                {
                    return None;
                }
                site.supplement(&mut entries);
                site.sortable(&mut entries);
                Some((search.menu(entries, auto, reusable), site))
            })
            .await;
        if let Some((menu, mut site)) = result {
            show(menu, &mut site, false, false, cx);
        }
    })
}

struct Menu {
    items: Vec<CompletionItem>,
    entries: Option<Box<[Candidate]>>,
}

fn empty_complete(response: &Value) -> bool {
    response["isIncomplete"] != true
        && response
            .as_array()
            .or_else(|| response["items"].as_array())
            .is_some_and(Vec::is_empty)
}

#[derive(Clone)]
struct Word {
    bytes: std::ops::Range<usize>,
    range: Range,
    prefix: String,
    member: bool,
}

pub(super) fn identifier(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

impl Word {
    fn at(text: &Rope, offset: usize) -> Option<Self> {
        if offset > text.len() || !text.is_char_boundary(offset) {
            return None;
        }
        let mut start = offset;
        let mut end = offset;
        let mut member = false;
        for ch in text.chars_at(offset).reversed() {
            if !identifier(ch) {
                member = ch == '.';
                break;
            }
            if offset - start >= 256 {
                return None;
            }
            start -= 1;
        }
        for ch in text.chars_at(offset).take_while(|c| identifier(*c)) {
            if end - start >= 256 {
                return None;
            }
            debug_assert!(ch.is_ascii());
            end += 1;
        }
        let prefix = if start == offset {
            String::new()
        } else {
            text.slice(start..offset).to_string()
        };
        if prefix.as_bytes().first().is_some_and(u8::is_ascii_digit) {
            return None;
        }
        // Identifiers are ASCII, so the end is on the same row and advances
        // one scalar per byte. Resolve a potentially long UTF-8 prefix once.
        let from = wire::scalar(text, start);
        let mut to = from;
        to.character += (end - start) as u32;
        Some(Self {
            bytes: start..end,
            prefix,
            member,
            range: Range::new(from, to),
        })
    }

    // Initial filtering, ranking and allocation run on the executor. Only
    // complete, bounded menus can be refined synchronously while typing.
    fn menu(&self, entries: Vec<Candidate>, auto: bool, reusable: bool) -> Menu {
        let items = self.visible(&entries, auto);
        let cache = reusable
            && !items.is_empty()
            && entries.len() <= 256
            && entries
                .iter()
                .map(|e| e.label.capacity() + e.detail.as_ref().map_or(0, String::capacity))
                .sum::<usize>()
                <= 48 * 1024;
        Menu {
            items,
            entries: cache.then(|| entries.into_boxed_slice()),
        }
    }

    fn visible(&self, entries: &[Candidate], automatic: bool) -> Vec<CompletionItem> {
        let mut items = self.select(entries);
        // Exact expandable spellings still offer Tab. For an ordinary
        // completed symbol, yield the line to the editor.
        if automatic
            && self.bytes.len() == self.prefix.len()
            && items.first().is_some_and(|item| {
                item.label == self.prefix
                    && !matches!(item.kind, Some(K::FUNCTION | K::METHOD))
                    && !(item.kind == Some(K::KEYWORD)
                        && (crate::syntax::control(&item.label)
                            || matches!(
                                item.label.as_str(),
                                "entry"
                                    | "fn"
                                    | "local"
                                    | "const"
                                    | "class"
                                    | "enum"
                                    | "interface"
                                    | "async"
                                    | "generator"
                            )))
            })
            && !items
                .iter()
                .skip(1)
                .any(|i| i.label.starts_with(&self.prefix))
        {
            items.clear();
        }
        items
    }

    fn select(&self, candidates: &[Candidate]) -> Vec<CompletionItem> {
        let mut hits = candidates
            .iter()
            .enumerate()
            .filter_map(|(i, item)| {
                if item.search_only && self.prefix.is_empty() {
                    return None;
                }
                let score = super::ranking::rank(&self.prefix, &item.label)?;
                let keyword = item.kind == Some(lsp_types::CompletionItemKind::KEYWORD);
                Some((
                    (
                        score,
                        item.weight,
                        keyword,
                        item.label.len(),
                        &item.label,
                        item.detail.is_none(),
                        i,
                    ),
                    item,
                ))
            })
            .collect::<Vec<_>>();
        hits.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        // The replacement text is the same for every overload. Keep one
        // selectable spelling with its distinct signatures in compiler order.
        let capacity = hits.len().min(64);
        let mut seen = std::collections::HashMap::<&str, usize>::with_capacity(capacity);
        let mut items: Vec<CompletionItem> = Vec::with_capacity(capacity);
        let mut remaining = 48 * 1024;
        for (_, item) in hits {
            if let Some(&index) = seen.get(item.label.as_str()) {
                let prior = &mut items[index];
                if matches!(item.kind, Some(K::FUNCTION | K::METHOD))
                    && item.kind == prior.kind
                    && let (Some(text), Some(extra)) = (&mut prior.detail, &item.detail)
                    && !extra.is_empty()
                    && extra.len() < remaining
                    && text.lines().take(32).count() < 32
                    && !text.lines().any(|line| line == extra)
                {
                    text.push('\n');
                    text.push_str(extra);
                    remaining -= extra.len() + 1;
                }
                continue;
            }
            if items.len() == 64 {
                continue;
            }
            seen.insert(&item.label, items.len());
            items.push(CompletionItem {
                label: item.label.clone(),
                kind: item.kind,
                detail: item.detail.clone(),
                text_edit: Some(CompletionTextEdit::Edit(TextEdit::new(
                    self.range,
                    item.label.clone(),
                ))),
                ..Default::default()
            });
        }
        items
    }

    #[cfg(test)]
    fn items(&self, response: Value) -> Vec<CompletionItem> {
        self.select(&candidates(response).0)
    }
}

#[derive(Debug)]
struct Candidate {
    label: String,
    detail: Option<String>,
    kind: Option<lsp_types::CompletionItemKind>,
    weight: u8,
    operation: bool,
    // Retain conversions for typed searches without filling an empty
    // expression menu with all of the primitive casts.
    search_only: bool,
}

impl Candidate {
    fn new(label: &str, kind: lsp_types::CompletionItemKind, detail: Option<String>) -> Self {
        Self {
            label: label.to_owned(),
            kind: Some(kind),
            detail,
            weight: 0,
            operation: false,
            search_only: false,
        }
    }
}

fn candidates(mut response: Value) -> (Vec<Candidate>, bool) {
    let complete = response["isIncomplete"] != true;
    if response.is_object() {
        response = response["items"].take();
    }
    let Value::Array(array) = response else {
        return (Vec::new(), false);
    };
    let mut bytes = 0usize;
    let entries: Vec<_> = array
        .into_iter()
        .filter_map(|mut item| {
            let Value::String(label) = item.get_mut("label")?.take() else {
                return None;
            };
            if label.is_empty() || label.len() > 256 || label.chars().any(char::is_control) {
                return None;
            }
            let kind = item
                .get_mut("kind")
                .and_then(|kind| serde_json::from_value(kind.take()).ok());
            let detail = item.get_mut("detail").and_then(|v| match v.take() {
                Value::String(mut s) => {
                    if s.len() > 512 {
                        s.truncate(s.floor_char_boundary(512));
                    }
                    // A line boundary separates overloads in the local menu.
                    s.retain(|ch| !ch.is_control());
                    if s.capacity() > 1024 {
                        s.shrink_to_fit();
                    }
                    Some(s)
                }
                _ => None,
            });
            bytes += label.capacity() + detail.as_ref().map_or(0, String::capacity);
            Some(Candidate {
                label,
                kind,
                detail,
                weight: 0,
                operation: false,
                search_only: false,
            })
        })
        .collect();
    let cache = complete && !entries.is_empty() && entries.len() <= 256 && bytes <= 48 * 1024;
    (entries, cache)
}

// A single bounded result, valid only while editing the end of the same
// identifier. Preserve all candidates, never reuse obsolete edit ranges.
pub(super) struct Recent {
    entries: Box<[Candidate]>,
    at: usize,
    start: usize,
    tab: usize,
    end: usize,
    site: predict::Site,
    provisional: bool,
}

// A synchronous refinement already found the current word and scalar range.
// Reuse these only within the same edit, never across positions or documents.
pub(super) struct Refinement {
    range: Range,
    member: bool,
}

impl Recent {
    pub(super) fn refresh(
        &self,
        refinement: Refinement,
        editor: &EditorState,
        studio: WeakEntity<Studio>,
        path: &Path,
        window: &mut Window,
        cx: &mut gpui_kit::Context<EditorState>,
    ) -> Option<Task<()>> {
        if !self.provisional {
            return None;
        }
        let word = Word {
            range: refinement.range,
            member: refinement.member,
            bytes: self.start..self.end,
            prefix: editor.completion_items().query.clone(),
        };
        Some(prediction(
            editor,
            studio,
            path,
            word,
            true,
            Some(self.site.clone()),
            window,
            cx,
        ))
    }

    pub(super) fn refine(
        &mut self,
        tab: usize,
        edit: &gpui_kit::component::input::InputEdit,
        history: &History,
        context: u8,
        e: &mut EditorState,
        cx: &mut gpui_kit::Context<EditorState>,
    ) -> Option<Refinement> {
        if self.tab != tab
            || e.is_composing()
            || e.cursor() != edit.new_end_byte
            || e.selections().len() != 1
            || !e.selected_range().is_empty()
            || edit.old_end_byte != self.at
            || edit.start_byte < self.start
            || !(edit.start_byte == self.at && edit.new_end_byte == self.at + 1
                || edit.new_end_byte == edit.start_byte && edit.start_byte + 1 == self.at)
        {
            return None;
        }
        let word = Word::at(e.text(), e.cursor())?;
        if word.bytes.start != self.start || word.bytes.end - e.cursor() != self.end - self.at {
            return None;
        }
        let mut items = word.visible(&self.entries, true);
        history.promote(context, &word.prefix, &mut items);
        self.end = word.bytes.end;
        self.at = e.cursor();
        e.present_completion_items(self.start, word.prefix, items, cx);
        Some(Refinement {
            range: word.range,
            member: word.member,
        })
    }
}

impl Provider {
    fn request(
        &self,
        offset: usize,
        method: &'static str,
        keywords: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Option<Value>> {
        let studio = self.studio.clone();
        let path = self.path.clone();
        window.spawn(cx, async move |cx| {
            let uri = wire::file_uri(&path)?;
            let (reply, receive) = async_channel::bounded(1);
            let generation = studio
                .update_in(cx, |this, w, cx| {
                    this.analysis_request(
                        &path,
                        Query {
                            method,
                            uri,
                            offset,
                            keywords,
                            reply,
                        },
                        w,
                        cx,
                    )
                })
                .ok()??;
            let result = receive.recv().await.ok()?;
            let fresh = studio
                .update(cx, |this, _| {
                    this.assist.generation == generation
                        && this.current.is_some_and(|i| this.tabs[i].doc.path == path)
                        && this.settings.is_none()
                })
                .ok()?;
            fresh.then_some(result)
        })
    }
}

impl HoverProvider for Provider {
    fn hover(
        &self,
        text: &Rope,
        offset: usize,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<Option<lsp_types::Hover>>> {
        let Some(word) = Word::at(text, offset).filter(|w| !w.bytes.is_empty()) else {
            return Task::ready(Ok(None));
        };
        let at = word.bytes.start;
        let result = self.request(at, "textDocument/hover", false, window, cx);
        let snapshot = text.clone();
        window.spawn(cx, async move |_| {
            let hover = result.await.and_then(|value| {
                // Accept only a bounded plain-text description, never active
                // content or links from a replacement compiler.
                let body = value["contents"]["value"].as_str()?;
                if body.trim().is_empty() || body.len() > 4096 {
                    return None;
                }
                let range = serde_json::from_value(value["range"].clone())
                    .ok()
                    .and_then(|range| wire::display_range(&snapshot, range))
                    .unwrap_or(word.range);
                Some(lsp_types::Hover {
                    contents: lsp_types::HoverContents::Markup(lsp_types::MarkupContent {
                        kind: lsp_types::MarkupKind::PlainText,
                        value: body.to_string(),
                    }),
                    range: Some(range),
                })
            });
            Ok(hover)
        })
    }
}

impl DefinitionProvider for Provider {
    fn definitions(
        &self,
        text: &Rope,
        offset: usize,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<Vec<LocationLink>>> {
        if let Some(word) = Word::at(text, offset)
            && let Some(pair) = blocks::pair(text, word.bytes)
        {
            let target = pair.target.filter(|_| pair.has_end).and_then(|range| {
                let range = Range::new(
                    wire::position(text, range.start)?,
                    wire::position(text, range.end)?,
                );
                Some(LocationLink {
                    origin_selection_range: None,
                    target_uri: wire::file_uri(&self.path)?.parse().ok()?,
                    target_range: range,
                    target_selection_range: range,
                })
            });
            return Task::ready(Ok(target.into_iter().collect()));
        }
        let response = self.request(offset, "textDocument/definition", false, window, cx);
        window.spawn(cx, async move |_| {
            let result = response
                .await
                .and_then(|v| serde_json::from_value::<Location>(v).ok());
            Ok(result
                .map(|loc| LocationLink {
                    origin_selection_range: None,
                    target_uri: loc.uri,
                    target_range: loc.range,
                    target_selection_range: loc.range,
                })
                .into_iter()
                .collect())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_position_lookup_covers_ascii_identifiers_after_multibyte_text() {
        let prefix = format!("line one\n{} io.", "한글🦀 ".repeat(128));
        for name in ["", "_", "read_42", "MixedCase"] {
            let text = Rope::from(format!("{prefix}{name};").as_str());
            for offset in 0..=name.len() {
                let word = Word::at(&text, prefix.len() + offset).unwrap();
                assert_eq!(word.prefix, &name[..offset]);
                assert_eq!(word.range.start, wire::scalar(&text, prefix.len()));
                assert_eq!(
                    word.range.end,
                    wire::scalar(&text, prefix.len() + name.len())
                );
                assert!(word.member);
            }
        }
    }

    #[test]
    fn only_a_complete_empty_reply_can_remove_provisional_members() {
        use serde_json::json;
        assert!(empty_complete(&json!({"items":[],"isIncomplete":false})));
        assert!(empty_complete(&json!([])));
        assert!(!empty_complete(&json!({"items":[],"isIncomplete":true})));
        assert!(!empty_complete(&json!(null)));
    }

    #[test]
    fn keep_overload_details_in_one_row_with_a_bare_replacement() {
        let text = Rope::from("obj.pi");
        let word = Word::at(&text, text.len()).unwrap();
        let list = word.items(serde_json::json!([
            {"label":"pick","kind":2,"detail":"fn pick() -> i32"},
            {"label":"pick","kind":2,"detail":"fn pick<i32>(v: i32) -> i32"},
            {"label":"pick","kind":2,"detail":"fn pick() -> i32"}
        ]));
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].label, "pick");
        assert_eq!(
            list[0].detail.as_deref(),
            Some("fn pick() -> i32\nfn pick<i32>(v: i32) -> i32")
        );
        let Some(CompletionTextEdit::Edit(edit)) = &list[0].text_edit else {
            panic!()
        };
        assert_eq!(edit.new_text, "pick");
    }

    #[test]
    fn choices_are_scoped_to_the_prefix_context_and_match_quality() {
        let mut history = History::default();
        let list = |labels: &[&str]| {
            labels
                .iter()
                .map(|s| CompletionItem {
                    label: s.to_string(),
                    ..Default::default()
                })
                .collect::<Vec<_>>()
        };
        history.remember(7, "re", "readCount");
        let mut choices = list(&["reset", "readCount"]);
        history.promote(5, "re", &mut choices);
        history.promote(7, "r", &mut choices);
        assert_eq!(choices[0].label, "reset");
        history.promote(7, "re", &mut choices);
        assert_eq!(choices[0].label, "readCount");
        let mut choices = list(&["re", "readCount"]);
        history.promote(7, "re", &mut choices);
        assert_eq!(choices[0].label, "re");
        for i in 0..48 {
            history.remember(1, &format!("ob{i}"), "object");
        }
        assert_eq!(history.0.len(), 32);
    }
    #[test]
    fn exact_automatic_matches_leave_enter_to_the_editor() {
        let t = Rope::from("return");
        let word = Word::at(&t, t.len()).unwrap();
        let entries =
            candidates(serde_json::json!([{"label":"return","kind":14},{"label":"isReturning"}])).0;
        assert!(word.visible(&entries, true).is_empty());
        assert_eq!(word.visible(&entries, false)[0].label, "return");
        for (label, kind) in [
            ("if", K::KEYWORD),
            ("while", K::KEYWORD),
            ("entry", K::KEYWORD),
            ("draw", K::FUNCTION),
            ("show", K::METHOD),
        ] {
            let t = Rope::from(label);
            let word = Word::at(&t, t.len()).unwrap();
            let entries = [Candidate::new(label, kind, None)];
            assert_eq!(word.visible(&entries, true)[0].label, label);
        }
    }

    #[test]
    fn ranked_members_respect_middle_words_and_bounded_reuse() {
        let text = Rope::from("catalog.bM");
        let word = Word::at(&text, text.len()).unwrap();
        let mut response = serde_json::json!({"isIncomplete":false, "items":[
            {"label":"getAmount"}, {"label":"borrowMany","kind":3,"detail":"fn borrowMany(count: i32)"},
            {"label":"BMO"}, {"label":"bMore"},{"label":"bad\nitem"}
        ]});
        let (entries, cache) = candidates(response.clone());
        assert!(cache);
        assert_eq!(
            word.select(&entries)
                .iter()
                .map(|i| i.label.as_str())
                .collect::<Vec<_>>(),
            ["bMore", "BMO", "borrowMany"]
        );
        response["isIncomplete"] = Value::Bool(true);
        assert!(!candidates(response).1);
        let too_many = Value::Array(
            (0..4096)
                .map(|n| serde_json::json!({"label":format!("bM{n}")}))
                .collect(),
        );
        let (many, reuse) = candidates(too_many);
        assert!(!reuse);
        assert_eq!(word.select(&many).len(), 64);
    }

    #[test]
    fn a_member_edit_covers_the_word_but_never_the_dot() {
        let text = Rope::from("💫한글 io.prxyz();");
        let word = Word::at(&text, "💫한글 io.pr".len()).unwrap();
        assert!(word.member);
        let list = word.items(
            serde_json::json!([{"label":"read"},{"label":"println","kind":3},
            {"label":"Print"},{"label":"print"},{"label":"print"}]),
        );
        assert_eq!(
            list.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(),
            ["print", "println", "Print"]
        );
        let Some(CompletionTextEdit::Edit(edit)) = &list[0].text_edit else {
            panic!()
        };
        assert_eq!(edit.range.start.character, 7);
        assert_eq!(edit.range.end.character, 12);
        assert_eq!(edit.new_text, "print");
    }
}
