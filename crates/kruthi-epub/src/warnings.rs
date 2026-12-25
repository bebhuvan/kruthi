//! Bounded, printable notes about defects that were worked around while opening a book.

/// Most notes kept for one book; a hostile file could otherwise produce millions.
const MAX_WARNINGS: usize = 50;

/// Longest note in characters. Notes may quote text from the book.
const MAX_WARNING_CHARS: usize = 200;

/// Collects warnings, keeping each one short and free of control characters.
#[derive(Debug, Clone, Default)]
pub struct Warnings(Vec<String>);

impl Warnings {
    /// Add a note. Once the limit is reached, a single closing note replaces the rest.
    pub fn push(&mut self, warning: &str) {
        if self.0.len() < MAX_WARNINGS {
            self.0.push(
                warning
                    .chars()
                    .map(|c| if c.is_control() { ' ' } else { c })
                    .take(MAX_WARNING_CHARS)
                    .collect(),
            );
        } else if self.0.len() == MAX_WARNINGS {
            self.0.push("more problems were found but are not listed".into());
        }
    }

    /// The collected notes in the order they were added.
    pub fn into_vec(self) -> Vec<String> {
        self.0
    }
}
