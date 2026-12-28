//! Finds something in a table that is sorted by a number.

/// The place of `key` among `count` numbers in rising order.
pub fn find(count: usize, key: u32, at: impl Fn(usize) -> u32) -> Option<usize> {
    let (mut first, mut left) = (0, count);
    while left > 0 {
        let half = left / 2;
        if at(first + half) < key {
            first += half + 1;
            left -= half + 1;
        } else {
            left = half;
        }
    }
    (first < count && at(first) == key).then_some(first)
}

#[cfg(test)]
mod tests {
    use super::find;

    #[test]
    fn finds_all_and_nothing_else() {
        for count in 0..40 {
            let table: Vec<u32> = (0..count).map(|i| i * 3 + 1).collect();
            for key in 0..130 {
                assert_eq!(find(table.len(), key, |i| table[i]), table.iter().position(|k| *k == key), "{key} of {count}");
            }
        }
    }

    #[test]
    fn takes_the_first_of_equal_ones() {
        let table = [1, 4, 4, 4, 9];
        assert_eq!(find(table.len(), 4, |i| table[i]), Some(1));
    }
}
