use super::*;

#[test]
fn too_long_a_query_is_an_error_not_an_empty_seed_set() {
    let name = "x".repeat(MAX_NAME_BYTES + 1);
    assert_eq!(
        SeedSet::from_query(&name)
            .err()
            .as_ref()
            .map(UsageError::message),
        Some(format!("NAME exceeds the {MAX_NAME_BYTES}-byte limit").as_str())
    );
}
