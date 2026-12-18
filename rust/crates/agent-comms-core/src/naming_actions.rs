//! Response formatting for CommsTool naming actions (`#500`).

use serde::Serialize;

use crate::naming::id_with_names;

/// Tool action response (`content`, `isError`) returned by formatting helpers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NamingActionResult {
    pub content: String,
    pub is_error: bool,
}

/// Error returned when a bridge is constructed without naming wired.
#[must_use]
pub fn naming_unavailable() -> NamingActionResult {
    NamingActionResult {
        content: "Naming is not available on this bridge.".to_owned(),
        is_error: true,
    }
}

/// Formats the response for `petname_set`.
#[must_use]
pub fn format_petname_set(device: &str, label: &str) -> NamingActionResult {
    NamingActionResult {
        content: format!("You now call {device} \"{label}\". Only you see this name."),
        is_error: false,
    }
}

/// Formats the response for `petname_clear`.
#[must_use]
pub fn format_petname_clear(device: &str, cleared: bool) -> NamingActionResult {
    NamingActionResult {
        content: if cleared {
            format!("Cleared your name for {device}.")
        } else {
            format!("You had no name for {device}.")
        },
        is_error: false,
    }
}

/// Formats the response for `petname_list` from `(id, names_beside_full_id)` pairs.
#[must_use]
pub fn format_petname_list(entries: &[(String, String)]) -> NamingActionResult {
    if entries.is_empty() {
        return NamingActionResult {
            content: "You have not named anything.".to_owned(),
            is_error: false,
        };
    }
    let lines: Vec<String> = entries
        .iter()
        .map(|(id, names)| format!("  {}", id_with_names(id, names)))
        .collect();
    NamingActionResult {
        content: format!("Your names:\n{}", lines.join("\n")),
        is_error: false,
    }
}

/// Formats the response for `machine_name`.
#[must_use]
pub fn format_machine_name(name: Option<&str>) -> NamingActionResult {
    NamingActionResult {
        content: match name {
            None => "This machine no longer asserts a name.".to_owned(),
            Some(n) => format!(
                "This machine now calls itself \"{n}\"; peers see it as its own claim, beside any name they gave it."
            ),
        },
        is_error: false,
    }
}

/// Formats the response for `principal_name`.
#[must_use]
pub fn format_principal_name(name: Option<&str>) -> NamingActionResult {
    NamingActionResult {
        content: match name {
            None => "This account no longer asserts a name.".to_owned(),
            Some(n) => format!(
                "This account now calls itself \"{n}\"; peers see it as its own claim, beside any name they gave it."
            ),
        },
        is_error: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_naming_action_responses() {
        assert!(naming_unavailable().is_error);
        assert_eq!(
            format_petname_set("dev1", "box").content,
            "You now call dev1 \"box\". Only you see this name."
        );
        assert_eq!(
            format_petname_clear("dev1", true).content,
            "Cleared your name for dev1."
        );
        assert_eq!(
            format_petname_clear("dev1", false).content,
            "You had no name for dev1."
        );
        assert_eq!(
            format_petname_list(&[]).content,
            "You have not named anything."
        );
        assert_eq!(
            format_petname_list(&[("dev1".to_owned(), "box".to_owned())]).content,
            "Your names:\n  dev1  box"
        );
        assert_eq!(
            format_machine_name(None).content,
            "This machine no longer asserts a name."
        );
        assert_eq!(
            format_principal_name(Some("alice")).content,
            "This account now calls itself \"alice\"; peers see it as its own claim, beside any name they gave it."
        );
    }
}
