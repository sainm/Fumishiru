//! OIDC 認証クライアント。

#![forbid(unsafe_code)]

pub mod oidc;

pub use oidc::{OidcConfig, OidcError, OidcIdentity, OidcLogout, OidcRuntime};
