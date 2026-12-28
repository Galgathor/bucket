use crate::model;
use std::env;

#[derive(Clone)]
pub struct Config {
    pub public_url: String,
    pub mailcow_url: String,
    pub api_key: String,
    pub imap_host: String,
    pub imap_port: u16,
    pub smtp_host: String,
    pub smtp_port: u16,
    pub smtp_starttls: bool,
    pub admin: String,
    pub database: String,
    pub frontend: String,
    pub tls_cert: String,
    pub tls_key: String,
    pub bind: String,
    pub session_hours: i64,
    pub ca_cert: Option<String>,
}
impl Config {
    pub fn from_env() -> Result<Self, String> {
        let required = |key: &str| env::var(key).map_err(|_| format!("{key} is required"));
        let public_url = required("BUCKET_PUBLIC_URL")?
            .trim_end_matches('/')
            .to_owned();
        let mailcow_url = required("BUCKET_MAILCOW_URL")?
            .trim_end_matches('/')
            .to_owned();
        validate_https_origin("BUCKET_PUBLIC_URL", &public_url)?;
        validate_https_origin("BUCKET_MAILCOW_URL", &mailcow_url)?;
        let tls_cert =
            env::var("BUCKET_TLS_CERT").unwrap_or_else(|_| "/certs/fullchain.pem".into());
        let tls_key = env::var("BUCKET_TLS_KEY").unwrap_or_else(|_| "/certs/privkey.pem".into());
        if tls_cert.trim().is_empty() || tls_key.trim().is_empty() {
            return Err("BUCKET_TLS_CERT and BUCKET_TLS_KEY must point to PEM files".into());
        }
        let api_key = required("BUCKET_MAILCOW_API_KEY")?;
        if api_key.len() < 10 {
            return Err("BUCKET_MAILCOW_API_KEY is invalid".into());
        }
        let admin = model::email(&required("BUCKET_ADMIN_EMAIL")?)
            .map_err(|_| "BUCKET_ADMIN_EMAIL is invalid")?;
        let session_hours = env::var("BUCKET_SESSION_HOURS")
            .unwrap_or("12".into())
            .parse::<i64>()
            .map_err(|_| "Invalid session duration")?;
        if !(1..=168).contains(&session_hours) {
            return Err("Session duration must be 1–168 hours".into());
        }
        let imap_port = env::var("BUCKET_IMAP_PORT")
            .unwrap_or("993".into())
            .parse()
            .map_err(|_| "Invalid IMAP port")?;
        let imap_host = required("BUCKET_IMAP_HOST")?;
        let smtp_starttls = match env::var("BUCKET_SMTP_SECURITY")
            .unwrap_or("starttls".into())
            .as_str()
        {
            "starttls" => true,
            "tls" => false,
            _ => return Err("BUCKET_SMTP_SECURITY must be starttls or tls".into()),
        };
        let smtp_port = env::var("BUCKET_SMTP_PORT")
            .unwrap_or(if smtp_starttls { "587" } else { "465" }.into())
            .parse::<u16>()
            .map_err(|_| "Invalid SMTP port")?;
        if smtp_port == 0 {
            return Err("Invalid SMTP port".into());
        }
        Ok(Self {
            tls_cert,
            tls_key,
            public_url,
            mailcow_url,
            api_key,
            admin,
            session_hours,
            imap_port,
            smtp_host: env::var("BUCKET_SMTP_HOST").unwrap_or_else(|_| imap_host.clone()),
            smtp_port,
            smtp_starttls,
            ca_cert: env::var("BUCKET_CA_CERT").ok(),
            imap_host,
            database: env::var("BUCKET_DATABASE").unwrap_or("/data/bucket.db".into()),
            frontend: env::var("BUCKET_FRONTEND_DIR").unwrap_or("/app/static".into()),
            bind: env::var("BUCKET_BIND").unwrap_or("0.0.0.0:8080".into()),
        })
    }
}

pub fn validate_https_origin(name: &str, value: &str) -> Result<(), String> {
    let invalid = || {
        format!("{name} must be an HTTPS origin without credentials, a path, query, or fragment")
    };
    let url = url::Url::parse(value).map_err(|_| invalid())?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(invalid());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::validate_https_origin;

    #[test]
    fn public_and_mailcow_origins_require_https_even_on_loopback() {
        for origin in [
            "http://localhost:5173",
            "http://127.0.0.1",
            "http://[::1]",
            "http://bucket.example.com",
            "https://user:password@example.com",
            "https://example.com/api",
            "https://example.com?x=1",
            "https://example.com/#fragment",
        ] {
            assert!(validate_https_origin("test", origin).is_err(), "{origin}");
        }
        for origin in [
            "https://localhost:5173",
            "https://bucket.example.com",
            "https://[::1]:8080",
        ] {
            assert!(validate_https_origin("test", origin).is_ok(), "{origin}");
        }
    }
}
