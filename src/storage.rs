use std::path::PathBuf;

use url::Url;

use crate::messages::Change;
use crate::net::{data_dir, hash_text, write_private};

const ORIGIN_LIMIT: usize = 5 * 1024 * 1024;
const OPEN_LIMIT: usize = 4;

type Items = Vec<(String, String)>;

impl Change {
    pub fn apply(self, items: &mut Items) {
        match self {
            Change::Clear => items.clear(),
            Change::Remove(key) => items.retain(|(known, _)| *known != key),
            Change::Set(key, value) => {
                let total: usize = items.iter().map(|(key, value)| key.len() + value.len()).sum();
                items.retain(|(known, _)| *known != key);
                if total + key.len() + value.len() <= ORIGIN_LIMIT {
                    items.push((key, value));
                }
            }
        }
    }
}

struct Place {
    path: PathBuf,
    items: Items,
    changed: bool,
}

impl Place {
    fn save(&mut self) {
        if !std::mem::take(&mut self.changed) {
            return;
        }

        if self.items.is_empty() {
            let _ = std::fs::remove_file(&self.path);
            return;
        }

        if let Ok(data) = postcard::to_stdvec(&self.items) {
            let _ = write_private(&self.path, &data);
        }
    }
}

#[derive(Default)]
pub struct Storage {
    places: Vec<Place>,
}

fn folder() -> PathBuf {
    data_dir().join("storage")
}

impl Storage {
    fn place(&mut self, url: &Url) -> Option<&mut Place> {
        if !matches!(url.scheme(), "http" | "https") {
            return None;
        }

        let path = folder().join(format!("{:016x}", hash_text(&url.origin().ascii_serialization())));
        let known = self.places.iter().position(|place| place.path == path);
        let place = match known {
            Some(index) => self.places.remove(index),
            None => {
                let data = std::fs::read(&path).unwrap_or_default();

                Place { items: postcard::from_bytes(&data).unwrap_or_default(), path, changed: false }
            }
        };
        self.places.push(place);
        if self.places.len() > OPEN_LIMIT {
            self.places.remove(0).save();
        }

        self.places.last_mut()
    }

    pub fn read(&mut self, url: &Url) -> Items {
        self.place(url).map_or(Vec::new(), |place| place.items.clone())
    }

    pub fn change(&mut self, url: &Url, change: Change) {
        if let Some(place) = self.place(url) {
            change.apply(&mut place.items);
            place.changed = true;
        }
    }

    pub fn save(&mut self) {
        self.places.iter_mut().for_each(Place::save);
    }

    pub fn clear(&mut self) {
        self.places.clear();
        let _ = std::fs::remove_dir_all(folder());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_replace_older_values() {
        let mut items = Items::new();
        Change::Set("a".to_string(), "1".to_string()).apply(&mut items);
        Change::Set("a".to_string(), "2".to_string()).apply(&mut items);
        Change::Set("big".to_string(), "x".repeat(ORIGIN_LIMIT)).apply(&mut items);
        assert_eq!(items, [("a".to_string(), "2".to_string())]);
        Change::Clear.apply(&mut items);
        assert!(items.is_empty());
    }
}
