//! The `shop` sample database: a small Italian e-commerce schema with deliberately awkward parts,
//! the kind real databases have and an agent must cope with:
//!
//! - `ordini.stato` is a number whose meaning lives only in documentation (4 = cancelled);
//! - `clienti.tipo` is a one-letter code;
//! - `resi.data_reso` uses `DD/MM/YYYY` while every other date is `YYYY-MM-DD`;
//! - some foreign keys are declared, others (`prodotti.categoria_id`, `clienti.id_citta`) are
//!   not, so relation inference has something to find.
//!
//! Generation is deterministic: the same seed always produces the same rows, so evaluation
//! answers stay valid across runs and machines.

mod demo;
mod rng;
mod shop;

pub use demo::write_demo;

pub use shop::{
    CUSTOMERS, ORDERS, PRODUCTS, REVIEWS, Server, Shop, generate, generate_hostile, sql_dump,
    write_duckdb, write_sqlite,
};

/// The images of `dev/compose.yaml`, by tag and digest, so the integration tests run on what
/// development runs on. A test keeps the two in step.
pub const POSTGRES_TAG: &str =
    "17-alpine@sha256:f9cf3e1f0066f0eb0c48707d864f0ac5941e9ff454a072077d97a4d278d07d73";
pub const MYSQL_TAG: &str =
    "8.4@sha256:8c233bad33d520a7aae1c1e619c3a9775f4a1ba2d463d692fada04ec7f40be00";

pub mod certs;
pub mod devenv;
pub mod release;

/// Seed used for the committed evaluation answers. Changing it invalidates them.
pub const SHOP_SEED: u64 = 20_261_122;

#[cfg(test)]
mod image_tests {
    #[test]
    fn integration_tests_use_the_images_of_the_compose_file() {
        let compose = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../dev/compose.yaml"),
        )
        .expect("read dev/compose.yaml");
        assert!(compose.contains(&format!("postgres:{}", super::POSTGRES_TAG)));
        assert!(compose.contains(&format!("mysql:{}", super::MYSQL_TAG)));
        for line in compose
            .lines()
            .filter(|l| l.trim_start().starts_with("image:"))
        {
            assert!(line.contains("@sha256:"), "not pinned by digest: {line}");
        }
    }
}
