//! Equation block helpers shared by the model, renderer and editors.
//!
//! An equation block stores rows of LaTeX cells plus an optional literal tag. Cells are always
//! LaTeX source so the document format stays unchanged: label cells use `\text{...}`, math cells
//! are plain LaTeX. Tags are literal text by default; when numbering is explicitly enabled, a row
//! with an empty tag receives the formatted number. An explicit tag is never overwritten.

use crate::model::{EquationBlockObject, EquationNumbering, EquationRow};

/// Number of columns in the widest row (0 for an empty block).
#[must_use]
pub fn column_count(rows: &[EquationRow]) -> usize {
    rows.iter().map(|row| row.cells.len()).max().unwrap_or(0)
}

/// Literal tags, with blank tags auto-numbered only when numbering is enabled.
#[must_use]
pub fn effective_tags(rows: &[EquationRow], numbering: &EquationNumbering) -> Vec<String> {
    rows.iter()
        .enumerate()
        .map(|(index, row)| {
            if row.tag.trim().is_empty() && numbering.enabled {
                numbering.label(index as i64)
            } else {
                row.tag.clone()
            }
        })
        .collect()
}

/// Effective tags of an equation block.
#[must_use]
pub fn block_tags(block: &EquationBlockObject) -> Vec<String> {
    effective_tags(&block.rows, &block.numbering)
}

/// Pad short rows with empty cells for layout; does not change persisted rows.
#[must_use]
pub fn padded_rows(rows: &[EquationRow], columns: Option<usize>) -> Vec<EquationRow> {
    if rows.is_empty() {
        return Vec::new();
    }
    let count = columns.unwrap_or_else(|| column_count(rows));
    rows.iter()
        .map(|row| {
            let missing = count.saturating_sub(row.cells.len());
            let mut cells = row.cells.clone();
            cells.extend(std::iter::repeat_n(String::new(), missing));
            EquationRow {
                cells,
                tag: row.tag.clone(),
            }
        })
        .collect()
}

/// Rows for a newly created block: one empty row with a literal first tag.
#[must_use]
pub fn default_rows(columns: usize, tag: impl Into<String>) -> Vec<EquationRow> {
    vec![EquationRow {
        cells: vec![String::new(); columns.max(1)],
        tag: tag.into(),
    }]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(cells: &[&str], tag: &str) -> EquationRow {
        EquationRow {
            cells: cells.iter().map(|cell| (*cell).to_string()).collect(),
            tag: tag.to_string(),
        }
    }

    #[test]
    fn literal_tags_by_default() {
        let rows = vec![row(&["a"], "(7)"), row(&["b"], "")];
        assert_eq!(
            effective_tags(&rows, &EquationNumbering::default()),
            vec!["(7)".to_string(), String::new()]
        );
    }

    #[test]
    fn numbering_fills_only_blank_tags() {
        let rows = vec![row(&["a"], ""), row(&["b"], "(7)"), row(&["c"], "")];
        let numbering = EquationNumbering {
            enabled: true,
            start: 1,
            format: "({n})".to_string(),
        };
        assert_eq!(
            effective_tags(&rows, &numbering),
            vec!["(1)".to_string(), "(7)".to_string(), "(3)".to_string()]
        );
    }

    #[test]
    fn numbering_format_and_start() {
        let rows = vec![row(&["a"], ""), row(&["b"], "")];
        let numbering = EquationNumbering {
            enabled: true,
            start: 5,
            format: "[{n}]".to_string(),
        };
        assert_eq!(
            effective_tags(&rows, &numbering),
            vec!["[5]".to_string(), "[6]".to_string()]
        );
    }

    #[test]
    fn column_count_and_padding() {
        let rows = vec![
            row(&["label", "relation"], ""),
            row(&["label", "relation", "expression"], "(1)"),
        ];
        assert_eq!(column_count(&rows), 3);
        let padded = padded_rows(&rows, None);
        assert_eq!(padded[0].cells.len(), 3);
        assert_eq!(padded[1].cells.len(), 3);
        assert_eq!(padded[0].cells[2], "");
        assert_eq!(padded[0].tag, "");
    }

    #[test]
    fn default_rows_and_block_tags() {
        let rows = default_rows(4, "(1)");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].cells.len(), 4);
        let mut block =
            EquationBlockObject::new("e", crate::geometry::Rect::new(0.0, 0.0, 1.0, 1.0), rows);
        block.numbering = EquationNumbering {
            enabled: true,
            ..EquationNumbering::default()
        };
        assert_eq!(block_tags(&block), vec!["(1)".to_string()]);
    }
}
