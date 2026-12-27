# Litrity Studio changes to GPUI Base

The sources in this directory are based on the Apache-2.0 release of
[gpui-base 1.0.0](https://crates.io/crates/gpui-base/1.0.0).
The original crate archive has SHA-256
`4c7a05a747520b5773fdb405b8b22aec17148831864905274dae850125d58783`.
See [the original license](LICENSE-APACHE). The archive's generated lockfile,
registry metadata and redundant pre-normalization manifest are omitted.

Studio uses a local Cargo patch to keep normal offline builds reproducible.
The added input state in `src/input/base/state/line_indent.rs` defers automatic
indentation until text is entered. The changes in `base/state.rs`,
`base/movement.rs` and `editor/indent.rs` handle typing, IME, navigation,
undo and tab stops. `base/element.rs` positions the caret and draws spaces
and tabs with separate opacity values. The defaults preserve upstream input
behavior for controls that do not opt in. These changes add no runtime library.

`editor/lsp/overlay.rs` and `editor/lsp/completions.rs` allow a host-rendered
completion list to use the editor's live result set without a second popover.
`base/state.rs` applies a completion, its caret and any paired parentheses in
one undo step, including on a line with pending virtual indentation.

Studio stages the upstream integration tests, benchmarks and their Cargo
target tables from a separate validation tree. The inline tests and their
fixtures remain in this crate.

When updating this dependency, verify the Cargo source and license, review
the changes above against upstream, and run the Studio editing, IME, settings
and language tests on the target platforms.
