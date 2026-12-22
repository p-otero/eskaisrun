//! Snippets: storage and search.

use std::{cmp::Reverse, sync::Arc};

use nucleo::{
    Config, Matcher, Utf32Str,
    pattern::{CaseMatching, Normalization, Pattern},
};
use rusqlite::{Connection, OptionalExtension, params};

use super::{ClipboardError, ClipboardStore};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snippet {
    pub id: i64,
    pub name: String,
    pub text: String,
    pub use_count: i64,
}

pub(super) fn initialize(connection: &Connection) -> rusqlite::Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS snippets (
           id INTEGER PRIMARY KEY AUTOINCREMENT,
           name TEXT NOT NULL,
           text TEXT NOT NULL,
           use_count INTEGER NOT NULL DEFAULT 0,
           created_at INTEGER NOT NULL,
           updated_at INTEGER NOT NULL
         );",
    )
}

impl ClipboardStore {
    /// Every snippet, the most used first.
    ///
    /// # Errors
    /// Returns an error when SQLite cannot read the snippets.
    pub fn snippets(&self) -> Result<Vec<Snippet>, ClipboardError> {
        let mut statement = self.connection.prepare(
            "SELECT id, name, text, use_count FROM snippets
             ORDER BY use_count DESC, name COLLATE NOCASE, id",
        )?;
        let snippets = statement.query_map([], |row| {
            Ok(Snippet {
                id: row.get(0)?,
                name: row.get(1)?,
                text: row.get(2)?,
                use_count: row.get(3)?,
            })
        })?;
        snippets.collect::<rusqlite::Result<Vec<_>>>().map_err(ClipboardError::from)
    }

    /// Store a new snippet, or change the one with this id.
    ///
    /// # Errors
    /// Returns an error when the snippet to change is gone or SQLite cannot store it.
    pub fn save_snippet(
        &self,
        id: Option<i64>,
        name: &str,
        text: &str,
        now_millis: i64,
    ) -> Result<(), ClipboardError> {
        let changed = match id {
            Some(id) => self.connection.execute(
                "UPDATE snippets SET name = ?1, text = ?2, updated_at = ?3 WHERE id = ?4",
                params![name, text, now_millis, id],
            )?,
            None => self.connection.execute(
                "INSERT INTO snippets (name, text, created_at, updated_at) VALUES (?1, ?2, ?3, ?3)",
                params![name, text, now_millis],
            )?,
        };
        if changed == 0 { Err(ClipboardError::MissingEntry) } else { Ok(()) }
    }

    /// # Errors
    /// Returns an error when SQLite cannot delete the snippet.
    pub fn delete_snippet(&self, id: i64) -> Result<(), ClipboardError> {
        self.connection.execute("DELETE FROM snippets WHERE id = ?1", [id])?;
        Ok(())
    }

    /// Text of a snippet that is about to be used, which counts as one more use.
    ///
    /// # Errors
    /// Returns an error when SQLite cannot read or update the snippet.
    pub fn use_snippet(&self, id: i64) -> Result<Option<String>, ClipboardError> {
        self.connection
            .query_row(
                "UPDATE snippets SET use_count = use_count + 1 WHERE id = ?1 RETURNING text",
                [id],
                |row| row.get(0),
            )
            .optional()
            .map_err(ClipboardError::from)
    }
}

/// Snippets that match a query by name or text, the best first. All of them without a query.
///
/// They are few and written by hand, so this needs no index or thread of its own.
#[must_use]
pub fn search_snippets(query: &str, snippets: &[Arc<Snippet>]) -> Vec<Arc<Snippet>> {
    let pattern = Pattern::parse(query, CaseMatching::Ignore, Normalization::Smart);
    if pattern.atoms.is_empty() {
        return snippets.to_vec();
    }
    let mut matcher = Matcher::new(Config::DEFAULT);
    let mut buffer = Vec::new();
    let mut score = |text: &str| pattern.score(Utf32Str::new(text, &mut buffer), &mut matcher);
    let mut found: Vec<_> = snippets
        .iter()
        .filter_map(|snippet| {
            // A match in the name always goes before one in the text.
            let rank = score(&snippet.name).map(|score| (1, score));
            let rank = rank.or_else(|| score(&snippet.text).map(|score| (0, score)))?;
            Some((Reverse(rank), Arc::clone(snippet)))
        })
        .collect();
    found.sort_by_key(|(rank, _)| *rank);
    found.into_iter().map(|(_, snippet)| snippet).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snippets_are_written_changed_used_and_deleted() -> Result<(), ClipboardError> {
        let store = ClipboardStore::open_in_memory()?;
        store.save_snippet(None, "Firma", "Un saludo,\nAna", 1)?;
        store.save_snippet(None, "address", "Calle Mayor 1", 2)?;
        let names = |store: &ClipboardStore| -> Result<Vec<String>, ClipboardError> {
            Ok(store.snippets()?.into_iter().map(|snippet| snippet.name).collect())
        };
        assert_eq!(names(&store)?, ["address", "Firma"]);

        let id = store.snippets()?[1].id;
        assert_eq!(store.use_snippet(id)?.as_deref(), Some("Un saludo,\nAna"));
        assert_eq!(names(&store)?, ["Firma", "address"]);

        store.save_snippet(Some(id), "Signature", "Best,\nAna", 3)?;
        assert_eq!(
            store.snippets()?[0],
            Snippet { id, name: "Signature".into(), text: "Best,\nAna".into(), use_count: 1 }
        );

        store.delete_snippet(id)?;
        assert_eq!(names(&store)?, ["address"]);
        assert_eq!(store.use_snippet(id)?, None);
        assert!(store.save_snippet(Some(id), "back", "again", 4).is_err());
        Ok(())
    }

    #[test]
    fn search_ignores_accents_and_prefers_names() {
        let snippet = |id, name: &str, text: &str| {
            Arc::new(Snippet { id, name: name.into(), text: text.into(), use_count: 0 })
        };
        let all = [
            snippet(1, "Dirección", "Calle Mayor 1"),
            snippet(2, "Pedido", "Confirme su dirección de envío"),
            snippet(3, "Firma", "Un saludo"),
        ];
        let ids = |query| -> Vec<i64> {
            search_snippets(query, &all).iter().map(|snippet| snippet.id).collect()
        };
        assert_eq!(ids("direccion"), [1, 2]);
        assert_eq!(ids("saludo"), [3]);
        assert_eq!(ids("  "), [1, 2, 3]);
        assert_eq!(ids("zzz"), Vec::<i64>::new());
    }
}
