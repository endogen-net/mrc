use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub const KEYS: &str = "abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Item {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub selector: String,
    pub key: char,
    pub selected_at: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct History {
    pub items: Vec<Item>,
}

#[derive(Clone, Debug)]
pub struct InputItem {
    pub id: String,
    pub name: String,
    pub selector: String,
}

pub struct Picker {
    pub items: Vec<Item>,
    pub available: Vec<InputItem>,
}

/// Name letters in lowercase, name digits, then name letters in uppercase.
pub fn related(name: &str) -> Vec<char> {
    let chars: Vec<_> = name.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    let mut keys = Vec::new();
    keys.extend(
        chars
            .iter()
            .filter(|c| c.is_ascii_alphabetic())
            .map(char::to_ascii_lowercase),
    );
    keys.extend(chars.iter().copied().filter(char::is_ascii_digit));
    keys.extend(
        chars
            .iter()
            .filter(|c| c.is_ascii_alphabetic())
            .map(char::to_ascii_uppercase),
    );
    let mut seen = HashSet::new();
    keys.retain(|key| seen.insert(*key));
    keys
}

/// Exhaust each unshifted tier before considering uppercase, even for fallback.
fn candidates(name: &str) -> Vec<char> {
    let related = related(name);
    let mut keys = Vec::new();
    for tier in [
        "abcdefghijklmnopqrstuvwxyz",
        "0123456789",
        "ABCDEFGHIJKLMNOPQRSTUVWXYZ",
    ] {
        keys.extend(related.iter().copied().filter(|key| tier.contains(*key)));
        keys.extend(tier.chars().filter(|key| !related.contains(key)));
    }
    keys
}

fn free_key(name: &str, items: &[Item]) -> Option<char> {
    candidates(name)
        .into_iter()
        .find(|key| !items.iter().any(|i| i.key == *key))
}

impl Picker {
    pub fn new(names: Vec<InputItem>, history: &History) -> Self {
        let mut seen = HashSet::new();
        let names: Vec<_> = names
            .into_iter()
            .filter(|n| !n.id.is_empty() && seen.insert(n.id.clone()))
            .collect();
        let mut remembered: Vec<_> = history
            .items
            .iter()
            .filter(|i| seen.contains(&i.id) && i.selected_at.is_some())
            .cloned()
            .collect();
        remembered.sort_by_key(|a| std::cmp::Reverse(a.selected_at));
        remembered.truncate(KEYS.len());
        let mut items = Vec::new();
        for mut item in remembered {
            let input = names.iter().find(|n| n.id == item.id).unwrap();
            item.name = input.name.clone();
            item.selector = input.selector.clone();
            if items.iter().any(|i: &Item| i.key == item.key) {
                item.key = free_key(&item.selector, &items).expect("fewer than 62 items");
            }
            items.push(item);
        }
        Self {
            items,
            available: names,
        }
    }

    /// Search labels only; identifiers and selectors remain private.
    pub fn search(&self, query: &str) -> Vec<&InputItem> {
        let query = query.to_lowercase();
        let mut results: Vec<_> = self
            .available
            .iter()
            .filter(|i| i.name.to_lowercase().contains(&query))
            .collect();
        results.sort_by_key(|i| {
            self.items
                .iter()
                .position(|a| a.id == i.id)
                .unwrap_or(usize::MAX)
        });
        results
    }

    pub fn select_id(&mut self, id: &str, now: u64) -> Option<String> {
        if !self.items.iter().any(|i| i.id == id) {
            let input = self.available.iter().find(|i| i.id == id)?.clone();
            let known = self.items.iter().map(|i| i.id.clone()).collect();
            self.admit(input, &known);
        }
        let index = self.items.iter().position(|i| i.id == id)?;
        let mut item = self.items.remove(index);
        item.selected_at = Some(now);
        let id = item.id.clone();
        self.items.insert(0, item);
        Some(id)
    }

    fn admit(&mut self, name: InputItem, known: &HashSet<String>) {
        let boundary = self.items.len().div_ceil(2);
        let related = related(&name.selector);
        for key in candidates(&name.selector) {
            match self.items.iter().position(|i| i.key == key) {
                None => {
                    self.items.push(Item {
                        id: name.id,
                        name: name.name,
                        selector: name.selector,
                        key,
                        selected_at: None,
                    });
                    return;
                }
                Some(owner)
                    if owner >= boundary
                        && known.contains(&self.items[owner].id)
                        && related.contains(&key) =>
                {
                    let mut displaced = self.items.remove(owner);
                    // Reserve the stolen key before repairing its former owner.
                    self.items.push(Item {
                        id: name.id,
                        name: name.name,
                        selector: name.selector,
                        key,
                        selected_at: None,
                    });
                    if let Some(replacement) = free_key(&displaced.selector, &self.items) {
                        displaced.key = replacement;
                        self.items.insert(owner, displaced);
                    } else if owner < self.items.len() - 1 {
                        // The incoming item is last; evict the previous bottom item.
                        let bottom = self.items.remove(self.items.len() - 2);
                        displaced.key = bottom.key;
                        self.items.insert(owner, displaced);
                    }
                    return;
                }
                _ => {}
            }
        }
        let key = free_key(&name.selector, &self.items)
            .unwrap_or_else(|| self.items.pop().expect("full list").key);
        self.items.push(Item {
            id: name.id,
            name: name.name,
            selector: name.selector,
            key,
            selected_at: None,
        });
    }
}

impl History {
    pub fn validate(&self) -> Result<(), &'static str> {
        let mut names = HashSet::new();
        for item in &self.items {
            if item.id.is_empty()
                || item.id.contains(['\n', '\r', '\t'])
                || !KEYS.contains(item.key)
                || !names.insert(&item.id)
            {
                return Err("invalid history entry or duplicate item");
            }
        }
        Ok(())
    }

    pub fn update(&mut self, picker: &Picker, available: &HashSet<String>) {
        // Absent items retain recency and a preferred key, but reserve no active keys.
        self.items.retain(|i| !available.contains(&i.id));
        self.items.splice(0..0, picker.items.iter().cloned());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn names(values: &[&str]) -> Vec<InputItem> {
        values
            .iter()
            .map(|s| InputItem {
                id: s.to_string(),
                name: s.to_string(),
                selector: s.to_string(),
            })
            .collect()
    }
    #[test]
    fn no_keys_until_selected_and_legacy_unselected_ignored() {
        let legacy = Item {
            id: "Alpha".into(),
            name: "Alpha".into(),
            selector: "Alpha".into(),
            key: 'a',
            selected_at: None,
        };
        let mut p = Picker::new(
            names(&["Alpha", "Beta"]),
            &History {
                items: vec![legacy],
            },
        );
        assert!(p.items.is_empty());
        assert_eq!(p.search("").len(), 2);
        assert_eq!(p.select_id("Beta", 1), Some("Beta".into()));
        assert_eq!(p.items.len(), 1);
        assert_eq!(p.items[0].key, 'b');
        assert_eq!(p.select_id("missing", 2), None);
        let mut h = History::default();
        h.update(&p, &p.available.iter().map(|i| i.id.clone()).collect());
        assert_eq!(h.items.len(), 1);
        let p = Picker::new(names(&["Alpha", "Beta"]), &h);
        assert_eq!(p.items[0].key, 'b');
    }
    #[test]
    fn reclaim_only_on_selection_and_keep_every_input_searchable() {
        let mut p = Picker::new(
            names(&["Top", "Other", "Idle", "End", "Item9"]),
            &History::default(),
        );
        for (n, id) in ["End", "Idle", "Other", "Top"].iter().enumerate() {
            p.select_id(id, n as u64 + 1);
        }
        assert_eq!(p.items[2].key, 'i');
        p.select_id("Item9", 5);
        assert_eq!(p.items[0].key, 'i');
        assert_eq!(p.items.iter().find(|i| i.id == "Idle").unwrap().key, 'd');
        let key = p.items[0].key;
        p.select_id("Top", 6);
        p.select_id("Item9", 7);
        assert_eq!(p.items[0].key, key);
        let input: Vec<_> = (0..100)
            .map(|n| InputItem {
                id: n.to_string(),
                name: format!("Item{n}"),
                selector: "i".into(),
            })
            .collect();
        let mut p = Picker::new(input, &History::default());
        for n in 0..100 {
            p.select_id(&n.to_string(), n + 1);
        }
        assert_eq!(p.items.len(), 62);
        assert_eq!(
            p.items.iter().map(|i| i.key).collect::<HashSet<_>>().len(),
            62
        );
        assert_eq!(p.search("").len(), 100);
        p.select_id("0", 101);
        assert_eq!(p.items[0].id, "0");
    }
    #[test]
    fn search_is_case_insensitive_and_does_not_search_private_fields() {
        let p = Picker::new(
            vec![InputItem {
                id: "private".into(),
                name: "Visible Path".into(),
                selector: "secret".into(),
            }],
            &History::default(),
        );
        assert_eq!(p.search("PATH").len(), 1);
        assert!(p.search("private").is_empty());
        assert!(p.search("secret").is_empty());
    }
    #[test]
    fn lowercase_before_digits_and_uppercase() {
        assert_eq!(candidates("Item9")[..4], ['i', 't', 'e', 'm']);
        let mut p = Picker::new(names(&["i", "I9", "I"]), &History::default());
        p.select_id("i", 1);
        p.select_id("I9", 2);
        p.select_id("I", 3);
        assert!(p.items.iter().all(|i| i.key.is_ascii_lowercase()));
    }
}
