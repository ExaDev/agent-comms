//! Naming convention helpers: petnames, verified issuer names, and display formatting (`#500`).

use agent_comms_types::{CommsError, OrderedMap, require_display_name};
use serde::{Deserialize, Serialize};

use crate::display_name::{format_display_name, format_names};

/// Options controlling how a display name is formatted for a subject ID.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NameOptions {
    #[serde(default)]
    pub self_name: Option<String>,
    #[serde(default)]
    pub beside_full_id: bool,
}

/// Components used to format a display name (`id`, optional viewer `petname`, optional `selfName`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DisplayNameParts {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub petname: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub self_name: Option<String>,
}

/// Formats parts according to `beside_full_id`: names-only beside a full ID, or with short ID.
#[must_use]
pub fn format_name_for(parts: &DisplayNameParts, beside_full_id: bool) -> String {
    if beside_full_id {
        format_names(parts.petname.as_deref(), parts.self_name.as_deref())
    } else {
        format_display_name(
            parts.petname.as_deref(),
            parts.self_name.as_deref(),
            &parts.id,
        )
    }
}

/// Plain namer with no local petnames or known issuer self-names.
#[must_use]
pub fn plain_namer(id: &str, options: &NameOptions) -> String {
    format_name_for(
        &DisplayNameParts {
            id: id.to_owned(),
            petname: None,
            self_name: options.self_name.clone(),
        },
        options.beside_full_id,
    )
}

/// Formats `id` followed by two spaces and `names` (from `namer(id, { besideFullId: true })`),
/// or `id` alone when `names` is empty.
#[must_use]
pub fn id_with_names(id: &str, names_beside_full_id: &str) -> String {
    if names_beside_full_id.is_empty() {
        id.to_owned()
    } else {
        format!("{id}  {names_beside_full_id}")
    }
}

/// Validates and normalises a machine name (`None` clears it).
///
/// # Errors
///
/// Returns `INVALID_NAME` if a non-empty invalid display name is supplied.
pub fn validate_machine_name(name: Option<&str>) -> Result<Option<String>, CommsError> {
    match name {
        None => Ok(None),
        Some(raw) => require_display_name(raw, "A machine name").map(Some),
    }
}

/// Validates and normalises a user principal / account name (`None` clears it).
///
/// # Errors
///
/// Returns `INVALID_NAME` if a non-empty invalid display name is supplied.
pub fn validate_principal_name(name: Option<&str>) -> Result<Option<String>, CommsError> {
    match name {
        None => Ok(None),
        Some(raw) => require_display_name(raw, "An account name").map(Some),
    }
}

/// Merges verified issuer self-names and visible agent registered names into one map.
#[must_use]
pub fn merge_self_names(
    issuer_names: &[(String, String)],
    agents: &[(String, String)],
) -> OrderedMap<String> {
    let mut names = OrderedMap::default();
    for (id, name) in issuer_names {
        names.set(id.clone(), name.clone());
    }
    for (id, name) in agents {
        names.set(id.clone(), name.clone());
    }
    names
}

/// Collects every ID present in `petnames` or `self_names` with its resolved parts.
#[must_use]
pub fn collect_name_parts(
    petnames: &OrderedMap<String>,
    self_names: &OrderedMap<String>,
) -> Vec<DisplayNameParts> {
    let mut ids: Vec<String> = Vec::new();
    for (id, _) in petnames.iter() {
        if !ids.contains(id) {
            ids.push(id.clone());
        }
    }
    for (id, _) in self_names.iter() {
        if !ids.contains(id) {
            ids.push(id.clone());
        }
    }
    ids.into_iter()
        .map(|id| DisplayNameParts {
            petname: petnames.get(&id).cloned(),
            self_name: self_names.get(&id).cloned(),
            id,
        })
        .collect()
}

/// Pre-resolved snapshot namer combining viewer petnames and known self-names.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResolvedNamer {
    petnames: OrderedMap<String>,
    self_names: OrderedMap<String>,
}

impl ResolvedNamer {
    #[must_use]
    pub fn new(petnames: OrderedMap<String>, self_names: OrderedMap<String>) -> Self {
        Self {
            petnames,
            self_names,
        }
    }

    #[must_use]
    pub fn format(&self, id: &str, options: &NameOptions) -> String {
        let key = id.to_ascii_lowercase();
        let petname = self.petnames.get(&key).cloned();
        let self_name = options
            .self_name
            .clone()
            .or_else(|| self.self_names.get(&key).cloned());
        format_name_for(
            &DisplayNameParts {
                id: id.to_owned(),
                petname,
                self_name,
            },
            options.beside_full_id,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolved_namer_prefers_petname_and_caller_self_name() {
        let petnames = OrderedMap::from(vec![("abcd1234567890".to_owned(), "my-box".to_owned())]);
        let self_names = OrderedMap::from(vec![("abcd1234567890".to_owned(), "host-a".to_owned())]);
        let namer = ResolvedNamer::new(petnames, self_names);

        assert_eq!(
            namer.format("ABCD1234567890", &NameOptions::default()),
            "my-box \"host-a\" ABCD12345678"
        );
        assert_eq!(
            namer.format(
                "ABCD1234567890",
                &NameOptions {
                    self_name: None,
                    beside_full_id: true,
                }
            ),
            "my-box \"host-a\""
        );
        assert_eq!(
            id_with_names("ABCD1234567890", "my-box \"host-a\""),
            "ABCD1234567890  my-box \"host-a\""
        );
        assert_eq!(id_with_names("abcd", ""), "abcd");
    }

    #[test]
    fn machine_and_principal_validation_checks_display_rules() {
        assert_eq!(validate_machine_name(None).unwrap(), None);
        assert_eq!(
            validate_machine_name(Some("  box-1  ")).unwrap(),
            Some("box-1".to_owned())
        );
        let err = validate_principal_name(Some("bad\x1bname")).unwrap_err();
        assert_eq!(err.code, "INVALID_NAME");
    }
}
