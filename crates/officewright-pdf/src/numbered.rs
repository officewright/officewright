use std::collections::HashMap;
use std::hash::Hash;

/// Different things in the order of their first use, each with its number, from 0.
///
/// A thing is looked up by its hash, so that thousands of different ones, such as the parts
/// that the crops of a document leave of a picture, are not compared with each other.
#[derive(Clone, Debug)]
pub(crate) struct Numbered<T> {
    things: Vec<T>,
    /// The number of each; empty until one is looked up, and after
    /// [`forget_numbers`](Self::forget_numbers).
    numbers: HashMap<T, usize>,
}

impl<T> Default for Numbered<T> {
    fn default() -> Self {
        Self {
            things: Vec::new(),
            numbers: HashMap::new(),
        }
    }
}

impl<T: Clone + Eq + Hash> Numbered<T> {
    /// The number of `thing`, which gets the next one if it is new.
    pub(crate) fn number(&mut self, thing: &T) -> usize {
        if self.numbers.len() < self.things.len() {
            self.numbers = self.things.iter().cloned().zip(0..).collect();
        }
        if let Some(&number) = self.numbers.get(thing) {
            return number;
        }
        let number = self.things.len();
        self.numbers.insert(thing.clone(), number);
        self.things.push(thing.clone());
        number
    }

    /// Frees the memory that looking things up takes, until one is looked up again.
    pub(crate) fn forget_numbers(&mut self) {
        self.numbers = HashMap::new();
    }
}

impl<T> Numbered<T> {
    /// The things by their numbers.
    pub(crate) fn things(&self) -> &[T] {
        &self.things
    }

    /// The things by their numbers, without what finds a number.
    pub(crate) fn into_things(self) -> Vec<T> {
        self.things
    }

    /// Whether the numbers are kept to look things up.
    #[cfg(test)]
    pub(crate) fn has_numbers(&self) -> bool {
        !self.numbers.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::hash::Hasher;

    use super::*;

    thread_local!(static COMPARED: Cell<usize> = const { Cell::new(0) });

    /// A number that counts how often it is compared.
    #[derive(Clone, Debug)]
    struct Counted(u32);

    impl PartialEq for Counted {
        fn eq(&self, other: &Self) -> bool {
            COMPARED.set(COMPARED.get() + 1);
            self.0 == other.0
        }
    }

    impl Eq for Counted {}

    impl Hash for Counted {
        fn hash<H: Hasher>(&self, state: &mut H) {
            self.0.hash(state);
        }
    }

    #[test]
    fn numbers_things_in_the_order_of_their_first_use() {
        let mut numbered = Numbered::default();
        let numbers = ["b", "a", "b", "c", "a"].map(|thing| numbered.number(&thing));
        assert_eq!(numbers, [0, 1, 0, 2, 1]);
        assert_eq!(numbered.things(), ["b", "a", "c"]);
        // What was numbered keeps its number after the numbers were freed.
        numbered.forget_numbers();
        assert!(!numbered.has_numbers());
        assert_eq!(
            ["c", "d", "b"].map(|thing| numbered.number(&thing)),
            [2, 3, 0]
        );
        assert_eq!(numbered.things(), ["b", "a", "c", "d"]);
    }

    #[test]
    fn does_not_compare_each_thing_with_all_others() {
        let mut numbered = Numbered::default();
        for _ in 0..2 {
            for i in 0..10_000 {
                assert_eq!(numbered.number(&Counted(i)), i as usize);
            }
        }
        // Once for each found again, and seldom more.
        assert!(COMPARED.get() < 30_000, "{}", COMPARED.get());
    }
}
