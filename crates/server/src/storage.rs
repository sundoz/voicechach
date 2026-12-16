//! Подписанные ссылки на S3-совместимое хранилище.
//!
//! Браузер ходит на `endpoint`, сервер проверяет объект через
//! `internal_endpoint`: подпись включает Host, поэтому это два разных URL.

use std::time::Duration;

use anyhow::Context;
use rusty_s3::{Bucket, Credentials, S3Action, UrlStyle};

use crate::config::StorageSettings;

const PUT_TTL: Duration = Duration::from_secs(10 * 60);
pub(crate) const GET_TTL: Duration = Duration::from_secs(60 * 60);

pub struct Store {
    public: Bucket,
    internal: Bucket,
    credentials: Credentials,
    http: reqwest::Client,
}

pub struct StoredObject {
    pub size: u64,
    pub content_type: String,
}

impl Store {
    pub async fn connect(settings: &StorageSettings) -> anyhow::Result<Self> {
        let store = Self::from_settings(settings)?;
        store.ensure_bucket().await?;
        Ok(store)
    }

    fn from_settings(settings: &StorageSettings) -> anyhow::Result<Self> {
        let internal = settings
            .internal_endpoint
            .as_deref()
            .unwrap_or(settings.endpoint.as_str());
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .context("storage http client")?;
        Ok(Self {
            public: bucket(&settings.endpoint, &settings.bucket, &settings.region)?,
            internal: bucket(internal, &settings.bucket, &settings.region)?,
            credentials: Credentials::new(&settings.access_key, &settings.secret_key),
            http,
        })
    }

    /// PUT живёт 10 минут и подписывает тип и длину.
    /// Клиент обязан прислать те же заголовки, иначе S3 отклонит запрос.
    pub fn upload_url(&self, key: &str, content_type: &str, size_bytes: u64) -> String {
        let mut action = self.public.put_object(Some(&self.credentials), key);
        let headers = action.headers_mut();
        headers.insert("content-type", content_type);
        headers.insert("content-length", size_bytes.to_string());
        action.sign(PUT_TTL).to_string()
    }

    /// GET картинки профиля: браузер показывает её в `<img>`, а не скачивает.
    pub fn image_url(&self, key: &str, content_type: &str) -> String {
        let mut action = self.public.get_object(Some(&self.credentials), key);
        let query = action.query_mut();
        query.insert("response-content-type", content_type);
        query.insert("response-content-disposition", "inline");
        action.sign(GET_TTL).to_string()
    }

    /// GET отдаёт заявленный тип и скачивает файл, а не открывает его как страницу.
    pub fn download_url(&self, key: &str, content_type: &str, filename: &str) -> String {
        let mut action = self.public.get_object(Some(&self.credentials), key);
        let query = action.query_mut();
        query.insert("response-content-type", content_type);
        query.insert("response-content-disposition", disposition(filename));
        action.sign(GET_TTL).to_string()
    }

    /// `None`, если объекта нет. Иначе размер и медиатип без параметров.
    pub async fn stored_object(&self, key: &str) -> anyhow::Result<Option<StoredObject>> {
        let url = self
            .internal
            .head_object(Some(&self.credentials), key)
            .sign(Duration::from_secs(60));
        let response = self.http.head(url).send().await.context("storage head")?;
        if response.status().as_u16() == 404 {
            return Ok(None);
        }
        if !response.status().is_success() {
            anyhow::bail!("storage head returned {}", response.status());
        }
        // `Response::content_length` на HEAD равен 0: тела нет.
        // Размер объекта — это заголовок.
        let size = response
            .headers()
            .get(reqwest::header::CONTENT_LENGTH)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse().ok());
        let Some(size) = size else {
            return Ok(None);
        };
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(media_type)
            .unwrap_or_default();
        Ok(Some(StoredObject { size, content_type }))
    }

    /// Копирует проверенный объект на ключ, которого нет в ссылке клиента.
    /// Garage не исполняет `If-None-Match`, поэтому повторный PUT по ссылке
    /// загрузки не меняет то, что потом скачивают.
    /// `false` — объекта нет или он не совпал с заявкой.
    pub async fn commit_upload(
        &self,
        staging_key: &str,
        final_key: &str,
        content_type: &str,
        size: u64,
    ) -> anyhow::Result<bool> {
        if let Some(existing) = self.stored_object(final_key).await? {
            return Ok(existing.size == size && existing.content_type == content_type);
        }
        let url = self
            .internal
            .get_object(Some(&self.credentials), staging_key)
            .sign(Duration::from_secs(60));
        let response = self.http.get(url).send().await.context("storage get")?;
        if response.status().as_u16() == 404 {
            return Ok(false);
        }
        if !response.status().is_success() {
            anyhow::bail!("storage get returned {}", response.status());
        }
        let got_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(media_type)
            .unwrap_or_default();
        let bytes = response.bytes().await.context("storage get body")?;
        if bytes.len() as u64 != size || got_type != content_type {
            return Ok(false);
        }
        let mut action = self.internal.put_object(Some(&self.credentials), final_key);
        let headers = action.headers_mut();
        headers.insert("content-type", content_type);
        headers.insert("content-length", size.to_string());
        let put_url = action.sign(Duration::from_secs(60));
        let put = self
            .http
            .put(put_url)
            .header(reqwest::header::CONTENT_TYPE, content_type)
            .body(bytes)
            .send()
            .await
            .context("storage put")?;
        if !put.status().is_success() {
            anyhow::bail!("storage put returned {}", put.status());
        }
        // Черновик больше не нужен. Ошибка удаления не откатывает уже снятую копию.
        if let Err(error) = self.remove(staging_key).await {
            tracing::warn!(%error, "storage delete staging failed");
        }
        let Some(stored) = self.stored_object(final_key).await? else {
            return Ok(false);
        };
        Ok(stored.size == size && stored.content_type == content_type)
    }

    pub async fn delete(&self, key: &str) -> anyhow::Result<()> {
        self.remove(key).await
    }

    async fn remove(&self, key: &str) -> anyhow::Result<()> {
        let url = self
            .internal
            .delete_object(Some(&self.credentials), key)
            .sign(Duration::from_secs(60));
        let response = self
            .http
            .delete(url)
            .send()
            .await
            .context("storage delete")?;
        if response.status().is_success() || response.status().as_u16() == 404 {
            return Ok(());
        }
        anyhow::bail!("storage delete returned {}", response.status());
    }

    async fn ensure_bucket(&self) -> anyhow::Result<()> {
        let url = self
            .internal
            .create_bucket(&self.credentials)
            .sign(Duration::from_secs(60));
        let response = self
            .http
            .put(url)
            .body("")
            .send()
            .await
            .context("storage create bucket")?;
        let status = response.status();
        // 409 — бакет уже есть. Это нормальный повторный старт.
        if status.is_success() || status.as_u16() == 409 {
            return Ok(());
        }
        let body = response.text().await.unwrap_or_default();
        let body: String = body.chars().take(180).collect();
        anyhow::bail!("storage create bucket returned {status}: {body}");
    }
}

pub fn validate(settings: &StorageSettings) -> anyhow::Result<()> {
    anyhow::ensure!(
        valid_endpoint(&settings.endpoint),
        "storage requires an http(s) endpoint"
    );
    if let Some(internal) = &settings.internal_endpoint {
        anyhow::ensure!(
            valid_endpoint(internal),
            "storage requires an http(s) endpoint"
        );
    }
    anyhow::ensure!(
        valid_bucket(&settings.bucket),
        "storage requires a bucket name"
    );
    anyhow::ensure!(
        !settings.region.is_empty()
            && settings.region.len() <= 32
            && settings
                .region
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-'),
        "storage requires a region"
    );
    anyhow::ensure!(
        !settings.access_key.is_empty() && settings.access_key.len() <= 128,
        "storage requires an access key"
    );
    anyhow::ensure!(
        settings.secret_key.len() >= 8,
        "storage requires a secret of at least 8 bytes"
    );
    Ok(())
}

fn bucket(endpoint: &str, name: &str, region: &str) -> anyhow::Result<Bucket> {
    let endpoint = endpoint
        .trim_end_matches('/')
        .parse()
        .context("storage endpoint")?;
    Bucket::new(endpoint, UrlStyle::Path, name.to_owned(), region.to_owned())
        .context("storage endpoint")
}

/// Имя в `Content-Disposition` только из безопасных ASCII-символов:
/// кавычка или перевод строки в заголовке ломают ответ.
fn disposition(filename: &str) -> String {
    let safe: String = filename
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let safe = safe.trim();
    let safe = if safe.is_empty() { "file" } else { safe };
    format!("attachment; filename=\"{safe}\"")
}

fn media_type(value: &str) -> String {
    value
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
}

fn valid_endpoint(value: &str) -> bool {
    let Some((scheme, rest)) = value.split_once("://") else {
        return false;
    };
    if scheme != "http" && scheme != "https" {
        return false;
    }
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    !host.is_empty() && !host.contains([' ', '@'])
}

fn valid_bucket(name: &str) -> bool {
    let bytes = name.as_bytes();
    (3..=63).contains(&bytes.len())
        && !name.contains("..")
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-' || *b == b'.')
        && bytes
            .first()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && bytes
            .last()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> StorageSettings {
        StorageSettings {
            endpoint: "http://127.0.0.1:9000".into(),
            internal_endpoint: None,
            bucket: "voicechach".into(),
            region: "us-east-1".into(),
            access_key: "voicechach".into(),
            secret_key: "voicechachexample-secret-key-0123456789".into(), // example
        }
    }

    #[test]
    fn secret_is_redacted_and_bad_settings_fail() {
        let settings = sample();
        let rendered = format!("{settings:?}");
        assert!(!rendered.contains(&settings.secret_key));
        assert!(rendered.contains("[redacted]"));
        assert_eq!(disposition("note.txt"), "attachment; filename=\"note.txt\"");
        assert_eq!(
            disposition("a\"b\nc.png"),
            "attachment; filename=\"a_b_c.png\""
        );
        assert_eq!(disposition("   "), "attachment; filename=\"file\"");
        assert!(validate(&settings).is_ok());

        let mut ftp = sample();
        ftp.endpoint = "ftp://files.example".into();
        assert!(
            validate(&ftp)
                .unwrap_err()
                .to_string()
                .contains("http(s) endpoint")
        );

        let mut bucket = sample();
        bucket.bucket = "Bad_Name".into();
        assert!(
            validate(&bucket)
                .unwrap_err()
                .to_string()
                .contains("bucket name")
        );

        let mut secret = sample();
        secret.secret_key = "short".into();
        assert!(
            validate(&secret)
                .unwrap_err()
                .to_string()
                .contains("secret of at least 8")
        );
    }
}
