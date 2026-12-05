/*!
Migration tag validation
*/

/// A "simple" tag contains only `[a-z0-9-]` characters
pub(crate) fn is_valid_simple_tag(tag: &str) -> bool {
    !tag.is_empty()
        && tag
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// A "full" tag is a 14-digit (timestamp-style) prefix followed by a name:
/// `[0-9]{14}_[a-z0-9_-]+`
///
/// Generated tags (the `migrant` CLI tool and `migrant_lib::new`) only use `-` in
/// the name, but `_` is accepted since 0.x allowed it.
pub(crate) fn is_valid_full_tag(tag: &str) -> bool {
    match tag.split_once('_') {
        Some((stamp, rest)) => {
            stamp.len() == 14
                && stamp.bytes().all(|b| b.is_ascii_digit())
                && !rest.is_empty()
                && rest
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        }
        None => false,
    }
}

/// Either a simple tag (`[a-z0-9-]+`) or a full tag (`[0-9]{14}_[a-z0-9_-]+`)
pub(crate) fn is_valid_opt_stamped_tag(tag: &str) -> bool {
    is_valid_simple_tag(tag) || is_valid_full_tag(tag)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simple_tags() {
        assert!(is_valid_simple_tag("initial"));
        assert!(is_valid_simple_tag("create-users-table"));
        assert!(is_valid_simple_tag("v2"));
        assert!(!is_valid_simple_tag(""));
        assert!(!is_valid_simple_tag("Initial"));
        assert!(!is_valid_simple_tag("with_underscore"));
        assert!(!is_valid_simple_tag("with space"));
    }

    #[test]
    fn full_tags() {
        assert!(is_valid_full_tag("20170812145327_initial"));
        assert!(is_valid_full_tag("20170812145327_create-users"));
        assert!(!is_valid_full_tag("initial"));
        assert!(!is_valid_full_tag("2017_initial"));
        assert!(!is_valid_full_tag("2017081214532x_initial"));
        assert!(!is_valid_full_tag("20170812145327_"));
        assert!(is_valid_full_tag("20170812145327_two_parts"));
        assert!(is_valid_full_tag("20260505000000_s3_storage"));
        assert!(is_valid_full_tag("20170812145327_a_b-c_d2"));
        assert!(!is_valid_full_tag("201708121453270_initial"));
        assert!(!is_valid_full_tag("20170812145327_Upper"));
        assert!(!is_valid_full_tag("20170812145327_with_Upper"));
        assert!(!is_valid_full_tag("20170812145327_with space"));
        assert!(!is_valid_full_tag("2017081214532_initial"));
        assert!(!is_valid_full_tag("_initial"));
    }

    #[test]
    fn opt_stamped_tags() {
        assert!(is_valid_opt_stamped_tag("initial"));
        assert!(is_valid_opt_stamped_tag("20170812145327_initial"));
        assert!(is_valid_opt_stamped_tag("20260505000000_s3_storage"));
        assert!(!is_valid_opt_stamped_tag("bad_tag"));
        assert!(!is_valid_opt_stamped_tag("Initial"));
    }
}
