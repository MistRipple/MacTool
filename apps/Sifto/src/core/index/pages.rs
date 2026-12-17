//! Immutable index versions share sealed pages. An edit copies only its page.
use std::ops::{Index, IndexMut};
use std::sync::Arc;

const PAGE: usize = 256;

#[derive(Debug, Clone)]
pub struct Pages<T> {
    pages: Vec<Arc<Vec<T>>>,
    len: usize,
}

impl<T> Default for Pages<T> {
    fn default() -> Self {
        Self {
            pages: Vec::new(),
            len: 0,
        }
    }
}

impl<T> Pages<T> {
    pub fn len(&self) -> usize {
        self.len
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    pub fn get(&self, index: usize) -> Option<&T> {
        self.pages.get(index / PAGE)?.get(index % PAGE)
    }
    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.pages.iter().flat_map(|page| page.iter())
    }
}

impl<T: Clone> Pages<T> {
    pub fn push(&mut self, value: T) {
        if self.len.is_multiple_of(PAGE) {
            self.pages.push(Arc::new(Vec::with_capacity(PAGE)));
        }
        Arc::make_mut(self.pages.last_mut().unwrap()).push(value);
        self.len += 1;
    }
}

impl<T> Index<usize> for Pages<T> {
    type Output = T;
    fn index(&self, index: usize) -> &T {
        self.get(index).expect("index node")
    }
}

impl<T: Clone> IndexMut<usize> for Pages<T> {
    fn index_mut(&mut self, index: usize) -> &mut T {
        assert!(index < self.len);
        &mut Arc::make_mut(&mut self.pages[index / PAGE])[index % PAGE]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn versions_share_untouched_pages_and_keep_retired_data_isolated() {
        let mut original = Pages::default();
        for n in 0..1000 {
            original.push(n);
        }
        let mut next = original.clone();
        next[300] = 99;
        next.push(1000);
        assert_eq!(original[300], 300);
        assert_eq!(original.len(), 1000);
        assert_eq!(next.len(), 1001);
        assert!(Arc::ptr_eq(&original.pages[0], &next.pages[0]));
        assert!(!Arc::ptr_eq(&original.pages[1], &next.pages[1]));
        assert!(Arc::ptr_eq(&original.pages[2], &next.pages[2]));
        assert_eq!(next.iter().count(), 1001);
    }
}
