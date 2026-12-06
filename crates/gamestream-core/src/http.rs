use anyhow::{bail, ensure, Context, Result};
use reqwest::{Client, Url};
use serde::{Deserialize, Serialize};
use starfire_core::{
    hex,
    pairing::{crypto::*, identity::cert_signature_of, ClientIdentity},
    xml,
};
use std::time::Duration;
use subtle::ConstantTimeEq;
use x509_parser::prelude::{FromDer, X509Certificate};
use zeroize::Zeroizing;

use crate::tls;

#[derive(Serialize, Deserialize)]
pub(crate) struct Pair {
    uid: String,
    cert: String,
    key: String,
    #[serde(flatten)]
    host: StoredHost,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum StoredHost {
    Pin { host_sha256: [u8; 32] },
    Legacy { host_cert: Vec<u8> },
}

impl StoredHost {
    fn fingerprint(&self) -> [u8; 32] {
        match self {
            Self::Pin { host_sha256 } => *host_sha256,
            Self::Legacy { host_cert } => sha256(&[host_cert]),
        }
    }
}

impl Drop for Pair {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.key.zeroize();
    }
}

pub struct HostInfo {
    pub name: String,
    pub https_port: u16,
    pub codecs: u32,
    pub busy: bool,
}

pub(crate) struct Endpoint {
    base: Url,
    client: Client,
}

fn builder() -> reqwest::ClientBuilder {
    Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        // Sunshine closes these connections without a Connection header.
        .pool_max_idle_per_host(0)
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(15))
}

impl Endpoint {
    pub fn new(host: &str, port: u16) -> Result<Self> {
        ensure!(
            port != 0
                && !host.is_empty()
                && !host.contains(['/', '@', '?', '#', '\\'])
                && !host.chars().any(|c| c.is_whitespace() || c.is_control()),
            "Invalid GameStream host"
        );
        let mut base = Url::parse("http://localhost")?;
        if let Ok(ip) = host.parse() {
            base.set_ip_host(ip)
                .map_err(|_| anyhow::anyhow!("Invalid IP address"))?;
        } else {
            ensure!(!host.contains(':'), "Invalid hostname");
            base.set_host(Some(host))?;
        }
        base.set_port(Some(port))
            .map_err(|_| anyhow::anyhow!("Invalid port"))?;
        Ok(Self {
            base,
            client: builder().build()?,
        })
    }

    pub(crate) fn account(&self) -> String {
        format!(
            "deskvnc-gamestream:{}",
            self.base.origin().ascii_serialization()
        )
    }

    fn authenticated(&self, port: u16, pair: &Pair) -> Result<Self> {
        let mut base = self.base.clone();
        base.set_scheme("https")
            .map_err(|_| anyhow::anyhow!("Invalid HTTPS endpoint"))?;
        base.set_port(Some(port))
            .map_err(|_| anyhow::anyhow!("Invalid HTTPS port"))?;
        let config = tls::config(&pair.cert, &pair.key, pair.host.fingerprint())?;
        Ok(Self {
            base,
            client: builder().tls_backend_preconfigured(config).build()?,
        })
    }

    async fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<Vec<u8>> {
        let mut url = self.base.clone();
        url.set_path(path);
        url.query_pairs_mut().extend_pairs(query.iter().copied());
        let mut req = self.client.get(url);
        if query.contains(&("phrase", "getservercert")) {
            req = req.timeout(Duration::from_secs(120));
        }
        let mut response = req.send().await.map_err(reqwest::Error::without_url)?;
        ensure!(
            response.status().is_success(),
            "Sunshine {path} returned HTTP {}",
            response.status().as_u16()
        );
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(reqwest::Error::without_url)?
        {
            ensure!(
                chunk.len() <= 256 * 1024 - bytes.len(),
                "Sunshine response exceeds 256 KiB"
            );
            bytes.extend_from_slice(&chunk);
        }
        let xml = std::str::from_utf8(&bytes).context("Sunshine response is not UTF-8 XML")?;
        ensure!(
            !xml.contains("<!DOCTYPE") && !xml.contains("<!ENTITY") && !xml.contains('\0'),
            "Unsupported Sunshine XML declaration"
        );
        Ok(bytes)
    }

    async fn fields(&self, path: &str, query: &[(&str, &str)]) -> Result<xml::Flat> {
        let bytes = self.get(path, query).await?;
        let fields =
            xml::parse_flat(&bytes).map_err(|_| anyhow::anyhow!("Invalid Sunshine XML"))?;
        ensure!(
            fields.status_code == Some(200),
            "Sunshine {path} returned status {:?}",
            fields.status_code
        );
        Ok(fields)
    }

    pub(crate) async fn discover(&self) -> Result<HostInfo> {
        let fields = self.fields("/serverinfo", &[]).await?;
        let port = fields
            .get("HttpsPort")
            .context("Missing Sunshine HTTPS port")?
            .parse::<u16>()?;
        ensure!(port != 0, "Invalid Sunshine HTTPS port");
        Ok(HostInfo {
            busy: fields.get("state").is_some_and(|s| s.ends_with("_BUSY"))
                || fields.get("currentgame").is_some_and(|game| game != "0"),
            name: fields
                .get("hostname")
                .context("Missing Sunshine hostname")?
                .to_owned(),
            https_port: port,
            codecs: fields
                .get("ServerCodecModeSupport")
                .unwrap_or("1")
                .parse()?,
        })
    }

    async fn pair_field(&self, uid: &str, query: &[(&str, &str)], field: &str) -> Result<Vec<u8>> {
        let mut params = vec![
            ("uniqueid", uid),
            ("devicename", "DeskVNC"),
            ("updateState", "1"),
        ];
        params.extend_from_slice(query);
        let fields = self.fields("/pair", &params).await?;
        ensure!(
            fields.get("paired") == Some("1"),
            "Sunshine rejected pairing"
        );
        if field.is_empty() {
            return Ok(Vec::new());
        }
        hex::decode(
            fields
                .get(field)
                .context("Incomplete Sunshine pairing response")?,
        )
        .map_err(Into::into)
    }

    pub(crate) async fn pair(&self, port: u16, pin: &str) -> Result<Pair> {
        let mut id = ClientIdentity::generate("DeskVNC")?;
        let salt = random_bytes::<16>()?;
        let host_pem = self
            .pair_field(
                &id.unique_id,
                &[
                    ("phrase", "getservercert"),
                    ("salt", &hex::encode(&salt)),
                    ("clientcert", &hex::encode(id.cert_pem.as_bytes())),
                ],
                "plaincert",
            )
            .await?;
        let der = starfire_core::https::cert_pem_to_der(&host_pem)?;
        let key = Zeroizing::new(pin_key(&salt, pin));
        let challenge = random_bytes::<16>()?;
        let response = self
            .pair_field(
                &id.unique_id,
                &[(
                    "clientchallenge",
                    &hex::encode(&aes_ecb_encrypt(&key, &challenge)),
                )],
                "challengeresponse",
            )
            .await?;
        ensure!(response.len() == 48, "Invalid Sunshine challenge length");
        let both = aes_ecb_decrypt(&key, &response);
        let secret = Zeroizing::new(random_bytes::<16>()?);
        let proof = sha256(&[&both[32..], &id.cert_signature()?, secret.as_slice()]);
        let signed = self
            .pair_field(
                &id.unique_id,
                &[(
                    "serverchallengeresp",
                    &hex::encode(&aes_ecb_encrypt(&key, &proof)),
                )],
                "pairingsecret",
            )
            .await?;
        ensure!(signed.len() > 16, "Missing Sunshine pairing signature");
        let (server_secret, signature) = signed.split_at(16);
        let hash = sha256(&[&challenge, &cert_signature_of(&der)?, server_secret]);
        ensure!(
            bool::from(hash.ct_eq(&both[..32])),
            "Sunshine pairing PIN did not match"
        );
        let (_, cert) = X509Certificate::from_der(&der)
            .map_err(|_| anyhow::anyhow!("Invalid Sunshine certificate"))?;
        let pk = cert.public_key().subject_public_key.data.as_ref();
        let algorithm: &dyn ring::signature::VerificationAlgorithm = match cert
            .public_key()
            .algorithm
            .algorithm
            .to_id_string()
            .as_str()
        {
            "1.2.840.113549.1.1.1" => &ring::signature::RSA_PKCS1_2048_8192_SHA256,
            "1.2.840.10045.2.1" => &ring::signature::ECDSA_P256_SHA256_ASN1,
            _ => bail!("Unsupported Sunshine pairing key"),
        };
        ring::signature::UnparsedPublicKey::new(algorithm, pk)
            .verify(server_secret, signature)
            .map_err(|_| anyhow::anyhow!("Invalid Sunshine pairing signature"))?;
        let mut signed_secret = Zeroizing::new(secret.to_vec());
        signed_secret.extend_from_slice(&id.sign(secret.as_slice())?);
        self.pair_field(
            &id.unique_id,
            &[("clientpairingsecret", &hex::encode(&signed_secret))],
            "",
        )
        .await?;
        let pair = Pair {
            uid: id.unique_id,
            cert: id.cert_pem,
            key: std::mem::take(&mut id.key_pem),
            // Storing the entire certificate as a JSON byte array can exceed
            // the Windows Credential Manager limit even for a normal host.
            host: StoredHost::Pin {
                host_sha256: sha256(&[&der]),
            },
        };
        self.authenticated(port, &pair)?
            .pair_field(&pair.uid, &[("phrase", "pairchallenge")], "")
            .await?;
        Ok(pair)
    }

    pub(crate) async fn launch(
        &self,
        port: u16,
        pair: &Pair,
        size: (u16, u16),
    ) -> Result<(u16, [u8; 16], u32)> {
        let https = self.authenticated(port, pair)?;
        let info = https
            .fields("/serverinfo", &[("uniqueid", &pair.uid)])
            .await?;
        ensure!(
            info.get("PairStatus") == Some("1"),
            "Sunshine no longer recognizes this paired client"
        );
        let apps = https.get("/applist", &[("uniqueid", &pair.uid)]).await?;
        let desktop = starfire_core::launch::parse_applist(&apps)?
            .into_iter()
            .find(|a| a.title.eq_ignore_ascii_case("Desktop"))
            .context("Sunshine does not publish Desktop")?;
        let current = info
            .get("currentgame")
            .context("Missing Sunshine application state")?;
        let action = match current {
            "0" => "/launch",
            id if id == desktop.id => "/resume",
            _ => bail!("Sunshine is running an application other than Desktop"),
        };
        let session_key = random_bytes::<16>()?;
        let key = hex::encode(&session_key);
        let key_id = i32::from_be_bytes(random_bytes()?);
        let mode = format!("{}x{}x60", size.0, size.1);
        let reply = https
            .fields(
                action,
                &[
                    ("uniqueid", &pair.uid),
                    ("appid", &desktop.id),
                    ("corever", "1"),
                    ("mode", &mode),
                    ("additionalStates", "1"),
                    ("sops", "0"),
                    ("rikey", &key),
                    ("rikeyid", &key_id.to_string()),
                    ("localAudioPlayMode", "0"),
                    ("surroundAudioInfo", "196610"),
                    ("remoteControllersBitmap", "0"),
                    ("gcmap", "0"),
                ],
            )
            .await?;
        let rtsp = Url::parse(
            reply
                .get("sessionUrl0")
                .context("Sunshine did not return an RTSP session")?,
        )?;
        ensure!(
            rtsp.scheme() == "rtspenc",
            "Sunshine did not negotiate encrypted RTSP"
        );
        Ok((
            rtsp.port()
                .filter(|p| *p != 0)
                .context("Missing Sunshine RTSP port")?,
            session_key,
            key_id as u32,
        ))
    }
}

pub async fn probe_host(host: &str, port: u16) -> Result<HostInfo> {
    Endpoint::new(host, port)?.discover().await
}
