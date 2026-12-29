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
/// Generated tags (`Config::create_migration` and the CLI's `new`) only use `-` in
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

/// The form a timestamped tag was recorded in before 1.0.0-rc.3.
///
/// Those versions parsed the directory name `[0-9]{14}_[a-z0-9-]+`, so a
/// directory named `20260505000000_s3_storage` was recorded as
/// `20260505000000_s3`: the name truncated at its first `_`. Returns `None`
/// for a tag that is not timestamped, or whose name has no `_` (it was
/// recorded unchanged).
pub(crate) fn legacy_truncated(tag: &str) -> Option<&str> {
    if !is_valid_full_tag(tag) {
        return None;
    }
    // The stamp is 14 ascii digits followed by `_`, so the name starts at 15.
    let name_end = tag[15..].find('_')?;
    Some(&tag[..15 + name_end])
}

/// Applied tags rewritten, or left alone, by legacy-tag matching
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct LegacyPlan {
    /// `(applied, full)`: the applied tag is the legacy-truncated form of
    /// exactly one available tag, `full`
    pub(crate) rewrites: Vec<(String, String)>,
    /// Applied tags that are the legacy-truncated form of more than one
    /// available tag, so cannot be attributed to either
    pub(crate) ambiguous: Vec<String>,
}

/// Match applied tags against the available tags, allowing an applied tag to
/// be the legacy-truncated form of an available timestamped tag (see
/// [`legacy_truncated`]).
///
/// An applied tag that exactly equals an available tag always matches itself.
/// Otherwise it is rewritten to the available tag it is the legacy form of,
/// unless that is ambiguous (the same timestamp and name prefix on more than
/// one available tag), or the available tag is already recorded exactly.
/// Non-timestamped tags are never rewritten.
pub(crate) fn plan_legacy_matches(applied: &[String], available: &[String]) -> LegacyPlan {
    use std::collections::{HashMap, HashSet};

    let applied_set: HashSet<&str> = applied.iter().map(String::as_str).collect();
    let available_set: HashSet<&str> = available.iter().map(String::as_str).collect();
    // Legacy-truncated form -> the available tags that truncate to it
    let mut by_legacy: HashMap<&str, Vec<&String>> = HashMap::new();
    for full in available {
        if let Some(legacy) = legacy_truncated(full) {
            by_legacy.entry(legacy).or_default().push(full);
        }
    }
    let mut claimed: HashSet<&str> = HashSet::new();

    let mut plan = LegacyPlan::default();
    for tag in applied {
        if available_set.contains(tag.as_str()) || !is_valid_full_tag(tag) {
            continue;
        }
        match by_legacy.get(tag.as_str()).map(Vec::as_slice) {
            None | Some([]) => {}
            Some([full]) => {
                let taken = applied_set.contains(full.as_str()) || claimed.contains(full.as_str());
                if !taken {
                    claimed.insert(full);
                    plan.rewrites.push((tag.clone(), (*full).clone()));
                }
            }
            Some(_) => plan.ambiguous.push(tag.clone()),
        }
    }
    plan
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(tags: &[&str]) -> Vec<String> {
        tags.iter().map(|t| (*t).to_owned()).collect()
    }

    #[test]
    fn legacy_truncation() {
        assert_eq!(
            Some("20260505000000_s3"),
            legacy_truncated("20260505000000_s3_storage")
        );
        assert_eq!(
            Some("20261012000000_player"),
            legacy_truncated("20261012000000_player_stats")
        );
        assert_eq!(
            Some("20261012000001_player"),
            legacy_truncated("20261012000001_player_stats_backfill")
        );
        // Hyphens are part of the legacy name; only `_` truncates.
        assert_eq!(
            Some("20260505000000_add-s3"),
            legacy_truncated("20260505000000_add-s3_storage-v2")
        );
        // Recorded unchanged: no `_` in the name, or not timestamped.
        assert_eq!(None, legacy_truncated("20260505000000_s3-storage"));
        assert_eq!(None, legacy_truncated("create-users"));
        assert_eq!(None, legacy_truncated("with_underscore"));
        assert_eq!(None, legacy_truncated("2026_s3_storage"));
    }

    #[test]
    fn legacy_matches_rewrite_to_the_full_tag() {
        let available = v(&[
            "20260505000000_s3_storage",
            "20261012000000_player_stats",
            "20261012000001_plain",
        ]);
        let applied = v(&[
            "20260505000000_s3",
            "20261012000000_player",
            "20261012000001_plain",
        ]);
        let plan = plan_legacy_matches(&applied, &available);
        assert_eq!(
            vec![
                (
                    "20260505000000_s3".to_owned(),
                    "20260505000000_s3_storage".to_owned()
                ),
                (
                    "20261012000000_player".to_owned(),
                    "20261012000000_player_stats".to_owned()
                ),
            ],
            plan.rewrites
        );
        assert!(plan.ambiguous.is_empty());
    }

    #[test]
    fn exact_matches_and_unknown_tags_are_left_alone() {
        let available = v(&["20260505000000_s3_storage", "20260506000000_users"]);
        // Already full, unknown, and a different timestamp with the same name.
        let applied = v(&[
            "20260505000000_s3_storage",
            "20260507000000_gone",
            "20260606000000_s3",
        ]);
        let plan = plan_legacy_matches(&applied, &available);
        assert_eq!(LegacyPlan::default(), plan);
    }

    #[test]
    fn an_exact_match_wins_over_a_legacy_match() {
        // `..._s3` is itself available, so it is not the legacy form of
        // `..._s3_storage` even though both share the timestamp.
        let available = v(&["20260505000000_s3", "20260505000000_s3_storage"]);
        let applied = v(&["20260505000000_s3"]);
        assert_eq!(
            LegacyPlan::default(),
            plan_legacy_matches(&applied, &available)
        );
    }

    #[test]
    fn ambiguous_legacy_forms_are_not_rewritten() {
        let available = v(&["20260505000000_s3_storage", "20260505000000_s3_cache"]);
        let applied = v(&["20260505000000_s3"]);
        let plan = plan_legacy_matches(&applied, &available);
        assert!(plan.rewrites.is_empty());
        assert_eq!(v(&["20260505000000_s3"]), plan.ambiguous);
    }

    #[test]
    fn non_timestamped_tags_are_never_matched() {
        let available = v(&["create-users", "add_nothing"]);
        let applied = v(&["create", "add"]);
        assert_eq!(
            LegacyPlan::default(),
            plan_legacy_matches(&applied, &available)
        );
    }

    #[test]
    fn a_legacy_tag_does_not_claim_an_already_recorded_full_tag() {
        let available = v(&["20260505000000_s3_storage"]);
        let applied = v(&["20260505000000_s3", "20260505000000_s3_storage"]);
        assert_eq!(
            LegacyPlan::default(),
            plan_legacy_matches(&applied, &available)
        );
    }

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
