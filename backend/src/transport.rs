mod certificate;
use crate::config::Config;
use axum::Router;
use axum_server::{Handle, tls_rustls::RustlsConfig};
use std::{net::SocketAddr, time::Duration};

pub async fn tls_config(config: &Config) -> Result<RustlsConfig, String> {
    certificate::prepare(config).map_err(|e| format!("Cannot prepare TLS files: {e}"))?;
    RustlsConfig::from_pem_file(&config.tls_cert, &config.tls_key)
        .await
        .map_err(|_| "Cannot load Bucket TLS certificate and key. Check the PEM files, permissions, and that the key matches the certificate.".into())
}

pub async fn serve(
    listener: std::net::TcpListener,
    app: Router,
    tls: RustlsConfig,
    handle: Handle<SocketAddr>,
) -> std::io::Result<()> {
    axum_server::from_tcp_rustls(listener, tls)?
        .handle(handle)
        .serve(app.into_make_service_with_connect_info::<SocketAddr>())
        .await
}

// Preserve the configured hostname for SNI and certificate validation while
// connecting directly to the local listener. No proxy, DNS, or public ingress
// is needed for container health, and TLS verification is never bypassed.
pub async fn healthcheck(config: &Config) -> Result<(), String> {
    let fail = || "Bucket HTTPS health check failed.".to_owned();
    let bind: SocketAddr = config.bind.parse().map_err(|_| fail())?;
    let ip = if bind.ip().is_unspecified() {
        if bind.is_ipv4() {
            "127.0.0.1".parse().unwrap()
        } else {
            "::1".parse().unwrap()
        }
    } else {
        bind.ip()
    };
    let mut url = url::Url::parse(&config.public_url).map_err(|_| fail())?;
    url.set_port(Some(bind.port())).map_err(|_| fail())?;
    url.set_path("/api/health");
    let pem = tokio::fs::read(&config.tls_cert)
        .await
        .map_err(|_| fail())?;
    let certs = reqwest::Certificate::from_pem_bundle(&pem).map_err(|_| fail())?;
    let mut client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(4))
        .resolve(
            url.host_str().ok_or_else(fail)?,
            SocketAddr::new(ip, bind.port()),
        );
    for cert in certs {
        client = client.add_root_certificate(cert);
    }
    let response = client
        .build()
        .map_err(|_| fail())?
        .get(url)
        .send()
        .await
        .map_err(|_| fail())?;
    if !response.status().is_success() {
        return Err(fail());
    }
    let value: serde_json::Value = response.json().await.map_err(|_| fail())?;
    if value["status"] != "ok" {
        return Err(fail());
    }
    Ok(())
}

pub fn reload_on_signal(config: Config, tls: RustlsConfig) -> std::io::Result<()> {
    let settings = config.clone();
    let live = tls.clone();
    tokio::spawn(async move {
        let mut pending = false;
        loop {
            tokio::time::sleep(Duration::from_secs(3600)).await;
            let config = settings.clone();
            match tokio::task::spawn_blocking(move || certificate::refresh(&config)).await {
                Ok(Ok(changed)) => pending |= changed,
                _ => {
                    tracing::error!("Cannot check Bucket certificate renewal; retrying in an hour");
                    continue;
                }
            }
            if pending {
                pending = live
                    .reload_from_pem_file(&settings.tls_cert, &settings.tls_key)
                    .await
                    .is_err();
                if pending {
                    tracing::error!("Cannot activate renewed certificate; retrying in an hour");
                }
            }
        }
    });
    #[cfg(unix)]
    {
        let mut hup = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup())?;
        tokio::spawn(async move {
            while hup.recv().await.is_some() {
                match tls
                    .reload_from_pem_file(&config.tls_cert, &config.tls_key)
                    .await
                {
                    Ok(()) => tracing::info!("Bucket TLS certificate reloaded"),
                    Err(_) => tracing::error!(
                        "Cannot reload Bucket TLS files; the previous certificate remains active"
                    ),
                }
            }
        });
    }
    #[cfg(not(unix))]
    let _ = (config, tls);
    Ok(())
}
