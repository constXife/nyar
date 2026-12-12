use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use nyar_core::EntityId;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::RwLock;

#[derive(Debug, Error)]
pub enum BlobError {
    #[error("invalid blob digest")]
    InvalidDigest,
    #[error("blob io error: {0}")]
    Io(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobMeta {
    pub workspace_id: EntityId,
    pub sha256: String,
    pub size: usize,
}

/// Object-safe binary attachment storage seam (Local FS in self-hosted, S3/R2 in Cloud).
#[async_trait]
pub trait BlobStorage: Send + Sync {
    async fn put(&self, workspace_id: EntityId, data: Vec<u8>) -> Result<BlobMeta, BlobError>;
    async fn get(&self, workspace_id: EntityId, sha256: &str)
    -> Result<Option<Vec<u8>>, BlobError>;
}

fn validate_sha256(digest: &str) -> Result<(), BlobError> {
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

    async fn get(
        &self,
        workspace_id: EntityId,
        sha256: &str,
    ) -> Result<Option<Vec<u8>>, BlobError> {
        validate_sha256(sha256)?;
        let path = self.path_for(workspace_id, sha256);
        match tokio::fs::read(&path).await {
            Ok(bytes) => Ok(Some(bytes)),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(BlobError::Io(err.to_string())),
        }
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
            .get(&(workspace_id, sha256.to_string()))
            .cloned())
    }
}
