//! Columnar agent listing table formatter measured in UTF-16 code units.

use serde::{Deserialize, Serialize};

/// One agent row formatted by [`agent_table`].
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct AgentTableRow {
    pub id: String,
    pub name: String,
    pub harness: String,
    pub status: String,
    pub visibility: String,
    pub cwd: String,
}

/// Formatted header and body lines returned by [`agent_table`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AgentTable {
    pub header: String,
    pub lines: Vec<String>,
}

const COLUMN_GAP: &str = "  ";

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

fn pad_end_utf16(text: &str, width: usize) -> String {
    let current = utf16_len(text);
    if current >= width {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len() + (width - current));
    out.push_str(text);
    for _ in 0..(width - current) {
        out.push(' ');
    }
    out
}

/// Formats column headers and agent rows aligned by UTF-16 code-unit cell widths (`cwd` left unpadded).
#[must_use]
pub fn agent_table(rows: &[AgentTableRow]) -> AgentTable {
    let mut widths = [
        utf16_len("ID"),
        utf16_len("Name"),
        utf16_len("Harness"),
        utf16_len("Status"),
        utf16_len("Visibility"),
    ];
    for row in rows {
        widths[0] = widths[0].max(utf16_len(&row.id));
        widths[1] = widths[1].max(utf16_len(&row.name));
        widths[2] = widths[2].max(utf16_len(&row.harness));
        widths[3] = widths[3].max(utf16_len(&row.status));
        widths[4] = widths[4].max(utf16_len(&row.visibility));
    }

    let format_row = |cols: [&str; 6]| -> String {
        format!(
            "{}{COLUMN_GAP}{}{COLUMN_GAP}{}{COLUMN_GAP}{}{COLUMN_GAP}{}{COLUMN_GAP}{}",
            pad_end_utf16(cols[0], widths[0]),
            pad_end_utf16(cols[1], widths[1]),
            pad_end_utf16(cols[2], widths[2]),
            pad_end_utf16(cols[3], widths[3]),
            pad_end_utf16(cols[4], widths[4]),
            cols[5],
        )
    };

    let header = format_row(["ID", "Name", "Harness", "Status", "Visibility", "CWD"]);
    let lines = rows
        .iter()
        .map(|row| {
            format_row([
                &row.id,
                &row.name,
                &row.harness,
                &row.status,
                &row.visibility,
                &row.cwd,
            ])
        })
        .collect();

    AgentTable { header, lines }
}
