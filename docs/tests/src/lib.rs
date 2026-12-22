//! The examples of the guide, as documentation tests: `cargo test -p guide_tests --doc`

#[doc = include_str!("../../src/library.md")]
pub mod library {}

#[doc = include_str!("../../src/migration-types.md")]
pub mod migration_types {}

#[doc = include_str!("../../src/recipes.md")]
pub mod recipes {}

#[doc = include_str!("../../src/transactions.md")]
pub mod transactions {}

#[doc = include_str!("../../src/concurrency.md")]
pub mod concurrency {}

#[doc = include_str!("../../src/backends.md")]
pub mod backends {}

#[doc = include_str!("../../src/upgrading.md")]
pub mod upgrading {}
