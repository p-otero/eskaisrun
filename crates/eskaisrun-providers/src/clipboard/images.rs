//! The files of the images of the history, and the text found in them.

use std::path::PathBuf;

use rusqlite::{OptionalExtension, params};

use super::{ClipboardEntry, ClipboardError, ClipboardStore};

impl ClipboardStore {
    /// PNG file of an image entry.
    #[must_use]
    pub fn image_path(&self, entry: &ClipboardEntry) -> Option<PathBuf> {
        entry.image?;
        Some(self.image_dir.as_ref()?.join(format!("{}.png", entry.content_hash)))
    }

    /// Databases written before images were read lack the column.
    pub(super) fn migrate_image_text(&self) -> Result<(), ClipboardError> {
        if !self.has_column("clipboard_entries", "image_text")? {
            self.connection
                .execute_batch("ALTER TABLE clipboard_entries ADD COLUMN image_text TEXT;")?;
        }
        Ok(())
    }

    /// Images nobody has read yet, the latest first.
    ///
    /// # Errors
    /// Returns an error when SQLite cannot read Clipboard History.
    pub fn unread_images(&self) -> Result<Vec<(i64, PathBuf)>, ClipboardError> {
        let Some(directory) = &self.image_dir else {
            return Ok(Vec::new());
        };
        let mut statement = self.connection.prepare(
            "SELECT id, content_hash FROM clipboard_entries
             WHERE kind = 'image' AND image_text IS NULL ORDER BY last_used_at DESC, id DESC",
        )?;
        let images = statement.query_map([], |row| {
            Ok((row.get(0)?, directory.join(format!("{}.png", row.get::<_, String>(1)?))))
        })?;
        images.collect::<rusqlite::Result<Vec<_>>>().map_err(ClipboardError::from)
    }

    /// Keep what was found in an image, empty when it has no text. Returns whether it still exists.
    ///
    /// # Errors
    /// Returns an error when SQLite cannot update the entry.
    pub fn set_image_text(&self, id: i64, found: &str) -> Result<bool, ClipboardError> {
        let changed = self.connection.execute(
            "UPDATE clipboard_entries SET image_text = ?1 WHERE id = ?2 AND kind = 'image'",
            params![found.trim(), id],
        )?;
        Ok(changed > 0)
    }

    /// All the text found in an image; `None` when it has none or has not been read.
    ///
    /// # Errors
    /// Returns an error when SQLite cannot read Clipboard History.
    pub fn image_text(&self, id: i64) -> Result<Option<String>, ClipboardError> {
        self.connection
            .query_row(
                "SELECT image_text FROM clipboard_entries WHERE id = ?1 AND image_text <> ''",
                params![id],
                |row| row.get(0),
            )
            .optional()
            .map_err(ClipboardError::from)
    }
}
