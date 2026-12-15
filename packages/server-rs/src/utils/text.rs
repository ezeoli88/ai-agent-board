/// The start of `text`, at most `max_bytes` long and cut between characters: a
/// plain slice that ends inside one (`ñ`, an emoji) panics.
pub fn truncate(text: &str, max_bytes: usize) -> &str {
    let mut end = text.len().min(max_bytes);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_cut_between_letters() {
        assert_eq!(truncate("mañana", 2), "ma");
        assert_eq!(truncate("mañana", 3), "ma");
        assert_eq!(truncate("mañana", 4), "mañ");
        assert_eq!(truncate("ok 🚀", 6), "ok ");
        assert_eq!(truncate("🚀", 1), "");
        assert_eq!(truncate("mañana", 100), "mañana");
        assert_eq!(truncate("plain", 3), "pla");
    }
}
