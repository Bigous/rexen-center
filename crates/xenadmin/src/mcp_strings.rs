//! User-interface strings of the approval of an assistant's changes: the
//! dialog the window shows when the MCP server (`--mcp`) asks the person
//! to approve a plan (this console's own; the original had none).
//!
//! Like [`crate::i18n::Strings`], one table per language; only English
//! exists. Templates use `{name}` placeholders filled by
//! [`crate::i18n::fill`].

use crate::locale::string_table;

string_table! {
    namespace = "mcp", struct McpStrings, fn mcp_strings;

    dialog_title = "Approve an Assistant's Changes",
    /// `{client}`: the MCP client's name and version.
    intro = "{client} asks to make these changes on your servers:",
    /// Shown for a client that gave no name.
    unnamed_client = "An MCP client",
    /// `{rationale}`: why, in the assistant's words.
    rationale = "Why: {rationale}",
    /// `{n}`: the step's number; `{summary}`: what it does.
    step = "{n}. {summary}",
    /// `{what}`: what the step makes.
    creates = "Makes {what}",
    /// `{what}`: what the step destroys.
    destroys = "Destroys {what}",
    /// `{note}`
    note = "Note: {note}",
    footer = "Nothing runs unless you approve. You are asked every time: an approval is for exactly these steps, once.",
    changed = "This request was changed after the assistant made it, so it cannot be approved. Reject it and ask again.",
    approve = "Approve",
    reject = "Reject",
    /// `{count}`: how many other requests wait.
    more_waiting = "{count} more request(s) waiting.",
    /// `{error}`
    failed = "The answer could not be written: {error}",
}
