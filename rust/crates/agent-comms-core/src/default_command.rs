//! Default CLI subcommand selection based on argv and stdin TTY state.

/// Chooses the default subcommand when CLI arguments are omitted on a non-interactive stream.
#[must_use]
pub fn resolve_default_command(args: &[String], stdin_is_terminal: bool) -> Vec<String> {
    if args.is_empty() && !stdin_is_terminal {
        return vec!["bridge".to_owned(), "mcp".to_owned()];
    }
    args.to_vec()
}
