//! Names that differ only in upper and lower case.

/// `name` as Windows compares it, letter by letter: `ß` is not `SS`.
pub(super) fn ignoring_case(name: &str) -> String {
    let upper = |letter: char| {
        let mut upper = letter.to_uppercase();
        match (upper.next(), upper.next()) {
            (Some(one), None) => one,
            _ => letter,
        }
    };
    name.chars().map(upper).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_are_compared_one_by_one() {
        assert_eq!(
            ignoring_case("Caf\u{e9}.ESP"),
            ignoring_case("CAF\u{c9}.esp")
        );
        assert_ne!(ignoring_case("stra\u{df}e"), ignoring_case("strasse"));
    }
}
