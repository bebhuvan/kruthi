//! Shelves, and how a person has arranged and named the books on this device.
//!
//! None of this is synced yet.

use rusqlite::{params, OptionalExtension, Row, TransactionBehavior};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::{Result, StoreError};
use crate::Store;

/// A named shelf.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shelf {
    pub id: String,
    pub name: String,
}

/// What a person chose for a book, on top of what its file says.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BookCard {
    pub book_id: String,
    /// `None` for a book that has not been put on a shelf.
    pub shelf_id: Option<String>,
    /// Shown instead of the title in the file.
    pub title: Option<String>,
    /// Shown instead of the authors in the file.
    pub author: Option<String>,
    /// The app's own name for a cover, such as a colour. `None` for the usual one.
    pub cover: Option<String>,
    /// The first words of the story, for showing beside the cover.
    pub opening: Option<String>,
}

impl Store {
    /// All shelves, in the order they were made.
    pub fn list_shelves(&self) -> Result<Vec<Shelf>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT id, name FROM shelves ORDER BY position, id")?;
        let rows = stmt.query_map([], |row| Ok(Shelf { id: row.get(0)?, name: row.get(1)? }))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Add a shelf after the others. If one has this name already, that one is returned.
    pub fn create_shelf(&mut self, name: &str) -> Result<Shelf> {
        let name = shelf_name(name)?;
        // Two windows can be open on one library.
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let same = tx
            .query_row("SELECT id, name FROM shelves WHERE name = ?1", [name], |row| {
                Ok(Shelf { id: row.get(0)?, name: row.get(1)? })
            })
            .optional()?;
        if let Some(shelf) = same {
            return Ok(shelf);
        }
        let shelf = Shelf { id: Uuid::now_v7().to_string(), name: name.to_string() };
        tx.execute(
            "INSERT INTO shelves (id, name, position)
             VALUES (?1, ?2, (SELECT COALESCE(MAX(position), 0) + 1 FROM shelves))",
            params![shelf.id, shelf.name],
        )?;
        tx.commit()?;
        Ok(shelf)
    }

    /// Rename a shelf. Returns `false` if there is no such shelf, and fails if another one
    /// has the name.
    pub fn rename_shelf(&mut self, shelf_id: &str, name: &str) -> Result<bool> {
        let name = shelf_name(name)?;
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let is_taken: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM shelves WHERE name = ?2 AND id <> ?1)",
            params![shelf_id, name],
            |row| row.get(0),
        )?;
        if is_taken {
            return Err(StoreError::InvalidInput(format!("there is a shelf named {name} already")));
        }
        let changed =
            tx.execute("UPDATE shelves SET name = ?2 WHERE id = ?1", params![shelf_id, name])?;
        tx.commit()?;
        Ok(changed > 0)
    }

    /// Remove a shelf. Its books stay in the library, on no shelf.
    pub fn delete_shelf(&mut self, shelf_id: &str) -> Result<bool> {
        Ok(self.conn.execute("DELETE FROM shelves WHERE id = ?1", [shelf_id])? > 0)
    }

    /// What was chosen for a book, or the defaults.
    pub fn book_card(&self, book_id: &str) -> Result<BookCard> {
        let mut stmt = self
            .conn
            .prepare_cached(&format!("SELECT {CARD_COLUMNS} FROM book_cards WHERE book_id = ?1"))?;
        let card = stmt.query_row([book_id], row_to_card).optional()?;
        Ok(card.unwrap_or_else(|| BookCard { book_id: book_id.to_string(), ..Default::default() }))
    }

    /// Everything chosen for any book. Books with the defaults may be missing.
    pub fn list_book_cards(&self) -> Result<Vec<BookCard>> {
        let mut stmt =
            self.conn.prepare_cached(&format!("SELECT {CARD_COLUMNS} FROM book_cards"))?;
        let rows = stmt.query_map([], row_to_card)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Save what was chosen for a book that is in the library.
    pub fn save_book_card(&mut self, card: &BookCard) -> Result<()> {
        self.conn.execute(
            "INSERT INTO book_cards (book_id, shelf_id, title, author, cover, opening)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(book_id) DO UPDATE SET
                shelf_id = excluded.shelf_id,
                title = excluded.title,
                author = excluded.author,
                cover = excluded.cover,
                opening = excluded.opening",
            params![card.book_id, card.shelf_id, card.title, card.author, card.cover, card.opening],
        )?;
        Ok(())
    }
}

const CARD_COLUMNS: &str = "book_id, shelf_id, title, author, cover, opening";

fn row_to_card(row: &Row<'_>) -> rusqlite::Result<BookCard> {
    Ok(BookCard {
        book_id: row.get(0)?,
        shelf_id: row.get(1)?,
        title: row.get(2)?,
        author: row.get(3)?,
        cover: row.get(4)?,
        opening: row.get(5)?,
    })
}

fn shelf_name(name: &str) -> Result<&str> {
    let name = name.trim();
    if name.is_empty() {
        return Err(StoreError::InvalidInput("a shelf needs a name".into()));
    }
    Ok(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BookRecord;

    #[test]
    fn a_removed_shelf_leaves_its_books() {
        let mut store = Store::open_in_memory().unwrap();
        store.upsert_book(&BookRecord::new("b", "Emma", 1)).unwrap();
        let fields = store.create_shelf(" Fields ").unwrap();
        store.create_shelf("ಕನ್ನಡ").unwrap();
        assert_eq!(store.create_shelf("Fields").unwrap(), fields);
        assert_eq!(store.list_shelves().unwrap().len(), 2);
        assert!(store.create_shelf("  ").is_err());

        let mut card = store.book_card("b").unwrap();
        assert_eq!(card.shelf_id, None);
        card.shelf_id = Some(fields.id.clone());
        card.title = Some("Emma, again".into());
        store.save_book_card(&card).unwrap();
        // Opening the file again must not undo what was chosen.
        store.upsert_book(&BookRecord::new("b", "emma.epub", 2)).unwrap();
        assert_eq!(store.book_card("b").unwrap(), card);

        assert!(store.rename_shelf(&fields.id, "ಕನ್ನಡ").is_err());
        assert!(store.rename_shelf(&fields.id, "Meadows").unwrap());
        assert!(store.delete_shelf(&fields.id).unwrap());
        assert_eq!(store.book_card("b").unwrap().shelf_id, None);
        assert_eq!(store.list_book_cards().unwrap()[0].title, card.title);
    }
}
