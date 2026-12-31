//! State shared by the three sidebar lists.
use std::collections::HashSet;

#[derive(Default)]
pub struct State {
    pub search: String,
    pub env_search: String,
    pub history_search: String,
    pub selected: HashSet<String>,
    pub collapsed_days: HashSet<String>,
    /// (collection, item) on the tree clipboard; `true` = cut.
    pub clipboard: Option<(String, String, bool)>,
    pub history_pages: usize,
}
