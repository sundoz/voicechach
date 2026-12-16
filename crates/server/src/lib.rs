//! Библиотечная часть сервера. `main.rs` только собирает всё вместе,
//! а тесты используют те же функции, что и продакшен.

pub mod app;
pub mod auth;
pub mod chat;
pub mod config;
pub mod error;
pub mod extract;
mod gateway;
pub(crate) mod openapi;
pub mod routes;
pub mod state;
mod storage;
pub mod telemetry;
pub mod users;
