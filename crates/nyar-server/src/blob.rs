use std::collections::HashMap;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Bytes;
use futures_util::{Stream, StreamExt};
use nyar_core::EntityId;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio::io::AsyncWriteExt;
use tokio::sync::RwLock;
use uuid::Uuid;

/// Default per-file upload size ceiling (100 MiB).
pub const DEFAULT_MAX_UPLOAD_BYTES: u64 = 100 * 1024 * 1024;

pub type BlobByteStream = Pin<Box<dyn Stream<Item = Result<Bytes, String>> + Send>>;

#[derive(Debug, Error)]
pub enum BlobError {
    #[error("invalid blob digest")]
    InvalidDigest,
    #[error("upload exceeds max size ({max_bytes} bytes)")]
    SizeExceeded { max_bytes: u64 },
    #[error("sha256 mismatch: expected {expected}, got {actual}")]
    DigestMismatch { expected: String, actual: String },
    #[error("blob io error: {0}")]
    Io(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobMeta {
    pub workspace_id: EntityId,
    pub sha256: String,
    pub size: usize,
}

/// Upload destination returned by [`BlobStorage::initiate_upload`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UploadPlan {
    /// Upload bytes to the server's streaming `PUT /v1/workspaces/{ws}/blobs/uploads/{upload_id}` endpoint.
    LocalProxy,
    /// Upload bytes directly to an external object store (e.g. presigned S3/R2 PUT URL in Cloud).
    DirectUrl {
        url: String,
        headers: Vec<(String, String)>,
    },
}

/// Object-safe binary attachment storage seam (Local FS in self-hosted, S3/R2 in Cloud).
#[async_trait]
pub trait BlobStorage: Send + Sync {
    async fn put(&self, workspace_id: EntityId, data: Vec<u8>) -> Result<BlobMeta, BlobError>;
    async fn get(&self, workspace_id: EntityId, sha256: &str)
    -> Result<Option<Vec<u8>>, BlobError>;

    /// Fast existence check for `(workspace_id, sha256)` deduplication.
    async fn exists(&self, workspace_id: EntityId, sha256: &str) -> Result<bool, BlobError> {
        Ok(self.get(workspace_id, sha256).await?.is_some())
    }

    /// Streams upload bytes into storage while enforcing `max_bytes` and verifying `expected_sha256`.
    /// `LocalFsBlobStorage` overrides this to stream directly to disk in constant RAM.
    async fn put_stream(
        &self,
        workspace_id: EntityId,
        expected_sha256: &str,
        max_bytes: u64,
        mut stream: BlobByteStream,
    ) -> Result<BlobMeta, BlobError> {
        validate_sha256(expected_sha256)?;
        let mut buf = Vec::new();
        let mut hasher = Sha256::new();
        let mut total: u64 = 0;

        while let Some(chunk) = stream.next().await {
            let bytes = chunk.map_err(BlobError::Io)?;
            total = total.saturating_add(bytes.len() as u64);
            if total > max_bytes {
                return Err(BlobError::SizeExceeded { max_bytes });
            }
            hasher.update(&bytes);
            buf.extend_from_slice(&bytes);
        }

        let actual = encode_lower_hex(&hasher.finalize());
        if !actual.eq_ignore_ascii_case(expected_sha256) {
            return Err(BlobError::DigestMismatch {
                expected: expected_sha256.to_lowercase(),
                actual,
            });
        }
        self.put(workspace_id, buf).await
    }

    /// Plans a two-phase upload. Self-hosted uses `UploadPlan::LocalProxy`; Cloud `S3BlobStorage`
    /// returns `UploadPlan::DirectUrl` with a short-lived presigned PUT URL.
    async fn initiate_upload(
        &self,
        _workspace_id: EntityId,
        _upload_id: EntityId,
        sha256: &str,
        _size_bytes: u64,
        _mime_type: &str,
    ) -> Result<UploadPlan, BlobError> {
        validate_sha256(sha256)?;
        Ok(UploadPlan::LocalProxy)
    }

    /// Verifies during `/complete` that the object exists (and matches size in Cloud S3 `HeadObject`).
    async fn verify_uploaded(
        &self,
        workspace_id: EntityId,
        sha256: &str,
        _expected_size: u64,
    ) -> Result<bool, BlobError> {
        self.exists(workspace_id, sha256).await
    }

    /// Optional short-lived download redirect URL (e.g. presigned S3/CDN URL in Cloud).
    /// Self-hosted `LocalFsBlobStorage` uses the default `Ok(None)` and streams bytes directly.
    async fn download_redirect_url(
        &self,
        _workspace_id: EntityId,
        _sha256: &str,
    ) -> Result<Option<String>, BlobError> {
        Ok(None)
    }

    /// Deletes physical bytes for `(workspace_id, sha256)` when no live attachments reference it.
    async fn delete(&self, _workspace_id: EntityId, _sha256: &str) -> Result<bool, BlobError> {
        Ok(false)
    }

    /// Removes abandoned temporary upload files older than `max_age` (local filesystem GC).
    async fn prune_tmp(&self, _max_age: std::time::Duration) -> Result<u64, BlobError> {
        Ok(0)
    }
}

fn encode_lower_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

pub fn validate_sha256(digest: &str) -> Result<(), BlobError> {
    if digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(())
    } else {
        Err(BlobError::InvalidDigest)
    }
}

/// Content-addressed local filesystem blob store (`<root>/<workspace_id>/<prefix>/<sha256>`).
#[derive(Debug, Clone)]
pub struct LocalFsBlobStorage {
    root: PathBuf,
}

impl LocalFsBlobStorage {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn path_for(&self, workspace_id: EntityId, sha256: &str) -> PathBuf {
        self.root
            .join(workspace_id.to_string())
            .join(&sha256[..2])
            .join(sha256)
    }

    fn tmp_path_for(&self, workspace_id: EntityId) -> PathBuf {
        self.root
            .join(workspace_id.to_string())
            .join("tmp")
            .join(Uuid::now_v7().to_string())
    }
}

#[async_trait]
impl BlobStorage for LocalFsBlobStorage {
    async fn put(&self, workspace_id: EntityId, data: Vec<u8>) -> Result<BlobMeta, BlobError> {
        let sha256 = nyar_crypto::sha256_hex(&data);
        let size = data.len();
        let path = self.path_for(workspace_id, &sha256);
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| BlobError::Io(e.to_string()))?;
        }
        if !tokio::fs::try_exists(&path).await.unwrap_or(false) {
            tokio::fs::write(&path, &data)
                .await
                .map_err(|e| BlobError::Io(e.to_string()))?;
        }
        Ok(BlobMeta {
            workspace_id,
            sha256,
            size,
        })
    }

    async fn put_stream(
        &self,
        workspace_id: EntityId,
        expected_sha256: &str,
        max_bytes: u64,
        mut stream: BlobByteStream,
    ) -> Result<BlobMeta, BlobError> {
        validate_sha256(expected_sha256)?;
        let expected = expected_sha256.to_lowercase();
        let tmp_path = self.tmp_path_for(workspace_id);
        if let Some(parent) = tmp_path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| BlobError::Io(e.to_string()))?;
        }

        let mut file = tokio::fs::File::create(&tmp_path)
            .await
            .map_err(|e| BlobError::Io(e.to_string()))?;
        let mut hasher = Sha256::new();
        let mut total: u64 = 0;

        while let Some(chunk) = stream.next().await {
            let bytes = match chunk {
                Ok(b) => b,
                Err(err) => {
                    drop(file);
                    let _ = tokio::fs::remove_file(&tmp_path).await;
                    return Err(BlobError::Io(err));
                }
            };
            total = total.saturating_add(bytes.len() as u64);
            if total > max_bytes {
                drop(file);
                let _ = tokio::fs::remove_file(&tmp_path).await;
                return Err(BlobError::SizeExceeded { max_bytes });
            }
            hasher.update(&bytes);
            if let Err(err) = file.write_all(&bytes).await {
                drop(file);
                let _ = tokio::fs::remove_file(&tmp_path).await;
                return Err(BlobError::Io(err.to_string()));
            }
        }

        if let Err(err) = file.flush().await {
            drop(file);
            let _ = tokio::fs::remove_file(&tmp_path).await;
            return Err(BlobError::Io(err.to_string()));
        }
        drop(file);

        let actual = encode_lower_hex(&hasher.finalize());
        if actual != expected {
            let _ = tokio::fs::remove_file(&tmp_path).await;
            return Err(BlobError::DigestMismatch { expected, actual });
        }

        let final_path = self.path_for(workspace_id, &actual);
        if let Some(parent) = final_path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| BlobError::Io(e.to_string()))?;
        }
        if tokio::fs::try_exists(&final_path).await.unwrap_or(false) {
            let _ = tokio::fs::remove_file(&tmp_path).await;
        } else {
            tokio::fs::rename(&tmp_path, &final_path)
                .await
                .map_err(|e| BlobError::Io(e.to_string()))?;
        }

        Ok(BlobMeta {
            workspace_id,
            sha256: actual,
            size: usize::try_from(total).unwrap_or(usize::MAX),
        })
    }

    async fn exists(&self, workspace_id: EntityId, sha256: &str) -> Result<bool, BlobError> {
        validate_sha256(sha256)?;
        Ok(
            tokio::fs::try_exists(self.path_for(workspace_id, &sha256.to_lowercase()))
                .await
                .unwrap_or(false),
        )
    }

    async fn get(
        &self,
        workspace_id: EntityId,
        sha256: &str,
    ) -> Result<Option<Vec<u8>>, BlobError> {
        validate_sha256(sha256)?;
        let path = self.path_for(workspace_id, &sha256.to_lowercase());
        match tokio::fs::read(&path).await {
            Ok(bytes) => Ok(Some(bytes)),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(BlobError::Io(err.to_string())),
        }
    }

    async fn delete(&self, workspace_id: EntityId, sha256: &str) -> Result<bool, BlobError> {
        validate_sha256(sha256)?;
        let path = self.path_for(workspace_id, &sha256.to_lowercase());
        match tokio::fs::remove_file(&path).await {
            Ok(()) => Ok(true),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(err) => Err(BlobError::Io(err.to_string())),
        }
    }

    async fn prune_tmp(&self, max_age: std::time::Duration) -> Result<u64, BlobError> {
        let mut removed = 0u64;
        let Ok(mut ws_entries) = tokio::fs::read_dir(&self.root).await else {
            return Ok(0);
        };
        while let Ok(Some(ws_entry)) = ws_entries.next_entry().await {
            let tmp_dir = ws_entry.path().join("tmp");
            let Ok(mut files) = tokio::fs::read_dir(&tmp_dir).await else {
                continue;
            };
            while let Ok(Some(file_entry)) = files.next_entry().await {
                let Ok(meta) = file_entry.metadata().await else {
                    continue;
                };
                if let Ok(modified) = meta.modified()
                    && modified.elapsed().unwrap_or_default() >= max_age
                    && tokio::fs::remove_file(file_entry.path()).await.is_ok()
                {
                    removed += 1;
                }
            }
        }
        Ok(removed)
    }
}

type BlobMap = HashMap<(EntityId, String), Vec<u8>>;

/// In-memory blob storage for tests and `NYAR_DEMO=1`.
#[derive(Debug, Default, Clone)]
pub struct InMemoryBlobStorage {
    blobs: Arc<RwLock<BlobMap>>,
}

#[async_trait]
impl BlobStorage for InMemoryBlobStorage {
    async fn put(&self, workspace_id: EntityId, data: Vec<u8>) -> Result<BlobMeta, BlobError> {
        let sha256 = nyar_crypto::sha256_hex(&data);
        let size = data.len();
        self.blobs
            .write()
            .await
            .insert((workspace_id, sha256.clone()), data);
        Ok(BlobMeta {
            workspace_id,
            sha256,
            size,
        })
    }

    async fn exists(&self, workspace_id: EntityId, sha256: &str) -> Result<bool, BlobError> {
        validate_sha256(sha256)?;
        Ok(self
            .blobs
            .read()
            .await
            .contains_key(&(workspace_id, sha256.to_lowercase())))
    }

    async fn get(
        &self,
        workspace_id: EntityId,
        sha256: &str,
    ) -> Result<Option<Vec<u8>>, BlobError> {
        validate_sha256(sha256)?;
        Ok(self
            .blobs
            .read()
            .await
            .get(&(workspace_id, sha256.to_lowercase()))
            .cloned())
    }

    async fn delete(&self, workspace_id: EntityId, sha256: &str) -> Result<bool, BlobError> {
        validate_sha256(sha256)?;
        Ok(self
            .blobs
            .write()
            .await
            .remove(&(workspace_id, sha256.to_lowercase()))
            .is_some())
    }
}
