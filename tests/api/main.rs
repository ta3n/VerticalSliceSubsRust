//! HTTP-level tests of the API against real PostgreSQL and Redis (Docker required).

mod support;

mod auth;
mod billing;
mod invoices;
mod lifecycle;
mod plans;
mod platform;
mod renewals;
mod search;
mod subscriptions;
