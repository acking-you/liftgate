use super::{Document, Hit, Query};
use std::collections::HashMap;

// Unicode character pairs work without a dictionary for Chinese and for punctuated
// model names. Postings stay in document order. Verify substrings on the rarest list.
pub(super) fn grams(s: &str) -> impl Iterator<Item = (char, char)> + '_ {
    s.chars().zip(s.chars().skip(1))
}
#[derive(Default)]
pub struct Index {
    docs: Vec<Document>,
    postings: HashMap<(char, char), Vec<usize>>,
}
impl FromIterator<Document> for Index {
    fn from_iter<T: IntoIterator<Item = Document>>(docs: T) -> Self {
        let mut index = Self::default();
        for doc in docs {
            let n = index.docs.len();
            for gram in grams(&doc.text) {
                let list = index.postings.entry(gram).or_default();
                if list.last() != Some(&n) {
                    list.push(n);
                }
            }
            index.docs.push(doc);
        }
        index
    }
}
impl Index {
    pub fn hits<'a>(&'a self, q: &'a Query) -> impl Iterator<Item = &'a Hit> {
        let shortlist = q
            .grams
            .iter()
            .map(|g| self.postings.get(g).map_or(&[][..], Vec::as_slice))
            .min_by_key(|p| p.len());
        let count = shortlist.map_or(self.docs.len(), <[usize]>::len);
        (0..count).filter_map(move |n| {
            let id = shortlist.map_or(Some(n), |p| p.get(n).copied())?;
            let doc = self.docs.get(id)?;
            q.matches(doc).then_some(&doc.hit)
        })
    }
}
