//! Browser identity, login and administrator authentication.
mod account;
mod captcha;
mod cli;
mod mail;
mod passkey;
mod password;
mod rate;
mod session;

use axum::{
    Extension, Router,
    extract::{Path, State},
    http::StatusCode,
    response::IntoResponse,
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rand::{RngCore, rngs::OsRng};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::{Actor, ApiError, App, Input, Result, env, flag, notify, number, ok, success};
pub(crate) use account::{duplicate_email, duplicate_name, name_rules};
pub use captcha::proof;
pub use cli::cli;
pub(crate) use mail::address;
pub use mail::send_mail;
pub(crate) use passkey::{BUMP, PERMISSIONS, require_staff};
pub use passkey::{has_perm, require_admin};
pub use password::hash_password;
pub use rate::{limit, limit_in};
pub(crate) use rate::{limit_monitoring, limit_notification_test, validate_rates};
pub use session::middleware;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/user/csrf/", get(session::csrf_token))
        .route(
            "/api/captcha/",
            get(captcha::challenge).post(captcha::validate),
        )
        .route("/api/captcha/image/{id}/", get(captcha::image))
        .route("/api/user/login/", post(password::login))
        .route("/api/user/active/", post(password::login))
        .route("/admin/logout/", post(password::logout))
        .route("/api/user/logout/", post(password::logout))
        .route("/api/user/reset-login/", post(password::change))
        .route("/api/user/username/", post(account::username))
        .route("/api/user/register/", post(account::register))
        .route("/api/user/register/activate/", post(mail::activate))
        .route("/api/user/reset/", post(mail::request_reset))
        .route("/api/user/mail-reset/", post(mail::reset))
        .route("/api/user/mail-reset/verify/", post(mail::verify_reset))
        .route("/api/user/bind-college-email/bind/", post(mail::bind))
        .route(
            "/api/user/bind-college-email/verify/",
            post(mail::verify_email),
        )
        .route("/api/user/profile/", get(account::me).post(account::edit))
        .route("/api/user/profile/{id}/", get(account::profile))
        .route(
            "/api/user/private/",
            get(account::privacy).post(account::edit_privacy),
        )
        .route("/api/management/session/", get(passkey::session))
        .route(
            "/api/management/passkeys/registration/options/",
            post(passkey::register),
        )
        .route(
            "/api/management/passkeys/authentication/options/",
            post(passkey::authenticate),
        )
        .route(
            "/api/management/passkeys/registration/verify/",
            post(passkey::verify),
        )
        .route(
            "/api/management/passkeys/authentication/verify/",
            post(passkey::verify),
        )
}

fn token() -> String {
    let mut secret = [0_u8; 32];
    OsRng.fill_bytes(&mut secret);
    URL_SAFE_NO_PAD.encode(secret)
}

fn digest(value: &str) -> String {
    hex::encode(Sha256::digest(value.as_bytes()))
}

fn field<'a>(input: &'a Value, key: &str) -> &'a str {
    input[key].as_str().unwrap_or_default().trim()
}

fn unique(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .is_some_and(|e| e.is_unique_violation())
}

#[cfg(test)]
mod tests;
