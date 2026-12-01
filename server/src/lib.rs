//! SoilBoring server library: the HTTP API of the field log, the business records and the
//! worksheets, a drop-in replacement for the Python server in `backend/app` (same paths, JSON,
//! status codes, error texts and stored documents). See `server/ARCHITECTURE.md`.

pub mod ags;
pub mod ags_import;
pub mod app;
pub mod audit;
pub mod auth;
pub mod calc;
pub mod calcbase;
pub mod cli;
pub mod config;
pub mod details;
pub mod docstore;
pub mod eng;
pub mod entities;
pub mod error;
pub mod fields;
pub mod geo;
pub mod hooks;
pub mod mailer;
pub mod models;
pub mod py;
pub mod pycsv;
pub mod pyjson;
pub mod records;
pub mod routers;
pub mod secrets;
pub mod seismic;
pub mod sheets;
pub mod signup;
pub mod storage;
pub mod validate;
pub mod workflow;
