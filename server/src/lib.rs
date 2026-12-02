//! SoilBoring server library: the HTTP API of the field log, the business records and the
//! worksheets, a drop-in replacement for the Python server in `backend/app` (same paths, JSON,
//! status codes, error texts and stored documents). See `server/ARCHITECTURE.md`.

pub mod ags;
pub mod ags_import;
pub mod analysis_runner;
pub mod analytics;
pub mod app;
pub mod audit;
pub mod auth;
pub mod calc;
pub mod calcbase;
pub mod cli;
pub mod client_reports;
pub mod config;
pub mod dashboard_charts;
pub mod data_checks;
pub mod details;
pub mod docstore;
pub mod eng;
pub mod entities;
pub mod erp_commercial;
pub mod erp_lab;
pub mod erp_ops;
pub mod erp_work;
pub mod error;
pub mod fields;
pub mod geo;
pub mod hooks;
pub mod mailer;
pub mod models;
pub mod monitor;
pub mod ollama_client;
pub mod py;
pub mod pycsv;
pub mod pyjson;
pub mod records;
pub mod report_templates;
pub mod routers;
pub mod seals;
pub mod secrets;
pub mod seismic;
pub mod sheets;
pub mod signup;
pub mod storage;
pub mod validate;
pub mod workflow;
