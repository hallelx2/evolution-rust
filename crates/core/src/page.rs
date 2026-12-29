//! One page of a newest-first list.

use sqlx::{QueryBuilder, Sqlite};

const DEFAULT_LIMIT: u32 = 100;
const MAX_LIMIT: u32 = 500;

/// `before` is the id of the last row the caller has already seen.
#[derive(Debug, Clone, Default)]
pub struct Page {
    pub limit: Option<u32>,
    pub before: Option<String>,
}

impl Page {
    /// Finish a query whose `WHERE` already limits it to rows the caller may
    /// see. `table` is a fixed name from the code, never caller input.
    pub(crate) fn push(&self, query: &mut QueryBuilder<'_, Sqlite>, table: &'static str) {
        if let Some(before) = &self.before {
            query.push(format!(
                " AND (created_at, id) < (SELECT created_at, id FROM {table} WHERE id = "
            ));
            query.push_bind(before.clone());
            query.push(")");
        }
        query.push(" ORDER BY created_at DESC, id DESC LIMIT ");
        query.push_bind(self.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT));
    }
}
