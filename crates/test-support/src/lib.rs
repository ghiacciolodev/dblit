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

mod rng;
mod shop;

pub use shop::{
    CUSTOMERS, ORDERS, PRODUCTS, REVIEWS, Server, Shop, generate, generate_hostile, sql_dump,
    write_duckdb, write_sqlite,
};

pub mod certs;
pub mod devenv;

/// Seed used for the committed evaluation answers. Changing it invalidates them.
pub const SHOP_SEED: u64 = 20_261_122;
